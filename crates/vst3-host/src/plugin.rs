//! `Vst3Plugin`: a loaded VST3 instance behind the safe `soundcraft_dsp::Plugin` trait.

use crate::Vst3Error;
use crate::ffi::{
    AFTERTOUCH, BusBuffers, EVENT_CAP, EditorLink, HostContext, Hosted, Instance, MidiMap, NoteEvent, PARAM_QUEUE_CAP, PITCH_BEND, ProcessInput,
};
use soundcraft_dsp::plugin_activity::{Action, note};
use soundcraft_dsp::{ParamAdmission, Plugin, PluginEditor, PluginInfo, ProgramList, Transport, Unit};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use vst3::ComWrapper;

/// The input port of the sidechain (`ffi::KEY_BUS`).
const KEY_PORT: usize = 1;
/// Largest block we set a plugin up for.
const MAX_BLOCK: usize = 1 << 16;
/// Most channels a host strip may ask for.
const MAX_CHANNELS: usize = 64;
/// An `unsynced` slot with no value waiting (a NaN pattern, which `set_param` never stores).
const SYNCED: u64 = u64::MAX;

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
    /// Sampled plain curves of the [`Mapping::Plain`] params (same order as `ids`; empty for the
    /// others), so `normalized_from_plain` never calls the controller off the creating thread.
    curves: Vec<Curve>,
    values: Vec<f32>,
    /// The normalized value behind each of `values` (same order): what the controller said when
    /// the value was read from it, or what `set_param` last sent. Kept because a plain value may
    /// not lead back to it: a stretch where the curve is flat has one plain value for many
    /// settings.
    normalized: Vec<Option<f64>>,
    /// Values waiting for the next block: (param id, normalized value, call order). Coalesced per
    /// id; bounded.
    pending: Vec<(u32, f64, u64)>,
    /// Host-set normalized values the controller has not seen yet (same order as `ids`; the bits
    /// of an `f64`, or [`SYNCED`]). `set_param` may run on the audio thread, so it never calls the
    /// controller; the state reader, which already does, hands them over first.
    unsynced: Arc<[AtomicU64]>,
    /// The call order of each parameter's last host write (same order as `ids`; 0 before any), so
    /// a resend of the values keeps its place among the controller points queued meanwhile.
    written: Vec<u64>,
    /// Pending notes, kept sorted by time. Never grows past `EVENT_CAP`.
    notes: Vec<NoteEvent>,
    /// What the plugin does with MIDI, and one that the editor handle read on the main thread, with whether it is newer.
    midi_map: MidiMap,
    new_midi_map: Arc<Mutex<(bool, MidiMap)>>,
    /// The notes come as MPE has them ([`Plugin::set_mpe`]).
    mpe: bool,
    /// With MPE, what each channel's bend, CC 74 and pressure are, for the notes on it.
    fingers: [Finger; 16],
    /// The number of each sounding note, by channel and key, and the last one given.
    note_ids: Vec<i32>,
    last_id: i32,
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
    /// The sidechain input is on (from the next `prepare`), and whether the plugin has one to feed.
    key_on: bool,
    has_key: bool,
    event_input: bool,
    /// Keys down, bit `n` for channel `n`.
    held: [u16; 128],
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
            info,
            values: info.params.iter().map(|p| p.default).collect(),
            normalized: vec![None; ids.len()],
            pending: Vec::with_capacity(ids.len().min(PARAM_QUEUE_CAP)),
            unsynced: ids.iter().map(|_| AtomicU64::new(SYNCED)).collect(),
            written: vec![0; ids.len()],
            notes: Vec::with_capacity(EVENT_CAP),
            midi_map: MidiMap::default(),
            new_midi_map: Arc::default(),
            mpe: false,
            fingers: [Finger::default(); 16],
            note_ids: vec![-1; 16 * 128],
            last_id: 0,
            controls: Vec::with_capacity(EVENT_CAP),
            calls: 0,
            inputs: BusBuffers::new(&[], 0),
            outputs: BusBuffers::new(&[], 0),
            has_input: false,
            has_output: false,
            key_on: false,
            has_key: false,
            event_input: false,
            held: [0; 128],
            channels: 2,
            max_block: 0,
            latency: 0,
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
            Mapping::Stepped(steps) => crate::step_of(n, *steps),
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

    /// Reads one parameter's value from the controller. It stays as it is when the controller has
    /// no usable one.
    fn read_value(&mut self, i: usize) {
        let (Some(pi), Some(&id)) = (self.info.params.get(i), self.ids.get(i)) else { return };
        let Some(n) = self.inst.normalized_value(id) else { return };
        let Some(v) = self.plain_from_normalized(i, n) else { return };
        if let (Some(value), Some(normalized)) = (self.values.get_mut(i), self.normalized.get_mut(i)) {
            *value = pi.clamp(v);
            *normalized = Some(n);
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
    /// changes still queued from before it.
    fn refresh_values(&mut self) {
        for i in 0..self.ids.len() {
            self.read_value(i);
        }
        self.pending.clear();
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
    /// sample.
    fn requeue_all_values(&mut self) {
        self.pending.clear();
        for i in 0..self.ids.len().min(PARAM_QUEUE_CAP) {
            if let (Some(&id), Some(n)) = (self.ids.get(i), self.values.get(i).and_then(|&v| self.normalized_for(i, v))) {
                let order = self.written.get(i).copied().unwrap_or(0);
                self.pending.push((id, n, order));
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

    fn push_control(&mut self, time: u32, id: u32, value: f64) {
        if self.controls.len() < self.controls.capacity() {
            let order = self.next_call();
            self.controls.push((time, id, value, order));
        }
    }

    /// Whether what MPE says of single notes goes to the plugin as note expression.
    fn shapes_notes(&self) -> bool {
        self.mpe && self.midi_map.expression.is_some()
    }

    /// The finger on `channel` moved: so do the notes it holds.
    fn move_finger(&mut self, time: u32, channel: u8, which: Move, to: f64) {
        if let Some(f) = self.fingers.get_mut(usize::from(channel)) {
            match which {
                Move::Bend => f.bend = to,
                Move::Slide => f.slide = to,
                Move::Press => f.press = to,
            }
        }
        for key in 0..128u8 {
            if self.held.get(usize::from(key)).is_some_and(|h| h & (1 << channel) != 0) {
                self.shape(time, channel, key, which);
            }
        }
    }

    /// Tells the plugin where the finger on `channel` is now, for the note `key` it holds.
    fn shape(&mut self, time: u32, channel: u8, key: u8, which: Move) {
        let Some(to) = self.midi_map.expression else { return };
        let Some(at) = self.fingers.get(usize::from(channel)).map(|f| f.of(which)) else { return };
        let Some(id) = self.note_ids.get(voice(channel, key)).copied().filter(|id| *id >= 0) else { return };
        let (kind, value) = match which {
            Move::Bend => (to.x, if to.x == Some(TUNING) { tuning(at * MPE_BEND_SEMITONES) } else { 0.5 + 0.5 * at }),
            Move::Slide => (to.y, at),
            Move::Press if to.z.is_none() => {
                self.push_note(NoteEvent::Pressure { time, channel: 0, key, pressure: at as f32, id });
                return;
            }
            Move::Press => (to.z, at),
        };
        if let Some(kind) = kind {
            self.push_note(NoteEvent::Expression { time, id, kind, value });
        }
    }
}

/// How far the full pitch bend of a note's own channel goes in MPE.
const MPE_BEND_SEMITONES: f64 = 48.0;

/// VST3's tuning expression: 0.5 is in tune, and the whole range 240 semitones.
const TUNING: u32 = 2;

fn tuning(semitones: f64) -> f64 {
    (0.5 + semitones / 240.0).clamp(0.0, 1.0)
}

/// Where a finger is on the key it holds, as MPE tells it.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Finger {
    /// -1 to 1.
    bend: f64,
    slide: f64,
    press: f64,
}

impl Default for Finger {
    fn default() -> Self {
        // (CC 74 rests in the middle)
        Finger { bend: 0.0, slide: 64.0 / 127.0, press: 0.0 }
    }
}

impl Finger {
    fn of(&self, which: Move) -> f64 {
        match which {
            Move::Bend => self.bend,
            Move::Slide => self.slide,
            Move::Press => self.press,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Move {
    Bend,
    Slide,
    Press,
}

/// The place of a key on a channel in [`Vst3Plugin::note_ids`].
fn voice(channel: u8, key: u8) -> usize {
    usize::from(channel & 15) * 128 + usize::from(key & 127)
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
    let mut seen = [0u16; 128];
    notes.retain(|e| match *e {
        NoteEvent::Off { channel, key, .. } => seen.get_mut(usize::from(key)).is_some_and(|s| {
            let first = *s & (1 << (channel & 15)) == 0;
            *s |= 1 << (channel & 15);
            first
        }),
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
        match self.inst.configure(sr, mb, self.channels == 1, self.key_on) {
            Ok(layout) => {
                self.inputs = BusBuffers::new(&layout.inputs, mb);
                self.outputs = BusBuffers::new(&layout.outputs, mb);
                self.has_input = layout.inputs.first().is_some_and(|&c| c > 0);
                self.has_output = layout.outputs.first().is_some_and(|&c| c > 0);
                self.has_key = self.key_on && self.inst.key_input();
                self.event_input = layout.event_input;
                self.max_block = mb;
                self.latency = self.inst.latency() as usize;
                self.tail = self.inst.tail() as usize;
                self.midi_map = self.inst.midi_map();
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

    fn set_key_input(&mut self, on: bool) {
        self.key_on = on;
    }

    fn key_channels(&self) -> usize {
        if self.has_key { 2 } else { 0 }
    }

    fn process_keyed(&mut self, io: &mut [Vec<f32>], key: &[Vec<f32>], frames: usize) {
        self.run(io, key, frames);
    }

    fn reset(&mut self) {
        // Keep pending releases and release whatever is still held, so the processor's voices stop
        // on the next block instead of sounding on while the host forgets them.
        keep_releases(&mut self.notes);
        self.controls.clear();
        self.all_notes_off();
        self.held = [0; 128];
        self.fingers = [Finger::default(); 16];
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
        let (Some(pi), Some(&vid)) = (self.info.params.get(i), self.ids.get(i)) else { return ParamAdmission::Rejected };
        let v = pi.clamp(value);
        // The mixer sends every stored value again after a state load. One that changes nothing
        // keeps the exact setting the state restored.
        let normalized = self.normalized_for(i, v);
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
            if let Some(slot) = self.normalized.get_mut(i) {
                *slot = normalized;
            }
            if let (Some(u), Some(n)) = (self.unsynced.get(i), normalized) {
                u.store(n.to_bits(), Ordering::Relaxed);
            }
        }
        admission
    }

    fn param(&self, id: &str) -> Option<f32> {
        let i = self.info.params.iter().position(|p| p.id == id)?;
        self.values.get(i).copied()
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
        self.run(io, &[], frames);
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

    fn midi_channels(&self) -> u8 {
        if self.shapes_notes() { 16 } else { self.midi_map.channels.max(1) }
    }

    fn set_mpe(&mut self, on: bool) {
        self.mpe = on;
    }

    fn note_on(&mut self, offset: usize, note: u8, velocity: u8) {
        self.note_on_channel(offset, 0, note, velocity);
    }

    fn note_off(&mut self, offset: usize, note: u8) {
        self.note_off_channel(offset, 0, note);
    }

    fn note_on_channel(&mut self, offset: usize, channel: u8, note: u8, velocity: u8) {
        if note > 127 || !self.event_input {
            return;
        }
        let (time, channel) = (u32::try_from(offset).unwrap_or(u32::MAX), channel & 15);
        let shaped = self.shapes_notes();
        let id = if shaped {
            self.last_id = self.last_id.wrapping_add(1).max(1);
            self.last_id
        } else {
            -1
        };
        // The notes of MPE are all one part's: only their numbers tell them apart.
        let to = if shaped { 0 } else { channel };
        self.push_note(NoteEvent::On { time, channel: to, key: note, velocity: f32::from(velocity.min(127)) / 127.0, id });
        if let Some(n) = self.note_ids.get_mut(voice(channel, note)) {
            *n = id;
        }
        if let Some(h) = self.held.get_mut(usize::from(note)) {
            *h |= 1 << channel;
        }
        if shaped && channel > 0 {
            // What the finger did before it touched the key is the note's from its start.
            for which in [Move::Bend, Move::Slide, Move::Press] {
                if self.fingers.get(usize::from(channel)).is_some_and(|f| f.of(which) != Finger::default().of(which)) {
                    self.shape(time, channel, note, which);
                }
            }
        }
    }

    fn note_off_channel(&mut self, offset: usize, channel: u8, note: u8) {
        if note > 127 || !self.event_input {
            return;
        }
        let (time, channel) = (u32::try_from(offset).unwrap_or(u32::MAX), channel & 15);
        let id = self.note_ids.get_mut(voice(channel, note)).map_or(-1, |n| std::mem::replace(n, -1));
        // (a numbered note was struck with MPE on, whatever it is now)
        let to = if id >= 0 { 0 } else { channel };
        self.push_note(NoteEvent::Off { time, channel: to, key: note, id });
        if let Some(h) = self.held.get_mut(usize::from(note)) {
            *h &= !(1 << channel);
        }
    }

    fn midi(&mut self, offset: usize, msg: [u8; 3]) {
        let time = u32::try_from(offset).unwrap_or(u32::MAX);
        let channel = msg[0] & 15;
        let [_, d1, d2] = msg.map(|b| b & 0x7F);
        let bend = f64::from(u16::from(d2) << 7 | u16::from(d1));
        // With MPE, channel 1 is for all the notes and the others for one each.
        let finger = self.shapes_notes() && channel > 0;
        let (ctrl, value) = match msg[0] & 0xF0 {
            0xE0 if finger => return self.move_finger(time, channel, Move::Bend, (bend - 8192.0) / 8192.0),
            0xD0 if finger => return self.move_finger(time, channel, Move::Press, f64::from(d1) / 127.0),
            0xB0 if finger => {
                match d1 {
                    74 => self.move_finger(time, channel, Move::Slide, f64::from(d2) / 127.0),
                    121 => self.fingers[usize::from(channel)] = Finger::default(),
                    _ => {}
                }
                return;
            }
            0xC0 => match self.midi_map.program(channel, d1) {
                Some((id, value)) => return self.push_control(time, id, value),
                None => return,
            },
            0xB0 => (usize::from(d1), f64::from(d2) / 127.0),
            0xD0 => (AFTERTOUCH, f64::from(d1) / 127.0),
            0xE0 => (PITCH_BEND, bend / 16383.0),
            0xA0 if self.event_input => {
                let id = self.note_ids.get(voice(channel, d1)).copied().unwrap_or(-1);
                let to = if id >= 0 { 0 } else { channel };
                self.push_note(NoteEvent::Pressure { time, channel: to, key: d1, pressure: f32::from(d2) / 127.0, id });
                return;
            }
            _ => return,
        };
        if let Some(id) = self.midi_map.control(channel, ctrl) {
            self.push_control(time, id, value);
        }
    }

    fn all_notes_off(&mut self) {
        for k in 0..128u8 {
            let on = self.held.get(usize::from(k)).copied().unwrap_or(0);
            for c in (0..16u8).filter(|c| on & (1 << c) != 0) {
                self.note_off_channel(0, c, k);
            }
        }
    }

    fn load_state(&mut self, data: &[u8]) -> bool {
        // Stored by the plugin as an ARA insert: here it is an ordinary one, and takes over what its window was set to.
        if crate::ara::archive::is_ara_state(data) {
            return crate::ara::archive::view_state(data).is_some_and(|v| v.is_empty() || self.load_state(&v));
        }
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
        let host = self.inst.host_ref();
        // What the plugin said while it was set up and its state was loaded is no edit.
        host.values_changed.store(false, Ordering::Release);
        host.dirty.store(false, Ordering::Release);
        let mut editor = Vst3Editor {
            link,
            host,
            info: self.info,
            index: self.info.params.iter().enumerate().map(|(i, p)| (p.id, i)).collect(),
            units: self.ids.iter().map(|id| units.remove(id).unwrap_or_default()).collect(),
            ids: self.ids.clone(),
            maps: self.maps.clone(),
            known: Vec::new(),
            new_midi_map: Arc::clone(&self.new_midi_map),
            programs: None,
        };
        editor.known = editor.read_values();
        Some(Box::new(editor))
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

impl Vst3Plugin {
    /// One block, with `key` on the sidechain input (nothing: silence).
    fn run(&mut self, io: &mut [Vec<f32>], key: &[Vec<f32>], frames: usize) {
        if !self.inst.is_active() || self.max_block == 0 {
            return;
        }
        if let Ok(mut new) = self.new_midi_map.try_lock()
            && std::mem::take(&mut new.0)
        {
            // Swapped, not dropped: the old one's memory is freed on the main thread.
            std::mem::swap(&mut new.1, &mut self.midi_map);
        }
        let ch = self.channels.min(io.len());
        let frames = io.iter().take(ch).map(Vec::len).fold(frames, usize::min);
        if frames == 0 || ch == 0 {
            return;
        }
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
            if self.has_key {
                let given = key.iter().map(Vec::len).min().is_some_and(|len| len >= start + n);
                if given {
                    feed_input(&mut self.inputs, KEY_PORT, key, key.len(), (start, n));
                } else {
                    self.inputs.silence(KEY_PORT, n);
                }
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
    /// The controller's normalized values as last known (same order as `ids`; NaN while unknown), to tell which ones
    /// the plugin changed when it only says that some did.
    known: Vec<f64>,
    /// See [`Vst3Plugin::new_midi_map`].
    new_midi_map: Arc<Mutex<(bool, MidiMap)>>,
    /// The plugin's programs, once asked for.
    programs: Option<Arc<[ProgramList]>>,
}

impl Vst3Editor {
    fn read_values(&self) -> Vec<f64> {
        self.ids.iter().map(|&id| self.link.normalized_value(id).unwrap_or(f64::NAN)).collect()
    }

    /// The parameters the plugin changed by itself since they were last known, as (position, normalized value).
    fn changed_by_plugin(&mut self) -> Vec<(usize, f64)> {
        let now = self.read_values();
        let changed = self.known.iter().zip(&now).enumerate().filter(|(_, (was, n))| (*was - *n).abs() > 1e-6).map(|(i, (_, n))| (i, *n)).collect();
        self.known = now;
        changed
    }

    fn plain(&self, i: usize, n: f64) -> Option<f32> {
        let pi = self.info.params.get(i)?;
        let id = *self.ids.get(i)?;
        let v = match self.maps.get(i)? {
            Mapping::Stepped(steps) => crate::step_of(n, *steps),
            Mapping::Plain => self.link.to_plain(id, n)?,
            Mapping::Linear => f64::from(pi.min) + n * f64::from(pi.max - pi.min),
        };
        v.is_finite().then(|| pi.clamp(v as f32))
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
        // Edits reported before the editor opened (e.g. during setup) are stale. One that is only raised can have new ones.
        if !self.is_open() {
            let _ = self.host.take_edits();
        }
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

    fn picture_asked(&mut self) -> bool {
        self.link.picture_asked()
    }

    fn picture(&mut self) -> Option<soundcraft_dsp::WindowPicture> {
        self.link.picture()
    }

    fn service_window(&mut self) {
        self.link.service_window();
    }

    fn idle(&mut self) -> Vec<(String, f32)> {
        self.link.idle();
        if self.host.midi_changed.swap(false, Ordering::Acquire)
            && let Some(map) = self.link.midi_map()
        {
            *self.new_midi_map.lock().unwrap_or_else(PoisonError::into_inner) = (true, map);
        }
        if self.host.programs_changed.swap(false, Ordering::Acquire) {
            self.programs = None;
        }
        let mut out = Vec::new();
        for (vid, n) in self.host.take_edits() {
            let Some(i) = self.ids.iter().position(|&x| x == vid) else { continue };
            if let Some(k) = self.known.get_mut(i) {
                *k = n;
            }
            if let (Some(p), Some(v)) = (self.info.params.get(i), self.plain(i, n)) {
                out.push((p.id.to_string(), v));
            }
        }
        // A program chosen in the plugin's window, say: the session takes the new values, or it would put the old ones
        // back the next time it is opened.
        if self.host.values_changed.swap(false, Ordering::Acquire) {
            let changed = self.changed_by_plugin();
            if !changed.is_empty() {
                self.host.dirty.store(true, Ordering::Release);
            }
            for (i, n) in changed {
                if let (Some(p), Some(v)) = (self.info.params.get(i), self.plain(i, n)) {
                    out.push((p.id.to_string(), v));
                }
            }
        }
        out
    }

    fn state_changed(&mut self) -> bool {
        self.host.dirty.swap(false, Ordering::Acquire)
    }

    fn shows_host_values(&self) -> bool {
        true
    }

    fn program_lists(&mut self) -> Arc<[ProgramList]> {
        if self.programs.is_none() {
            self.programs = self.link.program_lists();
        }
        self.programs.clone().unwrap_or_default()
    }

    fn set_param(&mut self, id: &str, value: f32) {
        let Some(i) = self.info.params.iter().position(|p| p.id == id) else { return };
        if let (Some(&vid), Some(n)) = (self.ids.get(i), self.normalized(i, value)) {
            self.link.set_normalized(vid, n);
            if let Some(k) = self.known.get_mut(i) {
                *k = n;
            }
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

    /// A queue full of releases still has room to release every held key after a reset.
    #[test]
    fn reset_keeps_room_to_release_every_held_key() {
        let mut notes = Vec::with_capacity(EVENT_CAP);
        for i in 0..EVENT_CAP {
            push_sorted(&mut notes, NoteEvent::Off { time: i as u32, channel: 0, key: (i % 4) as u8, id: -1 });
        }
        keep_releases(&mut notes);
        for key in 0..128u8 {
            push_sorted(&mut notes, NoteEvent::Off { time: 0, channel: 0, key, id: -1 });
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

    /// VST3 counts a tuning of 240 semitones over the whole range, in tune in the middle.
    #[test]
    fn a_bend_is_a_tuning_and_voices_have_places_of_their_own() {
        assert_eq!([tuning(0.0), tuning(12.0), tuning(-120.0), tuning(500.0)], [0.5, 0.55, 0.0, 1.0]);
        assert_eq!([voice(0, 0), voice(1, 0), voice(15, 127)], [0, 128, 16 * 128 - 1]);
    }
}
