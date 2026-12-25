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
    AutoParam, BusId, ChannelFormat, Clip, ClipContent, INSTRUMENT_AUTO_SLOT, Insert, Route, Session, SourceAudio, Speaker, SurroundPan, Track,
    TrackId, TrackKind,
};
use soundcraft_time::{Range, Samples, TICKS_PER_QUARTER};
use std::collections::{HashMap, HashSet};
use std::ops::Bound;
use std::sync::Arc;

mod automation;
mod clips;
mod instances;
mod lfe;
mod live_midi;
mod meter;
mod midi;
mod offline;
#[cfg(not(target_arch = "wasm32"))]
mod overview;
mod pan;
mod parts;
mod routing;
mod send_automation;
#[cfg(not(target_arch = "wasm32"))]
mod stream;
#[cfg(target_arch = "wasm32")]
#[path = "stream_wasm.rs"]
mod stream;
mod strip;
mod threads;

use automation::{
    Level, apply_gain, copy_with_gain, fader_ramp, pan_pair, pan_segment, send_gain, send_level, transport_at, volume_level, with_level,
};
pub use instances::{
    INSTRUMENT_SLOT, InstanceSpec, NewInstance, PluginFailures, PreparedInstance, create_instance, create_spec_instance, instance_specs,
    is_third_party, made_outside, param_text_on_this_thread,
};
pub use lfe::{LFE_LOWPASS_KEY, LFE_LOWPASS_RANGE, lfe_lowpass_hz};
pub use live_midi::{
    AUDITION_QUIET_SECS, AUDITION_RING_CAP_SECS, AUDITION_SILENT, AUDITION_TAIL_SECS, Audition, AuditionEvent, LiveMidi, MAX_MIDI_PORTS, MAX_OWNERS,
    MONITOR_ARMED_INPUT, MidiPorts, instrument_live_while_stopped, midi_port_bit, midi_thru, monitors_armed_input,
};
pub use meter::{Late, Loudness, StripMeter};
pub use midi::{delayed_tick, midi_offset, rtp_delay};
use midi::{sync_impulse, sync_sample};
pub use offline::{
    MAX_RENDER_SAMPLES, PreFader, RangeRender, fold_down_stereo, render_bus, render_clips, render_one_clip, render_range, render_track_pre_fader,
    source_channels,
};
#[cfg(not(target_arch = "wasm32"))]
pub use overview::{BuiltOverview, Keep, OverviewStore};
use pan::{PanSpec, apply_matrix, apply_matrix_span, build_matrix};
pub use pan::{itu_stereo_fold, mono_instrument_pan};
pub use parts::{MAX_OFFERS, Parts, PartsMaker, offers, swap_larger_map};
use parts::{Offered, bus_channels, new_bus, structure_key};
use routing::{active_vca, processing_order, solo_muted_tracks};
pub use routing::{reads_bus, solo_mutes};
pub use stream::playback_reading;
#[cfg(not(target_arch = "wasm32"))]
pub use stream::{MAX_STREAM_CHANNELS, open_streamed_audio, open_streamed_kept, open_streamed_mono};
pub use stream::{
    OVERVIEW_FRAMES, STREAM_BLOCK, STREAM_CACHE_BLOCKS, STREAM_CACHE_DEFAULT, STREAM_CACHE_MAX, STREAM_CACHE_MIN, StreamedAudio, cue_streams,
    open_streamed, open_streamed_until, read_failures, read_failures_by_source, read_failures_in, read_failures_since, registry_misses,
    set_stream_cache_limit, source_frames, source_span, stream_cache_limit, stream_cache_used, streamed, track_read_failures, whole,
};
use strip::{
    ArmedInput, Block, BusBuf, LiveInput, RouteMute, SlotCtx, Strip, apply_params, close_instrument_route, contain_failure,
    hosted_instrument_working, note_insert_latency, process_strip, reset_insert_history, strip_channels, strip_format,
};
#[cfg(test)]
use strip::{DelayLine, MAX_LATENCY};
use threads::run_strips;
pub use threads::{mark_audio_thread, on_audio_thread};

/// How many times [`MixEngine::warm_up_instruments`] waits for an instrument that keeps restarting.
const WARM_UP_ROUNDS: usize = 3;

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
    /// While [`Self::monitor_only`]: the engine runs only to keep hosted instruments
    /// ([`instrument_live_while_stopped`]) processing, nothing is monitored. Those instruments'
    /// tracks sound (their own keyboards play through their inserts and routing) and every other
    /// source track stays silent, inserts included, so loading an instrument does not make the
    /// rest of the session audible. Auxes, folders and the main outputs still carry what those
    /// instruments send them.
    pub instruments_only: bool,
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
    /// Parts made ahead for the next `sync` ([`MixEngine::offer`]).
    offered: Offered,
    /// Slots whose instance the host could not make again: `sync` takes the one they hold out of
    /// service instead of keeping it under a state it no longer has.
    unload: Vec<(TrackId, usize)>,
    /// Instances `sync` took out of service, for the host to drop (see [`MixEngine::take_retired`]).
    retired: Vec<Box<dyn Plugin>>,
    /// The next block sends plugins their start values: they are new, or were prepared again.
    start_values: bool,
    /// Ownership workspace reused for parallel strip processing.
    work: Vec<(usize, Strip)>,
    /// While the engine runs only for hosted instruments: the busses they reach this block.
    instrument_busses: Vec<BusId>,
    /// And whether they reach the main mix (the master faders' inserts run only then).
    instrument_main: bool,
    /// Master inserts processed on the last block. In stopped instruments-only rendering, losing
    /// the main route is the transition after which they would otherwise keep frozen history.
    master_inserts_ran: bool,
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

/// Whether an offline render processes `t` on the thread that drives it, the main thread, because a
/// hosted plugin on it gets a knob change: from a lane with points on a track whose automation mode
/// reads, from a MIDI controller, or its start values in the `first` block. Some plugins pass a change they get on any other thread on to the main
/// thread's message loop. That loop stands still while a command bounces, and runs only now and
/// then behind the Bounce dialog, so the change came late or never.
fn moves_hosted_knobs(t: &Track, first: bool) -> bool {
    let hosted = |ins: &Insert| is_third_party(&ins.plugin);
    let instrument = t.instrument.as_ref().is_some_and(hosted);
    if first && (instrument || t.mixer.inserts.iter().flatten().any(hosted)) {
        return true;
    }
    // The engine drives a plugin lane only when it has points and the track's automation mode reads.
    let reads = t.mixer.automation_mode.reads();
    let lane = |l: &soundcraft_model::AutomationLane| {
        reads
            && !l.points.is_empty()
            && match l.param {
                AutoParam::Plugin { slot: INSTRUMENT_AUTO_SLOT, .. } => instrument,
                AutoParam::Plugin { slot, .. } => t.mixer.inserts.get(usize::from(slot)).and_then(Option::as_ref).is_some_and(hosted),
                _ => false,
            }
    };
    let controllers = |c: &Clip| matches!(&c.content, ClipContent::Midi { sequence } if !sequence.ctrls.is_empty());
    t.automation.iter().any(lane) || instrument && t.clips().iter().any(controllers)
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
            latency: 0,
            track_latency: 0,
            aux_fed: Vec::new(),
            aux_latency: 0,
            input: Vec::new(),
            midi: Vec::new(),
            midi_ports: None,
            midi_lost: 0,
            audition: Vec::new(),
            audition_lost: false,
            monitor_only: false,
            instruments_only: false,
            recording: false,
            punch: None,
            metronome: false,
            external: false,
            offline: false,
            adopt: HashMap::new(),
            offered: Offered::default(),
            unload: Vec::new(),
            retired: Vec::new(),
            start_values: true,
            work: Vec::new(),
            instrument_busses: Vec::new(),
            instrument_main: false,
            master_inserts_ran: false,
            send_buf: vec![vec![0.0; max_block]; MAX_CHANNELS],
        }
    }

    /// Realtime mode: third-party plugins are created by the host and handed over with
    /// [`MixEngine::adopt`] instead of being created in `sync` (see the crate docs).
    pub fn set_external_instances(&mut self, on: bool) {
        self.external = on;
        if on {
            self.offered.reserve();
        }
    }

    /// Offline render (a bounce): plugins created from now on are told they render offline.
    pub fn set_offline(&mut self, on: bool) {
        self.offline = on;
    }

    /// Whether a track of `s` has a hosted instrument that keeps processing while stopped
    /// ([`instrument_live_while_stopped`]) and a working instance of it in place. A stored
    /// instrument without one (a plugin that is not installed, or one that failed) has nothing to
    /// keep running, so it does not keep a stopped engine awake. Does not allocate.
    pub fn hosted_instrument_live(&self, s: &Session) -> bool {
        s.tracks.iter().any(|t| self.strips.get(&t.id).is_some_and(|st| hosted_instrument_working(t, st)))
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
                self.offered.hand_back_name(old.id);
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
                self.offered.hand_back_name(p.id);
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

    /// [`MixEngine::take_retired`] into the empty `room`, whose capacity the engine then fills next. When nothing is
    /// retired it keeps the larger of the two.
    pub fn swap_retired(&mut self, room: &mut Vec<Box<dyn Plugin>>) {
        if room.is_empty() && (!self.retired.is_empty() || self.retired.capacity() < room.capacity()) {
            std::mem::swap(&mut self.retired, room);
        }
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
            s.route_muted = RouteMute::Open;
            s.fader_db = None;
            s.live.clear();
            s.align.clear();
            s.align_pre.clear();
            s.out_extra.clear();
            s.lfe.reset();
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

    /// Close the routes the last stopped instruments-only block kept alive, without rendering
    /// another block. Used when the last working hosted instrument goes away and the realtime
    /// callback becomes idle: insert tails that were legitimately still decaying must not freeze
    /// and return if a silent instrument later reopens the same route. Zeroed in place, no allocation.
    pub fn close_instrument_routes(&mut self, s: &Session) {
        for t in &s.tracks {
            let Some(strip) = self.strips.get_mut(&t.id) else { continue };
            let master_on_route = t.kind == TrackKind::Master && self.instrument_main;
            if !strip.on_instrument_route && !master_on_route {
                continue;
            }
            close_instrument_route(strip);
            // Masters do not pass through `process_strip`, where a reopened strip would clear
            // this again. Leave theirs untouched so a later close of a reopened route still resets.
            if t.kind != TrackKind::Master {
                strip.silenced = true;
            }
            strip.on_instrument_route = false;
        }
        self.instrument_busses.clear();
        self.instrument_main = false;
        self.master_inserts_ran = false;
    }

    /// [`MixEngine::reset`], then prepares the hosted plugins again: their own `reset` may keep
    /// audio (a VST3 processor that ignores leaving the processing state keeps its tail), and
    /// activating them again clears it.
    /// Offline only: plugins allocate when they activate.
    pub(crate) fn reset_and_reprepare(&mut self) {
        self.reset();
        self.start_values = true;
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
    ///
    /// Some ask to be restarted once they process (CLAP), which [`Plugin::idle`] does. A restarted
    /// instrument starts anew, so it runs on silence and is waited for again, a few times at most.
    /// True when an instrument's latency changed meanwhile, in `idle` or while processing (VST3):
    /// it may only delay by it once prepared again.
    pub(crate) fn warm_up_instruments(&mut self, s: &Session, pos: Samples, seconds: f64, settle: std::time::Duration) -> bool {
        self.ensure_synced(s);
        let frames = (f64::from(self.sample_rate) * seconds) as usize;
        let mut warmed = Vec::new();
        for t in s.tracks.iter().filter(|t| is_live(t)) {
            let Some(strip) = self.strips.get_mut(&t.id) else { continue };
            let before = strip.instrument.as_ref().map(|i| i.plugin.latency());
            if strip::warm_up_instrument(s, t, strip, pos, frames, self.max_block) {
                warmed.push((t.id, before));
            }
        }
        if warmed.is_empty() {
            return false;
        }
        let mut waiting: Vec<TrackId> = warmed.iter().map(|(id, _)| *id).collect();
        for _ in 0..WARM_UP_ROUNDS {
            if waiting.is_empty() {
                break;
            }
            std::thread::sleep(settle);
            waiting.retain(|id| {
                let (Some(t), Some(strip)) = (s.track(*id), self.strips.get_mut(id)) else { return false };
                let Some(inst) = &mut strip.instrument else { return false };
                let restarts = inst.plugin.restarts();
                inst.plugin.idle();
                inst.plugin.restarts() != restarts && strip::warm_up_instrument(s, t, strip, pos, frames, self.max_block)
            });
        }
        let mut changed = false;
        for (id, before) in warmed {
            if let Some(inst) = self.strips.get_mut(&id).and_then(|strip| strip.instrument.as_mut()) {
                changed |= Some(inst.plugin.latency()) != before;
                inst.plugin.reset();
            }
        }
        changed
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
        self.start_values = true;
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
            offered: &mut self.offered,
        };
        for (id, mut st) in self.strips.extract_if(|id, _| s.track(*id).is_none()) {
            if let Some(m) = self.meters.remove(&id) {
                cx.offered.hand_back_meter(m);
            }
            for p in st.plugins.drain(..) {
                cx.retire(p);
            }
            cx.retire(st.instrument.take());
            cx.offered.hand_back_strip(st);
        }
        let lfe_hz = lfe_lowpass_hz(s);
        for t in &s.tracks {
            let ch = strip_channels(t, main_ch);
            let strip = self.strips.entry(t.id).or_insert_with(|| {
                if let Some((strip, meter)) = cx.offered.strip(t.id) {
                    self.meters.insert(t.id, meter);
                    return strip;
                }
                cx.offered.made_here();
                Strip::new()
            });
            if strip.buf.len() != ch {
                // Clip effects, like the inserts below, are made for a number of channels.
                strip.clip_fx.clear();
            }
            if strip.buf.len() != ch || strip.buf.first().map_or(0, Vec::len) != mb {
                if cx.external {
                    cx.offered.made_here();
                    strip.make_room(ch, mb);
                } else {
                    strip.buf = vec![vec![0.0; mb]; ch];
                }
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
        for (_, p) in cx.adopt.drain() {
            cx.offered.hand_back_name(p.id);
            cx.retired.push(p.plugin);
        }
        self.unload.clear();
        if !self.external {
            self.retired.clear();
        }
        for b in &s.busses {
            if self.busses.get(&b.id).is_none_or(|bus| bus.buf.len() != bus_channels(b)) {
                let made = self.offered.bus(b.id).filter(|bus| bus.buf.len() == bus_channels(b)).unwrap_or_else(|| {
                    self.offered.made_here();
                    new_bus(b, mb)
                });
                if let Some(old) = self.busses.insert(b.id, made) {
                    self.offered.hand_back_bus(old);
                }
            }
            if let Some(bus) = self.busses.get_mut(&b.id) {
                bus.fmt = b.format;
            }
        }
        for (_, bus) in self.busses.extract_if(|id, _| s.bus(*id).is_none()) {
            self.offered.hand_back_bus(bus);
        }
        self.instrument_busses.reserve(s.busses.len());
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
        let key = structure_key(s);
        if key != self.synced {
            self.sync(s);
            if key != self.ordered {
                if !self.offered.order(key, &mut self.order) {
                    self.offered.made_here();
                    self.order = processing_order(s);
                }
                self.ordered = key;
            }
            self.synced = key;
        }
    }

    /// The tracks of `s` that are heard over `range` in the main mix, or in `bus` when one is
    /// named, muted as in the last block played.
    pub fn tracks_heard(&self, s: &Session, bus: Option<BusId>, range: Range) -> HashSet<TrackId> {
        let muted = |t: &Track| self.strips.get(&t.id).is_some_and(|strip| strip.muted);
        routing::tracks_heard_in(s, bus.map_or(Route::Main, Route::Bus), range, muted)
    }

    /// The plugins of `s` that are out of the signal path since they put out NaN or infinity, each
    /// as its track and slot (an insert index or [`INSTRUMENT_SLOT`]), in track order. Only those
    /// that are heard over `range` in the main mix, or in `bus` when one is named.
    pub fn failed_plugins(&self, s: &Session, bus: Option<BusId>, range: Range) -> Vec<(TrackId, usize)> {
        let failed = |p: &Option<strip::PluginSlot>| p.as_ref().is_some_and(|p| p.failed);
        if !self.strips.values().any(|strip| failed(&strip.instrument) || strip.plugins.iter().any(failed)) {
            return Vec::new();
        }
        let heard = self.tracks_heard(s, bus, range);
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
        let start = (!self.monitor_only).then_some(self.moved_to);
        let blk = Block { pos, start, frames, soloed_out: false };
        solo_muted_tracks(s, &mut self.solo_muted);
        let armed_input = self.armed_input(pos, frames);
        self.drop_silent_auditions(s);
        let order = std::mem::take(&mut self.order);
        let instruments_only = self.monitor_only && self.instruments_only;
        if instruments_only {
            self.mark_instrument_sources(s, &order);
        }
        // Phase 1: independent strips (audio, instrument, MIDI), in parallel except on the audio thread.
        let mut work = std::mem::take(&mut self.work);
        work.clear();
        for &i in &order {
            let Some(t) = s.tracks.get(i).filter(|t| is_live(t) && !is_aux(t)) else { continue };
            if let Some(st) = self.strips.remove(&t.id) {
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
        let first = std::mem::take(&mut self.start_values);
        let live_in = self.live_input(armed_input);
        let solo_muted = &self.solo_muted;
        let here = |(i, _): &(usize, Strip)| s.tracks.get(*i).is_some_and(|t| moves_hosted_knobs(t, first));
        run_strips(&mut work, here, |(i, st)| {
            if let Some(t) = s.tracks.get(*i) {
                let blk = Block { soloed_out: solo_muted.get(*i).copied().unwrap_or(false), ..blk };
                process_strip(s, t, st, &busses, &live_in, blk);
            }
        });
        if instruments_only {
            // The alignment delay `compensate_delay` is about to give each strip, so the sends'
            // mute lanes are read over the source positions the sends will carry.
            let lmax_t = slowest_track(s, &work);
            for (i, st) in work.iter_mut() {
                if let Some(t) = s.tracks.get(*i) {
                    let align = lmax_t.saturating_sub(st.latency);
                    route_onward(t, st, &busses, &mut self.instrument_busses, &mut self.instrument_main, blk, [align, align]);
                }
            }
        } else {
            // Its delay lines fill again meanwhile: a strip found muted at the next such stop
            // has to let them go then.
            work.iter_mut().for_each(|(_, st)| st.route_muted = RouteMute::Open);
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

    /// While the engine runs only for hosted instruments, starts this block's route marking: the
    /// instruments' own tracks are on their routes. What they reach is added as each strip is
    /// processed ([`route_onward`]), so the auxes and folders reading those busses follow in
    /// processing order. Everything else stays silent.
    fn mark_instrument_sources(&mut self, s: &Session, order: &[usize]) {
        self.instrument_busses.clear();
        self.instrument_main = false;
        for &i in order {
            let Some(t) = s.tracks.get(i).filter(|t| !is_aux(t)) else { continue };
            if let Some(st) = self.strips.get_mut(&t.id) {
                st.on_instrument_route = is_live(t) && hosted_instrument_working(t, st);
            }
        }
    }

    /// The live audio and MIDI input of the block.
    fn live_input(&self, armed_input: ArmedInput) -> LiveInput<'_> {
        LiveInput {
            input: &self.input,
            midi: &self.midi,
            ports: self.midi_ports.as_deref(),
            midi_lost: self.midi_lost,
            audition: &self.audition,
            audition_lost: self.audition_lost,
            monitor_only: self.monitor_only,
            instruments_only: self.monitor_only && self.instruments_only,
            recording: self.recording,
            armed_input,
        }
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
        for b in self.busses.values_mut() {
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
                    note_insert_latency(t, st, blk, age);
                }
            }
        }
        let lmax_t = slowest_track(s, work);
        let lmax_a =
            if pdc { self.strips.iter().filter(|(id, _)| s.track(**id).is_some_and(is_aux)).map(|(_, st)| st.latency).max().unwrap_or(0) } else { 0 };
        // The master faders' inserts delay the whole main mix, so their latency is part of the
        // mix's too (the faders run one after the other: it adds up).
        let mut lmax_m = 0usize;
        if pdc {
            for t in s.tracks.iter().filter(|t| t.kind == TrackKind::Master && !t.inactive) {
                if let Some(st) = self.strips.get_mut(&t.id) {
                    note_insert_latency(t, st, blk, send_automation::SignalAge::Known(0).delayed(lmax_t + lmax_a + lmax_m));
                    lmax_m = lmax_m.saturating_add(st.latency);
                }
            }
        }
        self.track_latency = lmax_t;
        self.latency = lmax_t + lmax_a + lmax_m;
        // An aux that returns onto a bus delays it by the slowest aux return, so the tracks routed
        // to that bus wait as well (as the ones routed to the main mix do) and the bus lines up.
        self.aux_latency = lmax_a;
        self.aux_fed.clear();
        if pdc {
            for t in s.tracks.iter().filter(|t| is_aux(t) && is_live(t)) {
                if let Route::Bus(b) = &t.mixer.output
                    && !self.aux_fed.contains(b)
                {
                    self.aux_fed.push(*b);
                }
            }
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
            } else {
                // Nothing goes in: what it holds is no longer the audio just before.
                st.align_pre.clear();
            }
            let waits = match &t.mixer.output {
                Route::Main => true,
                Route::Bus(b) => self.aux_fed.contains(b),
                _ => false,
            };
            st.out_extra.set(if waits { lmax_a } else { 0 }, ch);
        }
        for (i, st) in work.iter_mut() {
            if let Some(t) = s.tracks.get(*i) {
                self.route_strip(s, t, st, blk);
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
        for (i, t) in order.iter().filter_map(|&i| Some((i, s.tracks.get(i)?))).filter(|(_, t)| is_live(t) && is_aux(t)) {
            let Some(mut st) = self.strips.remove(&t.id) else { continue };
            let blk = Block { soloed_out: self.solo_muted.get(i).copied().unwrap_or(false), ..blk };
            if st.scratch.len() < self.max_block {
                st.scratch.resize(self.max_block, 0.0);
            }
            if self.lfe_lowpass_hz > 0.0 {
                st.lfe.prepare(t.mixer.sends.len(), self.max_block);
            }
            let instruments_only = self.monitor_only && self.instruments_only;
            if instruments_only {
                st.on_instrument_route = matches!(&t.mixer.input, Route::Bus(b) if self.instrument_busses.contains(b));
            }
            let live_in = self.live_input(armed_input);
            process_strip(s, t, &mut st, &self.busses, &live_in, blk);
            let align = if pdc { lmax_a.saturating_sub(st.latency) } else { 0 };
            if instruments_only {
                route_onward(t, &mut st, &self.busses, &mut self.instrument_busses, &mut self.instrument_main, blk, [align, 0]);
            } else {
                st.route_muted = RouteMute::Open;
            }
            let ch = st.buf.len();
            st.align.set(align, ch);
            st.align.process(&mut st.buf, frames);
            st.send_post_age = st.send_post_age.delayed(st.align.len);
            st.out_extra.set(0, ch);
            self.route_strip(s, t, &mut st, blk);
            self.strips.insert(t.id, st);
        }
    }

    /// Master faders process the main mix.
    fn render_masters(&mut self, s: &Session, blk: Block) {
        let Block { pos, frames, .. } = blk;
        // Master faders process the main mix.
        let transport = transport_at(s, pos, !self.monitor_only, self.recording);
        // Kept running only for hosted instruments that do not reach the main mix: it is silent,
        // and so are the master faders' inserts.
        let quiet = self.monitor_only && self.instruments_only && !self.instrument_main;
        let inserts_ran = std::mem::replace(&mut self.master_inserts_ran, !quiet);
        if quiet && inserts_ran {
            // Master inserts are skipped from here on. Clear what they still hold once, or it
            // comes back when an instrument reaches the main mix again.
            for t in s.tracks.iter().filter(|t| t.kind == TrackKind::Master) {
                if let Some(strip) = self.strips.get_mut(&t.id) {
                    reset_insert_history(strip);
                }
            }
        }
        // The tracks and Aux returns in the main mix wait for the slowest.
        let mut age = send_automation::SignalAge::Known(0).delayed(self.track_latency + self.aux_latency);
        for t in s.tracks.iter().filter(|t| t.kind == TrackKind::Master) {
            if t.inactive {
                // Nothing measures it now: its last reading would stay on the strip.
                if let Some(m) = self.meters.get_mut(&t.id) {
                    m.reset_levels();
                }
                continue;
            }
            if let Some(strip) = self.strips.get_mut(&t.id) {
                for (dst, src) in strip.buf.iter_mut().zip(self.main.iter()) {
                    if let (Some(d), Some(sr)) = (dst.get_mut(..frames), src.get(..frames)) {
                        d.copy_from_slice(sr);
                    }
                }
                strip.gr = 0.0;
                for (i, ins) in t.mixer.inserts.iter().enumerate() {
                    if let (Some(ins), Some(Some(slot))) = (ins, strip.plugins.get_mut(i))
                        && !quiet
                        && ins.active
                        && !ins.bypass
                        && !slot.failed
                    {
                        apply_params(slot, ins, t, i, blk.clock(age).at(0));
                        slot.plugin.set_transport(&transport);
                        slot.plugin.process(&mut strip.buf, frames);
                        if contain_failure(slot, &mut strip.buf, frames) {
                            strip.failures.record(i);
                        } else {
                            age = age.delayed(slot.plugin.latency());
                            if strip.gr == 0.0 {
                                strip.gr = slot.plugin.gain_reduction_db();
                            }
                        }
                    }
                }
                // Read at every sample, like track faders: a breakpoint acts on its own sample.
                let clock = blk.clock(age);
                let level = volume_level(t);
                let ramp = fader_ramp(&mut strip.fader_db, [level, Level::Fixed(0.0)], clock, frames);
                copy_with_gain(&[level, ramp], clock, frames, f32::INFINITY, &strip.buf, &mut self.main);
                let m = self.meters.entry(t.id).or_default();
                m.measure(&self.main, frames, strip.gr);
                m.plugin_failures = strip.failures;
                m.late = Late { fader: clock.late(), ..Late::default() };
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

    /// Send, meter and pan a processed strip into the busses / main mix.
    fn route_strip(&mut self, s: &Session, t: &Track, strip: &mut Strip, blk: Block) {
        strip.lfe.mutes.mark(strip.muted);
        self.route_strip_feeds(s, t, strip, blk);
        strip.lfe.settle(blk.frames);
    }

    fn route_strip_feeds(&mut self, s: &Session, t: &Track, strip: &mut Strip, blk: Block) {
        let frames = blk.frames;
        let m = self.meters.entry(t.id).or_default();
        m.measure(&strip.buf, frames, strip.gr);
        m.plugin_failures = strip.failures;
        m.late = Late {
            fader: strip.clock.late(),
            pre_fader_sends: blk.clock(strip.send_pre_age).late(),
            post_fader_sends: blk.clock(strip.send_post_age).late(),
        };
        let src_fmt = strip_format(t, strip.buf.len());
        let law = self.pan_law;
        let (lfe_hz, sample_rate) = (self.lfe_lowpass_hz, self.sample_rate);
        // Mute automation gates the strip before its alignment delays; the filtered LFE feeds
        // are gated at the same frames, or the low-pass would ring on into the mute.
        let track_muted = (lfe_hz > 0.0).then(|| strip::mute_automation_at(t, active_vca(s, t))).flatten();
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
            let Some(dst) = self.busses.get_mut(b) else { continue };
            let ordinary = !src_fmt.is_ambisonic() && !dst.fmt.is_ambisonic();
            let mute = ordinary.then(|| send_automation::Reader::for_send(t, AutoParam::SendMute, i, clock.at(0))).flatten();
            if mute.is_none() && snd.mute {
                continue;
            }
            let (gain, moving) = send_gain(t, i, snd.level_db, clock, frames);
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
            Route::Main => (&mut self.main, self.main_fmt),
            Route::Bus(b) => match self.busses.get_mut(b) {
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

/// Whether send `i` of `t` can carry anything onto its bus in the block of `frames`
/// whose source samples sit at `clock` (`ordinary`: neither end is ambisonic, so the send's mute
/// lane applies): one at no gain carries nothing, nor one muted throughout the block (by its
/// mute, or by its Send Mute lane over the same source positions the send's gate reads). The
/// route marking of a stopped engine kept running for hosted instruments skips such a send.
/// Normal playback and bounces do not: they run the send and gate its result, so stateful
/// processing such as the LFE low-pass does not reset inside a whole-block mute.
fn send_carries(t: &Track, i: usize, snd: &soundcraft_model::SendSlot, ordinary: bool, clock: send_automation::Clock, frames: usize) -> bool {
    if db_to_gain(send_level(t, i, snd.level_db, clock.at(0))) <= 0.0 {
        return false;
    }
    let start = clock.at(0);
    match ordinary.then(|| send_automation::Reader::for_send(t, AutoParam::SendMute, i, start)).flatten() {
        Some(mute) => mute.opens_within(start, clock.at(frames.saturating_sub(1))),
        None => !snd.mute,
    }
}

/// Route marking of a stopped engine kept running for hosted instruments, after `st` (of track
/// `t`) was processed: a strip on an instrument's route adds the busses and the main mix it
/// reaches, through its output and the sends [`MixEngine::route_strip`] will not skip. A muted
/// strip (its own mute, solo or a VCA's: the value the fader used; or its Mute lane closed for
/// the whole block, which silenced its audio after the fader) reaches nothing through its output
/// or its post-fader sends, but its pre-fader sends tap the signal before the mute and keep
/// sending, as they do while playing. When it turns muted, or what mutes it changes, what its
/// post-fader delay compensation holds is let go, so none of it reaches an output that the
/// marking no longer keeps awake (the master inserts would be passed by). `align` is the
/// alignment delay the strip's post- and pre-fader sends will be given in this block, so a
/// send's mute lane is read at the same source positions [`MixEngine::route_strip`] gates.
fn route_onward(
    t: &Track,
    st: &mut Strip,
    busses: &HashMap<BusId, BusBuf>,
    reached: &mut Vec<BusId>,
    main: &mut bool,
    blk: Block,
    align: [usize; 2],
) {
    let Block { frames, .. } = blk;
    let mute = match st.on_instrument_route {
        true if st.muted => RouteMute::Fader,
        true if st.mute_gated => RouteMute::Lane,
        _ => RouteMute::Open,
    };
    let muted = mute != RouteMute::Open;
    // Only what comes after the fader is muted: the pre-fader delay line goes on feeding the
    // pre-fader sends, which stay open.
    if muted && mute != st.route_muted {
        st.align.clear();
        st.out_extra.clear();
    }
    st.route_muted = mute;
    if !st.on_instrument_route {
        return;
    }
    let src_fmt = strip_format(t, st.buf.len());
    let open_sends = t.mixer.sends.iter().enumerate().filter_map(|(k, x)| x.as_ref().map(|x| (k, x))).filter(|(k, x)| {
        let Route::Bus(b) = &x.target else { return false };
        if muted && !x.pre_fader {
            return false;
        }
        let age = if x.pre_fader { st.send_pre_age.delayed(align[1]) } else { st.send_post_age.delayed(align[0]) };
        busses.get(b).is_some_and(|dst| {
            let ordinary = !src_fmt.is_ambisonic() && !dst.fmt.is_ambisonic();
            send_carries(t, *k, x, ordinary, blk.clock(age), frames)
        })
    });
    let output = (!muted).then_some(&t.mixer.output);
    for route in output.into_iter().chain(open_sends.map(|(_, x)| &x.target)) {
        match route {
            Route::Main => *main = true,
            Route::Bus(b) if !reached.contains(b) => reached.push(*b),
            _ => {}
        }
    }
}

/// The slowest insert latency among the independent strips in `work`, which every one of them
/// is aligned to (zero without delay compensation).
fn slowest_track(s: &Session, work: &[(usize, Strip)]) -> usize {
    if s.edit.delay_compensation { work.iter().map(|(_, st)| st.latency).max().unwrap_or(0) } else { 0 }
}

/// Whether a track of this kind has a pan and sends. A master fader processes the main mix where it is, and a VCA
/// passes no audio at all.
pub fn has_pan_and_sends(kind: TrackKind) -> bool {
    !matches!(kind, TrackKind::Master | TrackKind::Vca)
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
mod send_age_tests;
