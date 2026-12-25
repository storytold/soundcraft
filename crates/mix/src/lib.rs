//! The SoundCraft mix engine.
//!
//! [`MixEngine::render`] produces one block of the main output for a session at a timeline
//! position: clips (with clip gain and fades) → trim/phase → inserts → pre-fader sends → fader and
//! mute (with automation) → pan → post-fader sends → busses → aux inputs → main → master faders.
//! The same code drives realtime playback and offline bounces, so what you hear is what you get.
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
//! A built-in insert that plays an impulse response (the IR Reverb with a response loaded, see
//! [`made_outside`]) is kept off the audio thread the same way, because working a response out
//! takes far longer than an audio block: the host makes it with [`create_spec_instance`], which
//! loads the response, and `sync` adopts it. Offline, `sync` loads the response itself.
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

mod ara;
mod automation;
mod clips;
mod instances;
mod key;
mod lfe;
mod live_midi;
mod meter;
mod midi;
mod offline;
#[cfg(not(target_arch = "wasm32"))]
mod overview;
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

pub use ara::{ARA_SLOT, ara_track, takes_ara};
use automation::{Level, apply_gain, copy_with_gain, fader_ramp, pan_pair, pan_segment, send_gain, transport_at, volume_level, with_level};
pub use instances::{
    INSTRUMENT_SLOT, InstanceSpec, NewInstance, PluginFailures, PreparedInstance, create_instance, create_spec_instance, instance_specs,
    is_third_party, made_outside, param_text_on_this_thread,
};
pub use key::{KeySource, can_listen, is_key_param, key_source, makes_a_loop, set_key_source, takes_key, unheard_auxes};
pub use lfe::{LFE_LOWPASS_KEY, LFE_LOWPASS_RANGE, lfe_lowpass_hz};
pub use live_midi::{
    AUDITION_QUIET_SECS, AUDITION_RING_CAP_SECS, AUDITION_SILENT, AUDITION_TAIL_SECS, Audition, AuditionEvent, LiveMidi, MAX_MIDI_PORTS, MAX_OWNERS,
    MONITOR_ARMED_INPUT, MPE_CHANNEL, MidiPorts, midi_channel_key, midi_port_bit, midi_thru, monitors_armed_input,
};
pub use meter::{Late, Loudness, StripMeter};
pub use midi::{delayed_tick, rtp_delay};
use midi::{sync_impulse, sync_sample};
pub use offline::{
    MAX_RENDER_SAMPLES, PreFader, RangeRender, fold_down_stereo, render_bus, render_clips, render_one_clip, render_range, render_track_pre_fader,
    source_channels,
};
#[cfg(not(target_arch = "wasm32"))]
pub use overview::{BuiltOverview, Keep, OverviewStore};
pub use pan::itu_stereo_fold;
use pan::{PanSpec, apply_matrix, apply_matrix_span, build_matrix};
use routing::{processing_order, solo_muted_tracks, structure_fingerprint};
pub use routing::{reads_bus, solo_mutes};
pub use stream::playback_reading;
#[cfg(not(target_arch = "wasm32"))]
pub use stream::{MAX_STREAM_CHANNELS, open_streamed_audio, open_streamed_kept, open_streamed_mono};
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

/// Number of channels of a session's main mix.
pub fn main_channels(s: &Session) -> usize {
    s.main_format().channels().clamp(MAIN_CHANNELS, MAX_CHANNELS)
}

/// A band soloed for listening on one insert while a control is held: it plays over the
/// insert's stored `solo` and is never part of the session, so it reaches no history, save or
/// bounce. Fixed-size, so handing a set to the audio thread allocates nothing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BandAudition {
    pub track: TrackId,
    pub slot: usize,
    /// The plugin's `solo` value: 1-based band.
    pub band: f32,
}

/// The plugin parameter a [`BandAudition`] plays over.
pub const AUDITION_PARAM: &str = "solo";

/// How many auditions play at once.
pub const MAX_AUDITIONS: usize = 4;

/// The auditions in force.
pub type Auditions = [Option<BandAudition>; MAX_AUDITIONS];

/// The channel format a track's strip, and every insert on it, processes, given the main mix's
/// width ([`main_channels`]): a mono instrument renders in stereo, the master at the main width.
pub fn strip_processing_format(t: &Track, main_ch: usize) -> ChannelFormat {
    strip::strip_format(t, strip::strip_channels(t, main_ch))
}

/// Renders sessions. Keep one per playback stream; plugin state persists across blocks.
pub struct MixEngine {
    /// Bands held soloed for listening (see [`BandAudition`]).
    auditions: Auditions,
    sample_rate: f32,
    max_block: usize,
    strips: HashMap<TrackId, Strip>,
    busses: HashMap<BusId, BusBuf>,
    main: Vec<Vec<f32>>,
    main_fmt: ChannelFormat,
    pub meters: HashMap<TrackId, StripMeter>,
    pub main_meter: StripMeter,
    /// The session's LFE low-pass corner for the block being rendered, Hz (0: off).
    lfe_lowpass_hz: f32,
    /// Loudness of the main mix, after the master fader and before the metronome. `None` unless a
    /// host asked for it ([`MixEngine::measure_loudness`]).
    loudness: Option<soundcraft_dsp::meter::LoudnessMeter>,
    /// What [`MixEngine::measure_loudness`] has measured since the last
    /// [`MixEngine::reset_loudness`]. It builds up across stops and locates.
    pub main_loudness: Loudness,
    pub pan_law: PanLaw,
    /// Last rendered position end (to detect seeks).
    last_end: Samples,
    /// The position of the last seek.
    moved_to: Samples,
    /// Snapshot key of the session the strips/order were synced to.
    synced: (usize, usize, usize),
    order: Vec<usize>,
    /// Snapshot key of the session `order` was worked out for. Every edit sent to playback re-syncs
    /// (see [`MixEngine::adopt`]), on the audio thread: one that leaves the session's structure
    /// alone (a fader or a knob) keeps the order it has instead of allocating a new one.
    ordered: (usize, usize, usize),
    /// Whether the solo mutes each track of the session in this block.
    solo_muted: Vec<bool>,
    /// Those and the auxes only they play into; which of them are rendered all the same, for a sidechain (see [`key::Plan::ghosts`]), and what they play.
    silent: Vec<bool>,
    ghosts: Vec<bool>,
    ghost_busses: HashMap<BusId, BusBuf>,
    /// A stem: a track that the solo mutes puts nothing into the busses, not even by a pre-fader send.
    stem: bool,
    /// When and how late each strip is rendered, worked out with `order`.
    plan: key::Plan,
    /// How late each level of the plan is, in samples (all 0 with Delay Compensation off).
    targets: Vec<usize>,
    /// Current total compensation delay (samples) of the main mix: the slowest track and aux
    /// returns, and the master faders' inserts.
    pub latency: usize,
    /// Delay already applied to audio written onto busses: the slowest track insert.
    /// A bus render drops this so the bus lines up with the timeline. The extra delay
    /// that lines direct outputs up with aux returns stays in `latency` and is removed
    /// only from the main mix.
    track_latency: usize,
    /// How much later than that the slowest aux return is.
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
    /// Notes the editor auditions for the next block, set by the audio host: each reaches its
    /// track's instrument whether or not the track is record-enabled or monitored (see
    /// [`Audition`]). Keep its capacity; `render` only reads.
    pub audition: Vec<Audition>,
    /// Auditions were dropped before this block, set by the audio host for one block: after
    /// `audition` is played, every auditioned note is released, as a release may be among them.
    pub audition_lost: bool,
    /// Transport stopped: only monitored inputs sound (no clips).
    pub monitor_only: bool,
    /// The loop playback goes round, set by the audio host.
    pub looped: Option<Range>,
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
    /// What a send with a moving level taps, with that level.
    send_buf: Vec<Vec<f32>>,
}

/// The weight ITU-R BS.1770 gives a speaker's channel in programme loudness: the LFE is left out,
/// a speaker at ear height 60 to 120 degrees to the side counts 1.41 (+1.5 dB), any other 1.
pub fn loudness_weight(sp: Speaker) -> f32 {
    if sp.is_lfe() {
        0.0
    } else if sp.elevation().abs() < 30.0 && (60.0..=120.0).contains(&sp.azimuth().abs()) {
        1.41
    } else {
        1.0
    }
}

impl MixEngine {
    pub fn new(sample_rate: f32, max_block: usize) -> Self {
        let max_block = max_block.clamp(16, 16_384);
        MixEngine {
            auditions: [None; MAX_AUDITIONS],
            sample_rate: if sample_rate.is_finite() && sample_rate > 0.0 { sample_rate } else { 48_000.0 },
            max_block,
            strips: HashMap::new(),
            busses: HashMap::new(),
            main: vec![vec![0.0; max_block]; MAIN_CHANNELS],
            main_fmt: ChannelFormat::Stereo,
            meters: HashMap::new(),
            main_meter: StripMeter::default(),
            lfe_lowpass_hz: 0.0,
            loudness: None,
            main_loudness: Loudness::default(),
            pan_law: PanLaw::Minus3,
            last_end: 0,
            moved_to: 0,
            synced: (0, 0, 0),
            order: Vec::new(),
            ordered: (usize::MAX, usize::MAX, usize::MAX),
            solo_muted: Vec::new(),
            silent: Vec::new(),
            ghosts: Vec::new(),
            ghost_busses: HashMap::new(),
            stem: false,
            plan: key::Plan::default(),
            targets: Vec::new(),
            latency: 0,
            track_latency: 0,
            aux_latency: 0,
            input: Vec::new(),
            midi: Vec::new(),
            midi_ports: None,
            midi_lost: 0,
            audition: Vec::new(),
            audition_lost: false,
            monitor_only: false,
            looped: None,
            recording: false,
            punch: None,
            metronome: false,
            external: false,
            offline: false,
            adopt: HashMap::new(),
            unload: Vec::new(),
            retired: Vec::new(),
            work: Vec::new(),
            send_buf: vec![vec![0.0; max_block]; MAX_CHANNELS],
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
    pub fn adopt(&mut self, mut instances: Vec<PreparedInstance>) {
        self.adopt_from(&mut instances);
    }

    /// Drain instances without releasing the caller's publication buffer.
    pub fn adopt_from(&mut self, instances: &mut Vec<PreparedInstance>) {
        for p in instances.drain(..) {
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
        self.unload_from(&slots);
    }

    /// Keep a publication's failed-slot allocation with its owner.
    pub fn unload_from(&mut self, slots: &[(TrackId, usize)]) {
        if slots.is_empty() {
            return;
        }
        for k in slots {
            if let Some(p) = self.adopt.remove(k) {
                self.retired.push(p.plugin);
            }
        }
        self.unload.extend_from_slice(slots);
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
            s.lfe.reset();
            s.keys.iter_mut().flatten().for_each(|k| k.clear());
            for fx in s.clip_fx.values_mut() {
                fx.reset();
            }
        }
        // Playback starts anew, also when it goes on from where it stopped.
        self.last_end = Samples::MIN;
        // Zeroed in place: rebuilding the entries would allocate on the audio thread at every
        // play, stop and locate.
        self.meters.values_mut().for_each(StripMeter::reset_levels);
        self.main_meter.reset_levels();
    }

    /// Measure the loudness of the main mix while rendering ([`MixEngine::main_loudness`]), or stop
    /// measuring. Starts from nothing measured. Allocates: call it outside the realtime thread.
    /// The meter has room for every main format, so a later format change allocates nothing.
    pub fn measure_loudness(&mut self, on: bool) {
        self.loudness = on.then(|| soundcraft_dsp::meter::LoudnessMeter::new(self.sample_rate, MAX_CHANNELS));
        self.weigh_loudness();
        self.main_loudness = Loudness::default();
    }

    /// Start the loudness measurement again from nothing. Never allocates.
    pub fn reset_loudness(&mut self) {
        if let Some(m) = &mut self.loudness {
            m.reset();
        }
        self.main_loudness = Loudness::default();
    }

    /// Give each main channel its BS.1770 weight for the main format's speaker there
    /// ([`loudness_weight`]). Never allocates.
    fn weigh_loudness(&mut self) {
        let Some(m) = &mut self.loudness else { return };
        let speakers = self.main_fmt.speakers();
        for c in 0..MAX_CHANNELS {
            m.set_channel_weight(c, speakers.get(c).map_or(1.0, |sp| loudness_weight(*sp)));
        }
    }

    /// Rendering pauses (stopped, nothing monitored): drop the live input still in the delay
    /// compensation of the tracks that were hearing it, so monitoring that starts again does not
    /// replay it. Only those tracks: the rest keep their state. No allocation.
    pub fn forget_live_input(&mut self) {
        for s in self.strips.values_mut().filter(|s| s.listening) {
            s.forget_delay();
            // The LFE low-pass heard that input too, and would ring it out when monitoring starts again.
            s.lfe.reset();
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

    /// Runs the hosted instruments on `seconds` of silence before a render that starts at `pos`
    /// (see [`strip::warm_up_instrument`]), waits until `settle` has passed, once for all of them,
    /// and resets them. Some instruments (MODO BASS 2) finish setting up in the background once
    /// they process audio, and then cut off every note that sounds. A render is far ahead by then,
    /// so silence alone doesn't cover it. Offline only: it allocates and sleeps.
    pub(crate) fn warm_up_instruments(&mut self, s: &Session, pos: Samples, seconds: f64, settle: std::time::Duration) {
        self.ensure_synced(s);
        let frames = (f64::from(self.sample_rate) * seconds) as usize;
        let mut warmed = Vec::new();
        for t in s.tracks.iter().filter(|t| is_live(t)) {
            if let Some(strip) = self.strips.get_mut(&t.id)
                && strip::warm_up_instrument(s, t, strip, pos, frames, self.max_block)
            {
                warmed.push(t.id);
            }
        }
        if warmed.is_empty() {
            return;
        }
        std::thread::sleep(settle);
        for id in warmed {
            if let Some(inst) = self.strips.get_mut(&id).and_then(|strip| strip.instrument.as_mut()) {
                inst.plugin.reset();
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
        let fmt = s.main_format();
        let resized = self.main.len() != main_ch;
        if resized {
            self.main = vec![vec![0.0; mb]; main_ch];
        }
        if resized || fmt != self.main_fmt {
            // Another main format is another programme: what was measured no longer applies, and
            // the speakers (so the channel weights) may be others at the same channel count
            // (7.1.2 to 5.1.4).
            self.main_fmt = fmt;
            self.reset_loudness();
            self.weigh_loudness();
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
        let lfe_hz = lfe_lowpass_hz(s);
        for t in &s.tracks {
            let ch = strip_channels(t, main_ch);
            let strip = self.strips.entry(t.id).or_insert_with(Strip::new);
            if strip.buf.len() != ch {
                // Clip effects, like the inserts below, are made for a number of channels.
                strip.clip_fx.clear();
            }
            if strip.buf.len() != ch || strip.buf.first().map_or(0, Vec::len) != mb {
                strip.buf = vec![vec![0.0; mb]; ch];
            }
            // An inactive track is left out of every block, so nothing settles its LFE feeds:
            // they forget here what they filtered, and none of it rings on when it is active
            // again. The feeds' buffers are sized here too, not in the first block that
            // filters.
            if t.inactive {
                strip.lfe.reset();
            } else if lfe_hz > 0.0 {
                strip.lfe.prepare(t.mixer.sends.len(), mb);
            }
            // Room for the delays that line this strip up with the others, before a plugin asks for
            // any: the session's latency can then change in a playing block without allocating, and
            // so can delay compensation and a send's pre-fader switch. A track that is left out of
            // the blocks forgets what it played before.
            if !is_live(t) {
                strip.forget_delay();
            } else {
                strip.align.reserve(ch);
                strip.pre.resize_with(ch, || Vec::with_capacity(mb));
                // Made with the track, needed yet or not: the first aux, or a send added to every
                // track at once, would otherwise make them for the whole session in one block.
                if !is_aux(t) {
                    strip.align_pre.reserve(ch);
                    strip.out_extra.reserve(ch);
                    strip.outbuf.resize_with(ch, || Vec::with_capacity(mb));
                }
            }
            while strip.plugins.len() > t.mixer.inserts.len() {
                let p = strip.plugins.pop().flatten();
                cx.retire(p);
            }
            strip.plugins.resize_with(t.mixer.inserts.len(), || None);
            for (idx, (slot, ins)) in strip.plugins.iter_mut().zip(t.mixer.inserts.iter()).enumerate() {
                match ins {
                    // (a live plugin gets its sidechain input with the instance the host makes for it)
                    Some(i)
                        if slot.as_ref().is_none_or(|p| {
                            let rekeyed = !cx.external && is_third_party(&p.id) && p.keyed != key::heard_source(s, t, i).is_some();
                            p.id != i.plugin || p.ch != ch || rekeyed
                        }) || cx.waiting(t.id, idx) =>
                    {
                        let old = slot.take();
                        cx.retire(old);
                        *slot = cx.make(s, t, idx, i, ch);
                    }
                    None => {
                        let old = slot.take();
                        cx.retire(old);
                    }
                    _ => {}
                }
                if let (Some(slot), Some(i)) = (slot.as_mut(), ins) {
                    sync_impulse(slot, i, s, cx.external);
                }
            }
            let want = t.instrument.as_ref();
            let ich = ch.max(2);
            if strip.instrument.as_ref().map(|p| (p.id.as_str(), p.ch)) != want.map(|i| (i.plugin.as_str(), ich))
                || (want.is_some() && cx.waiting(t.id, INSTRUMENT_SLOT))
            {
                let old = strip.instrument.take();
                cx.retire(old);
                strip.instrument = want.and_then(|i| cx.make(s, t, INSTRUMENT_SLOT, i, ich));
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
        self.place_auditions();
    }

    /// The auditions in force.
    pub fn auditions(&self) -> Auditions {
        self.auditions
    }

    /// Hold `a` over the instances it names until the next call. No allocation.
    pub fn set_auditions(&mut self, a: Auditions) {
        self.auditions = a;
        self.place_auditions();
    }

    /// Gives each instance the audition naming it, or none.
    fn place_auditions(&mut self) {
        let a = self.auditions;
        for (id, strip) in &mut self.strips {
            for (i, slot) in strip.plugins.iter_mut().enumerate() {
                if let Some(slot) = slot {
                    slot.audition = a.iter().flatten().find(|x| x.track == *id && x.slot == i).map(|x| x.band);
                }
            }
        }
    }

    /// Re-syncs plugin instances and the routing order when the session's structure changed
    /// since the last sync (or instances were adopted). `render` calls it; a realtime host may
    /// also call it right after swapping sessions so slots are filled before playback starts.
    pub fn ensure_synced(&mut self, s: &Session) {
        let key = (structure_fingerprint(s), s.tracks.len(), s.busses.len());
        if key != self.synced {
            self.sync(s);
            if key != self.ordered {
                self.order = processing_order(s);
                self.plan = key::Plan::new(s, &self.order);
                if !self.plan.waves.is_empty() {
                    let wave = |i: usize| self.plan.waves.get(i).copied().unwrap_or(0);
                    self.order.sort_by_key(|&i| (s.tracks.get(i).is_some_and(|t| self.plan.is_second(i, t)), wave(i)));
                }
                key::sync(s, &mut self.strips, &self.plan, self.max_block);
                self.targets.clear();
                self.targets.reserve(self.plan.main + 1);
                self.silent.reserve(s.tracks.len());
                self.ghosts.reserve(s.tracks.len());
                self.ghost_busses.clear();
                if self.plan.has_keys() {
                    let empty = |b: &BusBuf| BusBuf { fmt: b.fmt, buf: b.buf.clone(), age: send_automation::SignalAge::Empty };
                    self.ghost_busses.extend(self.busses.iter().map(|(id, b)| (*id, empty(b))));
                }
                self.ordered = key;
            }
            self.synced = key;
        }
    }

    /// The plugins of `s` that are out of the signal path since they put out NaN or infinity, each
    /// as its track and slot (an insert index or [`INSTRUMENT_SLOT`]), in track order. Only those
    /// that are heard over `range` in the main mix, or in `bus` when one is named.
    pub fn failed_plugins(&self, s: &Session, bus: Option<BusId>, range: Range) -> Vec<(TrackId, usize)> {
        let failed = |p: &Option<strip::PluginSlot>| p.as_ref().is_some_and(|p| p.failed);
        if !self.strips.values().any(|strip| failed(&strip.instrument) || strip.plugins.iter().any(failed)) {
            return Vec::new();
        }
        let muted = |t: &Track| self.strips.get(&t.id).is_some_and(|strip| strip.muted);
        let heard = routing::tracks_heard_in(s, bus.map_or(Route::Main, Route::Bus), range, muted);
        let mut out = Vec::new();
        for t in s.tracks.iter().filter(|t| heard.contains(&t.id)) {
            let Some(strip) = self.strips.get(&t.id) else { continue };
            if failed(&strip.instrument) {
                out.push((t.id, INSTRUMENT_SLOT));
            }
            out.extend(strip.plugins.iter().enumerate().filter(|(_, p)| failed(p)).map(|(i, _)| (t.id, i)));
        }
        out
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
        let start = if self.monitor_only { pos } else { self.moved_to };
        let blk = Block { pos, start, frames, soloed_out: false };
        solo_muted_tracks(s, &mut self.solo_muted);
        self.plan.ghosts(&self.solo_muted, self.stem, &mut self.silent, &mut self.ghosts);
        let armed_input = self.armed_input(pos, frames);
        self.drop_silent_auditions(s);
        let order = std::mem::take(&mut self.order);
        // Phase 1: independent strips (audio, instrument, MIDI), in parallel except on the audio thread.
        let mut work = std::mem::take(&mut self.work);
        work.clear();
        for &i in &order {
            let Some(t) = s.tracks.get(i).filter(|t| is_live(t) && !self.plan.is_second(i, t)) else { continue };
            if let Some(mut st) = self.strips.remove(&t.id) {
                (st.soloed_out, st.ghost) = self.solo_state(i);
                work.push((i, st));
            }
        }
        for (i, st) in work.iter_mut() {
            if st.scratch.len() < self.max_block {
                st.scratch.resize(self.max_block, 0.0);
            }
            if self.lfe_lowpass_hz > 0.0 {
                st.lfe.prepare(s.tracks.get(*i).map_or(0, |t| t.mixer.sends.len()), self.max_block);
            }
        }
        let busses = std::mem::take(&mut self.busses);
        let live_in = self.live_input(s, armed_input);
        let wave = |(i, _): &(usize, Strip)| self.plan.waves.get(*i).copied().unwrap_or(0);
        let mut from = 0;
        while let Some(now) = work.get(from).map(wave) {
            let len = work.iter().skip(from).take_while(|w| wave(w) == now).count();
            let (done, rest) = work.split_at_mut(from);
            let Some(strips) = rest.get_mut(..len) else { break };
            for (_, st) in strips.iter_mut().filter(|_| now > 0) {
                key::feed_early(s, st, done, self.pan_law, frames, |age| blk.clock(age));
            }
            run_strips(strips, |(i, st)| {
                if let Some(t) = s.tracks.get(*i) {
                    let blk = Block { soloed_out: st.soloed_out && !st.ghost, ..blk };
                    process_strip(s, t, st, &busses, &live_in, blk);
                }
            });
            from += len;
        }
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
        // A reverb on an aux or a master rings on after the auditioned track itself is silent.
        if self.auditioning() {
            let peak = strip::loudest(&self.main, frames);
            self.strips.values_mut().filter(|st| st.live.auditioning()).for_each(|st| st.live.hear(peak));
        }
    }

    /// Whether an instrument holds an auditioned note, or still rings after one: a stopped host
    /// keeps rendering meanwhile, though nothing is monitored.
    pub fn auditioning(&self) -> bool {
        self.strips.values().any(|s| s.live.auditioning())
    }

    /// A track that renders nothing in this block (inactive, removed, or without a working
    /// instrument) would never see its auditions' releases: forget what they hold, or the engine
    /// would go on rendering for them and the instrument would keep the note for when it plays
    /// again.
    fn drop_silent_auditions(&mut self, s: &Session) {
        for (id, st) in &mut self.strips {
            if !st.live.auditioning() {
                continue;
            }
            let instrument = st.instrument.as_mut().filter(|i| !i.failed);
            if instrument.is_some() && s.track(*id).is_some_and(|t| is_live(t) && !is_aux(t)) {
                continue;
            }
            let reset = match instrument {
                Some(i) => st.live.drop_auditions(Some(i.plugin.as_mut())),
                None => st.live.drop_auditions(None),
            };
            st.restore_controllers |= reset;
        }
    }

    /// The loop plugins are told about: the one that plays, or, stopped, the one that playback would go round.
    fn cycle(&self, s: &Session) -> Option<Range> {
        let next = (self.monitor_only && s.edit.loop_playback).then_some(s.edit.selection);
        self.looped.or(next).filter(|r| r.end > r.start)
    }

    /// The live audio and MIDI input of the block.
    fn live_input(&self, s: &Session, armed_input: ArmedInput) -> LiveInput<'_> {
        LiveInput {
            input: &self.input,
            midi: &self.midi,
            ports: self.midi_ports.as_deref(),
            midi_lost: self.midi_lost,
            audition: &self.audition,
            audition_lost: self.audition_lost,
            monitor_only: self.monitor_only,
            recording: self.recording,
            cycle: self.cycle(s),
            armed_input,
            ghosts: &self.ghost_busses,
        }
    }

    /// Whether the solo mutes the track at `i`, and whether it is a ghost.
    fn solo_state(&self, i: usize) -> (bool, bool) {
        let is = |of: &[bool]| of.get(i).copied().unwrap_or(false);
        (is(&self.solo_muted) || is(&self.ghosts), is(&self.ghosts))
    }

    /// Silence what a seek leaves ringing, sync to the session and clear the block's accumulators.
    fn begin_block(&mut self, s: &Session, pos: Samples, frames: usize) {
        self.lfe_lowpass_hz = lfe_lowpass_hz(s);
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
                self.moved_to = pos;
            }
            self.last_end = pos.saturating_add(frames as i64);
        }
        self.ensure_synced(s);
        // Clip effects that were all removed must not come back with their old state when one is set again,
        // so they go at once, whatever their track does: its clip may not play, or it may hear its input.
        // Bypassed ones stay, so switching them on again makes no plugins.
        for st in self.strips.values_mut() {
            st.clip_fx.retain(|&clip, _| clips::stored_clip_fx_params(s, clip).is_some());
        }
        for b in self.busses.values_mut().chain(self.ghost_busses.values_mut()) {
            b.age = send_automation::SignalAge::Empty;
            for c in b.buf.iter_mut() {
                c.iter_mut().take(frames).for_each(|x| *x = 0.0);
            }
        }
        for c in &mut self.main {
            c.iter_mut().take(frames).for_each(|x| *x = 0.0);
        }
    }

    /// Delay compensation for the independent strips (`work`), then route them back into the engine.
    fn compensate_delay(&mut self, s: &Session, work: &mut Vec<(usize, Strip)>, blk: Block) {
        let frames = blk.frames;
        let pdc = s.edit.delay_compensation;
        if pdc {
            for t in s.tracks.iter().filter(|t| is_aux(t) && !t.inactive) {
                if let Some(st) = self.strips.get_mut(&t.id) {
                    // The buses of this block are not mixed yet: they are as late as in the last one.
                    let age = st.input_age;
                    note_insert_latency(t, st, blk, age, &[]);
                }
            }
        }
        let lmax_t = if pdc { work.iter().map(|(_, st)| st.latency).max().unwrap_or(0) } else { 0 };
        self.set_targets(s, lmax_t, blk);
        let lmax_a = self.target(self.plan.main).saturating_sub(lmax_t);
        // The master faders' inserts delay the whole main mix, so their latency is part of the
        // mix's too (the faders run one after the other: it adds up).
        let mut lmax_m = 0usize;
        if pdc {
            for t in s.tracks.iter().filter(|t| t.kind == TrackKind::Master && !t.inactive) {
                if let Some(st) = self.strips.get_mut(&t.id) {
                    note_insert_latency(t, st, blk, send_automation::SignalAge::Known(0).delayed(lmax_t + lmax_a + lmax_m), &[]);
                    lmax_m = lmax_m.saturating_add(st.latency);
                }
            }
        }
        self.track_latency = lmax_t;
        self.latency = lmax_t + lmax_a + lmax_m;
        self.aux_latency = lmax_a;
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
            } else {
                // Nothing goes in: what it holds is no longer the audio just before.
                st.align_pre.clear();
            }
            st.out_extra.set(self.output_wait(t, lmax_t), ch);
        }
        for (i, st) in work.iter_mut() {
            if let Some(t) = s.tracks.get(*i) {
                self.route_strip(t, st, blk);
            }
        }
        for (i, st) in work.drain(..) {
            if let Some(t) = s.tracks.get(i) {
                self.strips.insert(t.id, st);
            }
        }
    }

    /// How late the strips of level `level` are, once aligned.
    fn target(&self, level: usize) -> usize {
        self.targets.get(level).or(self.targets.last()).copied().unwrap_or(0)
    }

    /// Works out how late each level of the plan is: as late as the latest strip in it. The tracks' level is `tracks` late.
    fn set_targets(&mut self, s: &Session, tracks: usize, blk: Block) {
        let mut targets = std::mem::take(&mut self.targets);
        targets.clear();
        targets.push(tracks);
        for level in 1..=self.plan.main {
            let mut at = targets.last().copied().unwrap_or(0);
            let here = |i: usize| self.plan.level.get(i) == Some(&level);
            for (i, t) in s.tracks.iter().enumerate().filter(|(i, t)| s.edit.delay_compensation && is_live(t) && here(*i)) {
                let Some(st) = self.strips.get_mut(&t.id) else { continue };
                if !is_aux(t) {
                    note_insert_latency(t, st, blk, send_automation::SignalAge::Known(0), &targets);
                }
                at = at.max(natural_delay(&self.plan, &targets, i, t, st));
            }
            targets.push(at);
        }
        self.targets = targets;
    }

    /// How much longer than the rest of the strip its output waits: where it goes, others can come later than `own`. An
    /// aux that returns onto a bus delays it, so the tracks routed to that bus wait as well (as the ones routed to the
    /// main mix do) and the bus lines up.
    fn output_wait(&self, t: &Track, own: usize) -> usize {
        let there = match &t.mixer.output {
            Route::Main => self.plan.main,
            Route::Bus(b) => self.plan.bus_level(*b),
            _ => return 0,
        };
        self.target(there).saturating_sub(own)
    }

    /// Phase 2: auxes in dependency order (they read busses), and the tracks that listen to them.
    fn render_auxes(&mut self, s: &Session, order: &[usize], blk: Block) {
        let Block { pos, frames, .. } = blk;
        let pdc = s.edit.delay_compensation;
        let armed_input = self.armed_input(pos, frames);
        for (i, t) in order.iter().filter_map(|&i| Some((i, s.tracks.get(i)?))).filter(|(_, t)| is_live(t)) {
            if !self.plan.is_second(i, t) {
                continue;
            }
            let Some(mut st) = self.strips.remove(&t.id) else { continue };
            (st.soloed_out, st.ghost) = self.solo_state(i);
            let blk = Block { soloed_out: st.soloed_out && !st.ghost, ..blk };
            if st.scratch.len() < self.max_block {
                st.scratch.resize(self.max_block, 0.0);
            }
            if self.lfe_lowpass_hz > 0.0 {
                st.lfe.prepare(t.mixer.sends.len(), self.max_block);
            }
            key::feed_late(s, &mut st, &self.heard(), frames);
            let live_in = self.live_input(s, armed_input);
            process_strip(s, t, &mut st, &self.busses, &live_in, blk);
            let ch = st.buf.len();
            let target = self.target(self.plan.level.get(i).copied().unwrap_or(0));
            let wait = if pdc { target.saturating_sub(natural_delay(&self.plan, &self.targets, i, t, &st)) } else { 0 };
            st.align.set(wait, ch);
            st.align.process(&mut st.buf, frames);
            st.send_post_age = st.send_post_age.delayed(st.align.len);
            if !is_aux(t) && t.mixer.sends.iter().flatten().any(|x| x.pre_fader) {
                st.align_pre.set(wait, ch);
                st.align_pre.process(&mut st.pre, frames);
                st.send_pre_age = st.send_pre_age.delayed(st.align_pre.len);
            } else {
                st.align_pre.clear();
            }
            st.out_extra.set(self.output_wait(t, target), ch);
            self.route_strip(t, &mut st, blk);
            self.strips.insert(t.id, st);
        }
    }

    fn heard(&self) -> key::Heard<'_> {
        key::Heard { strips: &self.strips, busses: &self.busses, ghosts: &self.ghost_busses, targets: &self.targets }
    }

    /// Master faders process the main mix.
    fn render_masters(&mut self, s: &Session, blk: Block) {
        let Block { pos, frames, .. } = blk;
        // Master faders process the main mix.
        let transport = transport_at(s, pos, !self.monitor_only, self.recording, self.cycle(s));
        // The tracks and Aux returns in the main mix wait for the slowest.
        let mut age = send_automation::SignalAge::Known(0).delayed(self.track_latency + self.aux_latency);
        for t in s.tracks.iter().filter(|t| t.kind == TrackKind::Master && !t.inactive) {
            if let Some(mut strip) = self.strips.remove(&t.id) {
                key::feed_late(s, &mut strip, &self.heard(), frames);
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
                        apply_params(slot, ins, t, i, blk.clock(age).at(0));
                        slot.plugin.set_transport(&transport);
                        strip::run_plugin(slot, strip.keys.get_mut(i).and_then(Option::as_deref_mut), &mut strip.buf, age, frames);
                        if contain_failure(slot, &mut strip.buf, frames) {
                            strip.failures.record(i);
                        } else {
                            age = age.delayed(slot.plugin.latency());
                        }
                    }
                }
                // Read at every sample, like track faders: a breakpoint acts on its own sample.
                let clock = blk.clock(age);
                let level = volume_level(t);
                let ramp = fader_ramp(&mut strip.fader_db, [level, Level::Fixed(0.0)], clock, frames);
                copy_with_gain(&[level, ramp], clock, frames, f32::INFINITY, &strip.buf, &mut self.main);
                let m = self.meters.entry(t.id).or_default();
                m.measure(&self.main, frames, 0.0);
                m.plugin_failures = strip.failures;
                m.late = Late { fader: clock.late(), ..Late::default() };
                self.strips.insert(t.id, strip);
            }
        }
    }

    /// Add the metronome and copy the main mix to `out`.
    fn write_output(&mut self, s: &Session, blk: Block, out: &mut [Vec<f32>]) {
        let Block { pos, frames, .. } = blk;
        // Loudness: what a bounce of the main mix would report, so after the master fader and
        // without the metronome. Not while the transport is stopped: monitored inputs are not
        // part of the programme.
        if !self.monitor_only
            && let Some(m) = &mut self.loudness
        {
            m.process(&self.main, frames);
            self.main_loudness = Loudness::read(m);
        }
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
        self.target(self.plan.bus_level(bus))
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

    /// Send, meter and pan a processed strip into the busses / main mix.
    fn route_strip(&mut self, t: &Track, strip: &mut Strip, blk: Block) {
        strip.lfe.mutes.mark(strip.muted);
        self.route_strip_feeds(t, strip, blk);
        strip.lfe.settle(blk.frames);
    }

    fn route_strip_feeds(&mut self, t: &Track, strip: &mut Strip, blk: Block) {
        let frames = blk.frames;
        let m = self.meters.entry(t.id).or_default();
        // Nobody hears a ghost: its meter is empty, as the others' that the solo mutes.
        m.measure(&strip.buf, if strip.ghost { 0 } else { frames }, strip.gr);
        m.plugin_failures = strip.failures;
        m.late = Late {
            fader: strip.clock.late(),
            pre_fader_sends: blk.clock(strip.send_pre_age).late(),
            post_fader_sends: blk.clock(strip.send_post_age).late(),
        };
        let src_fmt = strip_format(t, strip.buf.len());
        let law = self.pan_law;
        let (lfe_hz, sample_rate) = (self.lfe_lowpass_hz, self.sample_rate);
        // While stopped (monitoring only) the position stands still, and the level of a send with it.
        let level_frames = if self.monitor_only { 1 } else { frames };
        // Mute automation gates the strip before its alignment delays; the filtered LFE feeds
        // are gated at the same frames, or the low-pass would ring on into the mute.
        let track_muted = strip::mute_automation_at(t);
        let gate = strip.clock;
        let muted_at = |delay: usize| {
            let clock = gate.delayed(delay);
            track_muted.as_ref().map(|muted| move |i: usize| muted(clock.at(i)))
        };
        for (i, snd) in t.mixer.sends.iter().enumerate() {
            let Some(snd) = snd else { continue };
            // Mute, a muted VCA master and solo-in-place silence what comes after the fader: a
            // pre-fader send taps the signal before them and keeps sending.
            if strip.muted && !snd.pre_fader {
                continue;
            }
            let tap = if snd.pre_fader { &strip.pre } else { &strip.buf };
            let age = if snd.pre_fader { strip.send_pre_age } else { strip.send_post_age };
            let clock = blk.clock(age);
            let Route::Bus(b) = &snd.target else { continue };
            // The solo leaves pre-fader sends alone, except in a stem. An aux that is a ghost plays what others do.
            let silenced = strip.soloed_out && (self.stem || !snd.pre_fader || (strip.ghost && is_aux(t)));
            let busses = (&mut self.busses, &mut self.ghost_busses);
            let Some(dst) = heard_bus(busses, b, silenced, strip.ghost) else { continue };
            let ordinary = !src_fmt.is_ambisonic() && !dst.fmt.is_ambisonic();
            let mute = ordinary.then(|| send_automation::Reader::for_send(t, AutoParam::SendMute, i, clock.at(0))).flatten();
            if mute.is_none() && snd.mute {
                continue;
            }
            let (gain, moving) = send_gain(t, i, snd.level_db, clock, level_frames);
            if gain <= 0.0 {
                continue;
            }
            dst.age.include(age);
            let src = with_level(moving, clock, frames, tap, &mut self.send_buf);
            let pan = (ordinary && src.len() == 1 && dst.fmt == ChannelFormat::Stereo)
                .then(|| send_automation::Reader::for_send(t, AutoParam::SendPan, i, clock.at(0)))
                .flatten();
            if let Some(pan) = pan {
                send_automation::apply_mono_stereo(src, frames, &mut dst.buf, gain, law, clock, pan, mute);
                continue;
            }
            // Mono sends use the send's own pan; stereo sends go straight to L/R.
            let stereo = if src.len() == 1 { [snd.pan, 0.0] } else { [-1.0, 1.0] };
            let surround = snd.surround.as_ref().or(if snd.follow_main_pan { t.mixer.surround.as_ref() } else { None });
            let spec = PanSpec { stereo, surround };
            // With the session's LFE low-pass on, the panner's LFE send goes through it apart.
            let lfe_send = (lfe_hz > 0.0).then(|| lfe::split(src_fmt, src.len(), dst.fmt, dst.buf.len(), &spec, law)).flatten();
            let m = match &lfe_send {
                Some(split) => split.rest,
                None => build_matrix(src_fmt, src.len(), dst.fmt, dst.buf.len(), &spec, law),
            };
            let filtered = match (&lfe_send, strip.lfe.sends.get_mut(i)) {
                (Some(split), Some(feed)) => {
                    feed.aim(lfe::bus_number(b));
                    // The low-pass keeps what went through, so it hears the signal without the level.
                    feed.filter(lfe_hz, sample_rate, tap, 0..frames, &split.gains);
                    apply_gain(moving.as_slice(), clock, frames, SEND_LEVEL_MAX_DB, &mut feed.buf);
                    // A pre-fader send taps the strip before the mute and keeps sending.
                    if !snd.pre_fader
                        && let Some(muted) = muted_at(strip.align.len)
                    {
                        feed.gate(0..frames, muted);
                    }
                    Some((&feed.buf, lfe::onto(split.channel)))
                }
                _ => None,
            };
            if let Some(mute) = mute {
                // The filtered send is gated by the same mute, read with a cursor of its own.
                if let Some((feed, onto)) = filtered
                    && let Some(mute) = send_automation::Reader::for_send(t, AutoParam::SendMute, i, clock.at(0))
                {
                    send_automation::apply_gated(feed, frames, &mut dst.buf, &onto, gain, clock, mute);
                }
                send_automation::apply_gated(src, frames, &mut dst.buf, &m, gain, clock, mute);
            } else {
                if let Some((feed, onto)) = filtered {
                    apply_matrix(feed, frames, &mut dst.buf, &onto, gain);
                }
                apply_matrix(src, frames, &mut dst.buf, &m, gain);
            }
        }
        let out_delay = match &t.mixer.output {
            Route::Main | Route::Bus(_) => strip.out_extra.len,
            _ => 0,
        };
        let src: &[Vec<f32>] = match &t.mixer.output {
            Route::Main | Route::Bus(_) if strip.out_extra.len > 0 => {
                if strip.outbuf.len() != strip.buf.len() {
                    strip.outbuf.clear();
                    strip.outbuf.resize_with(strip.buf.len(), || Vec::with_capacity(self.max_block));
                }
                for (d, src) in strip.outbuf.iter_mut().zip(strip.buf.iter()) {
                    d.clear();
                    d.extend_from_slice(src.get(..frames).unwrap_or(&[]));
                }
                strip.out_extra.process(&mut strip.outbuf, frames);
                &strip.outbuf
            }
            Route::Main | Route::Bus(_) => {
                strip.out_extra.pass(&strip.buf, frames);
                &strip.buf
            }
            _ => {
                strip.out_extra.clear();
                &strip.buf
            }
        };
        // Where the output's LFE feed goes: the main mix, or the number that stands for its bus
        // (never 2: those are odd).
        let out_to = match &t.mixer.output {
            Route::Bus(b) => lfe::bus_number(b),
            _ => 2,
        };
        let (dst, dst_fmt) = match &t.mixer.output {
            Route::Main if strip.ghost => return,
            Route::Main => (&mut self.main, self.main_fmt),
            Route::Bus(b) => match heard_bus((&mut self.busses, &mut self.ghost_busses), b, strip.ghost, strip.ghost) {
                Some(d) => {
                    d.age.include(strip.send_post_age.delayed(strip.out_extra.len));
                    (&mut d.buf, d.fmt)
                }
                None => return,
            },
            _ => return,
        };
        let clock = blk.clock(strip.send_post_age.delayed(out_delay));
        let mut start = 0;
        while start < frames {
            let (at, end) = pan_segment(t, clock, start, frames);
            let spec = PanSpec { stereo: pan_pair(t, src.len(), at), surround: t.mixer.surround.as_ref() };
            let lfe_send = (lfe_hz > 0.0).then(|| lfe::split(src_fmt, src.len(), dst_fmt, dst.len(), &spec, law)).flatten();
            match lfe_send {
                Some(split) => {
                    apply_matrix_span(src, start..end, dst, &split.rest, 1.0);
                    // An output moved to another destination takes none of the old one's audio along.
                    strip.lfe.out.aim(out_to);
                    strip.lfe.out.filter(lfe_hz, sample_rate, src, start..end, &split.gains);
                    // A strip is silent from the block that muted it to the block that unmuted it,
                    // and its output that many frames later as its alignment delays are long: the
                    // feed follows it.
                    let delay = strip.align.len + out_delay;
                    let automated = muted_at(delay);
                    if strip.lfe.mutes.any() || automated.is_some() {
                        let mutes = &strip.lfe.mutes;
                        let muted = |i: usize| mutes.at(i, delay) || automated.as_ref().is_some_and(|at| at(i));
                        strip.lfe.out.gate(start..end, muted);
                    }
                    apply_matrix_span(&strip.lfe.out.buf, start..end, dst, &lfe::onto(split.channel), 1.0);
                }
                None => {
                    let m = build_matrix(src_fmt, src.len(), dst_fmt, dst.len(), &spec, law);
                    apply_matrix_span(src, start..end, dst, &m, 1.0);
                }
            }
            start = end;
        }
    }
}

std::thread_local! {
    static AUDIO_THREAD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether a track of this kind has a pan and sends. A master fader processes the main mix where it is, and a VCA
/// passes no audio at all.
pub fn has_pan_and_sends(kind: TrackKind) -> bool {
    !matches!(kind, TrackKind::Master | TrackKind::Vca)
}

type Busses = HashMap<BusId, BusBuf>;

/// Where a strip's sound for bus `b` goes: into the mix, or, `silenced` by the solo, to the sidechains when it is a ghost.
fn heard_bus<'a>((mix, ghosts): (&'a mut Busses, &'a mut Busses), b: &BusId, silenced: bool, ghost: bool) -> Option<&'a mut BusBuf> {
    match (silenced, ghost) {
        (false, _) => mix.get_mut(b),
        (true, true) => ghosts.get_mut(b),
        (true, false) => None,
    }
}

/// How late the sound of the aux or late track at `i` is by itself, before it is aligned to its level.
fn natural_delay(plan: &key::Plan, targets: &[usize], i: usize, t: &Track, st: &Strip) -> usize {
    let input = if is_aux(t) { plan.input.get(i).and_then(|l| targets.get(*l)).copied().unwrap_or(0) } else { 0 };
    input.saturating_add(st.latency)
}

fn is_live(t: &Track) -> bool {
    !t.inactive && has_pan_and_sends(t.kind)
}

fn is_aux(t: &Track) -> bool {
    matches!(t.kind, TrackKind::Aux | TrackKind::Folder)
}

/// Metronome: a short synthesized blip on every beat of the tempo map, accented on beat 1 of
/// each bar. Settings come from `setup.click_countoff` (`click.*` values).
mod click;

/// Supported explicit metronome note denominators, shared by playback and the control API.
pub const CLICK_NOTE_DENOMINATORS: [f64; 7] = [1.0, 2.0, 4.0, 8.0, 16.0, 32.0, 64.0];

#[cfg(test)]
mod tests;

#[cfg(test)]
mod key_tests;
#[cfg(test)]
mod send_age_tests;
