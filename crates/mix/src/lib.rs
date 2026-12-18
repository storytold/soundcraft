//! The SoundCraft mix engine.
//!
//! [`MixEngine::render`] produces one block of the main output for a session at a timeline
//! position: clips (with clip gain and fades) → trim/phase → inserts → pre-fader sends → fader and
//! mute (with automation) → pan → post-fader sends → busses → aux inputs → main → master faders.
//! During playback it also mixes the session's named output paths into their hardware channels
//! ([`MixEngine::hardware_output`]).
//! The same code drives realtime playback and offline bounces, so what you hear on the main path
//! is what a bounce of the main mix gets. That bounce takes the main path as its source, so it
//! leaves out what is routed to other output paths, even one sharing the main path's channels.
//! Steady-state rendering does not allocate.
//!
//! ## Surround
//! The main mix has the format of the session's main output path ([`Session::main_format`]:
//! stereo by default, up to 16 channels such as 7.1.4 or 9.1.6) and every bus has its own format.
//! Channels are in SMPTE / WAV order (L R C LFE Ls Rs …, see
//! [`ChannelFormat::speakers`](soundcraft_model::ChannelFormat::speakers)). Routing a strip into a
//! destination builds a gain matrix per block:
//! - mono/stereo sources into a stereo destination use the stereo pan exactly as before;
//! - into a multichannel destination they use the track's [`SurroundPan`] (pairwise
//!   constant-power panner over the speaker layout, see `soundcraft_dsp::pan::surround_gains`),
//!   or go to L/R with the stereo pan when the track has no surround pan;
//! - sources whose format equals the destination's pass straight through, channel for channel;
//! - other multichannel sources fold to stereo with ITU-R BS.775 coefficients (C and surrounds at
//!   -3 dB, LFE dropped), or map speaker by speaker into other multichannel layouts.
//!
//! ## Plugin instances and threads
//! [`MixEngine::sync`] brings plugin instances in line with the session. Built-in plugins are
//! cheap (allocation only) and are always created there, on whichever thread renders. Hosted
//! third-party plugins (`clap:` / `vst3:` ids, see [`is_third_party`]) are expensive and have
//! main-thread rules, so a realtime host keeps them off the audio thread:
//! - with [`MixEngine::set_external_instances`]`(true)` (realtime playback), `sync` never creates a
//!   third-party plugin. The host's control (UI) thread creates them with [`create_instance`] from
//!   [`instance_specs`] (restoring each insert's stored [`Insert::state`] and calling `prepare`
//!   there), and hands them over with [`MixEngine::adopt`]; `sync` then moves the matching one
//!   into its slot. A slot whose instance has not arrived yet passes audio through.
//! - every instance `sync` replaces or removes (built-in or not) goes to a retired list instead of
//!   being dropped; the host takes it with [`MixEngine::take_retired`] and drops it on the control
//!   thread, so plugin destruction never runs on the audio thread either.
//! - without external instances (the default: offline [`render_range`], bounces, tests) `sync`
//!   creates third-party plugins itself, synchronously, restores their stored state before the
//!   first `process`, and drops retired instances at the end of `sync`.
//!
//! An instance starts from its stored state; the insert's parameter values are then applied on
//! top before the first block (the session's values are kept in step with the plugin, including
//! edits made in its own editor, so both agree; the state carries everything else). A host reads
//! states back for saving through each instance's [`Plugin::state_reader`], on its UI thread.
//!
//! A built-in instrument's parameter values are applied the same way. A sample-playing
//! instrument (the Sampler) is handed the decoded audio of its insert's
//! [`Insert::sample`] source straight from the session's pool, shared and never copied.
//!
//! [`Insert::state`]: soundcraft_model::Insert::state
//! [`Insert::sample`]: soundcraft_model::Insert::sample
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use soundcraft_dsp::pan::{PanLaw, SpeakerPos, SurroundParams, gains};
use soundcraft_dsp::{Plugin, SampleSource, Transport, db_to_gain};
use soundcraft_midi::CtrlKind;
use soundcraft_model::{
    AutoParam, BusId, ChannelFormat, Clip, ClipContent, Route, Session, SourceAudio, Speaker, SurroundPan, Track, TrackId, TrackKind,
};
use soundcraft_time::{Range, Samples, TICKS_PER_QUARTER};
use std::collections::HashMap;
use std::ops::Bound;
use std::sync::Arc;

mod automation;
mod clips;
mod instances;
mod live_midi;
mod meter;
mod midi;
mod offline;
mod pan;
mod routing;
mod send_automation;
#[cfg(not(target_arch = "wasm32"))]
mod stream;
#[cfg(target_arch = "wasm32")]
#[path = "stream_wasm.rs"]
mod stream;
mod strip;
mod threads;

use automation::{copy_with_gain, pan_at, pan_segment, send_level, transport_at, volume_level};
pub use instances::{INSTRUMENT_SLOT, InstanceSpec, NewInstance, PluginFailures, PreparedInstance, create_instance, instance_specs, is_third_party};
pub use live_midi::{LiveMidi, MAX_MIDI_PORTS, MAX_OWNERS, MONITOR_ARMED_INPUT, MidiPorts, midi_port_bit, midi_thru, monitors_armed_input};
pub use meter::StripMeter;
use midi::sync_sample;
pub use midi::{delayed_tick, rtp_delay};
pub use offline::{
    MAX_RENDER_SAMPLES, RangeRender, fold_down_stereo, render_bus, render_clips, render_range, render_track_pre_fader, source_channels,
};
pub use pan::itu_stereo_fold;
use pan::{PanSpec, apply_matrix, apply_matrix_span, build_matrix};
pub use routing::solo_mutes;
use routing::{any_solo, processing_order, structure_fingerprint};
#[cfg(not(target_arch = "wasm32"))]
pub use stream::{MAX_STREAM_CHANNELS, open_streamed_audio, open_streamed_mono};
pub use stream::{
    OVERVIEW_FRAMES, STREAM_BLOCK, STREAM_CACHE_BLOCKS, StreamedAudio, cue_streams, open_streamed, open_streamed_until, read_failures,
    read_failures_by_source, read_failures_in, read_failures_since, registry_misses, source_frames, source_span, streamed, track_read_failures,
    whole,
};
use strip::{
    ArmedInput, Block, BusBuf, LiveInput, SlotCtx, Strip, apply_params, contain_failure, note_insert_latency, process_strip, strip_channels,
    strip_format,
};
#[cfg(test)]
use strip::{DelayLine, MAX_LATENCY};
use threads::run_strips;
pub use threads::{mark_audio_thread, on_audio_thread};

/// Top of the clip effects gain slider; a stored or wired gain is clamped to it (#884).
pub const CLIP_FX_MAX_GAIN_DB: f32 = 24.0;
/// Top of a send fader, the same +12 dB `AutoParam::SendLevel` ranges up to (#884).
pub const SEND_LEVEL_MAX_DB: f32 = 12.0;

/// Default (stereo) main mix width. The actual width is [`main_channels`].
pub const MAIN_CHANNELS: usize = 2;

/// Widest strip, bus or main mix (9.1.6 / 3rd-order Ambisonics). Wider formats are truncated.
pub const MAX_CHANNELS: usize = 16;
/// Bound realtime routing buffers and the session's physical channel addresses.
pub const MAX_HARDWARE_CHANNELS: usize = 1024;

/// Number of channels of a session's main mix.
pub fn main_channels(s: &Session) -> usize {
    s.main_format().channels().clamp(MAIN_CHANNELS, MAX_CHANNELS)
}

/// The device channel the main mix starts on in a stream of `channels`: its path's first channel,
/// or channel 0 when the main mix does not fit the device from there. Playback places the main
/// mix by this, and delay compensation finds the paths that share its channels by it.
pub fn main_first_channel(s: &Session, channels: usize) -> usize {
    let first = s.outputs.first().map_or(0, |path| usize::from(path.first_channel));
    if first + main_channels(s) <= channels { first } else { 0 }
}

/// The channel format a track's strip, and every insert on it, processes, given the main mix's
/// width ([`main_channels`]): a mono instrument renders in stereo, the master at the main width.
pub fn strip_processing_format(t: &Track, main_ch: usize) -> ChannelFormat {
    strip::strip_format(t, strip::strip_channels(t, main_ch))
}

/// Renders sessions. Keep one per playback stream; plugin state persists across blocks.
pub struct MixEngine {
    sample_rate: f32,
    max_block: usize,
    strips: HashMap<TrackId, Strip>,
    busses: HashMap<BusId, BusBuf>,
    main: Vec<Vec<f32>>,
    /// Independent hardware paths, indexed by physical channel. Empty for offline rendering.
    physical: Vec<Vec<f32>>,
    /// The device's output channels ([`MixEngine::set_hardware_channels`]); 0 for offline rendering.
    device_channels: usize,
    main_fmt: ChannelFormat,
    pub meters: HashMap<TrackId, StripMeter>,
    pub main_meter: StripMeter,
    pub pan_law: PanLaw,
    /// Last rendered position end (to detect seeks).
    last_end: Samples,
    /// Snapshot key of the session the strips/order were synced to.
    synced: (usize, usize, usize),
    order: Vec<usize>,
    /// Current total compensation delay (samples) of the main mix: the slowest track and aux
    /// returns, and the master faders' inserts.
    pub latency: usize,
    /// Delay already applied to audio written onto busses: the slowest track insert.
    /// A bus render drops this so the bus lines up with the timeline. The extra delay
    /// that lines direct outputs up with aux returns stays in `latency` and is removed
    /// only from the main mix.
    track_latency: usize,
    /// Busses an aux returns onto, and the latency of the slowest aux return: audio written onto
    /// such a bus waits for it, so a bounce of the bus drops it as well.
    aux_fed: Vec<BusId>,
    /// Named output paths (indices into `Session::outputs`) that share a physical channel with
    /// the main mix's path or with a path an aux returns onto, directly or through other such
    /// paths: tracks routed to one wait for the aux returns as the main mix does.
    aux_fed_outputs: Vec<usize>,
    /// Named output paths other than the main mix's that share a physical channel with it,
    /// directly or through other paths: what is routed to one waits for the master faders' inserts
    /// as well, as the main mix does.
    main_outputs: Vec<usize>,
    /// Scratch space for the two closures above.
    overlaps: Overlaps,
    /// Latency of the master faders' inserts.
    master_latency: usize,
    aux_latency: usize,
    /// Live input for the next block (planar), set by the audio host for input monitoring.
    pub input: Vec<Vec<f32>>,
    /// Live MIDI input for the next block, set by the audio host: record-enabled and
    /// input-monitored MIDI and instrument tracks play it. Keep its capacity; `render` only reads.
    pub midi: Vec<LiveMidi>,
    /// Names of the ports the events in `midi` come from (for tracks that listen to one device).
    pub midi_ports: Option<Arc<MidiPorts>>,
    /// Ports ([`midi_port_bit`]) whose events were dropped before this block, set by the audio
    /// host for one block: what they hold is released at its start, before `midi` is played.
    pub midi_lost: u64,
    /// Transport stopped: only monitored inputs sound (no clips).
    pub monitor_only: bool,
    /// Recording: plug-ins see a recording transport. Input-monitored tracks hear their input;
    /// record-armed tracks do too with Options > Monitor Input on Record-Enabled Tracks, and are
    /// silent where they record with it off (see `punch`).
    pub recording: bool,
    /// Recording into this range (a punch with pre/post-roll). Record-armed tracks play their clips
    /// before and after it and never the take it replaces inside it: with Options > Monitor Input
    /// on Record-Enabled Tracks on they hear their input there, to the sample; with it off their
    /// source is silent there and their input is only captured. Either way only the source is
    /// replaced: their inserts keep running, so reverb and delay tails from the pre-roll decay
    /// naturally into the punch. `None`: they hear their input for the whole
    /// recording with the option on, and are silent with it off (input captured, never the old take).
    pub punch: Option<Range>,
    /// Mix the metronome (Options > Click) into the output. Playback turns this on; offline renders
    /// (bounces, stems, exports) leave it off so the click is never printed into a file.
    pub metronome: bool,
    /// Third-party instances come from [`MixEngine::adopt`] instead of being created in `sync`.
    external: bool,
    /// An offline render: the plugins `sync` creates are told so ([`Plugin::set_offline`]).
    offline: bool,
    /// Instances handed over by the host, waiting for `sync` to place them.
    adopt: HashMap<(TrackId, usize), PreparedInstance>,
    /// Slots whose instance the host could not make again: `sync` takes the one they hold out of
    /// service instead of keeping it under a state it no longer has.
    unload: Vec<(TrackId, usize)>,
    /// Instances `sync` took out of service, for the host to drop (see [`MixEngine::take_retired`]).
    retired: Vec<Box<dyn Plugin>>,
    /// Ownership workspace reused for parallel strip processing.
    work: Vec<(usize, Strip)>,
}

impl MixEngine {
    pub fn new(sample_rate: f32, max_block: usize) -> Self {
        let max_block = max_block.clamp(16, 16_384);
        MixEngine {
            sample_rate: if sample_rate.is_finite() && sample_rate > 0.0 { sample_rate } else { 48_000.0 },
            max_block,
            strips: HashMap::new(),
            busses: HashMap::new(),
            main: vec![vec![0.0; max_block]; MAIN_CHANNELS],
            physical: Vec::new(),
            device_channels: 0,
            main_fmt: ChannelFormat::Stereo,
            meters: HashMap::new(),
            main_meter: StripMeter::default(),
            pan_law: PanLaw::Minus3,
            last_end: 0,
            synced: (0, 0, 0),
            order: Vec::new(),
            latency: 0,
            track_latency: 0,
            aux_fed: Vec::new(),
            aux_fed_outputs: Vec::new(),
            main_outputs: Vec::new(),
            overlaps: Overlaps::default(),
            master_latency: 0,
            aux_latency: 0,
            input: Vec::new(),
            midi: Vec::new(),
            midi_ports: None,
            midi_lost: 0,
            monitor_only: false,
            recording: false,
            punch: None,
            metronome: false,
            external: false,
            offline: false,
            adopt: HashMap::new(),
            unload: Vec::new(),
            retired: Vec::new(),
            work: Vec::new(),
        }
    }

    /// Realtime mode: third-party plugins are created by the host and handed over with
    /// [`MixEngine::adopt`] instead of being created in `sync` (see the crate docs).
    pub fn set_external_instances(&mut self, on: bool) {
        self.external = on;
    }

    /// Offline render (a bounce): plugins created from now on are told they render offline.
    pub fn set_offline(&mut self, on: bool) {
        self.offline = on;
    }

    /// Takes instances created off the audio thread; the next render's `sync` places them.
    /// An earlier instance waiting for the same slot is retired.
    pub fn adopt(&mut self, instances: Vec<PreparedInstance>) {
        for p in instances {
            if let Some(old) = self.adopt.insert((p.track, p.slot), p) {
                self.retired.push(old.plugin);
            }
        }
        // Force a re-sync so waiting slots pick their instance up.
        self.synced = (usize::MAX, usize::MAX, usize::MAX);
    }

    /// Slots the host was to give a new instance (a state given to them on purpose) but could not
    /// make one for: the next render's `sync` takes their current instance out of service, so the
    /// slot doesn't go on playing settings the session no longer holds. An instance still waiting
    /// for one of those slots (made for an earlier state the session no longer holds either) is
    /// retired with it; one adopted later takes the slot as usual.
    pub fn unload(&mut self, slots: Vec<(TrackId, usize)>) {
        if slots.is_empty() {
            return;
        }
        for k in &slots {
            if let Some(p) = self.adopt.remove(k) {
                self.retired.push(p.plugin);
            }
        }
        self.unload.extend_from_slice(&slots);
        self.synced = (usize::MAX, usize::MAX, usize::MAX);
    }

    /// Instances taken out of service since the last call (drop them off the audio thread).
    /// Does not allocate.
    pub fn take_retired(&mut self) -> Vec<Box<dyn Plugin>> {
        std::mem::take(&mut self.retired)
    }

    /// Every instance this engine holds (strips, instruments, clip effects excluded) plus the
    /// retired and waiting ones, leaving the engine empty: hand them to another thread to drop
    /// before replacing the engine.
    pub fn drain_plugins(&mut self) -> Vec<Box<dyn Plugin>> {
        let mut out = std::mem::take(&mut self.retired);
        for st in self.strips.values_mut() {
            out.extend(st.plugins.iter_mut().filter_map(Option::take).map(|s| s.plugin));
            out.extend(st.instrument.take().map(|s| s.plugin));
        }
        out.extend(self.adopt.drain().map(|(_, p)| p.plugin));
        self.synced = (usize::MAX, usize::MAX, usize::MAX);
        out
    }

    pub fn max_block(&self) -> usize {
        self.max_block
    }

    /// Reserve the device's output channels before the first audio block.
    pub fn set_hardware_channels(&mut self, channels: usize) {
        self.device_channels = channels;
        self.physical.resize_with(channels.min(MAX_HARDWARE_CHANNELS), || vec![0.0; self.max_block]);
    }

    /// The device's output channels, as given to [`MixEngine::set_hardware_channels`].
    pub fn hardware_channels(&self) -> usize {
        self.device_channels
    }

    pub fn hardware_output(&self) -> &[Vec<f32>] {
        &self.physical
    }

    pub fn clear_hardware_output(&mut self, frames: usize) {
        for channel in &mut self.physical {
            channel.iter_mut().take(frames).for_each(|sample| *sample = 0.0);
        }
    }

    /// Format of the main mix as of the last sync.
    pub fn main_format(&self) -> ChannelFormat {
        self.main_fmt
    }

    /// Channels of the main mix as of the last sync.
    pub fn main_channels(&self) -> usize {
        self.main.len()
    }

    /// Reset all plugin state (on stop / seek).
    pub fn reset(&mut self) {
        for s in self.strips.values_mut() {
            for p in s.plugins.iter_mut().flatten() {
                p.plugin.reset();
                if p.failed && !p.retried {
                    p.failed = false;
                    p.retried = true;
                }
            }
            if let Some(i) = &mut s.instrument {
                i.plugin.all_notes_off();
                i.plugin.reset();
                if i.failed && !i.retried {
                    i.failed = false;
                    i.retried = true;
                }
            }
            s.held.clear();
            s.chase = true;
            s.fader_db = None;
            s.live.clear();
            s.align.clear();
            s.align_pre.clear();
            s.out_extra.clear();
            s.send_extra.iter_mut().for_each(strip::DelayLine::clear);
            for fx in s.clip_fx.values_mut() {
                fx.reset();
            }
        }
        // Zeroed in place: rebuilding the entries would allocate on the audio thread at every
        // play, stop and locate.
        self.meters.values_mut().for_each(StripMeter::reset_levels);
        self.main_meter.reset_levels();
    }

    /// Rendering pauses (stopped, nothing monitored): drop the live input still in the delay
    /// compensation of the tracks that were hearing it, so monitoring that starts again does not
    /// replay it. Only those tracks: the rest keep their state. Zeroed in place, no allocation.
    pub fn forget_live_input(&mut self) {
        for s in self.strips.values_mut().filter(|s| s.listening) {
            s.forget_delay();
            s.listening = false;
        }
    }

    /// [`MixEngine::reset`], then prepares the hosted plugins again: their own `reset` may keep
    /// audio (a VST3 processor that ignores leaving the processing state keeps its tail), and
    /// activating them again clears it.
    /// Offline only: plugins allocate when they activate.
    pub(crate) fn reset_and_reprepare(&mut self) {
        self.reset();
        let (sr, mb) = (self.sample_rate, self.max_block);
        for s in self.strips.values_mut() {
            for p in s.plugins.iter_mut().flatten().chain(s.instrument.as_mut()) {
                if is_third_party(&p.id) {
                    p.plugin.prepare(sr, mb, p.ch);
                }
            }
        }
    }

    /// Main-thread time for every plugin ([`Plugin::idle`]): offline renders give it between
    /// blocks, the audio thread never does. True when an insert's or an instrument's latency
    /// changed (both are delay-compensated).
    pub(crate) fn idle_plugins(&mut self) -> bool {
        let mut changed = false;
        for s in self.strips.values_mut() {
            for p in s.plugins.iter_mut().flatten().chain(s.instrument.as_mut()) {
                let before = p.plugin.latency();
                p.plugin.idle();
                changed |= p.plugin.latency() != before;
            }
        }
        changed
    }

    /// Bring plugin instances in line with the session (creates/destroys as needed). Allocates;
    /// call outside the realtime thread when the document changes, or let `render` do it.
    pub fn sync(&mut self, s: &Session) {
        let mb = self.max_block;
        let main_ch = main_channels(s);
        self.main_fmt = s.main_format();
        if self.main.len() != main_ch {
            self.main = vec![vec![0.0; mb]; main_ch];
        }
        let mut cx = SlotCtx {
            sr: self.sample_rate,
            mb,
            external: self.external,
            offline: self.offline,
            adopt: &mut self.adopt,
            unload: &self.unload,
            retired: &mut self.retired,
        };
        let gone: Vec<TrackId> = self.strips.keys().filter(|id| s.track(**id).is_none()).copied().collect();
        for id in gone {
            self.meters.remove(&id);
            if let Some(mut st) = self.strips.remove(&id) {
                for p in st.plugins.drain(..) {
                    cx.retire(p);
                }
                cx.retire(st.instrument.take());
            }
        }
        for t in &s.tracks {
            let ch = strip_channels(t, main_ch);
            let strip = self.strips.entry(t.id).or_insert_with(Strip::new);
            if strip.buf.len() != ch || strip.buf.first().map_or(0, Vec::len) != mb {
                strip.buf = vec![vec![0.0; mb]; ch];
            }
            if strip.send_extra.len() != t.mixer.sends.len() {
                strip.send_extra.resize_with(t.mixer.sends.len(), strip::DelayLine::default);
            }
            while strip.plugins.len() > t.mixer.inserts.len() {
                let p = strip.plugins.pop().flatten();
                cx.retire(p);
            }
            strip.plugins.resize_with(t.mixer.inserts.len(), || None);
            for (idx, (slot, ins)) in strip.plugins.iter_mut().zip(t.mixer.inserts.iter()).enumerate() {
                match ins {
                    Some(i) if slot.as_ref().is_none_or(|p| p.id != i.plugin || p.ch != ch) || cx.waiting(t.id, idx) => {
                        let old = slot.take();
                        cx.retire(old);
                        *slot = cx.make(t.id, idx, i, ch);
                    }
                    None => {
                        let old = slot.take();
                        cx.retire(old);
                    }
                    _ => {}
                }
            }
            let want = t.instrument.as_ref();
            let ich = ch.max(2);
            if strip.instrument.as_ref().map(|p| (p.id.as_str(), p.ch)) != want.map(|i| (i.plugin.as_str(), ich))
                || (want.is_some() && cx.waiting(t.id, INSTRUMENT_SLOT))
            {
                let old = strip.instrument.take();
                cx.retire(old);
                strip.instrument = want.and_then(|i| cx.make(t.id, INSTRUMENT_SLOT, i, ich));
                strip.sample = None;
                // The notes sounding went with the old instance: the new one is struck with the
                // clip notes held where it starts, and given their controllers, as after a seek.
                strip.held.clear();
                strip.chase = true;
            }
            sync_sample(strip, want, s);
        }
        // Instances nobody claimed (the session changed again before they arrived).
        let leftovers: Vec<(TrackId, usize)> = cx.adopt.keys().copied().collect();
        for k in leftovers {
            if let Some(p) = cx.adopt.remove(&k) {
                cx.retired.push(p.plugin);
            }
        }
        self.unload.clear();
        if !self.external {
            self.retired.clear();
        }
        for b in &s.busses {
            let n = b.format.channels().clamp(1, MAX_CHANNELS);
            let bus = self.busses.entry(b.id).or_insert_with(|| BusBuf { fmt: b.format, buf: Vec::new(), age: send_automation::SignalAge::Empty });
            bus.fmt = b.format;
            if bus.buf.len() != n {
                bus.buf = vec![vec![0.0; mb]; n];
            }
        }
        self.busses.retain(|id, _| s.bus(*id).is_some());
    }

    /// Re-syncs plugin instances and the routing order when the session's structure changed
    /// since the last sync (or instances were adopted). `render` calls it; a realtime host may
    /// also call it right after swapping sessions so slots are filled before playback starts.
    pub fn ensure_synced(&mut self, s: &Session) {
        let key = (structure_fingerprint(s), s.tracks.len(), s.busses.len());
        if key != self.synced {
            self.sync(s);
            self.order = processing_order(s);
            self.synced = key;
        }
    }

    /// Where record-armed tracks hear their input in the block of `frames` at `pos`.
    fn armed_input(&self, pos: Samples, frames: usize) -> ArmedInput {
        ArmedInput::of_block(self.recording, self.punch, pos, frames)
    }

    /// Render `frames` (≤ max_block) samples starting at `pos` into `out` (≥ 2 channels).
    pub fn render(&mut self, s: &Session, pos: Samples, frames: usize, out: &mut [Vec<f32>]) {
        let frames = frames.min(self.max_block);
        self.begin_block(s, pos, frames);
        stream::next_render_round();
        let blk = Block { pos, frames, any_solo: any_solo(s) };
        let armed_input = self.armed_input(pos, frames);
        let order = std::mem::take(&mut self.order);
        // Phase 1: independent strips (audio, instrument, MIDI), in parallel except on the audio thread.
        let mut work = std::mem::take(&mut self.work);
        work.clear();
        for &i in &order {
            let Some(t) = s.tracks.get(i).filter(|t| is_live(t) && !is_aux(t)) else { continue };
            if let Some(st) = self.strips.remove(&t.id) {
                work.push((i, st));
            }
        }
        for (_, st) in work.iter_mut() {
            if st.scratch.len() < self.max_block {
                st.scratch.resize(self.max_block, 0.0);
            }
        }
        let busses = std::mem::take(&mut self.busses);
        let live_in = self.live_input(armed_input);
        run_strips(&mut work, |(i, st)| {
            if let Some(t) = s.tracks.get(*i) {
                process_strip(s, t, st, &busses, &live_in, blk);
            }
        });
        self.busses = busses;
        // Delay compensation: align every strip to the slowest. Direct-to-main outputs also wait
        // for the slowest aux return. Aux latency has to be read before those outputs are routed,
        // or the first block (and a one-block bounce probe) still sees zero.
        self.compensate_delay(s, &mut work, blk);
        self.work = work;
        self.render_auxes(s, &order, blk);
        self.order = order;
        self.render_masters(s, blk);
        self.write_output(s, blk, out);
    }

    /// The live audio and MIDI input of the block.
    fn live_input(&self, armed_input: ArmedInput) -> LiveInput<'_> {
        LiveInput {
            input: &self.input,
            midi: &self.midi,
            ports: self.midi_ports.as_deref(),
            midi_lost: self.midi_lost,
            monitor_only: self.monitor_only,
            recording: self.recording,
            armed_input,
        }
    }

    /// Silence what a seek leaves ringing, sync to the session and clear the block's accumulators.
    fn begin_block(&mut self, s: &Session, pos: Samples, frames: usize) {
        // While stopped (monitoring only) the position stands still: that is not a seek, and
        // notes played live keep sounding.
        if !self.monitor_only {
            if pos != self.last_end {
                // Seek: silence held notes and ringing plugins. A fader moved before the jump
                // starts at its new level rather than ramping from the old position.
                for st in self.strips.values_mut() {
                    if let Some(i) = &mut st.instrument {
                        i.plugin.all_notes_off();
                    }
                    st.held.clear();
                    st.chase = true;
                    st.live.clear();
                    st.fader_db = None;
                }
            }
            self.last_end = pos.saturating_add(frames as i64);
        }
        self.ensure_synced(s);
        for b in self.busses.values_mut() {
            b.age = send_automation::SignalAge::Empty;
            for c in b.buf.iter_mut() {
                c.iter_mut().take(frames).for_each(|x| *x = 0.0);
            }
        }
        for c in self.main.iter_mut().chain(&mut self.physical) {
            c.iter_mut().take(frames).for_each(|x| *x = 0.0);
        }
    }

    /// Delay compensation for the independent strips (`work`), then route them back into the engine.
    fn compensate_delay(&mut self, s: &Session, work: &mut Vec<(usize, Strip)>, blk: Block) {
        let Block { pos, frames, .. } = blk;
        let pdc = s.edit.delay_compensation;
        if pdc {
            for t in s.tracks.iter().filter(|t| is_aux(t) && !t.inactive) {
                if let Some(st) = self.strips.get_mut(&t.id) {
                    note_insert_latency(t, st, pos);
                }
            }
        }
        // The master faders' inserts delay the whole main mix, so their latency is part of the
        // mix's too (the faders run one after the other: it adds up).
        let mut lmax_m = 0usize;
        if pdc {
            for t in s.tracks.iter().filter(|t| t.kind == TrackKind::Master && !t.inactive) {
                if let Some(st) = self.strips.get_mut(&t.id) {
                    note_insert_latency(t, st, pos);
                    lmax_m = lmax_m.saturating_add(st.latency);
                }
            }
        }
        let lmax_t = if pdc { work.iter().map(|(_, st)| st.latency).max().unwrap_or(0) } else { 0 };
        let lmax_a =
            if pdc { self.strips.iter().filter(|(id, _)| s.track(**id).is_some_and(is_aux)).map(|(_, st)| st.latency).max().unwrap_or(0) } else { 0 };
        self.track_latency = lmax_t;
        self.latency = lmax_t + lmax_a + lmax_m;
        // An aux that returns onto a bus delays it by the slowest aux return, so the tracks routed
        // to that bus wait as well (as the ones routed to the main mix do) and the bus lines up.
        self.aux_latency = lmax_a;
        self.master_latency = lmax_m;
        self.aux_fed.clear();
        self.aux_fed_outputs.clear();
        self.main_outputs.clear();
        if pdc {
            // The first path is the main mix's, where playback puts it.
            let main_first = main_first_channel(s, self.device_channels);
            if !s.outputs.is_empty() {
                self.main_outputs.push(0);
                close_overlaps(s, main_first, self.device_channels, &mut self.main_outputs, &mut self.overlaps);
                self.main_outputs.retain(|&i| i != 0);
                self.aux_fed_outputs.push(0);
            }
            for t in s.tracks.iter().filter(|t| is_aux(t) && is_live(t)) {
                match &t.mixer.output {
                    Route::Bus(b) if !self.aux_fed.contains(b) => self.aux_fed.push(*b),
                    Route::Hardware(name) => {
                        if let Some(path) = output_index(s, name)
                            && !self.aux_fed_outputs.contains(&path)
                        {
                            self.aux_fed_outputs.push(path);
                        }
                    }
                    _ => {}
                }
            }
            // Paths that share a physical channel sum there, so a path overlapping a waiting one
            // waits as well.
            close_overlaps(s, main_first, self.device_channels, &mut self.aux_fed_outputs, &mut self.overlaps);
        }
        for (i, st) in work.iter_mut() {
            let Some(t) = s.tracks.get(*i) else { continue };
            let ch = st.buf.len();
            st.align.set(lmax_t.saturating_sub(st.latency), ch);
            st.align.process(&mut st.buf, frames);
            st.send_post_age = st.send_post_age.delayed(st.align.len);
            if t.mixer.sends.iter().flatten().any(|x| x.pre_fader) {
                st.align_pre.set(lmax_t.saturating_sub(st.latency), ch);
                st.align_pre.process(&mut st.pre, frames);
                st.send_pre_age = st.send_pre_age.delayed(st.align_pre.len);
            }
            st.out_extra.set(self.route_wait(s, t, &t.mixer.output), ch);
        }
        for (i, st) in work.iter_mut() {
            if let Some(t) = s.tracks.get(*i) {
                self.route_strip(s, t, st, pos, frames);
            }
        }
        for (i, st) in work.drain(..) {
            if let Some(t) = s.tracks.get(i) {
                self.strips.insert(t.id, st);
            }
        }
    }

    /// Phase 2: auxes in dependency order (they read busses).
    fn render_auxes(&mut self, s: &Session, order: &[usize], blk: Block) {
        let Block { pos, frames, .. } = blk;
        let pdc = s.edit.delay_compensation;
        let lmax_a = self.aux_latency;
        let armed_input = self.armed_input(pos, frames);
        for t in order.iter().filter_map(|&i| s.tracks.get(i)).filter(|t| is_live(t)).filter(|t| is_aux(t)) {
            let Some(mut st) = self.strips.remove(&t.id) else { continue };
            if st.scratch.len() < self.max_block {
                st.scratch.resize(self.max_block, 0.0);
            }
            let live_in = self.live_input(armed_input);
            process_strip(s, t, &mut st, &self.busses, &live_in, blk);
            let ch = st.buf.len();
            st.align.set(if pdc { lmax_a.saturating_sub(st.latency) } else { 0 }, ch);
            st.align.process(&mut st.buf, frames);
            st.send_post_age = st.send_post_age.delayed(st.align.len);
            st.out_extra.set(self.route_wait(s, t, &t.mixer.output), ch);
            self.route_strip(s, t, &mut st, pos, frames);
            self.strips.insert(t.id, st);
        }
    }

    /// Master faders process the main mix.
    fn render_masters(&mut self, s: &Session, blk: Block) {
        let Block { pos, frames, .. } = blk;
        // Master faders process the main mix.
        let transport = transport_at(s, pos, !self.monitor_only, self.recording);
        for t in s.tracks.iter().filter(|t| t.kind == TrackKind::Master && !t.inactive) {
            if let Some(strip) = self.strips.get_mut(&t.id) {
                for (dst, src) in strip.buf.iter_mut().zip(self.main.iter()) {
                    if let (Some(d), Some(sr)) = (dst.get_mut(..frames), src.get(..frames)) {
                        d.copy_from_slice(sr);
                    }
                }
                for (i, ins) in t.mixer.inserts.iter().enumerate() {
                    if let (Some(ins), Some(Some(slot))) = (ins, strip.plugins.get_mut(i))
                        && ins.active
                        && !ins.bypass
                        && !slot.failed
                    {
                        apply_params(slot, ins, t, i, pos);
                        slot.plugin.set_transport(&transport);
                        slot.plugin.process(&mut strip.buf, frames);
                        if contain_failure(slot, &mut strip.buf, frames) {
                            strip.failures.record(i);
                        }
                    }
                }
                // Read at every sample, like track faders: a breakpoint acts on its own sample.
                copy_with_gain(&[volume_level(t)], pos, frames, f32::INFINITY, &strip.buf, &mut self.main);
                let m = self.meters.entry(t.id).or_default();
                m.measure(&self.main, frames, 0.0);
                m.plugin_failures = strip.failures;
            }
        }
    }

    /// Add the metronome and copy the main mix to `out`.
    fn write_output(&mut self, s: &Session, blk: Block, out: &mut [Vec<f32>]) {
        let Block { pos, frames, .. } = blk;
        // Metronome: summed after the master fader, so it reaches the speakers without passing
        // through any track, send or insert. Only the playback engine sets `metronome`.
        // Not while monitoring only (transport stopped): the position does not advance there, so the
        // start of the same beat would repeat every block as a buzz.
        if self.metronome && !self.monitor_only && s.edit.click && (!s.edit.flag("click.only_during_record") || self.recording) {
            click::render(s, pos, frames, &mut self.main);
        }
        // Output: min(out.len(), main channels) channels; any further output channels are silent.
        for (c, o) in out.iter_mut().enumerate() {
            let src = self.main.get(c);
            for i in 0..frames {
                let v = src.and_then(|m| m.get(i)).copied().unwrap_or(0.0);
                if let Some(d) = o.get_mut(i) {
                    *d = if v.is_finite() { v } else { 0.0 };
                }
            }
        }
        self.main_meter.measure(&self.main, frames, 0.0);
    }

    /// The delay-compensation latency written onto `bus`: the slowest track insert, plus the
    /// slowest aux return when an aux returns onto this bus.
    fn bus_latency(&self, bus: BusId) -> usize {
        self.track_latency + if self.aux_fed.contains(&bus) { self.aux_latency } else { 0 }
    }

    /// Copy one rendered block of `bus` into `out`. A missing bus stays silent.
    fn copy_bus(&self, bus: BusId, frames: usize, out: &mut [Vec<f32>]) {
        for o in out.iter_mut() {
            for x in o.iter_mut().take(frames) {
                *x = 0.0;
            }
        }
        let Some(src) = self.busses.get(&bus) else { return };
        for (o, c) in out.iter_mut().zip(src.buf.iter()) {
            for i in 0..frames {
                let v = c.get(i).copied().unwrap_or(0.0);
                if let Some(d) = o.get_mut(i) {
                    *d = if v.is_finite() { v } else { 0.0 };
                }
            }
        }
    }

    /// The extra delay that track `t`'s output or send to `route` waits, on top of the alignment of
    /// its strip, so it lines up with what else reaches the same channels: the slowest aux return
    /// on the main mix, on a bus an aux returns onto and on a path that shares channels with either
    /// (an aux is aligned with the other auxes already), and the master faders' inserts on a path
    /// that shares the main mix's channels.
    fn route_wait(&self, s: &Session, t: &Track, route: &Route) -> usize {
        let path = match route {
            Route::Hardware(name) => output_index(s, name),
            _ => None,
        };
        let aux_wait = !is_aux(t)
            && match route {
                Route::Main => true,
                Route::Bus(b) => self.aux_fed.contains(b),
                Route::Hardware(_) => path.is_some_and(|path| self.aux_fed_outputs.contains(&path)),
                _ => false,
            };
        let master_wait = path.is_some_and(|path| self.main_outputs.contains(&path));
        (if aux_wait { self.aux_latency } else { 0 }) + if master_wait { self.master_latency } else { 0 }
    }

    /// Send, meter and pan a processed strip into its output path.
    fn route_strip(&mut self, s: &Session, t: &Track, strip: &mut Strip, pos: Samples, frames: usize) {
        let m = self.meters.entry(t.id).or_default();
        m.measure(&strip.buf, frames, strip.gr);
        m.plugin_failures = strip.failures;
        let src_fmt = strip_format(t, strip.buf.len());
        let law = self.pan_law;
        for (i, snd) in t.mixer.sends.iter().enumerate() {
            let Some(snd) = snd else { continue };
            // Mute, a muted VCA master and solo-in-place silence what comes after the fader: a
            // pre-fader send taps the signal before them and keeps sending.
            let tap = if snd.pre_fader { &strip.pre } else { &strip.buf };
            let mut age = if snd.pre_fader { strip.send_pre_age } else { strip.send_post_age };
            // A send to the main mix or an output path waits as a track output there does, so it
            // stays in step with the aux returns and master inserts that reach those channels. Its
            // line is fed while the send is silent too, so it never plays out older audio. The
            // copy goes through `outbuf`, which the track output below refills.
            let wait = match &snd.target {
                Route::Main | Route::Hardware(_) => self.route_wait(s, t, &snd.target),
                _ => 0,
            };
            let delayed = match strip.send_extra.get_mut(i) {
                Some(line) if wait > 0 => {
                    line.set(wait, tap.len());
                    fill_from(&mut strip.outbuf, tap, frames);
                    line.process(&mut strip.outbuf, frames);
                    age = age.delayed(line.len);
                    true
                }
                Some(line) => {
                    line.set(0, tap.len());
                    false
                }
                None => false,
            };
            if strip.muted && !snd.pre_fader {
                continue;
            }
            let src = if delayed { &strip.outbuf } else { tap };
            let clock = age.clock(pos);
            // A send goes to a bus or to an output path, in that path's width.
            let Some((dst, dst_fmt, dst_age)) = destination(s, &snd.target, &mut self.main, self.main_fmt, &mut self.busses, &mut self.physical)
            else {
                continue;
            };
            // Send pan and mute automation is read on bus sends (docs/send-automation.md); a send
            // to an output path keeps its static controls.
            let ordinary = dst_age.is_some() && !src_fmt.is_ambisonic() && !dst_fmt.is_ambisonic();
            let mute = ordinary.then(|| send_automation::Reader::for_send(t, AutoParam::SendMute, i, clock.at(0))).flatten();
            if mute.is_none() && snd.mute {
                continue;
            }
            let lvl = send_level(t, i, snd.level_db, pos);
            let gain = db_to_gain(lvl);
            if gain <= 0.0 {
                continue;
            }
            if let Some(dst_age) = dst_age {
                dst_age.include(age);
            }
            let pan = (ordinary && src.len() == 1 && dst_fmt == ChannelFormat::Stereo)
                .then(|| send_automation::Reader::for_send(t, AutoParam::SendPan, i, clock.at(0)))
                .flatten();
            if let Some(pan) = pan {
                send_automation::apply_mono_stereo(src, frames, dst, gain, law, clock, pan, mute);
                continue;
            }
            // Mono sends use the send's own pan; stereo sends go straight to L/R.
            let stereo = if src.len() == 1 { [snd.pan, 0.0] } else { [-1.0, 1.0] };
            let surround = snd.surround.as_ref().or(if snd.follow_main_pan { t.mixer.surround.as_ref() } else { None });
            let m = build_matrix(src_fmt, src.len(), dst_fmt, dst.len(), &PanSpec { stereo, surround }, law);
            if let Some(mute) = mute {
                send_automation::apply_gated(src, frames, dst, &m, gain, clock, mute);
            } else {
                apply_matrix(src, frames, dst, &m, gain);
            }
        }
        let src: &[Vec<f32>] = match &t.mixer.output {
            Route::Main | Route::Bus(_) | Route::Hardware(_) if strip.out_extra.len > 0 => {
                fill_from(&mut strip.outbuf, &strip.buf, frames);
                strip.out_extra.process(&mut strip.outbuf, frames);
                &strip.outbuf
            }
            _ => &strip.buf,
        };
        let Some((dst, dst_fmt, dst_age)) = destination(s, &t.mixer.output, &mut self.main, self.main_fmt, &mut self.busses, &mut self.physical)
        else {
            return;
        };
        if let Some(dst_age) = dst_age {
            dst_age.include(strip.send_post_age.delayed(strip.out_extra.len));
        }
        let mut start = 0;
        while start < frames {
            let (at, end) = pan_segment(t, pos, start, frames);
            let spec = PanSpec { stereo: [pan_at(t, 0, at), pan_at(t, 1, at)], surround: t.mixer.surround.as_ref() };
            let m = build_matrix(src_fmt, src.len(), dst_fmt, dst.len(), &spec, law);
            apply_matrix_span(src, start..end, dst, &m, 1.0);
            start = end;
        }
    }
}

std::thread_local! {
    static AUDIO_THREAD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn is_live(t: &Track) -> bool {
    !(t.kind == TrackKind::Master || t.inactive || t.kind == TrackKind::Vca)
}

/// The buffers a track output or send to `route` mixes into, their format, and for a bus its
/// signal age (which bus send automation reads by): the main mix (also for the main path by name),
/// a bus, or a named output path's hardware channels. `None` when there is nowhere to play it: no
/// route, a missing bus or path, a path that does not fit the device, or offline rendering (no
/// hardware channels: a bounce of the main mix takes only what is routed to the main path).
fn destination<'a>(
    s: &Session,
    route: &Route,
    main: &'a mut [Vec<f32>],
    main_fmt: ChannelFormat,
    busses: &'a mut HashMap<BusId, BusBuf>,
    physical: &'a mut [Vec<f32>],
) -> Option<(&'a mut [Vec<f32>], ChannelFormat, Option<&'a mut send_automation::SignalAge>)> {
    match route {
        Route::Main => Some((main, main_fmt, None)),
        Route::Hardware(name) if s.outputs.first().is_some_and(|path| path.name.eq_ignore_ascii_case(name)) => Some((main, main_fmt, None)),
        Route::Bus(b) => busses.get_mut(b).map(|d| (d.buf.as_mut_slice(), d.fmt, Some(&mut d.age))),
        Route::Hardware(name) => {
            if physical.is_empty() {
                return None;
            }
            let path = s.outputs.iter().find(|path| path.name.eq_ignore_ascii_case(name))?;
            let channels = fitted_channels(path, physical.len())?;
            Some((&mut physical[channels], path.format, None))
        }
        _ => None,
    }
}

/// Copy the first `frames` samples of every channel of `src` into `dst`, which takes `src`'s
/// channel count. It allocates only to grow, so in the callback once at most.
fn fill_from(dst: &mut Vec<Vec<f32>>, src: &[Vec<f32>], frames: usize) {
    if dst.len() != src.len() {
        dst.resize_with(src.len(), Vec::new);
    }
    for (d, c) in dst.iter_mut().zip(src) {
        d.clear();
        d.extend_from_slice(c.get(..frames).unwrap_or(c));
    }
}

/// Index of the named output path `name` in `Session::outputs`.
fn output_index(s: &Session, name: &str) -> Option<usize> {
    s.outputs.iter().position(|path| path.name.eq_ignore_ascii_case(name))
}

/// Physical channels of a named output path (not the main mix's) on a device of `channels`
/// outputs, or `None` when it does not fit there: then nothing is played on it.
fn fitted_channels(path: &soundcraft_model::OutputPath, channels: usize) -> Option<std::ops::Range<usize>> {
    let width = path.format.channels();
    let first = usize::from(path.first_channel);
    ((1..=MAX_CHANNELS).contains(&width) && first + width <= channels.min(MAX_HARDWARE_CHANNELS)).then_some(first..first + width)
}

/// Physical channels of output path `i` on a device of `channels` outputs; the main mix's (the
/// first) starts at `main_first` ([`main_first_channel`]), as playback puts it. `None` for a path
/// that does not fit the device ([`fitted_channels`]), as nothing is played on it.
fn path_channels(s: &Session, i: usize, main_first: usize, channels: usize) -> Option<std::ops::Range<usize>> {
    let path = s.outputs.get(i)?;
    if i == 0 { Some(main_first..main_first + main_channels(s)) } else { fitted_channels(path, channels) }
}

/// Add to `paths` (indices into `Session::outputs`) every path that shares a physical channel
/// with one of them on a device of `channels` outputs, directly or through a chain of such paths:
/// they sum there. A path that does not fit the device plays nothing, so it links no others.
fn close_overlaps(s: &Session, main_first: usize, channels: usize, paths: &mut Vec<usize>, scratch: &mut Overlaps) {
    scratch.close(s.outputs.len(), |i| path_channels(s, i, main_first, channels), paths);
}

/// Scratch space for [`close_overlaps`], kept between blocks so it does not allocate once grown.
#[derive(Default)]
pub(crate) struct Overlaps {
    /// Each path with a range, as (start, end, path), sorted by where it starts.
    spans: Vec<(usize, usize, usize)>,
    /// Per path: whether it is in `paths` already.
    member: Vec<bool>,
}

impl Overlaps {
    /// Add to `paths` every one of the `n` paths whose `range` overlaps one of them, directly or
    /// through a chain of overlapping paths; a path without a range, or with an empty one, links
    /// none. Paths that overlap that way are the runs of the ranges sorted by start in which each
    /// starts before the run so far ends, so one sort and two sweeps find them.
    pub(crate) fn close(&mut self, n: usize, range: impl Fn(usize) -> Option<std::ops::Range<usize>>, paths: &mut Vec<usize>) {
        self.spans.clear();
        // An empty range shares no channel, so it links none, as a path without a range.
        self.spans.extend((0..n).filter_map(|i| range(i).filter(|r| !r.is_empty()).map(|r| (r.start, r.end, i))));
        self.spans.sort_unstable();
        self.member.clear();
        self.member.resize(n, false);
        for &i in paths.iter() {
            if let Some(m) = self.member.get_mut(i) {
                *m = true;
            }
        }
        let mut run = 0;
        while run < self.spans.len() {
            // The run that starts here, and whether one of its paths is in `paths`.
            let (mut end, mut joined, mut next) = (0, false, run);
            while let Some(&(start, stop, i)) = self.spans.get(next) {
                if next > run && start >= end {
                    break;
                }
                end = end.max(stop);
                joined |= self.member.get(i).copied().unwrap_or(false);
                next += 1;
            }
            if joined {
                for &(_, _, i) in self.spans.get(run..next).unwrap_or(&[]) {
                    if let Some(m) = self.member.get_mut(i).filter(|m| !**m) {
                        *m = true;
                        paths.push(i);
                    }
                }
            }
            run = next;
        }
    }
}

fn is_aux(t: &Track) -> bool {
    matches!(t.kind, TrackKind::Aux | TrackKind::Folder)
}

/// Metronome: a short synthesized blip on every beat of the tempo map, accented on beat 1 of
/// each bar. Settings come from `setup.click_countoff` (`click.*` values).
mod click;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod send_age_tests;
