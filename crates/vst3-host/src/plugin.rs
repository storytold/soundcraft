//! `Vst3Plugin`: a loaded VST3 instance behind the safe `soundcraft_dsp::Plugin` trait.

use crate::Vst3Error;
use crate::ffi::{
    AFTERTOUCH, BusBuffers, ControlPoint, EVENT_CAP, EditorLink, HostContext, Hosted, Instance, MIDI_CHANNELS, NoteEvent, PARAM_QUEUE_CAP,
    PITCH_BEND, ProcessInput, ProgramParams,
};
use soundcraft_dsp::plugin_activity::{Action, note};
use soundcraft_dsp::{MidiMoved, OutputBus, ParamAdmission, ParamGesture, Plugin, PluginEditor, PluginInfo, RawGesture, SysExQueue, Transport, Unit};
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
/// One release per MIDI channel/key, even when note-ons fill the remaining queue.
const RELEASE_RESERVE: usize = 16 * 128;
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

/// What Program Change drives on each MIDI channel ([`ProgramParams`]), shared by the processing
/// side, which reads it, and the main thread, which writes it: at `prepare`, after a state load,
/// and when the plugin reports that its program parameter or its step count changed
/// (`restartComponent`, seen by the editor's idle). A bank of another size is then scaled for its
/// own size. One atomic per channel holds the parameter and its step count together.
#[derive(Default)]
struct ProgramSlots([AtomicU64; MIDI_CHANNELS]);

/// A slot's mark that a parameter is assigned.
const ASSIGNED: u64 = 1 << 63;

impl ProgramSlots {
    fn set(&self, params: &ProgramParams) {
        for (slot, p) in self.0.iter().zip(params) {
            let bits = p.map_or(0, |(id, steps)| ASSIGNED | u64::from(steps.clamp(0, i32::MAX).unsigned_abs()) << 32 | u64::from(id));
            slot.store(bits, Ordering::Relaxed);
        }
    }

    /// The parameter Program Change drives on `channel`, and its step count.
    fn get(&self, channel: usize) -> Option<(u32, i32)> {
        let bits = self.0.get(channel)?.load(Ordering::Relaxed);
        let id = u32::try_from(bits & 0xFFFF_FFFF).ok()?;
        let steps = i32::try_from((bits >> 32) & 0x7FFF_FFFF).ok()?;
        (bits & ASSIGNED != 0).then_some((id, steps))
    }
}

/// The normalized value of Program Change `program` for a parameter of `steps` steps:
/// `program / steps`, the 128 programs over the range of a continuous one (step count 0). A
/// program past the last one is `None`: it is ignored and the current program stays, as on an
/// instrument without that patch.
fn program_value(program: u8, steps: i32) -> Option<f64> {
    let steps = if steps > 0 { steps } else { 127 };
    (i32::from(program) <= steps).then(|| f64::from(program) / f64::from(steps))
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

/// Points sampled for a [`Mapping::Plain`] parameter's plain curve. `set_param` runs on the
/// audio thread, which must never call the plugin's edit controller (real controllers are not
/// internally synchronised: a call racing the UI thread's crashes the plugin), so the mapping is
/// a snapshot taken when the instance is created and inverted in `normalized_from_plain`.
const CURVE_SAMPLES: usize = 129;

/// `normalizedParamToPlain` sampled at [`CURVE_SAMPLES`] points over the range `min..=max`,
/// for a parameter with `steps` steps (0 when it is continuous).
fn plain_curve(inst: &Instance, id: u32, min: f64, max: f64, steps: i32) -> Curve {
    let c: Vec<f64> = (0..CURVE_SAMPLES).map(|i| inst.to_plain(id, i as f64 / (CURVE_SAMPLES - 1) as f64).unwrap_or(f64::NAN)).collect();
    curve_from_samples(&c, min, max, steps)
}

/// The curve to store for samples of a parameter whose range is `min..=max`. Empty when the
/// samples are unusable (non-finite or not monotonic) or already lie on the line from `min` to
/// `max`, which is what `normalized_from_plain` falls back to: a linear parameter then costs no
/// memory (most plugins map every parameter linearly). So may the samples of a parameter with
/// `steps` steps, up to one step off: `step / steps` on that line is a value VST3 reads as exactly
/// that step, while a curve through the sampled staircase can land on the one beside it.
fn curve_from_samples(c: &[f64], min: f64, max: f64, steps: i32) -> Curve {
    let monotonic = c.windows(2).all(|w| w[0] <= w[1]) || c.windows(2).all(|w| w[0] >= w[1]);
    if !monotonic || !c.iter().all(|v| v.is_finite()) {
        return Curve::default();
    }
    let span = max - min;
    let last = c.len().saturating_sub(1).max(1) as f64;
    // Within a millionth of the span, so the fallback answers within a millionth of the curve:
    // below what an f32 plain value resolves.
    let step = if steps > 0 { 1.0 / f64::from(steps) } else { 0.0 };
    let linear = span > 0.0 && c.iter().enumerate().all(|(i, &v)| (v - (min + span * i as f64 / last)).abs() <= (step + 1e-6) * span);
    if linear { Curve::default() } else { Curve::new(c) }
}

/// A sampled plain curve, ready to invert. Everything the inverse needs is worked out here, on
/// the creating thread, so [`Curve::normalized`] runs on the audio thread without calling the
/// controller or allocating.
#[derive(Default)]
struct Curve {
    /// The samples, negated when the curve falls, so they grow with the normalized value.
    xs: Vec<f64>,
    /// `1.0`, or `-1.0` when the samples were negated.
    sign: f64,
    /// Fritsch–Carlson slopes at each sample; empty when two samples are equal or a slope is not
    /// finite (such a curve is interpolated linearly).
    slopes: Vec<f64>,
}

impl Curve {
    fn new(samples: &[f64]) -> Curve {
        let Some(last) = samples.len().checked_sub(1).filter(|&l| l > 0) else { return Curve::default() };
        let sign = if samples[last] >= samples[0] { 1.0 } else { -1.0 };
        let xs: Vec<f64> = samples.iter().map(|p| sign * p).collect();
        let slopes = if last >= 2 && xs.windows(2).all(|w| w[1] > w[0]) { Self::slopes(&xs, last as f64) } else { Vec::new() };
        // Extreme but finite samples can still overflow a slope (its denominator underflows), and
        // an infinite slope turns the cubic into NaN at a knot; such a curve is interpolated
        // linearly instead.
        let slopes = if slopes.iter().all(|d| d.is_finite()) { slopes } else { Vec::new() };
        Curve { xs, sign, slopes }
    }

    /// Fritsch–Carlson slopes of the samples `(xs, j/last)` at each node, for the monotone cubic
    /// in [`Curve::normalized`]. `xs` must be strictly increasing and hold at least three samples.
    fn slopes(xs: &[f64], last: f64) -> Vec<f64> {
        let n = xs.len() - 1;
        let h: Vec<f64> = xs.windows(2).map(|w| w[1] - w[0]).collect();
        let del: Vec<f64> = h.iter().map(|&h| 1.0 / (last * h)).collect();
        let mut d = vec![0.0; xs.len()];
        // Interior nodes: the weighted harmonic mean of the neighbouring secant slopes.
        for k in 1..n {
            let (w1, w2) = (2.0 * h[k] + h[k - 1], h[k] + 2.0 * h[k - 1]);
            d[k] = (w1 + w2) / (w1 / del[k - 1] + w2 / del[k]);
        }
        // The ends: a one-sided estimate through the first/last three nodes, limited so the cubic
        // stays monotone (a slope against the secant's direction is zeroed, an oversized one cut).
        let end = |d0: f64, d1: f64, d2: f64| {
            if d0 * d1 <= 0.0 {
                0.0
            } else if d1 * d2 < 0.0 && d0.abs() > 3.0 * d1.abs() {
                3.0 * d1
            } else {
                d0
            }
        };
        d[0] = end(((2.0 * h[0] + h[1]) * del[0] - h[0] * del[1]) / (h[0] + h[1]), del[0], del[1]);
        d[n] = end(((2.0 * h[n - 1] + h[n - 2]) * del[n - 1] - h[n - 1] * del[n - 2]) / (h[n - 1] + h[n - 2]), del[n - 1], del[n - 2]);
        d
    }

    /// The normalized value for plain `v`. Out-of-range values clamp to the ends, as
    /// `plainParamToNormalized`'s result is clamped anyway.
    fn normalized(&self, v: f64) -> Option<f64> {
        let xs = &self.xs;
        let last = xs.len().checked_sub(1)?;
        if last == 0 || !v.is_finite() {
            return None;
        }
        let v = self.sign * v;
        if v <= xs[0] {
            return Some(0.0);
        }
        if v >= xs[last] {
            return Some(1.0);
        }
        // The segment holding `v` (`v` is strictly inside, so `pos` is 1..=last).
        let j = xs.partition_point(|&x| x <= v) - 1;
        let h = xs[j + 1] - xs[j];
        if h <= 0.0 {
            // A flat in the curve has no slope to interpolate along; take its start.
            return Some(j as f64 / last as f64);
        }
        let t = ((v - xs[j]) / h).clamp(0.0, 1.0);
        let (Some(&d0), Some(&d1)) = (self.slopes.get(j), self.slopes.get(j + 1)) else {
            return Some((j as f64 + t) / last as f64);
        };
        // Monotone cubic (Fritsch–Carlson) through the samples, evaluated in the segment; far
        // more accurate than linear on curved mappings (log knobs) for the same sample count.
        let (t2, t3) = (t * t, t * t * t);
        let y = |k: usize| k as f64 / last as f64;
        let n = (2.0 * t3 - 3.0 * t2 + 1.0) * y(j) + (t3 - 2.0 * t2 + t) * h * d0 + (-2.0 * t3 + 3.0 * t2) * y(j + 1) + (t3 - t2) * h * d1;
        Some(n.clamp(0.0, 1.0))
    }
}

/// One bit per parameter in this group of 64. A release survives a failed
/// block until a successful block actually carries that parameter. No queue
/// searches or allocations are needed when many lanes end together.
#[derive(Clone, Copy, Default)]
struct BaseBatch {
    queued: u64,
    releasing: u64,
}

impl BaseBatch {
    fn delivered(&mut self, group: usize, sent: u64, bases: &soundcraft_dsp::AutomationBases) {
        let mut cleared = self.releasing & sent;
        self.releasing &= !cleared;
        while cleared != 0 {
            bases.set(group * 64 + cleared.trailing_zeros() as usize, None);
            cleared &= cleared - 1;
        }
    }
}

/// A hosted VST3 plugin. Parameter ids are VST3 `ParamID`s as decimal strings ("0", "17", …);
/// values are plain (display) values with their names and ranges in `info().params`.
pub struct Vst3Plugin {
    inst: Hosted,
    bases: soundcraft_dsp::AutomationBases,
    base_batches: Vec<BaseBatch>,
    /// The last block carrying host parameters succeeded.
    params_delivered: bool,
    info: &'static PluginInfo,
    /// VST3 id of each `info.params` entry (same order).
    ids: Vec<u32>,
    /// The plugin's own unit label of each param (same order as `ids`), read once.
    units: Vec<String>,
    maps: Vec<Mapping>,
    /// Sampled plain curves of the [`Mapping::Plain`] params (same order as `ids`; empty for the
    /// others), so `normalized_from_plain` never calls the controller off the creating thread.
    curves: Vec<Curve>,
    values: Vec<f32>,
    /// The normalized value behind each of `values` (same order): what the controller said when
    /// the value was read from it, or what `set_value` last sent. Kept because a plain value may
    /// not lead back to it: a stretch where the curve is flat has one plain value for many
    /// settings. `None` for one the plugin could not report: its value is the reported default or
    /// the one from before a state load, for display only, and `param` does not pass it off as the
    /// plugin's own.
    normalized: Vec<Option<f64>>,
    /// Values waiting for the next block: (param id, normalized value, call order). Coalesced per
    /// id; bounded.
    pending: Vec<(u32, f64, u64)>,
    /// A value did not reach the plugin: there was no room for it, or it failed to process.
    param_lost: bool,
    /// Host-set normalized values the controller has not seen yet (same order as `ids`; the bits
    /// of an `f64`, or [`SYNCED`]). `set_param` may run on the audio thread, so it never calls the
    /// controller; the state reader, which already does, hands them over first.
    unsynced: Arc<[AtomicU64]>,
    edits: Arc<EditorEdits>,
    /// Which parameters a MIDI controller drives (see `Instance::midi_mapped_ids`; same order as
    /// `ids`). Filled by `prepare`.
    midi_driven: Vec<bool>,
    /// Parameters `set_param` has written since the last state load (same order as `ids`).
    host_set: Vec<bool>,
    /// The plugin loaded a state, so its processor has the values of its knobs from there.
    state_loaded: bool,
    /// A MIDI controller message has gone to the plugin, so its MIDI-driven parameters may no
    /// longer be at the values we hold.
    controller_played: bool,
    /// `pending` holds a value set for a parameter a controller drives: once a block has taken it,
    /// that counts as a controller message.
    driven_waiting: bool,
    /// The call order of each parameter's last host write (same order as `ids`; 0 before any), so
    /// a resend of the values keeps its place among the controller points queued meanwhile.
    written: Vec<u64>,
    /// Pending notes, sorted once before processing. Never grows past `EVENT_CAP`.
    notes: Vec<NoteEvent>,
    /// The bytes of the SysEx messages in `notes`.
    sysex: SysExQueue,
    note_order: Vec<(u32, usize)>,
    /// The parameter each MIDI controller drives (see `Instance::midi_mapping`).
    midi_map: Vec<Option<u32>>,
    /// Whether MIDI can have moved each param (same order as `ids`) since the host last set it.
    midi_moved: MidiMoved,
    /// What Program Change drives on each channel; shared with the editor, which reads it again
    /// when the plugin reports a change.
    programs: Arc<ProgramSlots>,
    program_times: Vec<u32>,
    /// Controller points for the next block, sorted by time and then call order before they are
    /// processed. Bounded.
    controls: Vec<ControlPoint>,
    /// How many host values and controller messages came in: their call order, so the later of the
    /// two wins at one sample.
    calls: u64,
    inputs: BusBuffers,
    outputs: BusBuffers,
    /// `outputs` holds what the last `process` played. Not after a block the plugin missed.
    played: bool,
    /// Every output bus the plugin reports, for multi-out routing (`[0]` is the main out).
    out_buses: Vec<OutputBus>,
    has_input: bool,
    has_output: bool,
    event_input: bool,
    held: [[bool; 128]; 16],
    channels: usize,
    max_block: usize,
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
        // Sampled on the creating thread: `set_param`/`prepare` may run on the audio thread,
        // which must not call the edit controller (see `plain_curve`).
        let reported = inst.params();
        let steps = |id: u32| reported.iter().find(|p| p.id == id).map_or(0, |p| p.step_count);
        let curves: Vec<Curve> = ids
            .iter()
            .zip(&maps)
            .zip(info.params.iter())
            .map(|((&id, m), p)| match m {
                Mapping::Plain => plain_curve(&inst, id, f64::from(p.min), f64::from(p.max), steps(id)),
                _ => Curve::default(),
            })
            .collect();
        let units: Vec<String> = ids.iter().map(|id| reported.iter().find(|p| p.id == *id).map(|p| p.units.clone()).unwrap_or_default()).collect();
        let mut p = Vst3Plugin {
            bases: Default::default(),
            base_batches: vec![BaseBatch::default(); ids.len().div_ceil(64)],
            params_delivered: false,
            info,
            values: info.params.iter().map(|p| p.default).collect(),
            normalized: vec![None; ids.len()],
            pending: Vec::with_capacity(ids.len().min(PARAM_QUEUE_CAP)),
            param_lost: false,
            unsynced: ids.iter().map(|_| AtomicU64::new(SYNCED)).collect(),
            edits: Arc::new(EditorEdits::new(ids.len())),
            midi_driven: vec![false; ids.len()],
            host_set: vec![false; ids.len()],
            state_loaded: false,
            controller_played: false,
            driven_waiting: false,
            written: vec![0; ids.len()],
            notes: Vec::with_capacity(EVENT_CAP),
            sysex: SysExQueue::default(),
            note_order: vec![(0, 0); EVENT_CAP],
            midi_map: Vec::new(),
            midi_moved: MidiMoved::new(ids.len()),
            programs: Arc::default(),
            program_times: Vec::with_capacity(EVENT_CAP),
            controls: Vec::with_capacity(EVENT_CAP),
            calls: 0,
            inputs: BusBuffers::new(&[], 0),
            outputs: BusBuffers::new(&[], 0),
            played: false,
            out_buses: Vec::new(),
            has_input: false,
            has_output: false,
            event_input: false,
            held: [[false; 128]; 16],
            channels: 2,
            max_block: 0,
            tail: 0,
            position: 0,
            transport: None,
            ids,
            units,
            maps,
            curves,
            inst: Hosted::new(inst),
        };
        for i in 0..p.ids.len() {
            p.read_value(i);
        }
        p.inst.size_param_queues(p.ids.len());
        p
    }

    /// Flushes the plugin's internal state (delay lines, filter memory, reverb tails) so the next
    /// block starts as if no audio had passed through it. Stops processing (only if it had
    /// started), runs `setActive(false)` then `setActive(true)`, and resumes processing if it was
    /// on; otherwise the next block starts it. The bus layout and the setup from `prepare` are
    /// kept, and every value the host set is sent again with the next block, because a plugin may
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
        self.requeue_host_values();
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
        let span = f64::from(pi.max) - f64::from(pi.min);
        let linear = if span > 0.0 { (f64::from(v) - f64::from(pi.min)) / span } else { 0.0 };
        let n = match self.maps.get(i)? {
            Mapping::Stepped(steps) if *steps > 0.0 => f64::from(v) / steps,
            Mapping::Stepped(_) => 0.0,
            // The sampled curve, never the controller: this runs on the audio thread.
            Mapping::Plain => self.curves.get(i).and_then(|c| c.normalized(f64::from(v))).unwrap_or(linear),
            Mapping::Linear => linear,
        };
        n.is_finite().then(|| n.clamp(0.0, 1.0))
    }

    /// The normalized value to send for plain `v`: the one `v` was read from while the parameter
    /// still has that value, else the curve's inverse. Never calls the controller.
    fn normalized_for(&self, i: usize, v: f32) -> Option<f64> {
        let kept = if self.values.get(i) == Some(&v) { self.normalized.get(i).copied().flatten() } else { None };
        kept.or_else(|| self.normalized_from_plain(i, v))
    }

    /// Whether the plugin has this value: read from it, or set by us.
    fn is_known(&self, i: usize) -> bool {
        self.normalized.get(i).is_some_and(Option::is_some)
    }

    /// Reads one parameter's value from the controller. When the controller has no usable one, the
    /// value stays as it is and is no longer known to be the plugin's (see `normalized`).
    fn read_value(&mut self, i: usize) {
        let (Some(pi), Some(&id)) = (self.info.params.get(i), self.ids.get(i)) else { return };
        let read = self.inst.normalized_value(id).and_then(|n| Some((n, self.plain_from_normalized(i, n)?)));
        if let (Some((_, v)), Some(value)) = (read, self.values.get_mut(i)) {
            *value = pi.clamp(v);
        }
        if let Some(normalized) = self.normalized.get_mut(i) {
            *normalized = read.map(|(n, _)| n);
        }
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
            self.read_value(i);
        }
        // From here on the values are the plugin's own again.
        self.host_set.fill(false);
        self.state_loaded = true;
        self.midi_moved.state_loaded();
        self.pending.clear();
        // The loaded state supersedes even a release the processor refused.
        for (group, batch) in self.base_batches.iter_mut().enumerate() {
            batch.queued = 0;
            batch.delivered(group, u64::MAX, &self.bases);
        }
        self.params_delivered = false;
        self.param_lost = false;
        self.driven_waiting = false;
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

    fn mark_queued(&mut self, index: usize) {
        if let Some(batch) = self.base_batches.get_mut(index / 64) {
            batch.queued |= 1 << (index % 64);
        }
    }

    /// A processing error can follow a partial read. Keep the existing queue
    /// policy, but never report the discarded batch as applied to the component.
    fn finish_params(&mut self, delivered: bool) {
        if self.pending.is_empty() {
            return;
        }
        self.params_delivered = delivered;
        self.pending.clear();
        for (group, batch) in self.base_batches.iter_mut().enumerate() {
            let sent = std::mem::take(&mut batch.queued);
            if delivered {
                batch.delivered(group, sent, &self.bases);
            }
        }
    }

    /// Reads again what Program Change drives on each channel (main thread).
    fn read_programs(&mut self) {
        self.inst.host().program_params_changed.store(false, Ordering::Relaxed);
        self.programs.set(&self.inst.program_params());
    }

    /// Queues every value the host set for the next block, so a re-activated plugin matches the
    /// session even when it reset its parameters while activating. Each keeps the call order of
    /// its last write, so a controller point that came in after that write still wins at a shared
    /// sample. The plugin's own values are left out (see `host_set`), so a plugin that forgets a
    /// loaded state while activating is not helped.
    ///
    /// A parameter a MIDI controller drives is sent as well while it is away from its default: its
    /// processor may not have the value. At its default it is left out: JUCE has a parameter for every
    /// controller of every channel and plays each change to one as that message, so re-sending them would
    /// play CC 121 "reset all controllers" and CC 123 "all notes off" at the start of the block. One that can be
    /// automated is a knob, no stand-in: after a state load it is left out as well, like the other knobs.
    fn requeue_host_values(&mut self) {
        self.finish_params(false);
        self.param_lost = false;
        // Every one of them, stopping only when the queue is full: the ones left out do not use up room.
        for i in 0..self.ids.len() {
            if self.pending.len() >= PARAM_QUEUE_CAP {
                break;
            }
            let from_state = self.state_loaded && self.info.params.get(i).is_some_and(|p| p.automatable);
            let away = !from_state && self.is_known(i) && self.is_stand_in(i) && !self.untouched_stand_in(i);
            if !flag(&self.host_set, i) && !away {
                continue;
            }
            if let (Some(&id), Some(n)) = (self.ids.get(i), self.values.get(i).and_then(|&v| self.normalized_for(i, v))) {
                let order = self.written.get(i).copied().unwrap_or(0);
                self.pending.push((id, n, order));
                self.mark_queued(i);
                self.driven_waiting |= flag(&self.midi_driven, i);
            }
        }
    }

    /// Whether a MIDI controller drives parameter `i` (on any channel). Plugins list those as
    /// ordinary parameters, and sending one its untouched default plays the controller: a CC volume
    /// at 0 mutes the instrument (#1445). They stay in the parameter list, automatable or not.
    fn is_stand_in(&self, i: usize) -> bool {
        flag(&self.midi_driven, i)
    }

    /// Whether parameter `i` is a stand-in at its default that the host never set. One the plugin
    /// reports at another value (from a loaded state) is not: its processor may still need it.
    fn untouched_stand_in(&self, i: usize) -> bool {
        self.is_stand_in(i)
            && !flag(&self.host_set, i)
            && self.info.params.get(i).zip(self.values.get(i)).is_some_and(|(p, now)| now.to_bits() == p.default.to_bits())
    }

    /// Whether restoring the stored value `v` of parameter `i` would only play a MIDI controller
    /// message for a default the plugin already has. Sessions saved while choosing a plugin stored
    /// every reported default (#2681) and set every untouched stand-in to its default this way, CC
    /// 121 and CC 123 included. Only for a stand-in, and only until a controller message has
    /// played, or a value set for a parameter a controller drives: after that a default is a
    /// change, such as a "reset all controllers". A value that is chosen now (an edit, a reset or
    /// automation) is never held back.
    fn repeats_a_stored_default(&self, i: usize, v: f32) -> bool {
        self.untouched_stand_in(i) && !self.controller_played && self.values.get(i).is_some_and(|&now| now.to_bits() == v.to_bits())
    }

    /// Sets a parameter. `restore`: the value comes from the session's stored parameters rather
    /// than from a choice made now, so the untouched default of a stand-in stays back.
    fn admit(&mut self, id: &str, value: f32, restore: bool) -> ParamAdmission {
        let Some(i) = self.info.params.iter().position(|p| p.id == id) else { return ParamAdmission::Rejected };
        let Some(pi) = self.info.params.get(i) else { return ParamAdmission::Rejected };
        if restore && self.repeats_a_stored_default(i, pi.clamp(value)) {
            return ParamAdmission::Accepted;
        }
        let admission = self.set_value(i, value);
        if admission == ParamAdmission::Accepted {
            // An edit from the plugin's window that no block took yet is older than this value.
            self.edits.take(i);
        }
        admission
    }

    /// Sets the `i`th parameter from the next block on, when the queue has room for it.
    fn set_value(&mut self, i: usize, value: f32) -> ParamAdmission {
        let (Some(pi), Some(&vid)) = (self.info.params.get(i), self.ids.get(i)) else { return ParamAdmission::Rejected };
        let v = pi.clamp(value);
        // The mixer sends every stored value again after a state load. One that changes nothing
        // keeps the exact setting the state restored.
        let normalized = self.normalized_for(i, v);
        let order = self.calls.wrapping_add(1);
        let admission = queue_param(&mut self.pending, vid, normalized, order);
        if admission == ParamAdmission::Accepted {
            self.mark_queued(i);
            self.calls = order;
            if let Some(w) = self.written.get_mut(i) {
                *w = order;
            }
            if let Some(slot) = self.values.get_mut(i) {
                *slot = v;
            }
            if let Some(set) = self.host_set.get_mut(i) {
                *set = true;
            }
            self.midi_moved.host_set(i);
            self.driven_waiting |= flag(&self.midi_driven, i);
            if let Some(slot) = self.normalized.get_mut(i) {
                *slot = normalized;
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

    /// Queues an event if space is available. Processing sorts the queue by sample offset.
    fn push_note(&mut self, e: NoteEvent) {
        queue_note(&mut self.notes, e);
    }

    /// Makes room for new SysEx messages once none waits.
    fn clear_sysex(&mut self) {
        if !self.notes.iter().any(|e| matches!(e, NoteEvent::SysEx { .. })) {
            self.sysex.clear();
        }
    }
}

fn flag(flags: &[bool], i: usize) -> bool {
    flags.get(i).copied().unwrap_or(false)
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

/// Queues `e` if space is available, keeping `RELEASE_RESERVE` free for releases.
fn queue_note(notes: &mut Vec<NoteEvent>, e: NoteEvent) {
    let room = if matches!(e, NoteEvent::Off { .. }) { notes.capacity() } else { notes.capacity().saturating_sub(RELEASE_RESERVE) };
    if notes.len() < room {
        notes.push(e);
    }
}

/// Keeps the pending releases (`keep_releases`) and adds one for every `held` key without one,
/// at the start of the next block. At most 16 * 128 remain, so the queue never grows.
fn release_held(notes: &mut Vec<NoteEvent>, held: &[[bool; 128]; 16]) {
    let pending = keep_releases(notes);
    for (channel, (held, pending)) in held.iter().zip(pending).enumerate() {
        for (key, (&held, pending)) in held.iter().zip(pending).enumerate() {
            if held && !pending {
                notes.push(NoteEvent::Off { time: 0, channel: channel as u8, key: key as u8 });
            }
        }
    }
}

/// Keeps only the pending releases, one per key and moved to the start of the next block, so at
/// most 16 * 128 remain and `all_notes_off` always has room in the queue.
fn keep_releases(notes: &mut Vec<NoteEvent>) -> [[bool; 128]; 16] {
    let mut seen = [[false; 128]; 16];
    notes.retain(|e| match *e {
        NoteEvent::Off { channel, key, .. } => {
            seen.get_mut(usize::from(channel)).and_then(|keys| keys.get_mut(usize::from(key))).is_some_and(|s| !std::mem::replace(s, true))
        }
        _ => false,
    });
    for e in notes.iter_mut() {
        e.set_time(0);
    }
    seen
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
    fn automation_bases(&mut self) -> Option<&mut soundcraft_dsp::AutomationBases> {
        Some(&mut self.bases)
    }

    fn publish_automation_base(&mut self, index: usize, value: Option<f32>) {
        if let Some(batch) = self.base_batches.get_mut(index / 64) {
            let bit = 1 << (index % 64);
            if value.is_none() && batch.queued & bit != 0 {
                batch.releasing |= bit;
                return;
            }
            // A new hold can start before the previous release is consumed.
            batch.releasing &= !bit;
        }
        self.bases.set(index, value);
    }

    fn restored_params_applied(&self) -> bool {
        self.is_ready() && self.pending.is_empty() && self.params_delivered
    }

    fn info(&self) -> &'static PluginInfo {
        self.info
    }

    fn prepare(&mut self, sample_rate: f32, max_block: usize, channels: usize) {
        let _activity = note(crate::FORMAT, self.info.name, Action::SetUp);
        let sr = if sample_rate.is_finite() && sample_rate > 0.0 { f64::from(sample_rate) } else { 48_000.0 };
        let mb = max_block.clamp(1, MAX_BLOCK);
        self.channels = channels.clamp(1, MAX_CHANNELS);
        self.max_block = 0;
        self.played = false;
        match self.inst.configure(sr, mb, self.channels == 1) {
            Ok(layout) => {
                self.inputs = BusBuffers::new(&layout.inputs, mb);
                self.outputs = BusBuffers::new(&layout.outputs, mb);
                let dout = vst3::Steinberg::Vst::BusDirections_::kOutput;
                self.out_buses = layout
                    .outputs
                    .iter()
                    .enumerate()
                    .map(|(i, &c)| OutputBus {
                        name: self.inst.audio_bus_name(dout, i as i32).unwrap_or_else(|| format!("Out {}", i + 1)),
                        channels: c as usize,
                    })
                    .collect();
                self.has_input = layout.inputs.first().is_some_and(|&c| c > 0);
                self.has_output = layout.outputs.first().is_some_and(|&c| c > 0);
                self.event_input = layout.event_input;
                self.max_block = mb;
                self.tail = self.inst.tail() as usize;
                self.midi_map = self.inst.midi_mapping();
                self.read_programs();
                let driven = self.inst.midi_mapped_ids();
                for (d, id) in self.midi_driven.iter_mut().zip(&self.ids) {
                    *d = driven.binary_search(id).is_ok();
                }
            }
            Err(e) => {
                log::warn!("{}: {e}", self.info.id);
                self.inst.host().latency.store(0, Ordering::Relaxed);
            }
        }
        self.requeue_host_values();
    }

    fn is_ready(&self) -> bool {
        self.inst.is_active() && self.max_block > 0
    }

    fn set_offline(&mut self, offline: bool) {
        // `processMode`, set up by the next `prepare`.
        self.inst.set_offline(offline);
    }

    fn output_buses(&self) -> &[OutputBus] {
        &self.out_buses
    }

    fn tap_output(&self, bus: usize, dst: &mut [Vec<f32>], frames: usize) {
        let oc = self.outputs.channels(bus);
        for (c, d) in dst.iter_mut().enumerate() {
            let Some(d) = d.get_mut(..frames) else { continue };
            match self.outputs.channel(bus, c.min(oc.saturating_sub(1))).and_then(|s| s.get(..frames)).filter(|_| self.played) {
                Some(src) => d.copy_from_slice(src),
                None => d.fill(0.0),
            }
        }
    }

    fn reset(&mut self) {
        // Keep pending releases and release whatever is still held, so the processor's voices stop
        // on the next block instead of sounding on while the host forgets them.
        self.controls.clear();
        self.all_notes_off();
        // What the processor still holds (a reverb's tail) would play when the transport starts
        // again (#2011). The releases above are sent with the next block, whether that block or
        // `start_ahead` begins processing again.
        self.inst.stop_processing();
    }

    fn start_ahead(&mut self) -> bool {
        self.inst.start_processing()
    }

    fn set_param(&mut self, id: &str, value: f32) -> bool {
        self.admit_param(id, value) == ParamAdmission::Accepted
    }

    fn admit_param(&mut self, id: &str, value: f32) -> ParamAdmission {
        self.admit(id, value, false)
    }

    fn admit_restored_param(&mut self, id: &str, value: f32) -> ParamAdmission {
        self.admit(id, value, true)
    }

    fn has_params_set(&self) -> bool {
        !self.param_lost && self.pending.is_empty()
    }

    fn moved_by_midi(&self, index: usize) -> bool {
        self.midi_moved.get(index)
    }

    fn param(&self, id: &str) -> Option<f32> {
        let i = self.info.params.iter().position(|p| p.id == id)?;
        self.is_known(i).then(|| self.values.get(i).copied()).flatten()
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
        let text = self.inst.value_text(vid, self.normalized_for(i, value)?)?;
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
        self.played = false;
        if !self.is_ready() {
            return;
        }
        let ch = self.channels.min(io.len());
        let frames = io.iter().take(ch).map(Vec::len).fold(frames, usize::min);
        if frames == 0 || ch == 0 {
            return;
        }
        self.apply_edits();
        soundcraft_dsp::sort_timed_events(&mut self.notes, &mut self.note_order, NoteEvent::time);
        let last = u32::try_from(frames - 1).unwrap_or(u32::MAX);
        for e in &mut self.notes {
            if e.time() > last {
                e.set_time(last);
            }
        }
        for c in &mut self.controls {
            c.time = c.time.min(last);
        }
        // Retain arrival order at equal offsets (including bank messages before Program).
        self.controls.sort_unstable_by_key(|c| (c.time, c.order));
        self.program_times.clear();
        // As marked when queued: the plugin may have reassigned Program Change since.
        self.program_times.extend(self.controls.iter().filter(|c| c.program).map(|c| c.time));
        self.program_times.dedup();
        // Keep an index across calls to finish_params, which mutates the plugin after each split.
        let mut next_program = 0;
        let mut note_start = 0;
        let mut control_start = 0;
        let mut start = 0usize;
        while start < frames {
            // A parameter queue holds only a few points per id. Program Changes only add splits to
            // the `max_block` ones, so no piece holds more controller points than without them.
            let mut n = (frames - start).min(self.max_block - start % self.max_block);
            // Preserve distinct program offsets.
            while let Some(&time) = self.program_times.get(next_program) {
                if time as usize > start {
                    n = n.min(time as usize - start);
                    break;
                }
                next_program += 1;
            }
            let end = u32::try_from(start + n).unwrap_or(u32::MAX);
            // Feed the main input bus (mono sources fill every bus channel).
            if self.has_input {
                feed_input(&mut self.inputs, 0, io, ch, (start, n));
            }
            let note_end = note_start + self.notes.get(note_start..).unwrap_or(&[]).partition_point(|event| event.time() < end);
            let control_end = control_start + self.controls.get(control_start..).unwrap_or(&[]).partition_point(|event| event.time < end);
            let offset = u32::try_from(start).unwrap_or(u32::MAX);
            let notes = self.notes.get(note_start..note_end).unwrap_or(&[]);
            let r = self.inst.process(ProcessInput {
                frames: n,
                inputs: &mut self.inputs,
                outputs: &mut self.outputs,
                params: &self.pending,
                controls: self.controls.get(control_start..control_end).unwrap_or(&[]),
                notes,
                sysex: &self.sysex,
                offset,
                project_time: self.position,
                transport: self.transport.as_ref(),
            });
            self.param_lost |= r.is_err() && !self.pending.is_empty();
            // The processor can return an error after consuming a prefix of the block.
            // Remember possible attacks and leave unconfirmed releases available for reset.
            let complete = r.is_ok();
            for event in notes {
                let (channel, key, sounding) = match *event {
                    NoteEvent::On { channel, key, .. } => (channel, key, true),
                    NoteEvent::Off { channel, key, .. } if complete => (channel, key, false),
                    _ => continue,
                };
                if let Some(held) = self.held.get_mut(usize::from(channel)).and_then(|keys| keys.get_mut(usize::from(key))) {
                    *held = sounding;
                }
            }
            self.finish_params(complete);
            // Not before the block: a session's stored values are set in one go, and the untouched
            // defaults among them stay unsent also when a stand-in before them did change.
            self.controller_played |= std::mem::take(&mut self.driven_waiting) || !self.controls.is_empty();
            note_start = note_end;
            control_start = control_end;
            self.position = self.position.saturating_add(i64::try_from(n).unwrap_or(0));
            self.played = r.is_ok();
            match r {
                Ok(()) if self.has_output => {
                    read_output(&self.outputs, 0, io, ch, (start, n));
                }
                Err(e) => log::debug!("{}: {e}", self.info.id),
                _ => {}
            }
            start += n;
        }
        self.notes.clear();
        self.controls.clear();
        self.clear_sysex();
    }

    fn flush_edits(&mut self) -> bool {
        if !self.edits.any.load(Ordering::Acquire) || !self.inst.is_active() || self.max_block == 0 {
            return false;
        }
        let was_processing = self.inst.is_processing();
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
            sysex: &self.sysex,
            offset: 0,
            project_time: self.position,
            transport: self.transport.as_ref(),
        });
        self.finish_params(r.is_ok());
        if let Err(e) = r {
            log::debug!("{}: {e}", self.info.id);
        }
        // `process` enters the processing state when it was not in it.
        !was_processing && self.inst.is_processing()
    }

    fn latency(&self) -> usize {
        self.inst.latency() as usize
    }

    fn idle(&mut self) {
        // No message loop runs between offline blocks either. What the plugin posted to itself comes
        // first: it may send its other half something from there.
        self.inst.deliver_own_messages();
        // Offline render blocks have no UI idle: deliver the conn proxy queues here (#1358).
        // `deliver_conn` runs the delivery on the main thread only — `IConnectionPoint::notify`
        // is a UI-thread call — so an offline render must be driven there.
        if let Some(link) = self.inst.editor() {
            link.deliver_conn();
        }
        // A new latency is announced with `restartComponent(kLatencyChanged)`, which some plugins
        // send from a timer of their own, long after they started using it (LSP): ask instead.
        if self.inst.is_active() {
            self.inst.refresh_latency();
        }
    }

    fn set_transport(&mut self, transport: &Transport) {
        self.transport = Some(*transport);
    }

    fn tail_samples(&self) -> usize {
        self.tail
    }

    fn note_on(&mut self, offset: usize, note: u8, velocity: u8) {
        self.note_on_channel(offset, 0, note, velocity);
    }

    fn note_on_channel(&mut self, offset: usize, channel: u8, note: u8, velocity: u8) {
        if channel >= 16 || note > 127 || !self.event_input {
            return;
        }
        let time = u32::try_from(offset).unwrap_or(u32::MAX);
        self.push_note(NoteEvent::On { time, channel, key: note, velocity: f32::from(velocity.min(127)) / 127.0 });
    }

    fn note_off(&mut self, offset: usize, note: u8) {
        self.note_off_channel(offset, 0, note);
    }

    fn note_off_channel(&mut self, offset: usize, channel: u8, note: u8) {
        if channel >= 16 || note > 127 || !self.event_input {
            return;
        }
        let time = u32::try_from(offset).unwrap_or(u32::MAX);
        self.push_note(NoteEvent::Off { time, channel, key: note });
    }

    fn midi(&mut self, offset: usize, msg: [u8; 3]) {
        let channel = msg[0] & 0x0F;
        let time = u32::try_from(offset).unwrap_or(u32::MAX);
        let [_, d1, d2] = msg.map(|b| b & 0x7F);
        let (ctrl, value) = match msg[0] & 0xF0 {
            0xB0 => (usize::from(d1), f64::from(d2) / 127.0),
            0xD0 => (AFTERTOUCH, f64::from(d1) / 127.0),
            0xE0 => (PITCH_BEND, f64::from(u16::from(d2) << 7 | u16::from(d1)) / 16383.0),
            0xC0 => {
                if let Some((id, steps)) = self.programs.get(usize::from(channel))
                    && let Some(value) = program_value(d1, steps)
                    && self.controls.len() < self.controls.capacity()
                {
                    let order = self.next_call();
                    self.controls.push(ControlPoint { time, id, value, order, program: true });
                    self.midi_moved.message(msg);
                }
                return;
            }
            0xA0 if self.event_input => {
                self.push_note(NoteEvent::Pressure { time, channel, key: d1, pressure: f32::from(d2) / 127.0 });
                return;
            }
            _ => return,
        };
        if let Some(&Some(id)) = self.midi_map.get(usize::from(channel) * (PITCH_BEND + 1) + ctrl)
            && self.controls.len() < self.controls.capacity()
        {
            let order = self.next_call();
            self.controls.push(ControlPoint { time, id, value, order, program: false });
            match self.ids.iter().position(|i| *i == id) {
                Some(i) if self.info.params.get(i).is_some_and(|p| p.automatable) => self.midi_moved.drive(i),
                // A stand-in for the controller, not a knob: the plugin gets the message.
                _ => self.midi_moved.message(msg),
            }
        }
    }

    fn sysex(&mut self, offset: usize, message: &mut dyn Iterator<Item = &[u8]>) {
        if self.event_input
            && let Some(message) = self.sysex.push(message)
        {
            self.push_note(NoteEvent::SysEx { time: u32::try_from(offset).unwrap_or(u32::MAX), message });
            self.midi_moved.sysex();
        }
    }

    fn all_notes_off(&mut self) {
        release_held(&mut self.notes, &self.held);
        self.clear_sysex();
    }

    fn load_state(&mut self, data: &[u8]) -> bool {
        let _activity = note(crate::FORMAT, self.info.name, Action::RestoreState);
        let ok = self.inst.load_state(data);
        if ok {
            self.refresh_values();
            // A state may bring a bank of another size.
            self.read_programs();
        }
        ok
    }

    fn open_editor(&mut self) -> Result<(), String> {
        let _activity = note(crate::FORMAT, self.info.name, Action::OpenWindow);
        self.inst.editor().ok_or_else(|| "this plugin has no editor".to_string())?.open(self.info.name, self.info.name)
    }

    fn close_editor(&mut self) {
        if let Some(e) = self.inst.editor() {
            e.close();
        }
    }

    fn editor(&mut self) -> Option<Box<dyn PluginEditor>> {
        let window = self.inst.editor().is_some();
        let mut units: HashMap<u32, String> = self.inst.params().into_iter().map(|p| (p.id, p.units)).collect();
        Some(Box::new(Vst3Editor {
            link: self.inst.state_link(),
            window,
            host: self.inst.host_ref(),
            info: self.info,
            index: self.info.params.iter().enumerate().map(|(i, p)| (p.id, i)).collect(),
            units: self.ids.iter().map(|id| units.remove(id).unwrap_or_default()).collect(),
            ids: self.ids.clone(),
            maps: self.maps.clone(),
            programs: Arc::clone(&self.programs),
            edits: Arc::clone(&self.edits),
            track: None,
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

/// A VST3 plugin's editor (`IPlugView` in a host window) and its latency while it plays, both
/// driven from the main thread.
struct Vst3Editor {
    link: Arc<EditorLink>,
    /// Whether there is an edit controller to open an editor with.
    window: bool,
    host: ComWrapper<HostContext>,
    info: &'static PluginInfo,
    /// Position of each SoundCraft param id in `info.params` (looked up once per row and frame).
    index: HashMap<&'static str, usize>,
    /// The plugin's own unit label of each param (same order as `ids`).
    units: Vec<String>,
    ids: Vec<u32>,
    maps: Vec<Mapping>,
    /// The instance's program parameters, read again here when the plugin reports a change.
    programs: Arc<ProgramSlots>,
    edits: Arc<EditorEdits>,
    /// The name of the track the plugin sits on, for the window title.
    track: Option<String>,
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

    /// Notes the controller's values, so a gesture can tell what a parameter was before it.
    fn know_values(&self) {
        for &id in &self.ids {
            if let Some(n) = self.link.normalized_value(id) {
                self.host.gestures().know(id, n);
            }
        }
    }

    fn normalized(&self, i: usize, v: f32) -> Option<f64> {
        let pi = self.info.params.get(i)?;
        let id = *self.ids.get(i)?;
        let span = f64::from(pi.max) - f64::from(pi.min);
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
        if !self.window {
            return Err("this plugin has no editor".into());
        }
        let _activity = note(crate::FORMAT, self.info.name, Action::OpenWindow);
        let title = soundcraft_dsp::editor_title(self.info.name, self.track.as_deref());
        // Just brought to the front: a control in it may be grabbed at once.
        if self.is_open() {
            return self.link.open(self.info.name, &title);
        }
        // Edits reported before the editor opened (e.g. during setup) are stale.
        let _ = self.host.take_edits();
        self.host.gestures().clear();
        let opened = self.link.open(self.info.name, &title);
        self.host.gestures().opened();
        self.know_values();
        opened
    }

    fn set_track_name(&mut self, name: &str) {
        self.link.set_channel_name(name);
        self.track = Some(name.to_string());
        self.link.set_title(&soundcraft_dsp::editor_title(self.info.name, Some(name)));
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

    /// False without an edit controller, or once the controller gave no view when asked to open.
    fn has_window(&self) -> bool {
        self.window && !self.link.viewless()
    }

    fn dock(&mut self, dock: Option<&soundcraft_dsp::Dock>) {
        self.link.dock(dock);
    }

    fn docked(&self) -> Option<soundcraft_dsp::Docked> {
        self.link.docked()
    }

    fn resize_docked(&mut self, width: u32, height: u32) {
        self.link.resize_docked(width, height);
    }

    fn service_window(&mut self) {
        self.link.service_window();
    }

    fn idle(&mut self) -> Vec<(String, f32)> {
        self.link.idle();
        // The plugin changed its program parameter or bank size (`restartComponent`): Program
        // Change is scaled for the new one from the next message on.
        if self.host.program_params_changed.swap(false, Ordering::Relaxed) {
            match self.link.program_params() {
                Some(params) => self.programs.set(&params),
                None => self.host.program_params_changed.store(true, Ordering::Relaxed),
            }
        }
        // As in `Vst3Plugin::idle`: a new latency may be announced late, or never.
        self.link.refresh_latency(&self.host.latency);
        let mut out = Vec::new();
        for (vid, n) in self.host.take_edits() {
            let Some(i) = self.ids.iter().position(|&x| x == vid) else { continue };
            if let (Some(p), Some(v)) = (self.info.params.get(i), self.plain(i, n)) {
                out.push((p.id.to_string(), v));
            }
        }
        out
    }

    fn gestures(&mut self) -> Vec<ParamGesture> {
        // Taken first: the plugin, called below, may report an edit, which takes the same lock.
        let (stale, taken) = {
            let mut g = self.host.gestures();
            (g.is_stale(), g.take(|_| 1.0))
        };
        if stale {
            self.know_values();
        }
        let gesture = |g: RawGesture| {
            let i = self.ids.iter().position(|&x| x == g.id)?;
            let before = g.before.and_then(|n| self.plain(i, n));
            Some(ParamGesture { id: self.info.params.get(i)?.id.to_string(), value: self.plain(i, g.value)?, before, held: g.held })
        };
        taken.into_iter().filter_map(gesture).collect()
    }

    fn shows_host_values(&self) -> bool {
        true
    }

    fn set_param(&mut self, id: &str, value: f32) {
        let Some(i) = self.info.params.iter().position(|p| p.id == id) else { return };
        if let (Some(&vid), Some(n)) = (self.ids.get(i), self.normalized(i, value)) {
            self.link.set_normalized(vid, n);
            self.host.gestures().know(vid, n);
        }
    }

    fn pass_on(&mut self, id: &str, value: f32) {
        if let Some(&i) = self.index.get(id) {
            self.edits.put(i, value);
        }
    }

    fn capture(&mut self) -> Result<soundcraft_dsp::EditorImage, String> {
        let (width, height, rgba) = self.link.capture()?;
        Ok(soundcraft_dsp::EditorImage { width, height, rgba })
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
    fn a_program_past_the_last_is_ignored() {
        // Eight programs: 0-7.
        assert_eq!(program_value(0, 7), Some(0.0));
        assert_eq!(program_value(7, 7), Some(1.0));
        assert_eq!(program_value(8, 7), None);
        assert_eq!(program_value(127, 7), None);
        // A continuous parameter takes all 128.
        assert_eq!(program_value(127, 0), Some(1.0));
    }

    #[test]
    fn program_slots_hold_the_parameter_and_its_step_count_per_channel() {
        let slots = ProgramSlots::default();
        assert_eq!(slots.get(0), None);
        let mut params: ProgramParams = [None; MIDI_CHANNELS];
        params[0] = Some((2000, 7));
        params[9] = Some((u32::MAX, i32::MAX));
        slots.set(&params);
        assert_eq!((slots.get(0), slots.get(1), slots.get(9)), (Some((2000, 7)), None, Some((u32::MAX, i32::MAX))));
        // The plugin reports a bank of 16: the new step count replaces the old.
        params[0] = Some((2000, 15));
        slots.set(&params);
        assert_eq!(slots.get(0), Some((2000, 15)));
        assert_eq!(slots.get(MIDI_CHANNELS), None);
    }

    #[test]
    fn reset_keeps_same_pitch_releases_on_each_channel() {
        let mut notes = vec![
            NoteEvent::Off { time: 3, channel: 0, key: 60 },
            NoteEvent::Off { time: 4, channel: 9, key: 60 },
            NoteEvent::Off { time: 5, channel: 9, key: 60 },
        ];
        keep_releases(&mut notes);
        assert_eq!(notes, vec![NoteEvent::Off { time: 0, channel: 0, key: 60 }, NoteEvent::Off { time: 0, channel: 9, key: 60 }]);
    }

    #[test]
    fn dense_descending_notes_keep_arrival_order_at_tied_offsets() {
        let mut notes = Vec::with_capacity(EVENT_CAP);
        for time in (0..EVENT_CAP as u32 / 2).rev() {
            notes.push(NoteEvent::Off { channel: 9, time, key: 60 });
            notes.push(NoteEvent::Off { channel: 0, time, key: 60 });
        }
        assert!(!notes.is_sorted_by_key(NoteEvent::time));
        let mut order = vec![(0, 0); EVENT_CAP];
        soundcraft_dsp::sort_timed_events(&mut notes, &mut order, NoteEvent::time);
        for (time, pair) in notes.as_chunks::<2>().0.iter().enumerate() {
            let time = time as u32;
            assert_eq!(*pair, [NoteEvent::Off { channel: 9, time, key: 60 }, NoteEvent::Off { channel: 0, time, key: 60 }]);
        }
    }

    /// The sampled curve inverts curved (log) and falling mappings tightly, stays inside
    /// 0..=1 and clamps out-of-range values.
    #[test]
    fn param_curves_invert() {
        // A log mapping like a frequency knob: plain = 20 * 1000^n over n in 0..=1.
        let log: Vec<f64> = (0..CURVE_SAMPLES).map(|i| 20.0 * 1000f64.powf(i as f64 / (CURVE_SAMPLES - 1) as f64)).collect();
        let curve = Curve::new(&log);
        for i in 0..=64 {
            let n = i as f64 / 64.0;
            let plain = 20.0 * 1000f64.powf(n);
            let got = curve.normalized(plain).unwrap();
            assert!((got - n).abs() < 1e-4, "n {n}: got {got}");
        }
        assert_eq!(curve.normalized(-1.0), Some(0.0));
        assert_eq!(curve.normalized(1e9), Some(1.0));
        assert_eq!(curve.normalized(f64::NAN), None);
        assert_eq!(Curve::default().normalized(1.0), None);
        // A falling mapping inverts the same way.
        let fall = Curve::new(&log.iter().map(|p| 20_020.0 - p).collect::<Vec<_>>());
        for i in 0..=16 {
            let n = i as f64 / 16.0;
            let plain = 20_020.0 - 20.0 * 1000f64.powf(n);
            let got = fall.normalized(plain).unwrap();
            assert!((got - n).abs() < 1e-4, "n {n}: got {got}");
        }
        // Between the samples, where the cubic does the work, both still invert within the
        // normalized distance of a tenth of a cent on the log knob (straight lines between the
        // samples would not).
        let tenth_cent = 2f64.ln() / 12_000.0 / 1000f64.ln();
        let last = (CURVE_SAMPLES - 1) as f64;
        let chord = Curve { slopes: Vec::new(), ..Curve::new(&log) };
        let mut chord_worst = 0.0f64;
        for k in 0..CURVE_SAMPLES - 1 {
            for f in [0.13, 0.37, 0.5, 0.71, 0.93] {
                let n = (k as f64 + f) / last;
                let plain = 20.0 * 1000f64.powf(n);
                let got = curve.normalized(plain).unwrap();
                assert!((got - n).abs() < tenth_cent, "log, off-grid n {n}: got {got}");
                let got = fall.normalized(20_020.0 - plain).unwrap();
                assert!((got - n).abs() < tenth_cent, "falling, off-grid n {n}: got {got}");
                chord_worst = chord_worst.max((chord.normalized(plain).unwrap() - n).abs());
            }
        }
        assert!(chord_worst > tenth_cent, "the off-grid points are where interpolation matters");
        // A flat in the curve does not produce a slope; the value before it is kept monotone.
        let mut flat = log.clone();
        flat[40] = flat[39];
        let n = Curve::new(&flat).normalized(flat[40]).unwrap();
        assert!((0.0..=1.0).contains(&n));
        // The result never leaves the sampled range, even mid-curve.
        let mut prev = -1.0;
        for i in 0..=256 {
            let v = 20.0 + (20_000.0 - 20.0) * i as f64 / 256.0;
            let n = curve.normalized(v).unwrap();
            assert!(n >= prev - 1e-9, "not monotone at {v}");
            prev = n;
        }
    }

    /// A parameter that maps linearly over its range stores no curve, so the linear fallback
    /// answers, and agrees with what the sampled curve would have said; a curved one keeps its
    /// curve and converts as before.
    #[test]
    fn linear_params_store_no_curve() {
        let (min, max) = (-48.0, 12.0);
        let line: Vec<f64> = (0..CURVE_SAMPLES).map(|i| min + (max - min) * i as f64 / (CURVE_SAMPLES - 1) as f64).collect();
        assert!(curve_from_samples(&line, min, max, 0).xs.is_empty());
        let sampled = Curve::new(&line);
        for i in 0..=100 {
            let v = min + (max - min) * f64::from(i) / 100.0;
            let fallback = (v - min) / (max - min);
            let n = sampled.normalized(v).unwrap();
            assert!((n - fallback).abs() < 1e-9, "plain {v}: curve {n}, fallback {fallback}");
        }
        // f32 rounding of the samples still counts as linear.
        let rounded: Vec<f64> = line.iter().map(|&v| f64::from(v as f32)).collect();
        assert!(curve_from_samples(&rounded, min, max, 0).xs.is_empty());
        // A log mapping, and a line over another range, keep their curves.
        let log: Vec<f64> = (0..CURVE_SAMPLES).map(|i| 20.0 * 1000f64.powf(i as f64 / (CURVE_SAMPLES - 1) as f64)).collect();
        let kept = curve_from_samples(&log, 20.0, 20_000.0, 0);
        assert!(!kept.xs.is_empty());
        let fresh = Curve::new(&log);
        for i in 0..=64 {
            let v = 20.0 * 1000f64.powf(f64::from(i) / 64.0);
            assert_eq!(kept.normalized(v), fresh.normalized(v));
        }
        assert!(!curve_from_samples(&line, min, max + 1.0, 0).xs.is_empty());
    }

    /// Every step of a parameter with more steps than the curve has samples reaches the plugin as
    /// itself, by VST3's rule for steps; steps that aren't evenly spaced keep their curve.
    #[test]
    fn a_parameter_with_many_steps_gets_the_step_it_was_set_to() {
        let last = (CURVE_SAMPLES - 1) as f64;
        for steps in [129, 1_000, 5_000] {
            let max = f64::from(steps);
            let step_at = |n: f64| (n * (max + 1.0)).floor().min(max);
            let samples: Vec<f64> = (0..CURVE_SAMPLES).map(|i| step_at(i as f64 / last)).collect();
            let curve = curve_from_samples(&samples, 0.0, max, steps);
            for set in 0..=steps {
                let v = f64::from(set);
                let n = curve.normalized(v).unwrap_or(v / max);
                assert_eq!(step_at(n), v, "{steps} steps");
            }
        }
        let squares: Vec<f64> = (0..CURVE_SAMPLES).map(|i| (i as f64 / last).powi(2) * 1_000.0).collect();
        assert!(!curve_from_samples(&squares, 0.0, 1_000.0, 1_000).xs.is_empty());
    }

    /// A curve so steep that a Fritsch–Carlson slope overflows still inverts every knot: the
    /// value at the knot is not lost to a NaN.
    #[test]
    fn param_curve_with_an_overflowing_slope_still_inverts() {
        // plain = (2n - 1)^91: the samples beside n = 0.5 differ by about 4e-165, so the slope
        // there divides by an underflowed zero.
        let steep: Vec<f64> = (0..CURVE_SAMPLES).map(|i| (2.0 * i as f64 / (CURVE_SAMPLES - 1) as f64 - 1.0).powi(91)).collect();
        let curve = Curve::new(&steep);
        let mid = curve.normalized(0.0).expect("the knot at plain 0 inverts");
        assert!(mid.is_finite() && (mid - 0.5).abs() < 1e-9, "got {mid}");
        for (i, &p) in steep.iter().enumerate() {
            let n = curve.normalized(p).expect("every knot inverts");
            assert!(n.is_finite() && (0.0..=1.0).contains(&n), "knot {i}: got {n}");
        }
    }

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

    /// A queue full of note-ons and releases still has room to release every held key on every
    /// channel after a reset, without growing.
    #[test]
    fn reset_keeps_room_to_release_every_held_key() {
        let mut notes = Vec::with_capacity(EVENT_CAP);
        for i in 0..EVENT_CAP {
            let (channel, key) = ((i % 16) as u8, (i / 16 % 128) as u8);
            queue_note(&mut notes, NoteEvent::On { channel, time: i as u32, key, velocity: 1.0 });
            queue_note(&mut notes, NoteEvent::Off { channel, time: i as u32, key: (i % 4) as u8 });
        }
        let capacity = notes.capacity();
        assert_eq!(notes.len(), capacity, "the queue is full");
        release_held(&mut notes, &[[true; 128]; 16]);
        assert_eq!(notes.capacity(), capacity, "releasing never grows the queue");
        assert!(notes.iter().all(|e| matches!(e, NoteEvent::Off { time: 0, .. })), "only releases, at the block start");
        for channel in 0..16u8 {
            for key in 0..128u8 {
                let n = notes.iter().filter(|e| matches!(**e, NoteEvent::Off { channel: c, key: k, .. } if c == channel && k == key)).count();
                assert_eq!(n, 1, "channel {channel} key {key} released {n} times");
            }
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
