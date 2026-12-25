//! `Vst3Plugin`: a loaded VST3 instance behind the safe `soundcraft_dsp::Plugin` trait.

use crate::Vst3Error;
use crate::ffi::{
    AFTERTOUCH, BusBuffers, EVENT_CAP, EditorLink, HostContext, Hosted, Instance, NoteEvent, PARAM_QUEUE_CAP, PITCH_BEND, ProcessInput,
};
use soundcraft_dsp::plugin_activity::{Action, note};
use soundcraft_dsp::{ParamAdmission, Plugin, PluginEditor, PluginInfo, Transport, Unit};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use vst3::ComWrapper;

/// Largest block we set a plugin up for.
const MAX_BLOCK: usize = 1 << 16;
/// Most channels a host strip may ask for.
const MAX_CHANNELS: usize = 64;
/// An `unsynced` slot with no value waiting (a NaN pattern, which `set_param` never stores).
const SYNCED: u64 = u64::MAX;
/// An [`EditorEdits`] slot with no value waiting (a NaN pattern, which the editor never stores).
const NO_EDIT: u32 = u32::MAX;

/// Edits made in the plugin's own window, on their way to its processor: the controller only tells
/// the host about them. The editor puts them in on the UI thread and the next block takes them out,
/// without locks. The latest edit of a parameter wins.
struct EditorEdits {
    any: AtomicBool,
    /// The plain value per parameter (same order as `ids`; the bits of an `f32`, or [`NO_EDIT`]).
    values: Box<[AtomicU32]>,
}

impl EditorEdits {
    fn new(params: usize) -> Self {
        EditorEdits { any: AtomicBool::new(false), values: (0..params).map(|_| AtomicU32::new(NO_EDIT)).collect() }
    }

    fn put(&self, i: usize, value: f32) {
        if let Some(e) = self.values.get(i) {
            e.store(value.to_bits(), Ordering::Relaxed);
            self.any.store(true, Ordering::Release);
        }
    }

    fn take(&self, i: usize) -> Option<f32> {
        let bits = self.values.get(i)?.swap(NO_EDIT, Ordering::Relaxed);
        (bits != NO_EDIT).then(|| f32::from_bits(bits))
    }

    fn get(&self, i: usize) -> Option<f32> {
        let bits = self.values.get(i)?.load(Ordering::Relaxed);
        (bits != NO_EDIT).then(|| f32::from_bits(bits))
    }

    /// Forgets the edit `value`, but not a newer one that came in since it was read.
    fn done(&self, i: usize, value: f32) {
        if let Some(e) = self.values.get(i) {
            let _ = e.compare_exchange(value.to_bits(), NO_EDIT, Ordering::Relaxed, Ordering::Relaxed);
        }
    }

    fn clear(&self) {
        for i in 0..self.values.len() {
            self.take(i);
        }
    }
}

/// How a SoundCraft parameter value maps to the VST3 normalized value.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Mapping {
    /// Toggle/choice index `0..=steps` ↔ `index / steps`.
    Stepped(f64),
    /// Plain value through the controller's `plainParamToNormalized`.
    Plain,
    /// Linear over the info range (the controller gave no usable plain range).
    Linear,
}

/// A hosted VST3 plugin. Parameter ids are VST3 `ParamID`s as decimal strings ("0", "17", …);
/// values are plain (display) values with their names and ranges in `info().params`.
pub struct Vst3Plugin {
    inst: Hosted,
    info: &'static PluginInfo,
    /// VST3 id of each `info.params` entry (same order).
    ids: Vec<u32>,
    /// The plugin's own unit label of each param (same order as `ids`), read once.
    units: Vec<String>,
    maps: Vec<Mapping>,
    values: Vec<f32>,
    /// Whether each of `values` came from the plugin (read at creation or after a state load, or
    /// set by us). One the plugin could not report holds the reported default for display, and
    /// `param` does not pass it off as the plugin's own value.
    known: Vec<bool>,
    /// Values waiting for the next block: (param id, normalized value, call order). Coalesced per
    /// id; bounded.
    pending: Vec<(u32, f64, u64)>,
    /// Host-set normalized values the controller has not seen yet (same order as `ids`; the bits
    /// of an `f64`, or [`SYNCED`]). `set_param` may run on the audio thread, so it never calls the
    /// controller; the state reader, which already does, hands them over first.
    unsynced: Arc<[AtomicU64]>,
    edits: Arc<EditorEdits>,
    /// The call order of each parameter's last host write (same order as `ids`; 0 before any), so
    /// a resend of the values keeps its place among the controller points queued meanwhile.
    written: Vec<u64>,
    /// Pending notes, kept sorted by time. Never grows past `EVENT_CAP`.
    notes: Vec<NoteEvent>,
    /// The parameter each MIDI controller drives (see `Instance::midi_mapping`).
    midi_map: Vec<Option<u32>>,
    /// Controller points for the next block: (time, param id, normalized value, call order).
    /// Bounded.
    controls: Vec<(u32, u32, f64, u64)>,
    /// How many host values and controller messages came in: their call order, so the later of the
    /// two wins at one sample.
    calls: u64,
    inputs: BusBuffers,
    outputs: BusBuffers,
    has_input: bool,
    has_output: bool,
    event_input: bool,
    held: [bool; 128],
    channels: usize,
    max_block: usize,
    latency: usize,
    tail: usize,
    position: i64,
    transport: Option<Transport>,
}

impl Vst3Plugin {
    pub(crate) fn new(inst: Instance, info: &'static PluginInfo) -> Vst3Plugin {
        let ids: Vec<u32> = info.params.iter().map(|p| p.id.parse::<u32>().unwrap_or(u32::MAX)).collect();
        let maps: Vec<Mapping> = info
            .params
            .iter()
            .zip(&ids)
            .map(|(p, &id)| match p.unit {
                Unit::Toggle | Unit::Choice => Mapping::Stepped(f64::from(p.max.max(1.0))),
                _ => {
                    let lo = inst.to_plain(id, 0.0);
                    let hi = inst.to_plain(id, 1.0);
                    match (lo, hi) {
                        (Some(lo), Some(hi))
                            if (lo as f32 - p.min).abs() <= 1e-6 * p.min.abs().max(1.0)
                                && (hi as f32 - p.max).abs() <= 1e-6 * p.max.abs().max(1.0) =>
                        {
                            Mapping::Plain
                        }
                        _ => Mapping::Linear,
                    }
                }
            })
            .collect();
        let reported = inst.params();
        let units: Vec<String> = ids.iter().map(|id| reported.iter().find(|p| p.id == *id).map(|p| p.units.clone()).unwrap_or_default()).collect();
        let mut p = Vst3Plugin {
            info,
            values: Vec::with_capacity(ids.len()),
            known: Vec::with_capacity(ids.len()),
            pending: Vec::with_capacity(ids.len().min(PARAM_QUEUE_CAP)),
            unsynced: ids.iter().map(|_| AtomicU64::new(SYNCED)).collect(),
            edits: Arc::new(EditorEdits::new(ids.len())),
            written: vec![0; ids.len()],
            notes: Vec::with_capacity(EVENT_CAP),
            midi_map: Vec::new(),
            controls: Vec::with_capacity(EVENT_CAP),
            calls: 0,
            inputs: BusBuffers::new(&[], 0),
            outputs: BusBuffers::new(&[], 0),
            has_input: false,
            has_output: false,
            event_input: false,
            held: [false; 128],
            channels: 2,
            max_block: 0,
            latency: 0,
            tail: 0,
            position: 0,
            transport: None,
            ids,
            units,
            maps,
            inst: Hosted::new(inst),
        };
        let read: Vec<Option<f32>> = (0..p.ids.len())
            .map(|i| {
                let (Some(pi), Some(&id)) = (p.info.params.get(i), p.ids.get(i)) else { return None };
                p.inst.normalized_value(id).and_then(|n| p.plain_from_normalized(i, n)).map(|v| pi.clamp(v))
            })
            .collect();
        p.known = read.iter().map(Option::is_some).collect();
        p.values = read.iter().zip(p.info.params).map(|(r, pi)| r.unwrap_or(pi.default)).collect();
        p.inst.size_param_queues(p.ids.len());
        p
    }

    /// Flushes the plugin's internal state (delay lines, filter memory, reverb tails) so the next
    /// block starts as if no audio had passed through it. Stops processing (only if it had
    /// started), runs `setActive(false)` then `setActive(true)`, and resumes processing if it was
    /// on; otherwise the next block starts it. The bus layout and the setup from `prepare` are
    /// kept, and every parameter value is sent again with the next block, because a plugin may
    /// reset its parameters while activating.
    ///
    /// Not realtime-safe: plugins free and allocate memory in `setActive`, and some take locks.
    /// Call it from the control thread while the plugin is not being processed, never from the
    /// audio callback.
    ///
    /// # Errors
    /// [`Vst3Error::Process`] when the plugin was never prepared successfully, is not active (an
    /// earlier `reactivate` failed: call `prepare` again), has no audio processor, or refuses to
    /// become active again. The plugin is not called in the first two cases. It never panics.
    pub fn reactivate(&mut self) -> Result<(), Vst3Error> {
        if self.max_block == 0 {
            return Err(Vst3Error::Process("not prepared".into()));
        }
        self.inst.reactivate()?;
        self.requeue_all_values();
        Ok(())
    }

    fn plain_from_normalized(&self, i: usize, n: f64) -> Option<f32> {
        let pi = self.info.params.get(i)?;
        let id = *self.ids.get(i)?;
        let v = match self.maps.get(i)? {
            Mapping::Stepped(steps) => (n * steps).round(),
            Mapping::Plain => self.inst.to_plain(id, n)?,
            Mapping::Linear => f64::from(pi.min) + n * f64::from(pi.max - pi.min),
        };
        v.is_finite().then_some(v as f32)
    }

    fn normalized_from_plain(&self, i: usize, v: f32) -> Option<f64> {
        let pi = self.info.params.get(i)?;
        let id = *self.ids.get(i)?;
        let span = f64::from(pi.max - pi.min);
        let linear = if span > 0.0 { (f64::from(v) - f64::from(pi.min)) / span } else { 0.0 };
        let n = match self.maps.get(i)? {
            Mapping::Stepped(steps) if *steps > 0.0 => f64::from(v) / steps,
            Mapping::Stepped(_) => 0.0,
            Mapping::Plain => self.inst.to_normalized(id, f64::from(v)).unwrap_or(linear),
            Mapping::Linear => linear,
        };
        n.is_finite().then(|| n.clamp(0.0, 1.0))
    }

    /// The editor's size in pixels without opening it (creates and releases a view). For
    /// diagnostics and tests; real plugins expect this on the main thread.
    pub fn editor_size(&self) -> Result<(u32, u32), String> {
        self.inst.editor().ok_or_else(|| "this plugin has no edit controller".to_string())?.probe()
    }

    /// How the editor would take a user resize of its window to `w`×`h`, without opening it:
    /// `None` when it can't be resized (`IPlugView::canResize`), else the size it constrains the
    /// request to (`checkSizeConstraint`), as the host window negotiates it. For diagnostics and
    /// tests, on the main thread only (an error elsewhere). The view is not attached, so a plugin
    /// that only knows its constraints once attached may accept any size here.
    #[doc(hidden)]
    pub fn editor_resize(&self, w: u32, h: u32) -> Result<Option<(u32, u32)>, String> {
        self.inst.editor().ok_or_else(|| "this plugin has no edit controller".to_string())?.probe_resize(w, h)
    }

    /// Re-reads every parameter value from the controller (after a state load) and drops
    /// changes still queued from before it. A value it doesn't report now is no longer known: the
    /// one from before the load would overwrite what the state holds.
    fn refresh_values(&mut self) {
        for i in 0..self.ids.len() {
            let (Some(pi), Some(&id)) = (self.info.params.get(i), self.ids.get(i)) else { continue };
            let read = self.inst.normalized_value(id).and_then(|n| self.plain_from_normalized(i, n));
            if let (Some(v), Some(slot)) = (read, self.values.get_mut(i)) {
                *slot = pi.clamp(v);
            }
            if let Some(k) = self.known.get_mut(i) {
                *k = read.is_some();
            }
        }
        self.pending.clear();
        self.edits.clear();
        // A controller point queued before the load would overwrite the loaded value.
        self.controls.clear();
        // The loaded state is the latest write of every value.
        let order = self.next_call();
        self.written.fill(order);
        for u in self.unsynced.iter() {
            u.store(SYNCED, Ordering::Relaxed);
        }
    }

    /// Queues every parameter value for the next block, so a re-activated plugin matches the
    /// session even when it reset its parameters while activating. Each keeps the call order of
    /// its last write, so a controller point that came in after that write still wins at a shared
    /// sample. One the plugin could never report is left out: there is only its reported default,
    /// and sending that would overwrite the plugin's own value.
    fn requeue_all_values(&mut self) {
        self.pending.clear();
        for i in 0..self.ids.len().min(PARAM_QUEUE_CAP) {
            if !self.known.get(i).copied().unwrap_or(false) {
                continue;
            }
            if let (Some(&id), Some(n)) = (self.ids.get(i), self.values.get(i).and_then(|&v| self.normalized_from_plain(i, v))) {
                let order = self.written.get(i).copied().unwrap_or(0);
                self.pending.push((id, n, order));
            }
        }
    }

    /// Sets the `i`th parameter from the next block on, when the queue has room for it.
    fn set_value(&mut self, i: usize, value: f32) -> ParamAdmission {
        let (Some(pi), Some(&vid)) = (self.info.params.get(i), self.ids.get(i)) else { return ParamAdmission::Rejected };
        let v = pi.clamp(value);
        let normalized = self.normalized_from_plain(i, v);
        let order = self.calls.wrapping_add(1);
        let admission = queue_param(&mut self.pending, vid, normalized, order);
        if admission == ParamAdmission::Accepted {
            self.calls = order;
            if let Some(w) = self.written.get_mut(i) {
                *w = order;
            }
            if let Some(slot) = self.values.get_mut(i) {
                *slot = v;
            }
            if let Some(k) = self.known.get_mut(i) {
                *k = true;
            }
            if let (Some(u), Some(n)) = (self.unsynced.get(i), normalized) {
                u.store(n.to_bits(), Ordering::Relaxed);
            }
        }
        admission
    }

    /// Sends the processor what was changed in the plugin's own window since the last block. The
    /// session may store the same edit and send it once more, or not store it at all (an
    /// instrument's parameter it doesn't hold). What the queue has no room for waits a block.
    fn apply_edits(&mut self) {
        if self.edits.any.swap(false, Ordering::Acquire) {
            for i in 0..self.ids.len() {
                let Some(v) = self.edits.get(i) else { continue };
                if self.set_value(i, v) == ParamAdmission::Retry {
                    self.edits.any.store(true, Ordering::Release);
                    break;
                }
                self.edits.done(i, v);
            }
        }
    }

    /// The order of a host value or controller message that comes in now.
    fn next_call(&mut self) -> u64 {
        self.calls = self.calls.wrapping_add(1);
        self.calls
    }

    /// Inserts keeping the queue time-sorted; drops the event when the queue is full (never
    /// allocates on the audio thread).
    fn push_note(&mut self, e: NoteEvent) {
        push_sorted(&mut self.notes, e);
    }
}

/// Same bound as the AU and CLAP hosts: 256 Unicode scalars are still parsed, one more is refused
/// before either attempt. Checked with `chars().nth` so a huge paste is not scanned or allocated.
const MAX_PARAM_TEXT_SCALARS: usize = 256;

fn param_text_too_long(text: &str) -> bool {
    text.chars().nth(MAX_PARAM_TEXT_SCALARS).is_some()
}

/// The plugin's normalized value for `text`, then once more with the appended unit removed.
/// `None` before either `parse` when `text` is longer than [`MAX_PARAM_TEXT_SCALARS`].
fn normalized_from_param_text(text: &str, units: &str, mut parse: impl FnMut(&str) -> Option<f64>) -> Option<f64> {
    if param_text_too_long(text) {
        return None;
    }
    parse(text).or_else(|| {
        let stripped = without_appended_unit(text, units)?;
        parse(stripped)
    })
}

/// Drops the one `" {units}"` suffix `value_text` appends, matched without regard to case.
/// `None` when `units` is empty, `text` does not end with that suffix, or `text` is longer than
/// [`MAX_PARAM_TEXT_SCALARS`] (that check runs before the scalar buffer is built).
fn without_appended_unit<'a>(text: &'a str, units: &str) -> Option<&'a str> {
    let units = units.trim();
    if units.is_empty() || param_text_too_long(text) {
        return None;
    }
    let trimmed = text.trim_end();
    let unit_chars = units.chars().count();
    let text_chars: Vec<char> = trimmed.chars().collect();
    let split = text_chars.len().checked_sub(unit_chars + 1)?;
    if text_chars.get(split) != Some(&' ') {
        return None;
    }
    let tail = text_chars.get(split + 1..)?;
    let same_unit =
        tail.len() == unit_chars && tail.iter().copied().zip(units.chars()).all(|(got, expected)| got.to_lowercase().eq(expected.to_lowercase()));
    if !same_unit {
        return None;
    }
    let end = trimmed.char_indices().nth(split)?.0;
    Some(&trimmed[..end])
}

fn push_sorted(notes: &mut Vec<NoteEvent>, e: NoteEvent) {
    if notes.len() >= notes.capacity() {
        return;
    }
    let pos = notes.iter().rposition(|q| q.time() <= e.time()).map_or(0, |i| i + 1);
    notes.insert(pos, e);
}

/// Keeps only the pending releases, one per key and moved to the start of the next block, so at
/// most 128 remain and `all_notes_off` always has room in the queue.
fn keep_releases(notes: &mut Vec<NoteEvent>) {
    let mut seen = [false; 128];
    notes.retain(|e| match *e {
        NoteEvent::Off { key, .. } => seen.get_mut(usize::from(key)).is_some_and(|s| !std::mem::replace(s, true)),
        _ => false,
    });
    for e in notes.iter_mut() {
        e.set_time(0);
    }
}

/// Copy `n` frames from `start` of the host buffers into the plugin's input `port` (a mono source
/// fills every port channel; a mono port takes the average of the first two).
fn feed_input(inputs: &mut BusBuffers, port: usize, io: &[Vec<f32>], ch: usize, (start, n): (usize, usize)) {
    if ch >= 2 && inputs.channels(port) == 1 {
        let side = |c: usize| io.get(c).and_then(|s| s.get(start..start + n));
        if let (Some(l), Some(r), Some(dst)) = (side(0), side(1), inputs.channel_mut(port, 0).and_then(|d| d.get_mut(..n))) {
            for ((d, a), b) in dst.iter_mut().zip(l).zip(r) {
                *d = 0.5 * (a + b);
            }
        }
        return;
    }
    for c in 0..inputs.channels(port) {
        let src = io.get(c.min(ch - 1)).and_then(|s| s.get(start..start + n));
        if let (Some(src), Some(dst)) = (src, inputs.channel_mut(port, c).and_then(|d| d.get_mut(..n))) {
            dst.copy_from_slice(src);
        }
    }
}

/// Copy `n` frames of the plugin's output `port` into the host buffers from `start`; a mono host
/// buffer takes the average of a stereo port.
fn read_output(outputs: &BusBuffers, port: usize, io: &mut [Vec<f32>], ch: usize, (start, n): (usize, usize)) {
    let oc = outputs.channels(port);
    for (c, dst) in io.iter_mut().take(ch).enumerate() {
        let Some(dst) = dst.get_mut(start..start + n) else { continue };
        if ch == 1 && oc >= 2 {
            if let (Some(l), Some(r)) = (outputs.channel(port, 0), outputs.channel(port, 1)) {
                for ((d, a), b) in dst.iter_mut().zip(l).zip(r) {
                    *d = 0.5 * (a + b);
                }
            }
        } else if let Some(src) = outputs.channel(port, c.min(oc.saturating_sub(1))).and_then(|s| s.get(..n)) {
            dst.copy_from_slice(src);
        }
    }
}

/// The process callback drains this queue. A bad mapping is not backpressure.
fn queue_param(pending: &mut Vec<(u32, f64, u64)>, id: u32, normalized: Option<f64>, order: u64) -> ParamAdmission {
    let Some(n) = normalized.filter(|v| v.is_finite()) else { return ParamAdmission::Rejected };
    if let Some((_, queued, written)) = pending.iter_mut().find(|(pid, ..)| *pid == id) {
        (*queued, *written) = (n, order);
    } else if pending.len() < pending.capacity() {
        pending.push((id, n, order));
    } else {
        return ParamAdmission::Retry;
    }
    ParamAdmission::Accepted
}

impl Plugin for Vst3Plugin {
    fn info(&self) -> &'static PluginInfo {
        self.info
    }

    fn prepare(&mut self, sample_rate: f32, max_block: usize, channels: usize) {
        let _activity = note(crate::FORMAT, self.info.name, Action::SetUp);
        let sr = if sample_rate.is_finite() && sample_rate > 0.0 { f64::from(sample_rate) } else { 48_000.0 };
        let mb = max_block.clamp(1, MAX_BLOCK);
        self.channels = channels.clamp(1, MAX_CHANNELS);
        self.max_block = 0;
        match self.inst.configure(sr, mb, self.channels == 1) {
            Ok(layout) => {
                self.inputs = BusBuffers::new(&layout.inputs, mb);
                self.outputs = BusBuffers::new(&layout.outputs, mb);
                self.has_input = layout.inputs.first().is_some_and(|&c| c > 0);
                self.has_output = layout.outputs.first().is_some_and(|&c| c > 0);
                self.event_input = layout.event_input;
                self.max_block = mb;
                self.latency = self.inst.latency() as usize;
                self.tail = self.inst.tail() as usize;
                self.midi_map = self.inst.midi_mapping();
            }
            Err(e) => {
                log::warn!("{}: {e}", self.info.id);
                self.latency = 0;
            }
        }
        self.requeue_all_values();
    }

    fn set_offline(&mut self, offline: bool) {
        // `processMode`, set up by the next `prepare`.
        self.inst.set_offline(offline);
    }

    fn reset(&mut self) {
        // Keep pending releases and release whatever is still held, so the processor's voices stop
        // on the next block instead of sounding on while the host forgets them.
        keep_releases(&mut self.notes);
        self.controls.clear();
        self.all_notes_off();
        self.held = [false; 128];
        // What the processor still holds (a reverb's tail) would play when the transport starts
        // again (#2011). The releases above are sent with the next block, which processing
        // again begins.
        self.inst.stop_processing();
    }

    fn set_param(&mut self, id: &str, value: f32) -> bool {
        self.admit_param(id, value) == ParamAdmission::Accepted
    }

    fn admit_param(&mut self, id: &str, value: f32) -> ParamAdmission {
        let Some(i) = self.info.params.iter().position(|p| p.id == id) else { return ParamAdmission::Rejected };
        let admission = self.set_value(i, value);
        if admission == ParamAdmission::Accepted {
            // An edit from the plugin's window that no block took yet is older than this value.
            self.edits.take(i);
        }
        admission
    }

    fn param(&self, id: &str) -> Option<f32> {
        let i = self.info.params.iter().position(|p| p.id == id)?;
        self.known.get(i).copied().unwrap_or(false).then(|| self.values.get(i).copied()).flatten()
    }

    fn value_text(&mut self, id: &str, value: f32) -> Option<String> {
        let i = self.info.params.iter().position(|p| p.id == id)?;
        let pi = self.info.params.get(i)?;
        // Identity-mapped parameters are the ones whose real units exist only in the plugin's
        // text. Other mappings already have accurate SoundCraft ranges and formatting.
        if !matches!(self.maps.get(i)?, Mapping::Plain) || pi.min != 0.0 || pi.max != 1.0 {
            return None;
        }
        let vid = *self.ids.get(i)?;
        let text = self.inst.value_text(vid, self.normalized_from_plain(i, value)?)?;
        let units = self.units.get(i).map_or("", |u| u.trim());
        if units.is_empty() || text.trim_end().to_lowercase().ends_with(&units.to_lowercase()) { Some(text) } else { Some(format!("{text} {units}")) }
    }

    fn value_from_text(&mut self, id: &str, text: &str) -> Option<f32> {
        // Refuse before the id lookup and both parses, so a huge paste never reaches the host or
        // the suffix buffer in `without_appended_unit`.
        if param_text_too_long(text) {
            return None;
        }
        let i = self.info.params.iter().position(|p| p.id == id)?;
        let vid = *self.ids.get(i)?;
        // Owned so the parse closure can borrow `self.inst` while the units stay available.
        let units = self.units.get(i).map_or("", |u| u.trim()).to_string();
        let normalized = normalized_from_param_text(text, &units, |piece| self.inst.value_from_text(vid, piece))?;
        self.plain_from_normalized(i, normalized).map(|value| self.info.params.get(i).map_or(value, |p| p.clamp(value)))
    }

    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        if !self.inst.is_active() || self.max_block == 0 {
            return;
        }
        let ch = self.channels.min(io.len());
        let frames = io.iter().take(ch).map(Vec::len).fold(frames, usize::min);
        if frames == 0 || ch == 0 {
            return;
        }
        self.apply_edits();
        if self.inst.host().latency_changed.swap(false, Ordering::Relaxed) {
            self.latency = self.inst.latency() as usize;
        }
        let last = u32::try_from(frames - 1).unwrap_or(u32::MAX);
        for e in &mut self.notes {
            if e.time() > last {
                e.set_time(last);
            }
        }
        for c in &mut self.controls {
            c.0 = c.0.min(last);
        }
        let mut start = 0usize;
        while start < frames {
            let n = (frames - start).min(self.max_block);
            let end = u32::try_from(start + n).unwrap_or(u32::MAX);
            // Feed the main input bus (mono sources fill every bus channel).
            if self.has_input {
                feed_input(&mut self.inputs, 0, io, ch, (start, n));
            }
            let k = self.notes.iter().position(|e| e.time() >= end).unwrap_or(self.notes.len());
            let offset = u32::try_from(start).unwrap_or(u32::MAX);
            let notes = self.notes.get(..k).unwrap_or(&[]);
            let r = self.inst.process(ProcessInput {
                frames: n,
                inputs: &mut self.inputs,
                outputs: &mut self.outputs,
                params: &self.pending,
                controls: &self.controls,
                notes,
                offset,
                project_time: self.position,
                transport: self.transport.as_ref(),
            });
            self.pending.clear();
            self.notes.drain(..k);
            self.position = self.position.saturating_add(i64::try_from(n).unwrap_or(0));
            match r {
                Ok(()) if self.has_output => {
                    read_output(&self.outputs, 0, io, ch, (start, n));
                }
                Err(e) => log::debug!("{}: {e}", self.info.id),
                _ => {}
            }
            start += n;
        }
        self.controls.clear();
    }

    fn flush_edits(&mut self) {
        if !self.edits.any.load(Ordering::Acquire) || !self.inst.is_active() || self.max_block == 0 {
            return;
        }
        self.apply_edits();
        for c in 0..self.inputs.channels(0) {
            if let Some(x) = self.inputs.channel_mut(0, c).and_then(|d| d.first_mut()) {
                *x = 0.0;
            }
        }
        // One sample nobody hears: parameters reach the processor only with a block.
        let r = self.inst.process(ProcessInput {
            frames: 1,
            inputs: &mut self.inputs,
            outputs: &mut self.outputs,
            params: &self.pending,
            controls: &[],
            notes: &[],
            offset: 0,
            project_time: self.position,
            transport: self.transport.as_ref(),
        });
        self.pending.clear();
        if let Err(e) = r {
            log::debug!("{}: {e}", self.info.id);
        }
    }

    fn latency(&self) -> usize {
        self.latency
    }

    fn idle(&mut self) {
        // Offline render blocks have no UI idle: deliver the conn proxy queues here (#1358).
        // `deliver_conn` runs the delivery on the main thread only — `IConnectionPoint::notify`
        // is a UI-thread call — so an offline render must be driven there.
        if let Some(link) = self.inst.editor() {
            link.deliver_conn();
        }
        // A new latency is announced with `restartComponent(kLatencyChanged)`, which some plugins
        // send from a timer of their own, long after they started using it (LSP): ask instead.
        if self.inst.is_active() {
            self.inst.host().latency_changed.store(false, Ordering::Relaxed);
            self.latency = self.inst.latency() as usize;
        }
    }

    fn set_transport(&mut self, transport: &Transport) {
        self.transport = Some(*transport);
    }

    fn tail_samples(&self) -> usize {
        self.tail
    }

    fn note_on(&mut self, offset: usize, note: u8, velocity: u8) {
        if note > 127 || !self.event_input {
            return;
        }
        let time = u32::try_from(offset).unwrap_or(u32::MAX);
        self.push_note(NoteEvent::On { time, key: note, velocity: f32::from(velocity.min(127)) / 127.0 });
        if let Some(h) = self.held.get_mut(note as usize) {
            *h = true;
        }
    }

    fn note_off(&mut self, offset: usize, note: u8) {
        if note > 127 || !self.event_input {
            return;
        }
        let time = u32::try_from(offset).unwrap_or(u32::MAX);
        self.push_note(NoteEvent::Off { time, key: note });
        if let Some(h) = self.held.get_mut(note as usize) {
            *h = false;
        }
    }

    fn midi(&mut self, offset: usize, msg: [u8; 3]) {
        let time = u32::try_from(offset).unwrap_or(u32::MAX);
        let [_, d1, d2] = msg.map(|b| b & 0x7F);
        let (ctrl, value) = match msg[0] & 0xF0 {
            0xB0 => (usize::from(d1), f64::from(d2) / 127.0),
            0xD0 => (AFTERTOUCH, f64::from(d1) / 127.0),
            0xE0 => (PITCH_BEND, f64::from(u16::from(d2) << 7 | u16::from(d1)) / 16383.0),
            0xA0 if self.event_input => {
                self.push_note(NoteEvent::Pressure { time, key: d1, pressure: f32::from(d2) / 127.0 });
                return;
            }
            _ => return,
        };
        if let Some(&Some(id)) = self.midi_map.get(ctrl)
            && self.controls.len() < self.controls.capacity()
        {
            let order = self.next_call();
            self.controls.push((time, id, value, order));
        }
    }

    fn all_notes_off(&mut self) {
        for k in 0..128u8 {
            if self.held.get(k as usize).copied().unwrap_or(false) {
                self.note_off(0, k);
            }
        }
    }

    fn load_state(&mut self, data: &[u8]) -> bool {
        let _activity = note(crate::FORMAT, self.info.name, Action::RestoreState);
        let ok = self.inst.load_state(data);
        if ok {
            self.refresh_values();
        }
        ok
    }

    fn open_editor(&mut self) -> Result<(), String> {
        let _activity = note(crate::FORMAT, self.info.name, Action::OpenWindow);
        self.inst.editor().ok_or_else(|| "this plugin has no editor".to_string())?.open(self.info.name)
    }

    fn close_editor(&mut self) {
        if let Some(e) = self.inst.editor() {
            e.close();
        }
    }

    fn editor(&mut self) -> Option<Box<dyn PluginEditor>> {
        let link = self.inst.editor()?;
        let mut units: HashMap<u32, String> = self.inst.params().into_iter().map(|p| (p.id, p.units)).collect();
        Some(Box::new(Vst3Editor {
            link,
            host: self.inst.host_ref(),
            info: self.info,
            index: self.info.params.iter().enumerate().map(|(i, p)| (p.id, i)).collect(),
            units: self.ids.iter().map(|id| units.remove(id).unwrap_or_default()).collect(),
            ids: self.ids.clone(),
            maps: self.maps.clone(),
            edits: Arc::clone(&self.edits),
        }))
    }

    fn state_reader(&mut self) -> Option<Box<dyn soundcraft_dsp::PluginStateReader>> {
        let (link, ids, unsynced) = (self.inst.state_link(), self.ids.clone(), Arc::clone(&self.unsynced));
        let name = self.info.name;
        Some(Box::new(move || {
            let _activity = note(crate::FORMAT, name, Action::SaveState);
            // A parameter only the controller stores (no processor state) would otherwise be
            // saved with the controller's stale value.
            for (&id, u) in ids.iter().zip(unsynced.iter()) {
                let bits = u.swap(SYNCED, Ordering::Relaxed);
                if bits != SYNCED {
                    link.sync_param(id, f64::from_bits(bits));
                }
            }
            link.save_state()
        }))
    }
}

/// A VST3 plugin's editor (`IPlugView` in a host window), driven from the main thread.
struct Vst3Editor {
    link: Arc<EditorLink>,
    host: ComWrapper<HostContext>,
    info: &'static PluginInfo,
    /// Position of each SoundCraft param id in `info.params` (looked up once per row and frame).
    index: HashMap<&'static str, usize>,
    /// The plugin's own unit label of each param (same order as `ids`).
    units: Vec<String>,
    ids: Vec<u32>,
    maps: Vec<Mapping>,
    edits: Arc<EditorEdits>,
}

impl Vst3Editor {
    fn plain(&self, i: usize, n: f64) -> Option<f32> {
        let pi = self.info.params.get(i)?;
        let id = *self.ids.get(i)?;
        let v = match self.maps.get(i)? {
            Mapping::Stepped(steps) => (n * steps).round(),
            Mapping::Plain => self.link.to_plain(id, n)?,
            Mapping::Linear => f64::from(pi.min) + n * f64::from(pi.max - pi.min),
        };
        v.is_finite().then(|| pi.clamp(v as f32))
    }

    fn normalized(&self, i: usize, v: f32) -> Option<f64> {
        let pi = self.info.params.get(i)?;
        let id = *self.ids.get(i)?;
        let span = f64::from(pi.max - pi.min);
        let linear = if span > 0.0 { (f64::from(v) - f64::from(pi.min)) / span } else { 0.0 };
        let n = match self.maps.get(i)? {
            Mapping::Stepped(steps) if *steps > 0.0 => f64::from(v) / steps,
            Mapping::Stepped(_) => 0.0,
            Mapping::Plain => self.link.to_normalized(id, f64::from(v)).unwrap_or(linear),
            Mapping::Linear => linear,
        };
        n.is_finite().then(|| n.clamp(0.0, 1.0))
    }
}

impl PluginEditor for Vst3Editor {
    fn open(&mut self) -> Result<(), String> {
        // Edits reported before the editor opened (e.g. during setup) are stale.
        let _ = self.host.take_edits();
        let _activity = note(crate::FORMAT, self.info.name, Action::OpenWindow);
        self.link.open(self.info.name)
    }

    fn close(&mut self) {
        self.link.close();
    }

    fn is_open(&self) -> bool {
        self.link.is_open()
    }

    fn set_aside(&mut self, aside: bool) {
        self.link.set_aside(aside);
    }

    fn service_window(&mut self) {
        self.link.service_window();
    }

    fn idle(&mut self) -> Vec<(String, f32)> {
        self.link.idle();
        let mut out = Vec::new();
        for (vid, n) in self.host.take_edits() {
            let Some(i) = self.ids.iter().position(|&x| x == vid) else { continue };
            if let (Some(p), Some(v)) = (self.info.params.get(i), self.plain(i, n)) {
                out.push((p.id.to_string(), v));
            }
        }
        out
    }

    fn shows_host_values(&self) -> bool {
        true
    }

    fn set_param(&mut self, id: &str, value: f32) {
        let Some(i) = self.info.params.iter().position(|p| p.id == id) else { return };
        if let (Some(&vid), Some(n)) = (self.ids.get(i), self.normalized(i, value)) {
            self.link.set_normalized(vid, n);
        }
    }

    fn pass_on(&mut self, id: &str, value: f32) {
        if let Some(&i) = self.index.get(id) {
            self.edits.put(i, value);
        }
    }

    fn value_text(&mut self, id: &str, value: f32) -> Option<String> {
        let &i = self.index.get(id)?;
        let pi = self.info.params.get(i)?;
        // A plugin whose plain mapping is the identity (JUCE, the SDK's default `Parameter`) leaves
        // a 0..1 range with the units of its real one: only its own text says what the value is.
        if !matches!(self.maps.get(i)?, Mapping::Plain) || pi.min != 0.0 || pi.max != 1.0 {
            return None;
        }
        let text = self.link.value_text(*self.ids.get(i)?, self.normalized(i, value)?)?;
        // VST3 keeps the units apart from the text (JUCE's label, the SDK's `RangeParameter`),
        // but some plugins put them in both.
        let units = self.units.get(i).map_or("", |u| u.trim());
        if units.is_empty() || text.trim_end().to_lowercase().ends_with(&units.to_lowercase()) { Some(text) } else { Some(format!("{text} {units}")) }
    }

    fn value_from_text(&mut self, id: &str, text: &str) -> Option<f32> {
        // Same bound as `Plugin::value_from_text`: refuse before either parse so a huge paste
        // never reaches the controller or the suffix buffer.
        if param_text_too_long(text) {
            return None;
        }
        let &i = self.index.get(id)?;
        let vid = *self.ids.get(i)?;
        // Owned so the parse closure can borrow `self.link` while the units stay available.
        let units = self.units.get(i).map_or("", |u| u.trim()).to_string();
        // The fixture's parser does not strip "dB" itself; the helper removes one appended unit.
        let normalized = normalized_from_param_text(text, &units, |piece| self.link.value_from_text(vid, piece))?;
        self.plain(i, normalized)
    }

    fn param(&self, id: &str) -> Option<f32> {
        let &i = self.index.get(id)?;
        let normalized = self.link.normalized_value(*self.ids.get(i)?)?;
        self.plain(i, normalized)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalized_targets_distinguish_an_invalid_mapping_from_a_full_queue() {
        let mut queue = Vec::with_capacity(PARAM_QUEUE_CAP);
        for id in 0..queue.capacity() as u32 {
            assert_eq!(queue_param(&mut queue, id, Some(0.25), 1), ParamAdmission::Accepted);
        }
        let next = queue.capacity() as u32;
        assert_eq!(queue_param(&mut queue, next, None, 2), ParamAdmission::Rejected);
        assert_eq!(queue_param(&mut queue, 0, Some(f64::NAN), 3), ParamAdmission::Rejected);
        assert!(queue.contains(&(0, 0.25, 1)), "a malformed target must not overwrite valid queued data");
        assert_eq!(queue_param(&mut queue, next, Some(0.5), 4), ParamAdmission::Retry);
        assert_eq!(queue_param(&mut queue, 0, Some(0.75), 5), ParamAdmission::Accepted);
        assert!(queue.contains(&(0, 0.75, 5)), "same-ID targets coalesce at capacity");
        assert_eq!(queue.len(), queue.capacity());

        queue.clear();
        assert_eq!(queue_param(&mut queue, next, Some(0.5), 4), ParamAdmission::Accepted);
        assert_eq!(queue, [(next, 0.5, 4)]);
    }

    /// An edit from the plugin's window stays until a block took it, and a newer one stays after that.
    #[test]
    fn a_window_edit_waits_until_it_is_taken_and_a_newer_one_is_kept() {
        let edits = EditorEdits::new(1);
        edits.put(0, 0.25);
        assert_eq!((edits.get(0), edits.get(0)), (Some(0.25), Some(0.25)), "reading it does not take it");
        edits.put(0, 0.5);
        edits.done(0, 0.25);
        assert_eq!(edits.get(0), Some(0.5), "the newer edit came in while the older was sent");
        edits.done(0, 0.5);
        assert_eq!(edits.get(0), None);
    }

    /// A queue full of releases still has room to release every held key after a reset.
    #[test]
    fn reset_keeps_room_to_release_every_held_key() {
        let mut notes = Vec::with_capacity(EVENT_CAP);
        for i in 0..EVENT_CAP {
            push_sorted(&mut notes, NoteEvent::Off { time: i as u32, key: (i % 4) as u8 });
        }
        keep_releases(&mut notes);
        for key in 0..128u8 {
            push_sorted(&mut notes, NoteEvent::Off { time: 0, key });
        }
        for key in 0..128u8 {
            assert!(notes.iter().any(|e| matches!(*e, NoteEvent::Off { key: k, .. } if k == key)), "key {key} was never released");
        }
    }

    #[test]
    fn appended_unit_suffix_comes_off_once() {
        assert_eq!(without_appended_unit("\u{2212}6.0 dB", "dB"), Some("\u{2212}6.0"));
        assert_eq!(without_appended_unit("-6.0 DB", " dB "), Some("-6.0"));
        assert_eq!(without_appended_unit("\u{2212}6.0 dB  ", "dB"), Some("\u{2212}6.0"));
        assert_eq!(without_appended_unit("1 dB dB", "dB"), Some("1 dB"));
        assert_eq!(without_appended_unit("3.0dB", "dB"), None, "only the spaced suffix value_text appends");
        assert_eq!(without_appended_unit("3.0 Hz", "dB"), None);
        assert_eq!(without_appended_unit("3.0 dB", ""), None);
        assert_eq!(without_appended_unit("3.0 dB", "   "), None);
    }

    /// Both parse attempts (the text as typed, then the text with one unit suffix removed) are
    /// skipped once the string is past 256 scalars. 256 scalars still tries both.
    #[test]
    fn param_text_over_256_scalars_is_refused_before_either_parse() {
        let mut calls = 0u32;
        let over = "1".repeat(257);
        assert_eq!(
            normalized_from_param_text(&over, "dB", |_| {
                calls += 1;
                Some(1.0)
            }),
            None
        );
        assert_eq!(calls, 0, "the raw parse and the suffix fallback both stay uncalled");
        assert_eq!(without_appended_unit(&over, "dB"), None);

        calls = 0;
        let with_suffix = format!("{} dB", "1".repeat(254));
        assert_eq!(with_suffix.chars().count(), 257);
        assert!(param_text_too_long(&with_suffix));
        assert_eq!(
            normalized_from_param_text(&with_suffix, "dB", |_| {
                calls += 1;
                Some(1.0)
            }),
            None
        );
        assert_eq!(calls, 0);
        assert_eq!(without_appended_unit(&with_suffix, "dB"), None);

        calls = 0;
        let body = "1".repeat(253);
        let bounded = format!("{body} dB");
        assert_eq!(bounded.chars().count(), 256);
        let parsed = normalized_from_param_text(&bounded, "dB", |text| {
            calls += 1;
            if calls == 1 {
                assert_eq!(text, bounded);
                None
            } else {
                assert_eq!(text, body);
                Some(0.25)
            }
        });
        assert_eq!(parsed, Some(0.25));
        assert_eq!(calls, 2, "a 256-scalar string still tries the raw text and the stripped suffix");
        assert_eq!(without_appended_unit(&bounded, "dB"), Some(body.as_str()));

        calls = 0;
        let exact = "2".repeat(256);
        assert_eq!(
            normalized_from_param_text(&exact, "dB", |text| {
                calls += 1;
                assert_eq!(text, exact);
                Some(0.5)
            }),
            Some(0.5)
        );
        assert_eq!(calls, 1, "a successful first parse does not try the suffix");
    }
}
