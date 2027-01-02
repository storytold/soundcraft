#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
//! SoundCraft DSP.
//!
//! Realtime plugins (EQ, dynamics, reverb, delay, modulation, harmonic, pitch, utilities and three
//! instruments), metering (peak, RMS, ITU-R BS.1770 loudness), spectrum analysis and offline
//! AudioSuite-style whole-buffer processing.
//!
//! Every algorithm here is an original implementation of textbook DSP (RBJ cookbook biquads,
//! feed-forward log-domain dynamics, feedback-delay-network reverbs, WSOLA, windowed-sinc
//! resampling). Plugins never panic on any parameter value: NaN falls back to the default and
//! infinities clamp to the range. `Plugin::process` never allocates; buffers are sized in
//! `Plugin::prepare`.
//!
//! Audio is planar `f32`: `io[channel][frame]`.

mod analog_shape;
pub mod biquad;
pub mod follow;
mod gestures;
pub mod load_turn;
pub mod meter;
mod midi_moved;
pub mod offline;
mod osc;
pub mod pan;
mod params;
pub mod pitch_detect;
pub mod plugin_activity;
pub mod plugins;
pub mod spectrum;
mod sysex;
mod util;
pub mod view;

pub use gestures::{GestureTracker, ParamGesture, RawGesture};
pub use midi_moved::MidiMoved;
pub use offline::FadeShape;
pub use osc::Waveform;
pub use plugins::cleanq::{cleanq_band_response, cleanq_response};
pub use plugins::dynamics::{CLIP_COMP_INFO, Compressor, compressed_level_db, de_essed_db, gated_level_db};
pub use plugins::eq::{PlainEq7, eq1_response, eq7_response};
pub use plugins::modulation::{linked_side_pairs, linked_sides, mod_delay_times};
pub use plugins::multi_reverb::reverb_seconds;
pub use sysex::{SysExQueue, SysExSpan};
pub use view::{ChoiceIs, EqBand, EqView, PluginView};

use std::sync::Arc;

/// Sort queued events by offset without allocating, keeping arrival order at equal offsets.
/// The caller provides scratch space for at least the length of the queue.
pub fn sort_timed_events<T>(events: &mut [T], scratch: &mut [(u32, usize)], offset: impl Fn(&T) -> u32) {
    if events.is_sorted_by_key(&offset) {
        return;
    }
    let Some(order) = scratch.get_mut(..events.len()) else { return };
    for (index, (slot, event)) in order.iter_mut().zip(events.iter()).enumerate() {
        *slot = (offset(event), index);
    }
    order.sort_unstable();

    // The sorted entries name their original positions. Walk each permutation cycle once.
    for start in 0..order.len() {
        let mut position = start;
        while let Some((_, source)) = order.get_mut(position) {
            let next = std::mem::replace(source, position);
            if next == start {
                break;
            }
            events.swap(position, next);
            position = next;
        }
    }
}

/// Plugin category, used to group the insert menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Category {
    Eq,
    Dynamics,
    PitchShift,
    Reverb,
    Delay,
    Modulation,
    Harmonic,
    Dither,
    Instrument,
    Other,
}

/// Display unit of a parameter.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub enum Unit {
    None,
    Db,
    Hz,
    Ms,
    Percent,
    Ratio,
    Semitones,
    Cents,
    Seconds,
    Toggle,
    Choice,
}

/// How a control maps its 0..1 travel onto the parameter range.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub enum Taper {
    Linear,
    Log,
    /// A hosted plugin's own curve: its values at evenly spaced travel, from `min` to `max`, always
    /// rising. At least two.
    Curve(#[serde(skip)] &'static [f32]),
}

/// Static description of one plugin parameter.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ParamInfo {
    pub id: &'static str,
    pub name: &'static str,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub unit: Unit,
    pub taper: Taper,
    /// Labels for `Unit::Choice` parameters (value is the index).
    pub choices: &'static [&'static str],
    /// Selectable as an automation lane (hosted plugins can opt a writable param out).
    pub automatable: bool,
}

impl ParamInfo {
    /// Clamps any value (including NaN/inf) into this parameter's legal range.
    /// NaN becomes the default; toggles and choices round to whole numbers.
    pub fn clamp(&self, value: f32) -> f32 {
        let v = if value.is_nan() { self.default } else { value };
        let v = v.clamp(self.min, self.max);
        match self.unit {
            Unit::Toggle | Unit::Choice => v.round().clamp(self.min, self.max),
            _ => v,
        }
    }

    /// Maps a value to 0..1 control travel honoring the taper.
    pub fn to_normalized(&self, value: f32) -> f32 {
        let v = self.clamp(value);
        let span = self.max - self.min;
        if span <= 0.0 {
            return 0.0;
        }
        match self.taper {
            Taper::Log if self.min > 0.0 => ((v / self.min).ln() / (self.max / self.min).ln()).clamp(0.0, 1.0),
            Taper::Curve(points) if points.len() >= 2 => {
                // The first point at or above the value; the travel lies in the step that ends there.
                let hi = points.partition_point(|p| *p < v).min(points.len() - 1);
                let lo = hi.saturating_sub(1);
                let (Some(&a), Some(&b)) = (points.get(lo), points.get(hi)) else { return 0.0 };
                let into = if b > a { ((v - a) / (b - a)).clamp(0.0, 1.0) } else { 0.0 };
                (lo as f32 + into) / (points.len() - 1) as f32
            }
            _ => ((v - self.min) / span).clamp(0.0, 1.0),
        }
    }

    /// Maps 0..1 control travel back to a value honoring the taper.
    pub fn from_normalized(&self, t: f32) -> f32 {
        let t = if t.is_nan() { 0.0 } else { t.clamp(0.0, 1.0) };
        let v = match self.taper {
            Taper::Log if self.min > 0.0 => self.min * (self.max / self.min).powf(t),
            Taper::Curve(points) if points.len() >= 2 => {
                let at = t * (points.len() - 1) as f32;
                let lo = (at as usize).min(points.len() - 2);
                let (Some(&a), Some(&b)) = (points.get(lo), points.get(lo + 1)) else { return self.default };
                a + (b - a) * (at - lo as f32)
            }
            _ => self.min + (self.max - self.min) * t,
        };
        self.clamp(v)
    }

    /// Human-readable label for a value (choice label, On/Off, or number with unit).
    pub fn format(&self, value: f32) -> String {
        let v = self.clamp(value);
        match self.unit {
            Unit::Choice => self.choices.get(v as usize).map(|s| (*s).to_string()).unwrap_or_else(|| format!("{v}")),
            Unit::Toggle => if v >= 0.5 { "On" } else { "Off" }.to_string(),
            Unit::Db => {
                if v <= -95.9 {
                    "-inf dB".to_string()
                } else {
                    format!("{v:.1} dB")
                }
            }
            Unit::Hz => {
                if v >= 1000.0 {
                    format!("{:.2} kHz", v / 1000.0)
                } else {
                    format!("{v:.1} Hz")
                }
            }
            Unit::Ms => format!("{v:.1} ms"),
            Unit::Percent => format!("{v:.0}%"),
            Unit::Ratio => format!("{v:.1}:1"),
            Unit::Semitones => format!("{v:.0} st"),
            Unit::Cents => format!("{v:.0} ct"),
            Unit::Seconds => format!("{v:.2} s"),
            Unit::None => format!("{v:.2}"),
        }
    }

    /// Reads a typed value the way [`format`](Self::format) writes it: a number with this parameter's
    /// unit or none ("-6 dB", "-6", "2.5 kHz", "2.5k", "120 ms", "50%", "4:1", "4 : 1"), seconds and
    /// milliseconds for each other, "-inf" for the bottom of a decibel range, and a choice's label or
    /// On/Off. The value is not held to the range; [`clamp`](Self::clamp) does that. Text that is no
    /// number, names a unit that doesn't fit, or is a number too large for an `f32` ("1e40 Hz") is
    /// `None`.
    pub fn parse(&self, text: &str) -> Option<f32> {
        self.parse_with_decimal(text, '.')
    }

    /// Like [`parse`](Self::parse), with `decimal` read as the decimal mark as well as '.', so a field
    /// that writes "-6,5 dB" in a decimal-comma region reads that text back.
    pub fn parse_with_decimal(&self, text: &str, decimal: char) -> Option<f32> {
        let text = text.trim().to_lowercase();
        match self.unit {
            Unit::Choice => {
                return self.choices.iter().position(|c| c.to_lowercase() == text).map(|i| i as f32);
            }
            Unit::Toggle => match text.as_str() {
                "on" => return Some(1.0),
                "off" => return Some(0.0),
                _ => {}
            },
            Unit::Db if text.strip_suffix("db").unwrap_or(&text).trim_end() == "-inf" => return Some(self.min),
            _ => {}
        }
        let text = if decimal == '.' { text } else { text.replace(decimal, ".") };
        let end = text.find(|c: char| !(c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e'))).unwrap_or(text.len());
        let (number, unit) = text.split_at(end);
        if number.is_empty() || !number.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '.' | '-' | '+')) {
            return None;
        }
        let n: f64 = number.parse().ok()?;
        let scale = match (self.unit, unit.trim()) {
            (_, "") => 1.0,
            (Unit::Db, "db") | (Unit::Hz, "hz") | (Unit::Ms, "ms") | (Unit::Percent, "%") | (Unit::Ratio, ":1" | ": 1") => 1.0,
            (Unit::Hz, "k" | "khz") => 1000.0,
            (Unit::Ms, "s") => 1000.0,
            (Unit::Seconds, "s") => 1.0,
            (Unit::Seconds, "ms") => 0.001,
            (Unit::Semitones, "st") | (Unit::Cents, "ct") => 1.0,
            _ => return None,
        };
        let v = (n * scale) as f32;
        v.is_finite().then_some(v)
    }
}

/// Static description of a plugin.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct PluginInfo {
    pub id: &'static str,
    pub name: &'static str,
    /// At most 8 characters, for insert slots.
    pub short_name: &'static str,
    pub category: Category,
    pub params: &'static [ParamInfo],
    pub is_instrument: bool,
    /// Usable as an offline (AudioSuite-style) process.
    pub audiosuite: bool,
}

impl PluginInfo {
    /// What `param` is set to in a new insert, and by the factory default. A session's insert that lacks a parameter has
    /// its default instead, which can differ where a newer sound must not reach older songs.
    pub fn start(&self, param: &ParamInfo) -> f32 {
        let own = if self.id == plugins::eq::EQ1_INFO.id { plugins::eq::EQ1_START } else { &[] };
        own.iter().find(|(id, _)| *id == param.id).map_or(param.default, |(_, v)| *v)
    }

    /// Looks up a parameter description by id.
    pub fn param(&self, id: &str) -> Option<&'static ParamInfo> {
        self.params.iter().find(|p| p.id == id)
    }
}

/// The host's transport at the start of a block, for tempo-synced plugins.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Transport {
    pub playing: bool,
    pub recording: bool,
    /// Quarter notes per minute.
    pub tempo: f64,
    pub numerator: u32,
    pub denominator: u32,
    /// Timeline position.
    pub samples: i64,
    pub seconds: f64,
    pub quarters: f64,
    /// Start of the current bar, in quarter notes, and its number (0 for the first bar).
    pub bar_start: f64,
    pub bar: i64,
}

/// Whether a parameter target was admitted by the plugin setter.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ParamAdmission {
    /// Accepted now or queued for later processing.
    Accepted,
    /// This target is valid, but the host's queue is temporarily full.
    Retry,
    /// This ID/target cannot be admitted. Retry only after a new target or instance.
    Rejected,
}

/// One output bus a plugin renders, for multi-out instruments routing their
/// auxiliary outs onto other tracks. `output_buses()[0]` is the main output the
/// hosting track's channel already carries.
#[derive(Debug, Clone, PartialEq)]
pub struct OutputBus {
    /// The plugin's name for the bus ("Out 2", "Kick"…), falling back to "Out N".
    pub name: String,
    /// Channels the bus carries.
    pub channels: usize,
}

/// Values to return to after automation. Allocated with the state reader on the control thread.
/// The mixer publishes a finite value before the first lane write and clears it on release.
#[derive(Clone, Default)]
pub struct AutomationBases {
    values: std::sync::Arc<[std::sync::atomic::AtomicU32]>,
    /// How many times a value was published or cleared, so a hold that began and ended between two
    /// looks still shows (wrapping).
    changes: std::sync::Arc<std::sync::atomic::AtomicU32>,
}

impl AutomationBases {
    pub fn new(count: usize) -> Self {
        Self { values: (0..count).map(|_| std::sync::atomic::AtomicU32::new(f32::NAN.to_bits())).collect(), changes: Default::default() }
    }
    pub fn set(&self, index: usize, base: Option<f32>) {
        if let Some(value) = self.values.get(index) {
            value.store(base.unwrap_or(f32::NAN).to_bits(), std::sync::atomic::Ordering::Release);
            self.changes.fetch_add(1, std::sync::atomic::Ordering::Release);
        }
    }
    pub fn get(&self, index: usize) -> Option<f32> {
        let value = f32::from_bits(self.values.get(index)?.load(std::sync::atomic::Ordering::Acquire));
        value.is_finite().then_some(value)
    }
    /// Changes so far: the same number before and after a read means no hold began or ended between.
    pub fn changes(&self) -> u32 {
        self.changes.load(std::sync::atomic::Ordering::Acquire)
    }
}

/// A realtime audio processor or instrument.
///
/// Contract: `process` never allocates or panics. It processes `min(frames, io[c].len())` frames
/// of at most the channel count given to `prepare`; extra channels are left untouched.
/// Instruments replace the buffer contents with their output.
///
/// The mixer runs a built-in plugin in several short `process` calls where its automation moves,
/// after one `set_transport` and one set of note events for the whole block: a built-in
/// instrument keeps the events past `frames` for the calls after it.
pub trait Plugin: Send {
    /// Shared only with this instance's state reader, when it has one.
    fn automation_bases(&mut self) -> Option<&mut AutomationBases> {
        None
    }
    /// Publish before driving a lane. Queued hosts may defer clearing until the
    /// plugin has consumed the value restoring its own setting.
    fn publish_automation_base(&mut self, index: usize, value: Option<f32>) {
        if let Some(bases) = self.automation_bases() {
            bases.set(index, value);
        }
    }
    fn info(&self) -> &'static PluginInfo;
    fn prepare(&mut self, sample_rate: f32, max_block: usize, channels: usize);
    /// Whether the last `prepare` left it able to play. A hosted plugin that didn't start, or not with this many
    /// channels, passes audio through or, as an instrument, is silent.
    fn is_ready(&self) -> bool {
        true
    }
    /// The plugin renders offline (a bounce: faster or slower than realtime, no deadline) rather
    /// than in realtime. Hosted plugins pass it on (VST3 `processMode`, CLAP `clap.render`, Audio
    /// Unit `OfflineRender`): some use better algorithms then, or wait for what they load instead
    /// of playing on without it.
    /// Called before `prepare`; plugins are realtime until told otherwise.
    fn set_offline(&mut self, _offline: bool) {}
    /// Drops what the plugin reported so far, so that the values it starts with come after its next
    /// block, as if none had run: the silent one that starts it isn't playback.
    fn forget_start(&mut self) {}
    fn reset(&mut self);
    /// Called instead of `reset` before the first block after some that went past the plugin (a
    /// bypass): what it holds of the sound is old. A compressor or gate keeps the gain it holds, so
    /// it does not come back wide open.
    fn resume(&mut self) {
        self.reset();
    }
    /// Takes in the edits passed on by [`PluginEditor::pass_on`] when no block is asked for (stopped),
    /// so a state read then has them. Realtime-safe. True when it had to start the plugin to do so
    /// (as [`Plugin::start_ahead`] does): the caller counts that as the start for its callback.
    fn flush_edits(&mut self) -> bool {
        false
    }
    /// While the transport is stopped, on the audio thread: does now what the first `process` after
    /// a `reset` would do before it plays, so that the block does not have to. True when there was
    /// something to do.
    fn start_ahead(&mut self) -> bool {
        false
    }
    /// Sets a parameter (clamped into range; NaN becomes the default).
    /// Returns `false` if the ID is unknown or the setter refuses the target.
    /// Acceptance does not mean later processing has consumed the target.
    fn set_param(&mut self, id: &str, value: f32) -> bool;
    /// Setters with bounded queues override this to tell backpressure from rejection.
    /// Synchronous setters (including Audio Units) have no host queue to drain.
    fn admit_param(&mut self, id: &str, value: f32) -> ParamAdmission {
        if self.set_param(id, value) { ParamAdmission::Accepted } else { ParamAdmission::Rejected }
    }
    /// Can a state capture rely on the last silent processing block? A queued host
    /// that retains targets on a failed process must also check its queue.
    fn restored_params_applied(&self) -> bool {
        self.is_ready()
    }
    /// Whether the plugin has every value given to `set_param`: a hosted one gets them with the
    /// next block it processes. Called on the audio thread.
    fn has_params_set(&self) -> bool {
        true
    }
    /// Whether MIDI can have moved the parameter at `index` of [`PluginInfo::params`] since
    /// `set_param` or a state last gave it a value. Called on the audio thread.
    fn moved_by_midi(&self, _index: usize) -> bool {
        false
    }
    /// [`Plugin::admit_param`] for the value the session stored for the parameter, when the plugin
    /// is first given its stored parameters. A plugin may skip a value that is its own untouched
    /// default: a stored value is not a choice. Values that are chosen now (an edit, a reset or
    /// automation) go through `admit_param` (or `set_param`), which always apply them.
    fn admit_restored_param(&mut self, id: &str, value: f32) -> ParamAdmission {
        self.admit_param(id, value)
    }
    fn param(&self, id: &str) -> Option<f32>;
    /// Whether the plugin takes values inside a block ([`Plugin::admit_param_at`]). The mixer runs a
    /// built-in plugin in short calls instead, and gives any other one value a block.
    fn takes_points(&self) -> bool {
        false
    }
    /// Sets a parameter from sample `offset` of the next block on, like [`Plugin::admit_param`]. Offsets
    /// don't go back between two `process` calls.
    fn admit_param_at(&mut self, _offset: usize, id: &str, value: f32) -> ParamAdmission {
        self.admit_param(id, value)
    }
    /// The plugin's own text for a parameter value (SoundCraft units); `None` means format it
    /// with [`ParamInfo::format`]. Call it on the main thread, as the plugin formats expect:
    /// the CLAP host answers `None` on any other thread.
    fn value_text(&mut self, _id: &str, _value: f32) -> Option<String> {
        None
    }
    /// Parses the plugin's own text into a parameter value in SoundCraft units. Threading as
    /// for [`Plugin::value_text`]. `text` is hostile input: the hosts refuse an embedded NUL and
    /// more than 256 Unicode scalars before it crosses FFI (VST3 also refuses text that does not
    /// fit its 128-unit UTF-16 string).
    fn value_from_text(&mut self, _id: &str, _text: &str) -> Option<f32> {
        None
    }
    /// In-place processing of `channels` planar buffers each `frames` long.
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize);
    /// Every output bus the plugin renders (`[0]` is the main output). Empty when the
    /// plugin has only its main out or cannot report its buses.
    fn output_buses(&self) -> &[OutputBus] {
        &[]
    }
    /// Activates or suspends output `bus` (indexed like `output_buses`). Plugins render
    /// inactive auxiliary buses as silence; a host activates one only while a route
    /// reads it. `prepare` resets every auxiliary bus to inactive.
    ///
    /// Called on the audio thread. A plugin that can only switch its buses while it is stopped (VST3) has them all on
    /// from `prepare` on and ignores this.
    fn set_output_bus_active(&mut self, _bus: usize, _active: bool) {}
    /// Copies rendered audio from output `bus` (indexed like `output_buses`) into `dst`
    /// planar channels after `process`, on the audio thread; `dst[c].len() >= frames`.
    /// Never allocates; out-of-range `bus` does nothing.
    fn tap_output(&self, _bus: usize, _dst: &mut [Vec<f32>], _frames: usize) {}
    /// Lets a hosted plugin apply and report parameter changes it asked for (CLAP
    /// `host.params.request_flush`: typically an edit in its own editor) when it is not being
    /// processed: the transport is stopped, or the plugin is bypassed or inactive. The host does
    /// not call it after `process` in the same audio callback. Audio thread only, at most once per
    /// audio callback; must not allocate, block or produce audio. A hosted plugin that did not ask
    /// for anything is not called. The default does nothing (built-ins have no editor edits to
    /// flush).
    fn flush(&mut self) {}
    /// Processing latency in samples (for delay compensation).
    fn latency(&self) -> usize {
        0
    }
    /// The parameters that change [`Plugin::latency`]. Under automation the mixer moves them only
    /// between blocks, where delay compensation can follow.
    fn latency_params(&self) -> &'static [&'static str] {
        &[]
    }
    /// Main-thread time between blocks, for hosted plugins: runs the callbacks the plugin asked
    /// for, restarts it when it asked to, reads its latency again (some plugins only know it
    /// once they have processed), and delivers queued plugin-internal messages (VST3
    /// component↔controller traffic — #1358). Offline renders call it once before the first
    /// block and again after every block, the last one included; the realtime audio thread never does.
    ///
    /// For implementors: it runs between two `process` calls, on the thread that owns the instance,
    /// so it may allocate, block and re-activate the plugin, and it may change what `latency()`
    /// reports; callers read `latency()` again afterwards.
    fn idle(&mut self) {}
    /// How many times [`Plugin::idle`] has restarted the plugin (CLAP) and left it running; a
    /// restart that failed does not count. It starts anew each time.
    fn restarts(&self) -> usize {
        0
    }
    /// How long the output keeps ringing after the input stops, in samples.
    fn tail_samples(&self) -> usize {
        0
    }
    /// Gain reduction in dB for metering (a non-negative amount); 0 for non-dynamics plugins.
    fn gain_reduction_db(&self) -> f32 {
        0.0
    }
    /// The least of it within the last block: a gate that opened for less than a block says so only here.
    fn least_gain_reduction_db(&self) -> f32 {
        self.gain_reduction_db()
    }
    /// The transport for the next block, given before `process`.
    fn set_transport(&mut self, _transport: &Transport) {}
    /// Instruments: a SysEx message at a sample offset within the next block, in order with the notes and controllers
    /// given at that offset. `message` gives its bytes in one or more parts, F0 and F7 included. The built-in
    /// instruments know none.
    fn sysex(&mut self, _offset: usize, _message: &mut dyn Iterator<Item = &[u8]>) {}
    /// Instruments: note events at sample offsets within the next block.
    fn note_on(&mut self, _offset: usize, _note: u8, _velocity: u8) {}
    fn note_off(&mut self, _offset: usize, _note: u8) {}
    /// Channel-aware instrument events (MIDI channels 0–15). Built-in instruments keep their
    /// existing single-part behavior; hosted instruments override these to preserve channels.
    fn note_on_channel(&mut self, offset: usize, channel: u8, note: u8, velocity: u8) {
        if channel < 16 {
            self.note_on(offset, note, velocity);
        }
    }
    fn note_off_channel(&mut self, offset: usize, channel: u8, note: u8) {
        if channel < 16 {
            self.note_off(offset, note);
        }
    }
    /// Instruments: any other MIDI 1.0 channel message (control change, pitch bend, pressure,
    /// program change) at a sample offset within the next block.
    fn midi(&mut self, _offset: usize, _msg: [u8; 3]) {}
    fn all_notes_off(&mut self) {}
    /// Sample-playing instruments (the Sampler): the recorded audio to play, `None` to clear it.
    /// `false` when the plugin does not play samples. Does not allocate; sounding voices stop.
    /// The previous sample is dropped here, so hosts keep their own reference to it (the
    /// session's source pool does) to keep deallocation off the audio thread.
    fn set_sample(&mut self, _sample: Option<Arc<dyn SampleSource>>) -> bool {
        false
    }
    /// Effects that play an impulse response (the Convolution Reverb): the recorded response to
    /// play, `None` to play none. `false` when the plugin plays no impulse response. Allocates and
    /// transforms the response, so it is for the thread that makes and prepares plugins, never for
    /// steady-state audio processing. The response is copied: the caller's stays its own.
    fn load_impulse(&mut self, _impulse: Option<&dyn SampleSource>) -> bool {
        false
    }
    /// The plugin's complete internal state as an opaque blob (third-party plugins), as its
    /// [`Plugin::state_reader`] reads it. `None` when the plugin has no state beyond its
    /// parameters (built-ins) or the plugin refused. May allocate: never call it in steady-state
    /// audio processing.
    fn save_state(&mut self) -> Option<Vec<u8>> {
        self.state_reader()?.save_state()
    }
    /// Restores a blob from [`Plugin::save_state`]. `false` if unsupported or the plugin rejected
    /// it (the plugin keeps working with its previous state). The data is hostile input.
    fn load_state(&mut self, _data: &[u8]) -> bool {
        false
    }
    /// Opens the plugin's own editor window (GUI). Main (UI) thread only.
    fn open_editor(&mut self) -> Result<(), String> {
        Err("no editor".into())
    }
    /// Closes the editor opened with [`Plugin::open_editor`] (no-op when none is open).
    fn close_editor(&mut self) {}
    /// A handle to this instance's editor that can be used on the UI thread while the instance
    /// itself is processing on the audio thread (`None` when there is nothing to drive from there;
    /// a handle whose [`PluginEditor::has_window`] is false is for a plugin without an editor). The
    /// handle stays valid after the instance is dropped (its calls then do nothing).
    fn editor(&mut self) -> Option<Box<dyn PluginEditor>> {
        None
    }
    /// Reads this instance's state from the UI thread (`None` when it has no state of its own).
    fn state_reader(&mut self) -> Option<Box<dyn PluginStateReader>> {
        None
    }
}

/// A plugin's editor (GUI), driven from the main (UI) thread. Obtained from
/// [`Plugin::editor`]; the plugin instance may meanwhile run on the audio thread (plugin formats
/// allow GUI calls on the main thread concurrently with processing on the audio thread).
pub trait PluginEditor: Send {
    /// Opens (or raises) the editor window. Main thread only; an error says why it can't.
    fn open(&mut self) -> Result<(), String>;
    /// Closes the editor window.
    fn close(&mut self);
    fn is_open(&self) -> bool;
    /// Whether the last [`PluginEditor::open`] is known to have put the plugin's editor in its window.
    /// `false` when the window is open but the plugin said it could not show its editor there (CLAP
    /// plugins made with nih-plug say so also when it shows): what the user sees may be an empty
    /// window, so that opening says nothing about the user having had a chance to edit.
    fn shown_confirmed(&self) -> bool {
        true
    }
    /// Hides the open editor window for a while (`true`), or shows it again (`false`) without
    /// giving it the keyboard. It stays open meanwhile, and saying the same twice does nothing. For
    /// windows the system keeps above SoundCraft's, which would cover a question asked there; an
    /// editor whose window can go behind SoundCraft's ignores it. Main thread only.
    fn set_aside(&mut self, _aside: bool) {}
    /// Where the editor goes: inside a window of SoundCraft's (`Some`), or in a window of its own. The next
    /// [`PluginEditor::open`] opens it there; one that is open inside a window follows a changed place. An
    /// editor that can't be inside another window ignores it, see [`PluginEditor::docked`]. Close the
    /// editor before that window goes away. Main thread only.
    fn dock(&mut self, _dock: Option<&Dock>) {}
    /// The open editor's size inside SoundCraft's window; `None` while it is in a window of its own.
    fn docked(&self) -> Option<Docked> {
        None
    }
    /// Offers the docked editor another size, in pixels. It may settle on a different one.
    fn resize_docked(&mut self, _width: u32, _height: u32) {}
    /// Call every UI frame while the handle exists, not only while [`PluginEditor::is_open`]:
    /// gives a playing plugin its main-thread time (the callbacks and restarts it asked for, after
    /// which [`Plugin::latency`] may differ), services the plugin's GUI requests, notices a window the user closed, finishes a close
    /// that had to wait for a plugin call to return (the editor reads as closed meanwhile), and
    /// returns parameter edits made in the editor as `(param id, value)` in SoundCraft units (ids
    /// and ranges of [`PluginInfo::params`]).
    fn idle(&mut self) -> Vec<(String, f32)>;
    /// The parameters someone is moving in the editor now, and those let go since the last call.
    /// Call after [`Self::idle`]. Automation is recorded from these: a value the plugin changes by
    /// itself is reported by `idle` only. An editor that can't tell the two apart (an Audio Unit's,
    /// for now) returns none.
    fn gestures(&mut self) -> Vec<ParamGesture> {
        Vec::new()
    }
    /// Lets the open window run its timers and paint, where the system gives a plugin's window no time
    /// of its own while SoundCraft is busy (Windows). This is the plugin's own drawing and can take
    /// long, so open windows take turns at it: call it often, but not for every window every UI frame.
    /// Main thread only.
    fn service_window(&mut self) {}
    /// True once after the plugin said its state changed in a way its parameters don't show
    /// (CLAP `state.mark_dirty`), so the session stores the new state.
    fn state_changed(&mut self) -> bool {
        false
    }
    /// Tells the editor that a parameter changed elsewhere (generic editor, automation), so the
    /// GUI shows it. Values are in SoundCraft units.
    fn set_param(&mut self, _id: &str, _value: f32) {}
    /// Passes an edit [`PluginEditor::idle`] reported on to the processing instance, for one the
    /// session doesn't store. Only for a plugin whose window tells nobody but the host (VST3).
    fn pass_on(&mut self, _id: &str, _value: f32) {}
    /// Whether [`Self::set_param`] reaches what the editor shows. An editor that only shows the
    /// processing instance's values (CLAP) can't be told a value from here.
    fn shows_host_values(&self) -> bool {
        false
    }
    /// Whether edits reach [`Self::idle`] only with the next processed block (CLAP), which can be long
    /// after they were made, and after the editor closed, while nothing plays.
    fn edits_come_with_a_block(&self) -> bool {
        false
    }
    /// Where [`Self::edits_come_with_a_block`]: how many blocks have run since the plugin was loaded,
    /// playing or for a monitored input. A bypassed plugin gets none.
    fn blocks_run(&self) -> u64 {
        1
    }
    /// Where [`Self::edits_come_with_a_block`]: every parameter's current value on the live instance,
    /// as `(param id, value)` in SoundCraft units. Main thread only; empty when it can't be read.
    fn values(&self) -> Vec<(String, f32)> {
        Vec::new()
    }
    /// The plugin's own text for a parameter value (SoundCraft units) when SoundCraft's
    /// [`ParamInfo::format`] would be wrong for it. Main thread only; `None` means "format it
    /// yourself".
    fn value_text(&mut self, _id: &str, _value: f32) -> Option<String> {
        None
    }
    /// The open editor window's pixels, for the plugin's thumbnail. Main thread only. An error
    /// says why not: no window open, or capturing isn't supported on this system yet.
    fn capture(&mut self) -> Result<EditorImage, String> {
        Err(CAPTURE_UNSUPPORTED.into())
    }
    /// Parses the plugin's own text for a parameter into a value in SoundCraft units. Main thread
    /// only; `None` means the text is not a value of that parameter (or the instance is gone).
    fn value_from_text(&mut self, _id: &str, _text: &str) -> Option<f32> {
        None
    }
    /// The parameter's current value on the live instance, in SoundCraft units. Main thread only;
    /// `None` when the instance is gone or the id is unknown.
    fn param(&self, _id: &str) -> Option<f32> {
        None
    }
    /// Whether this handle can open a window. Handles without one (an Audio Unit without a Cocoa
    /// view, a CLAP plugin without a GUI, a VST3 plugin without a controller or one that gave no
    /// view when asked to open) return false so the UI does not offer an editor button.
    fn has_window(&self) -> bool {
        true
    }
    /// Tells the plugin the name of the track it sits on (VST3 `IInfoListener`, CLAP
    /// `clap.track-info`), which some plugins show, and puts it in the editor window's title
    /// ([`editor_title`]). Main thread only; call it again when the track is renamed.
    fn set_track_name(&mut self, _name: &str) {}
}

/// A place for a plugin's editor inside a window of SoundCraft's, in that window's pixels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dock {
    /// The window, as the system names it: an `HWND`, or an X11 window id.
    pub window: usize,
    /// The app's main window, which `window` stays in front of. 0 for none.
    pub owner: usize,
    pub x: i32,
    pub y: i32,
    /// Parts of the editor that something of SoundCraft's covers, such as an open menu: left, top, right and
    /// bottom, from the editor's own corner. The editor isn't shown there.
    pub covered: Vec<[i32; 4]>,
}

/// An editor inside a window of SoundCraft's: its size in pixels, and whether it takes another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Docked {
    pub width: u32,
    pub height: u32,
    pub resizable: bool,
}

/// The title of a plugin's editor window: the track's name, then the plugin's, so several open
/// editors of one plugin can be told apart. Just the plugin's name without a track name. NULs in
/// the track's name are left out: a plugin or system that takes the title as a C string can't have them.
pub fn editor_title(plugin: &str, track: Option<&str>) -> String {
    let track = track.unwrap_or_default().replace('\0', "");
    match track.trim() {
        "" => plugin.to_string(),
        t => format!("{t} — {plugin}"),
    }
}

/// Why [`PluginEditor::capture`] gives no picture on a system that can't capture plugin windows.
pub const CAPTURE_UNSUPPORTED: &str = "capturing a plugin window isn't supported on this system yet";

/// A plugin editor window's pixels: `width` × `height` RGBA, top row first, opaque.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Reads a plugin's state on the main (UI) thread while the instance processes on the audio
/// thread, as plugin formats allow. Obtained from [`Plugin::state_reader`]; closures are readers.
pub trait PluginStateReader: Send {
    /// What [`Plugin::save_state`] would return; `None` once the instance is gone.
    fn save_state(&mut self) -> Option<Vec<u8>>;
    /// As [`Self::save_state`]: where the mixer holds a parameter under a lane the insert doesn't store, the state
    /// holds the value to return to, not the lane's. A reader that can't tell, or can't make that, gives what
    /// [`Self::save_state`] gives. It can take long (it may make another instance), so it doesn't belong on the
    /// window's thread. `None` when the instance is gone or a hold began or ended while it read.
    fn save_base_state(&mut self) -> Option<Vec<u8>> {
        self.save_state()
    }
}

impl<F: FnMut() -> Option<Vec<u8>> + Send> PluginStateReader for F {
    fn save_state(&mut self) -> Option<Vec<u8>> {
        self()
    }
}

/// Recorded audio a sample-playing instrument reads: planar `f32` at its own sample rate (the
/// instrument converts rates as it plays). Implementations must be cheap to read from the audio
/// thread: no locks, no I/O.
pub trait SampleSource: Send + Sync {
    /// Sample rate of the audio in Hz.
    fn sample_rate(&self) -> f32;
    fn num_channels(&self) -> usize;
    /// One channel's frames (`None` past the last channel).
    fn channel(&self, ch: usize) -> Option<&[f32]>;
    /// Frames per channel (the shortest channel, so every index below it is readable).
    fn frames(&self) -> usize {
        (0..self.num_channels()).filter_map(|c| self.channel(c)).map(<[f32]>::len).min().unwrap_or(0)
    }
}

/// A sample held in memory (tests, generated audio).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SampleBuffer {
    pub sample_rate: f32,
    pub channels: Vec<Vec<f32>>,
}

impl SampleSource for SampleBuffer {
    fn sample_rate(&self) -> f32 {
        self.sample_rate
    }
    fn num_channels(&self) -> usize {
        self.channels.len()
    }
    fn channel(&self, ch: usize) -> Option<&[f32]> {
        self.channels.get(ch).map(Vec::as_slice)
    }
}

/// The plugin registry.
pub fn plugins() -> &'static [&'static PluginInfo] {
    plugins::REGISTRY
}

/// Creates a plugin by id, prepared for 48 kHz stereo with 1024-frame blocks.
/// Hosts should call `prepare` again with their real settings.
pub fn create(id: &str) -> Option<Box<dyn Plugin>> {
    let mut p = plugins::instantiate(id)?;
    p.prepare(48_000.0, 1024, 2);
    Some(p)
}

/// Looks up a plugin description by id.
pub fn plugin_info(id: &str) -> Option<&'static PluginInfo> {
    plugins::REGISTRY.iter().copied().find(|i| i.id == id)
}

/// Whether a plugin makes sound instead of processing its input (it ignores the input).
pub fn is_generator(id: &str) -> bool {
    id == "signal_generator"
}

/// Whether a built-in plugin plays a file that an insert keeps as the plugin's state ([`Plugin::load_state`]).
pub fn keeps_file(id: &str) -> bool {
    id == plugins::captured_amp::INFO.id
}

/// Silence floor used by the dB helpers.
pub const MIN_DB: f32 = -144.0;

/// Converts decibels to linear gain. Anything at or below -144 dB (or NaN) is silence.
pub fn db_to_gain(db: f32) -> f32 {
    if db.is_nan() || db <= MIN_DB { 0.0 } else { 10f32.powf(db.min(200.0) / 20.0) }
}

/// Converts linear gain (sign ignored) to decibels, floored at -144 dB.
pub fn gain_to_db(g: f32) -> f32 {
    let a = g.abs();
    if a.is_nan() {
        return MIN_DB;
    }
    if a.is_infinite() {
        return f32::MAX;
    }
    (20.0 * a.log10()).max(MIN_DB)
}

/// MIDI note number to frequency in Hz (equal temperament, A4 = note 69 = 440 Hz).
pub fn midi_to_hz(note: f64) -> f64 {
    440.0 * 2f64.powf((note - 69.0) / 12.0)
}

#[cfg(test)]
mod trait_default_tests {
    use super::*;

    /// One left out would slip out of delay compensation inside a block.
    #[test]
    fn built_ins_name_every_parameter_that_changes_their_latency() {
        for info in plugins() {
            for param in info.params {
                let mut p = create(info.id).unwrap();
                p.prepare(48_000.0, 512, 2);
                let mut latency = |v| {
                    p.set_param(param.id, v);
                    p.process(&mut vec![vec![0.0; 512]; 2], 512);
                    p.latency()
                };
                let changes = latency(param.min) != latency(param.max);
                assert_eq!(changes, p.latency_params().contains(&param.id), "{} {}", info.id, param.id);
            }
        }
    }

    #[test]
    fn built_ins_have_no_state_or_editor() {
        for info in plugins() {
            let mut p = create(info.id).unwrap();
            assert!(p.save_state().is_none(), "{}", info.id);
            assert!(!p.load_state(b"anything"), "{}", info.id);
            assert!(p.open_editor().is_err(), "{}", info.id);
            p.close_editor();
            assert!(p.editor().is_none(), "{}", info.id);
        }
    }

    #[test]
    fn only_the_sampler_takes_samples() {
        for info in plugins() {
            let mut p = create(info.id).unwrap();
            let s: Arc<dyn SampleSource> = Arc::new(SampleBuffer { sample_rate: 48_000.0, channels: vec![vec![0.0; 16]] });
            assert_eq!(p.set_sample(Some(s)), info.id == "sampler", "{}", info.id);
            assert_eq!(p.set_sample(None), info.id == "sampler", "{}", info.id);
        }
    }

    #[test]
    fn an_editor_title_names_the_track_without_its_nuls() {
        assert_eq!(editor_title("Gain", None), "Gain");
        assert_eq!(editor_title("Gain", Some(" Kick ")), "Kick — Gain");
        assert_eq!(editor_title("Gain", Some("Ki\0ck\0")), "Kick — Gain");
        assert_eq!(editor_title("Gain", Some("\0 \0")), "Gain", "nothing is left of the name");
    }

    #[test]
    fn sample_buffer_frames_is_the_shortest_channel() {
        let s = SampleBuffer { sample_rate: 44_100.0, channels: vec![vec![0.0; 10], vec![0.0; 7]] };
        assert_eq!(s.frames(), 7);
        assert_eq!(SampleBuffer::default().frames(), 0);
    }
}
