//! The Orion-Studio mix engine.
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
//! [`ChannelFormat::speakers`](orion_model::ChannelFormat::speakers)). Routing a strip into a
//! destination builds a gain matrix per block:
//! - mono/stereo sources into a stereo destination use the stereo pan exactly as before;
//! - into a multichannel destination they use the track's [`SurroundPan`] (pairwise
//!   constant-power panner over the speaker layout, see `orion_dsp::pan::surround_gains`),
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
//! [`Insert::state`]: orion_model::Insert::state
//! [`Insert::sample`]: orion_model::Insert::sample
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use orion_dsp::pan::{PanLaw, SpeakerPos, SurroundParams, gains};
use orion_dsp::{Plugin, SampleSource, Transport, db_to_gain};
use orion_midi::CtrlKind;
use orion_model::{
    AutoParam, BusId, ChannelFormat, Clip, ClipContent, INSTRUMENT_AUTO_SLOT, Insert, Route, Session, SourceAudio, Speaker, SurroundPan, Track,
    TrackId, TrackKind,
};
use orion_time::{Range, Samples, TICKS_PER_QUARTER};
use std::collections::{HashMap, HashSet};
use std::ops::Bound;
use std::sync::Arc;

mod ara;
mod automation;
mod clips;
pub mod downmix;
pub use clips::plays_as_recorded;
#[cfg(not(target_arch = "wasm32"))]
mod helpers;
mod instances;
mod key;
mod lfe;
mod live_midi;
mod meter;
mod midi;
pub mod mono;
mod offline;
#[cfg(not(target_arch = "wasm32"))]
mod overview;
pub mod pads;
mod pan;
mod param_steps;
mod parts;
#[cfg(target_os = "linux")]
mod priority;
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
use automation::{
    Level, apply_gain_span, copy_with_gain, fader_ramp, pan_pair, pan_segment, send_fader, send_gain, send_ramp, transport_at, volume_level,
    with_level,
};
pub use automation::{guide_shift, pan_guide, pan_guide_key};
pub use instances::{
    INSTRUMENT_SLOT, InstanceSpec, NewInstance, PluginFailures, PreparedInstance, create_instance, create_spec_instance, follow_rigs,
    instance_channels, instance_specs, is_third_party, made_outside, param_text_on_this_thread, same_settings,
};
pub use key::{KeySource, can_listen, is_kept_param, is_key_param, key_source, makes_a_loop, set_key_source, takes_key, unheard_auxes};
pub use lfe::{LFE_LOWPASS_KEY, LFE_LOWPASS_RANGE, lfe_lowpass_hz};
pub use live_midi::{
    AUDITION_QUIET_SECS, AUDITION_RING_CAP_SECS, AUDITION_SILENT, AUDITION_TAIL_SECS, Audition, AuditionEvent, LiveMidi, MAX_MIDI_PORTS, MAX_OWNERS,
    MONITOR_ARMED_INPUT, MPE_CHANNEL, MUTE_ARMED_STOPPED, MidiPorts, NO_MIDI_THRU, midi_channel_key, midi_port_bit, midi_thru, monitors_armed_input,
};
pub use meter::{Delay, Late, Loudness, StripMeter};
pub use midi::{delayed_tick, midi_offset, rtp_delay, silenced_pitches};
use midi::{sync_impulse, sync_sample};
pub use offline::{
    MAX_RENDER_SAMPLES, PreFader, RangeRender, fold_down_stereo, render_bus, render_clips, render_one_clip, render_range, render_track_pre_fader,
    source_channels,
};
#[cfg(not(target_arch = "wasm32"))]
pub use overview::{BuiltOverview, Keep, OverviewStore};
use pan::{PanSpec, apply_matrix_span, build_matrix};
pub use pan::{itu_stereo_fold, mono_instrument_pan, place_in_room};
use param_steps::run_plugin;
pub use parts::{MAX_OFFERS, Parts, PartsMaker, offers, swap_larger_map};
use parts::{Offered, bus_channels, new_bus, structure_key};
#[cfg(target_os = "linux")]
pub use priority::{PriorityRefused, lower_audio_priority, raise_audio_priority};
pub use routing::{
    GROUP_TRACK, LISTEN_LEVEL, Listen, device_inputs_needed, device_outputs_needed, hardware_inserts, hears_audio_input, listen_mode,
    plays_live_input, reads_bus, returns_behind, solo_mutes, uses_hardware,
};
use routing::{active_vca, processing_order, solo_muted_tracks};
pub use stream::playback_reading;
#[cfg(not(target_arch = "wasm32"))]
pub use stream::{MAX_STREAM_CHANNELS, open_streamed_audio, open_streamed_kept, open_streamed_mono};
pub use stream::{
    OVERVIEW_FRAMES, STREAM_BLOCK, STREAM_CACHE_BLOCKS, STREAM_CACHE_MAX, STREAM_CACHE_MIN, StreamedAudio, cue_streams, open_streamed,
    open_streamed_until, prime_streams, process_memory, read_failures, read_failures_by_source, read_failures_in, read_failures_since,
    registry_misses, set_stream_cache_limit, source_frames, source_span, stream_cache_default, stream_cache_limit, stream_cache_used, streamed,
    track_read_failures, whole,
};
use strip::{
    ArmedInput, Block, BusAge, BusBuf, LiveInput, SlotCtx, Strip, apply_params, contain_failure, note_insert_latency, process_strip, strip_channels,
    strip_format,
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

/// Where a track's fader stops in playback: its volume, trim and VCA levels together go no higher.
pub const FADER_MAX_DB: f32 = 12.0;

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
    /// Independent hardware paths, indexed by physical channel. Empty for offline rendering.
    physical: Vec<Vec<f32>>,
    /// The device's output channels ([`MixEngine::set_hardware_channels`]); 0 for offline rendering.
    device_channels: usize,
    main_fmt: ChannelFormat,
    pub meters: HashMap<TrackId, StripMeter>,
    pub main_meter: StripMeter,
    /// The session's LFE low-pass corner for the block being rendered, Hz (0: off).
    lfe_lowpass_hz: f32,
    /// Loudness of the main mix, after the master fader and before the metronome. `None` unless a
    /// host asked for it ([`MixEngine::measure_loudness`]).
    loudness: Option<orion_dsp::meter::LoudnessMeter>,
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
    /// The soloed tracks in a listen mode ([`listen_mode`]), and how they are listened to in this block.
    listen: Vec<Vec<f32>>,
    /// The metronome alone, for the listen bus.
    click: Vec<Vec<f32>>,
    listening: Option<Listen>,
    /// A track is soloed in a listen mode now (`listening` lasts until it has faded out).
    listens: bool,
    /// How far the mix has given way to `listen` (0 to 1): it fades over, so that a solo doesn't click.
    listen_share: f32,
    /// The main output on fewer speakers ([`downmix`]).
    fold: downmix::MonitorFold,
    mono: mono::MonoOutput,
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
    /// Named output paths (indices into `Session::outputs`) that share a physical channel with
    /// the main mix's path or with a path that an aux, or a track rendered among them, plays onto,
    /// directly or through other such paths: tracks routed to one wait as the main mix does.
    aux_fed_outputs: Vec<usize>,
    /// Named output paths other than the main mix's that share a physical channel with it,
    /// directly or through other paths: what is routed to one waits for the master faders' inserts
    /// as well, as the main mix does.
    main_outputs: Vec<usize>,
    /// Scratch space for the two closures above.
    overlaps: Overlaps,
    /// Latency of the master faders' inserts.
    master_latency: usize,
    /// How much later than `track_latency` the slowest aux return is.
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
    /// What a send with a moving level taps, with that level.
    send_buf: Vec<Vec<f32>>,
    /// The threads that render strips beside the audio thread, and the time the strips of the last block took together.
    #[cfg(not(target_arch = "wasm32"))]
    helpers: Option<Arc<helpers::Helpers>>,
    #[cfg(not(target_arch = "wasm32"))]
    spent: std::time::Duration,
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
    let lane = |l: &orion_model::AutomationLane| {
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
            physical: Vec::new(),
            device_channels: 0,
            main_fmt: ChannelFormat::Stereo,
            meters: HashMap::new(),
            main_meter: StripMeter::with_channels(0),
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
            listen: vec![vec![0.0; max_block]; MAIN_CHANNELS],
            click: vec![vec![0.0; max_block]; MAIN_CHANNELS],
            listening: None,
            listens: false,
            listen_share: 0.0,
            fold: Default::default(),
            mono: mono::MonoOutput::default(),
            plan: key::Plan::default(),
            targets: Vec::new(),
            latency: 0,
            track_latency: 0,
            aux_fed_outputs: Vec::new(),
            main_outputs: Vec::new(),
            overlaps: Overlaps::default(),
            master_latency: 0,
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
            offered: Offered::default(),
            unload: Vec::new(),
            retired: Vec::new(),
            start_values: true,
            work: Vec::new(),
            send_buf: vec![vec![0.0; max_block]; MAX_CHANNELS],
            #[cfg(not(target_arch = "wasm32"))]
            helpers: None,
            #[cfg(not(target_arch = "wasm32"))]
            spent: std::time::Duration::ZERO,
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

    /// Has the app's helper threads render strips beside the audio thread ([`MixEngine::render_shared`]). Starts them if
    /// need be, so not on the audio thread.
    pub fn use_helpers(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.helpers = helpers::Helpers::of_the_app();
        }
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

    /// Sends the value `s` stores for a parameter to its plugin again in the next block. A plugin that
    /// changed it by itself may not have it any more, though the session didn't change. Does not
    /// allocate.
    pub fn resend_param(&mut self, s: &Session, track: TrackId, slot: usize, id: &str) {
        let (Some(t), Some(strip)) = (s.track(track), self.strips.get_mut(&track)) else { return };
        let (ins, live) = if slot == INSTRUMENT_SLOT {
            (t.instrument.as_ref(), strip.instrument.as_mut())
        } else {
            (t.mixer.inserts.get(slot).and_then(Option::as_ref), strip.plugins.get_mut(slot).and_then(Option::as_mut))
        };
        let (Some(ins), Some(live)) = (ins, live) else { return };
        if ins.params.contains_key(id) {
            live.send_again(id);
        }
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

    /// Reserve the device's output channels before the first audio block.
    pub fn set_hardware_channels(&mut self, channels: usize) {
        self.device_channels = channels;
        self.physical.resize_with(channels.min(MAX_HARDWARE_CHANNELS), || vec![0.0; self.max_block]);
    }

    /// Goes on with the device's output channels of `old`, an engine for blocks of the same length, and leaves it its
    /// own. Allocates and frees nothing.
    pub fn take_hardware_channels(&mut self, old: &mut MixEngine) {
        std::mem::swap(&mut self.device_channels, &mut old.device_channels);
        std::mem::swap(&mut self.physical, &mut old.physical);
        self.clear_hardware_output(self.max_block);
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
            s.forget_faders();
            s.live.clear();
            s.forget_delay();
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
        self.loudness = on.then(|| orion_dsp::meter::LoudnessMeter::new(self.sample_rate, MAX_CHANNELS));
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

    /// Runs the hosted inserts the session moves knobs of on `seconds` of silence before a render of
    /// `range`, in the main mix or in `bus`, and resets them (see [`strip::settle_inserts`]). Only on
    /// the tracks heard there. True when that changed a latency. Offline only, on the thread that owns
    /// the plugins: it allocates and gives them main-thread time.
    pub(crate) fn settle_inserts(&mut self, s: &Session, bus: Option<BusId>, range: Range, seconds: f64) -> bool {
        self.ensure_synced(s);
        let frames = (f64::from(self.sample_rate) * seconds) as usize;
        let heard = self.tracks_heard(s, bus, range);
        let mut changed = false;
        for t in s.tracks.iter().filter(|t| heard.contains(&t.id)) {
            if let Some(strip) = self.strips.get_mut(&t.id) {
                changed |= strip::settle_inserts(s, t, strip, range.start, frames, self.max_block);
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

    /// Gives the main mix the format of the session. A host does it before the audio thread gets a new engine, which
    /// then has no need to.
    pub fn fit_main(&mut self, s: &Session) {
        let main_ch = main_channels(s);
        let fmt = s.main_format();
        let resized = self.main.len() != main_ch;
        if resized {
            self.main = vec![vec![0.0; self.max_block]; main_ch];
            self.listen = self.main.clone();
            self.click = self.main.clone();
        }
        if resized || fmt != self.main_fmt {
            // Another main format is another programme: what was measured no longer applies, and
            // the speakers (so the channel weights) may be others at the same channel count
            // (7.1.2 to 5.1.4).
            self.main_fmt = fmt;
            self.reset_loudness();
            self.weigh_loudness();
        }
    }

    /// Bring plugin instances in line with the session (creates/destroys as needed). Allocates;
    /// call outside the realtime thread when the document changes, or let `render` do it.
    pub fn sync(&mut self, s: &Session) {
        self.start_values = true;
        let mb = self.max_block;
        let main_ch = main_channels(s);
        if self.external && self.main.len() != main_ch {
            self.offered.made_here();
        }
        self.fit_main(s);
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
            if strip.buf.len() != ch || strip.buf.first().map_or(0, Vec::len) != mb {
                if let Some(mut room) = cx.offered.width(t.id, ch) {
                    strip.move_to(&mut room);
                    cx.offered.hand_back_strip(room);
                } else if cx.external {
                    cx.offered.made_here();
                    strip.make_room(ch, mb);
                } else {
                    strip.buf = vec![vec![0.0; mb]; ch];
                    strip.steps = param_steps::room(ch);
                }
            }
            cx.offered.place_send_lines(t.id, ch, strip);
            if strip.fit_send_lines(t, ch) && cx.external {
                cx.offered.made_here();
            }
            // An inactive track is left out of every block, so nothing settles its LFE feeds:
            // they forget here what they filtered, and none of it rings on when it is active
            // again. Its faders forget their levels, too. The feeds' buffers are sized here as
            // well, not in the first block that filters.
            if t.inactive {
                strip.lfe.reset();
                strip.forget_faders();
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
                        // The preamp's window finds it by its track.
                        if let Some(made) = slot.as_mut().filter(|_| idx == orion_model::PREAMP_SLOT) {
                            made.plugin.set_track(t.id.0);
                        }
                    }
                    None => {
                        let old = slot.take();
                        cx.retire(old);
                    }
                    _ => {}
                }
                if let (Some(slot), Some(i)) = (slot.as_mut(), ins) {
                    // RELAY's window finds its levels by where it is, also once it was moved.
                    if i.plugin == orion_dsp::plugins::relay::ID {
                        slot.plugin.set_place(t.id.0, idx);
                    }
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
                strip.pads = Default::default();
                // The notes sounding went with the old instance: the new one is struck with the
                // clip notes held where it starts, and given their controllers, as after a seek.
                strip.held.clear();
                strip.chase = true;
            }
            sync_sample(strip, want, s);
            pads::sync_pads(strip, want, s, t.id);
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
        let resynced = key != self.synced;
        if resynced {
            self.sync(s);
            if key != self.ordered {
                if !self.offered.order(key, &mut self.order, &mut self.plan) {
                    self.offered.made_here();
                    (self.order, self.plan) = key::order(s);
                }
                key::sync(s, &mut self.strips, &self.plan, self.max_block);
                self.targets.clear();
                self.targets.reserve(self.plan.main + 1);
                self.silent.reserve(s.tracks.len());
                self.ghosts.reserve(s.tracks.len());
                self.ghost_busses.clear();
                if self.plan.has_keys() {
                    self.ghost_busses.extend(s.busses.iter().map(|b| (b.id, new_bus(b, self.max_block))));
                }
                self.ordered = key;
            }
            self.synced = key;
        }
        self.offered.place_clip_fx(s, &mut self.strips);
        if resynced {
            // Clip effects, like the inserts, are made for a number of channels.
            for strip in self.strips.values_mut() {
                let ch = strip.buf.len();
                strip.clip_fx.retain(|_, fx| fx.channels() == ch);
            }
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
        self.render_block((s, None), pos, frames, out);
    }

    /// The same for the audio thread, of a session the helper threads can read as well ([`MixEngine::use_helpers`]).
    pub fn render_shared(&mut self, s: &Arc<Session>, pos: Samples, frames: usize, out: &mut [Vec<f32>]) {
        self.render_block((s, Some(s)), pos, frames, out);
    }

    fn render_block(&mut self, (s, shared): (&Session, Option<&Arc<Session>>), pos: Samples, frames: usize, out: &mut [Vec<f32>]) {
        let frames = frames.min(self.max_block);
        self.begin_block(s, pos, frames);
        stream::next_render_round();
        let start = (!self.monitor_only).then_some(self.moved_to);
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
        let first = std::mem::take(&mut self.start_values);
        let here = |(i, _): &(usize, Strip)| s.tracks.get(*i).is_some_and(|t| moves_hosted_knobs(t, first));
        let mut from = 0;
        let mut spent = std::time::Duration::ZERO;
        while let Some(now) = work.get(from).map(|w| self.wave(w)) {
            let len = work.iter().skip(from).take_while(|w| self.wave(w) == now).count();
            let (done, rest) = work.split_at_mut(from);
            let Some(strips) = rest.get_mut(..len) else { break };
            for (_, st) in strips.iter_mut().filter(|_| now > 0) {
                key::feed_early(s, st, done, self.pan_law, frames, |age| blk.clock(age));
            }
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(took) = shared.and_then(|s| self.render_with_helpers(s, &mut work, (from, len), armed_input, blk)) {
                spent += took;
                from += len;
                continue;
            }
            #[cfg(not(target_arch = "wasm32"))]
            let began = std::time::Instant::now();
            let live_in = self.live_input(s, armed_input);
            let Some(strips) = work.get_mut(from..from + len) else { break };
            run_strips(strips, here, |(i, st)| {
                if let Some(t) = s.tracks.get(*i) {
                    let blk = Block { soloed_out: st.soloed_out && !st.ghost, ..blk };
                    process_strip(s, t, st, &self.busses, &live_in, blk);
                }
            });
            #[cfg(not(target_arch = "wasm32"))]
            {
                spent += began.elapsed();
            }
            from += len;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.spent = spent;
        }
        // Delay compensation: align every strip to the slowest, except monitored inputs, which are
        // heard without waiting. Direct-to-main outputs also wait for the slowest aux return. Aux
        // latency has to be read before those outputs are routed, or the first block (and a
        // one-block bounce probe) still sees zero.
        self.compensate_delay(s, &mut work, blk);
        self.work = work;
        self.render_auxes(s, &order, blk);
        self.order = order;
        self.render_masters(s, blk);
        self.send_to_hardware();
        self.write_output(s, blk, out);
        // A reverb on an aux or a master rings on after the auditioned track itself is silent.
        if self.auditioning() {
            let peak = strip::loudest(&self.main, frames).max(strip::loudest(&self.physical, frames));
            self.strips.values_mut().filter(|st| st.live.auditioning()).for_each(|st| st.live.hear(peak));
        }
    }

    /// Which wave of strips `w` renders in.
    fn wave(&self, w: &(usize, Strip)) -> u8 {
        self.plan.waves.get(w.0).copied().unwrap_or(0)
    }

    /// Renders `len` strips of `work` from `from` together with the helper threads, and says how long they took. `None`, and
    /// nothing is done, where there are no helpers or it isn't worth it.
    #[cfg(not(target_arch = "wasm32"))]
    fn render_with_helpers(
        &mut self,
        s: &Arc<Session>,
        work: &mut Vec<(usize, Strip)>,
        (from, len): (usize, usize),
        armed_input: ArmedInput,
        blk: Block,
    ) -> Option<std::time::Duration> {
        let helpers = self.helpers.clone().filter(|_| helpers::Helpers::worth(self.spent, len))?;
        let job = helpers::Job {
            session: Arc::clone(s),
            busses: std::mem::take(&mut self.busses),
            ghosts: std::mem::take(&mut self.ghost_busses),
            input: std::mem::take(&mut self.input),
            midi: std::mem::take(&mut self.midi),
            ports: self.midi_ports.take(),
            midi_lost: self.midi_lost,
            audition: std::mem::take(&mut self.audition),
            audition_lost: self.audition_lost,
            monitor_only: self.monitor_only,
            recording: self.recording,
            cycle: self.cycle(s),
            armed_input,
            blk,
            hints: stream::render_round(),
        };
        let (job, took) = helpers.run(work, from, len, job);
        self.busses = job.busses;
        self.ghost_busses = job.ghosts;
        self.input = job.input;
        self.midi = job.midi;
        self.midi_ports = job.ports;
        self.audition = job.audition;
        took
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
                    st.forget_faders();
                }
                self.moved_to = pos;
            }
            self.last_end = pos.saturating_add(frames as i64);
        }
        self.ensure_synced(s);
        // Clip effects that were all removed must not come back with their old state when one is set again,
        // so they go at once, whatever their track does: its clip may not play, or it may hear its input.
        // Bypassed ones stay, so switching them on again makes no plugins.
        // The clip effects made ahead are already without them.
        if !self.offered.clip_fx_current {
            for st in self.strips.values_mut() {
                st.clip_fx.retain(|&clip, _| clips::stored_clip_fx_params(s, clip).is_some());
            }
        }
        for b in self.busses.values_mut().chain(self.ghost_busses.values_mut()) {
            (b.age, b.resting_age, b.fed) = (send_automation::SignalAge::Empty, send_automation::SignalAge::Empty, false);
            for c in b.buf.iter_mut() {
                c.iter_mut().take(frames).for_each(|x| *x = 0.0);
            }
        }
        for c in self.main.iter_mut().chain(&mut self.physical).chain(&mut self.listen) {
            c.iter_mut().take(frames).for_each(|x| *x = 0.0);
        }
        // Not in a bounce: that is the mix.
        let mode = listen_mode(s).filter(|_| !self.offline && routing::any_source(s));
        self.listens = mode.is_some();
        // The way the last solo was heard, until it has faded out.
        self.listening = mode.or(self.listening.filter(|_| !self.offline && self.listen_share > 0.0));
        for t in &s.tracks {
            if let Some(st) = self.strips.get_mut(&t.id) {
                st.soloed = self.listens && routing::solo_source(s, t);
                st.listened = self.listening == Some(Listen::Pfl) && (st.soloed || st.listen_gain > 0.0);
            }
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
        self.master_latency = lmax_m;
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
            for (_, t) in s.tracks.iter().enumerate().filter(|(i, t)| is_live(t) && self.plan.is_second(*i, t)) {
                if let Route::Hardware(name) = &t.mixer.output
                    && let Some(path) = output_index(s, name)
                    && !self.aux_fed_outputs.contains(&path)
                {
                    self.aux_fed_outputs.push(path);
                }
            }
            // Paths that share a physical channel sum there, so a path overlapping a waiting one
            // waits as well.
            close_overlaps(s, main_first, self.device_channels, &mut self.aux_fed_outputs, &mut self.overlaps);
        }
        // A monitored input is heard as soon as its own inserts let it, not lined up with the
        // slowest track: delay compensation is suspended on record-enabled, TrackInput and
        // punched-in tracks automatically, with no option, so a latent plugin elsewhere does not
        // delay what the performer hears (#1754). Only while the track hears its input: an armed
        // track that plays its clips, or that is silent, stays lined up with the others. A block
        // that a punch edge splits lines up all but its input frames.
        for (i, st) in work.iter_mut() {
            let Some(t) = s.tracks.get(*i) else { continue };
            let ch = st.buf.len();
            let skip = st.heard_whole_block();
            let align = if skip { 0 } else { lmax_t.saturating_sub(st.latency) };
            st.align.set(align, ch);
            st.align.process_around(&mut st.buf, frames, st.heard.clone());
            st.send_post_age = st.send_post_age.delayed(st.align.len);
            if st.listened || t.mixer.sends.iter().flatten().any(|x| x.pre_fader) {
                st.align_pre.set(align, ch);
                st.align_pre.process_around(&mut st.pre, frames, st.heard.clone());
                st.send_pre_age = st.send_pre_age.delayed(st.align_pre.len);
            } else {
                // Nothing goes in: what it holds is no longer the audio just before.
                st.align_pre.clear();
            }
            // A monitored input does not wait on a named output path or beside an aux return either.
            st.out_extra.set(if skip { 0 } else { self.route_wait(s, &t.mixer.output, lmax_t) }, ch);
            if skip {
                // What it played was heard without waiting: once it waits again, it starts from
                // silence rather than play that a second time.
                st.align.clear();
                st.align_pre.clear();
            }
        }
        for (i, st) in work.iter_mut() {
            if let Some(t) = s.tracks.get(*i) {
                self.route_strip(s, t, st, blk, lmax_t);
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
            // A monitored input is heard as soon as its own inserts let it, as in `compensate_delay`.
            let skip = st.heard_whole_block();
            let wait = if pdc && !skip { target.saturating_sub(natural_delay(&self.plan, &self.targets, i, t, &st)) } else { 0 };
            st.align.set(wait, ch);
            st.align.process_around(&mut st.buf, frames, st.heard.clone());
            st.send_post_age = st.send_post_age.delayed(st.align.len);
            if st.listened || !is_aux(t) && t.mixer.sends.iter().flatten().any(|x| x.pre_fader) {
                st.align_pre.set(wait, ch);
                st.align_pre.process_around(&mut st.pre, frames, st.heard.clone());
                st.send_pre_age = st.send_pre_age.delayed(st.align_pre.len);
            } else {
                st.align_pre.clear();
            }
            st.out_extra.set(if skip { 0 } else { self.route_wait(s, &t.mixer.output, target) }, ch);
            self.route_strip(s, t, &mut st, blk, target);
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
        for t in s.tracks.iter().filter(|t| t.kind == TrackKind::Master) {
            if t.inactive {
                // Nothing measures it now: its last reading would stay on the strip.
                if let Some(m) = self.meters.get_mut(&t.id) {
                    m.reset_levels();
                }
                continue;
            }
            if let Some(mut strip) = self.strips.remove(&t.id) {
                key::feed_late(s, &mut strip, &self.heard(), frames);
                for (dst, src) in strip.buf.iter_mut().zip(self.main.iter()) {
                    if let (Some(d), Some(sr)) = (dst.get_mut(..frames), src.get(..frames)) {
                        d.copy_from_slice(sr);
                    }
                }
                strip.gr = 0.0;
                for (i, ins) in t.mixer.inserts.iter().enumerate() {
                    if let (Some(ins), Some(Some(slot))) = (ins, strip.plugins.get_mut(i))
                        && slot.plays(ins)
                    {
                        let clock = blk.clock(age);
                        apply_params(slot, ins, t, i, clock.at(0));
                        slot.plugin.set_transport(&transport);
                        if let Some(io) = slot.hardware() {
                            io.begin(&self.input, frames);
                        }
                        let key = strip.keys.get_mut(i).and_then(Option::as_deref_mut).map(|key| (key, age));
                        let ran = run_plugin(slot, ins, t, i, (clock, frames, transport.playing), key, &mut strip.buf, &mut strip.steps);
                        if contain_failure(slot, &mut strip.buf, frames) {
                            strip.failures.record(i);
                        } else {
                            age = age.delayed(ran.latency);
                            if strip.gr == 0.0 {
                                strip.gr = ran.gain_reduction_db;
                            }
                        }
                    }
                }
                // Read at every sample, like track faders: a breakpoint acts on its own sample.
                let clock = blk.clock(age);
                let level = if t.mixer.mute { Level::Fixed(-144.0) } else { volume_level(t) };
                let ramp = fader_ramp(&mut strip.fader_db, [level, Level::Fixed(0.0)], clock, frames);
                copy_with_gain(&[level, ramp], clock, 0..frames, f32::INFINITY, &strip.buf, &mut self.main);
                strip::gate_mute_automation(t, None, clock, &mut self.main, frames);
                let m = self.meters.entry(t.id).or_default();
                m.measure(&self.main, frames, strip.gr);
                m.plugin_failures = strip.failures;
                m.late = Late { fader: clock.late(), ..Late::default() };
                self.strips.insert(t.id, strip);
            }
        }
    }

    /// Puts what the inserts send to outboard hardware on the device's outputs.
    fn send_to_hardware(&mut self) {
        for slot in self.strips.values_mut().flat_map(|st| st.plugins.iter_mut().flatten()) {
            if let Some(io) = slot.hardware() {
                io.add_sends(&mut self.physical);
            }
        }
    }

    /// Measures the round trip of the hardware insert in `slot` of `track` ([`orion_dsp::plugins::relay::Ping`]).
    /// False when there is none, or it is not in the signal path.
    pub fn ping(&mut self, s: &Session, track: TrackId, slot: usize, ping: &Arc<orion_dsp::plugins::relay::Ping>) -> bool {
        let runs =
            s.track(track).is_some_and(|t| !t.inactive && t.mixer.inserts.get(slot).and_then(Option::as_ref).is_some_and(|i| i.active && !i.bypass));
        let io = self.strips.get_mut(&track).filter(|_| runs).and_then(|st| st.plugins.get_mut(slot)?.as_mut()?.hardware());
        io.map(|io| io.start(Arc::clone(ping))).is_some()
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
            if self.listening.is_some() {
                // As loud over the soloed tracks: what the mix gives up of it, they get.
                self.click.iter_mut().for_each(|c| c.iter_mut().take(frames).for_each(|x| *x = 0.0));
                click::render(s, pos, frames, &mut self.click);
                self.add_click(frames);
            }
            self.click_in_headphones(s, pos, frames);
        }
        let (from, step) = (self.listen_share, self.listen_step(self.listens));
        if self.listening.is_some() {
            // (the soloed tracks have faded in, or out, themselves)
            for (solo, mix) in self.listen.iter_mut().zip(&self.main) {
                for (i, (o, v)) in solo.iter_mut().zip(mix).take(frames).enumerate() {
                    *o += v * (1.0 - (from + step * (i + 1) as f32).clamp(0.0, 1.0));
                }
            }
        }
        let heard = if self.listening.is_some() { &self.listen } else { &self.main };
        if self.offline || !self.fold.play(s, heard, frames, out) {
            // Output: min(out.len(), main channels) channels; any further output channels are silent.
            for (c, o) in out.iter_mut().enumerate() {
                let src = heard.get(c);
                for (i, d) in o.iter_mut().take(frames).enumerate() {
                    let v = src.and_then(|m| m.get(i)).copied().unwrap_or(0.0);
                    *d = if v.is_finite() { v } else { 0.0 };
                }
            }
        }
        // For the ears alone, as the metronome is: what is written to a file keeps its width.
        if !self.offline {
            let on = self.metronome && s.edit.flag(mono::MONO_OUTPUT);
            self.mono.play(s, on, self.listen_step(true), frames, out);
        }
        self.listen_share = (from + step * frames as f32).clamp(0.0, 1.0);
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

    /// The extra delay that an output or send to `route` waits, on top of the alignment of its strip, which is `own`
    /// late, so it lines up with what else reaches the same channels: the slowest aux return on the main mix, on a bus
    /// an aux returns onto and on a path that shares channels with either, and the master faders' inserts on a path that
    /// shares the main mix's channels.
    fn route_wait(&self, s: &Session, route: &Route, own: usize) -> usize {
        let path = match route {
            Route::Hardware(name) => output_index(s, name),
            _ => None,
        };
        let there = match route {
            Route::Main => self.target(self.plan.main),
            Route::Bus(b) => self.target(self.plan.bus_level(*b)),
            Route::Hardware(_) if path.is_some_and(|path| self.aux_fed_outputs.contains(&path)) => self.target(self.plan.main),
            _ => own,
        };
        let master_wait = path.is_some_and(|path| self.main_outputs.contains(&path));
        there.saturating_sub(own) + if master_wait { self.master_latency } else { 0 }
    }

    /// Send, meter and pan a processed strip into the busses, the main mix and the output paths.
    /// `own` is how late the strip is aligned to.
    fn route_strip(&mut self, s: &Session, t: &Track, strip: &mut Strip, blk: Block, own: usize) {
        strip.lfe.mutes.mark(strip.muted);
        self.listen_to(s, t, strip, blk);
        self.route_strip_feeds(s, t, strip, blk, own);
        strip.lfe.settle(blk.frames);
    }

    /// What a listen fade adds in one sample, in or out.
    fn listen_step(&self, up: bool) -> f32 {
        (if up { 1.0 } else { -1.0 }) / (LISTEN_FADE_SECONDS * self.sample_rate).max(1.0)
    }

    /// Plays the metronome in the musicians' headphones, each as loud as they have it.
    fn click_in_headphones(&mut self, s: &Session, pos: Samples, frames: usize) {
        let mut rendered = false;
        for t in s.tracks.iter().filter(|t| !t.inactive && !t.mixer.mute) {
            let Some(click) = t.mixer.headphones.map(|h| h.click_db).filter(|db| *db > -100.0 && t.mixer.volume_db > -100.0) else { continue };
            let Route::Hardware(name) = &t.mixer.output else { continue };
            let Some(path) = s.outputs.iter().skip(1).find(|path| path.name.eq_ignore_ascii_case(name)) else { continue };
            let Some(outputs) = fitted_channels(path, self.physical.len()).and_then(|c| self.physical.get_mut(c)) else { continue };
            if !std::mem::replace(&mut rendered, true) {
                self.click.iter_mut().for_each(|c| c.iter_mut().take(frames).for_each(|x| *x = 0.0));
                click::render(s, pos, frames, &mut self.click);
            }
            let gain = db_to_gain(click + t.mixer.volume_db);
            for (out, c) in outputs.iter_mut().zip(&self.click) {
                out.iter_mut().zip(c).take(frames).for_each(|(o, x)| *o += x * gain);
            }
        }
    }

    /// Adds the metronome (`click`) to the listen bus, by as much as the mix gives way to it.
    fn add_click(&mut self, frames: usize) {
        let (from, step) = (self.listen_share, self.listen_step(self.listens));
        for (o, c) in self.listen.iter_mut().zip(&self.click) {
            for (i, (o, c)) in o.iter_mut().zip(c).take(frames).enumerate() {
                *o += c * (from + step * (i + 1) as f32).clamp(0.0, 1.0);
            }
        }
    }

    /// Puts a soloed track on the listen bus, fading it in, and out once it isn't soloed any more.
    fn listen_to(&mut self, s: &Session, t: &Track, strip: &mut Strip, blk: Block) {
        let (from, step) = (strip.listen_gain, self.listen_step(strip.soloed));
        let to = (from + step * blk.frames as f32).clamp(0.0, 1.0);
        strip.listen_gain = if self.listening.is_some() { to } else { 0.0 };
        let Some(how) = self.listening.filter(|_| from > 0.0 || to > 0.0) else { return };
        let guide = pan_guide(s, t);
        let guided;
        let (src, spec) = match how {
            Listen::Afl => {
                let at = blk.clock(strip.send_post_age).at(0);
                guided = automation::guided_surround(t, guide, at);
                (&strip.buf, PanSpec { stereo: pan_pair(t, guide, strip.buf.len(), at), surround: guided.as_ref() })
            }
            // In the middle, or as wide as it is.
            Listen::Pfl => (&strip.pre, PanSpec { stereo: if strip.buf.len() == 1 { [0.0, 0.0] } else { [-1.0, 1.0] }, surround: None }),
        };
        let gain = db_to_gain(s.edit.value(LISTEN_LEVEL, 0.0).clamp(-60.0, 12.0) as f32);
        let m = build_matrix(strip_format(t, src.len()), src.len(), self.main_fmt, self.listen.len(), &spec, self.pan_law);
        if from >= 1.0 && to >= 1.0 {
            apply_matrix_span(src, 0..blk.frames, &mut self.listen, &m, gain);
            return;
        }
        for (c, row) in src.iter().zip(&m) {
            for (o, g) in self.listen.iter_mut().zip(row).filter(|(_, g)| **g != 0.0) {
                for (i, (o, x)) in o.iter_mut().zip(c).take(blk.frames).enumerate() {
                    *o += x * g * gain * (from + step * (i + 1) as f32).clamp(0.0, 1.0);
                }
            }
        }
    }

    fn route_strip_feeds(&mut self, s: &Session, t: &Track, strip: &mut Strip, blk: Block, own: usize) {
        let frames = blk.frames;
        let m = self.meters.entry(t.id).or_default();
        // Nobody hears a ghost: its meter is empty, as the others' that the solo mutes.
        m.measure(&strip.buf, if strip.ghost { 0 } else { frames }, strip.gr);
        m.plugin_failures = strip.failures;
        m.delay = Delay { plugins: strip.latency, added: strip.align.len };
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
        let track_muted = strip::mute_automation_at(t, active_vca(s, t));
        let gate = strip.clock;
        let muted_at = |delay: usize| {
            let clock = gate.delayed(delay);
            track_muted.as_ref().map(|muted| move |i: usize| muted(clock.at(i)))
        };
        // A block that a punch edge splits: its input frames were heard without a wait, so what is
        // read after the alignment (pan, sends, mutes) follows them at their own time, and the
        // rest of the block at the lined-up time.
        let heard = if strip.heard_whole_block() { 0..0 } else { strip.heard.start.min(frames)..strip.heard.end.min(frames) };
        let spans = [(0..heard.start, false), (heard.clone(), true), (heard.end..frames, false)];
        self.route_sends(s, t, strip, blk, own, &spans);
        let out_delay = match &t.mixer.output {
            Route::Main | Route::Bus(_) | Route::Hardware(_) => strip.out_extra.len,
            _ => 0,
        };
        let src: &[Vec<f32>] = match &t.mixer.output {
            Route::Main | Route::Bus(_) | Route::Hardware(_) if strip.out_extra.len > 0 => {
                fill_from(&mut strip.outbuf, &strip.buf, frames);
                strip.out_extra.process_around(&mut strip.outbuf, frames, strip.heard.clone());
                &strip.outbuf
            }
            Route::Main | Route::Bus(_) | Route::Hardware(_) => {
                // No delay: this only takes the block in, and forgets its input frames.
                strip.out_extra.process_around(&mut strip.buf, frames, strip.heard.clone());
                &strip.buf
            }
            _ => {
                strip.out_extra.clear();
                &strip.buf
            }
        };
        let out_to = route_number(&t.mixer.output);
        // As for the sends above.
        let skipped = match &t.mixer.output {
            Route::Bus(b) if strip.heard_whole_block() => self.bus_latency(*b).saturating_sub(strip.latency),
            _ => 0,
        };
        // A ghost is heard by sidechains only.
        let to = Hearers { silenced: strip.ghost, ghost: strip.ghost };
        let Some((dst, dst_fmt, dst_age)) =
            destination(s, &t.mixer.output, to, &mut self.main, self.main_fmt, (&mut self.busses, &mut self.ghost_busses), &mut self.physical)
        else {
            return;
        };
        if let Some(mut dst_age) = dst_age {
            // Silenced for the whole block by the track's mute lane, nothing goes in that the bus could play later.
            let open = nonempty(&spans)
                .any(|(span, live)| !muted_at(if live { 0 } else { strip.align.len + out_delay }).is_some_and(|muted| span.clone().all(muted)));
            dst_age.include(strip.send_post_age.delayed(out_delay + skipped), strip.resting, open);
        }
        let guide = pan_guide(s, t);
        let lined_up = blk.clock(strip.send_post_age.delayed(out_delay));
        // The input frames of a split block passed both delays.
        let heard_clock = blk.clock(strip.send_post_age.sooner(strip.align.len));
        for (span, live) in nonempty(&spans) {
            let clock = if live { heard_clock } else { lined_up };
            let mut start = span.start;
            while start < span.end {
                let (at, end) = pan_segment(t, guide, clock, start, span.end);
                let surround = automation::guided_surround(t, guide, at);
                let spec = PanSpec { stereo: pan_pair(t, guide, src.len(), at), surround: surround.as_ref() };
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
                        let delay = if live { 0 } else { strip.align.len + out_delay };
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

    /// The strip's sends, for [`MixEngine::route_strip_feeds`]: each of the block's `spans` is
    /// read at its own time (`true` for the input frames of a block a punch edge splits).
    fn route_sends(&mut self, s: &Session, t: &Track, strip: &mut Strip, blk: Block, own: usize, spans: &[(std::ops::Range<usize>, bool); 3]) {
        let src_fmt = strip_format(t, strip.buf.len());
        let law = self.pan_law;
        let (lfe_hz, sample_rate) = (self.lfe_lowpass_hz, self.sample_rate);
        let track_muted = strip::mute_automation_at(t, active_vca(s, t));
        let gate = strip.clock;
        let muted_at = |delay: usize| {
            let clock = gate.delayed(delay);
            track_muted.as_ref().map(|muted| move |i: usize| muted(clock.at(i)))
        };
        // Whether the track's mute lane silences every frame of `span`, as they are `delay` frames after the gate.
        let shut_by_lane = |span: &std::ops::Range<usize>, delay: usize| muted_at(delay).is_some_and(|muted| span.clone().all(muted));
        let frames = blk.frames;
        for (i, snd) in t.mixer.sends.iter().enumerate() {
            // For every slot, also one that isn't heard now: its fader may move meanwhile.
            let age = if snd.as_ref().is_some_and(|snd| snd.pre_fader) { strip.send_pre_age } else { strip.send_post_age };
            let fader = send_fader(t, i, blk.clock(age), frames);
            let ramp = strip.send_faders.get_mut(i).and_then(|before| send_ramp(before, fader, frames));
            let Some(snd) = snd else {
                if let Some(line) = strip.send_extra.get_mut(i) {
                    line.clear();
                }
                continue;
            };
            // A send to the main mix or an output path waits as a track output there does, so it
            // stays in step with the aux returns and master inserts that reach those channels. An
            // input heard without a wait does not wait here either. The line is fed while the send
            // is silent too, so it never plays out older audio. The copy goes through `outbuf`,
            // which the track output below refills.
            let wait = match &snd.target {
                Route::Main | Route::Hardware(_) if !strip.heard_whole_block() => self.route_wait(s, &snd.target, own),
                _ => 0,
            };
            // A monitored input did not wait, but the aux on its bus goes by the tracks that did. A
            // split block is already lined up by its age.
            let skipped = if strip.heard_whole_block() { self.track_latency.saturating_sub(strip.latency) } else { 0 };
            let tap = if snd.pre_fader { &mut strip.pre } else { &mut strip.buf };
            let heard = strip.heard.clone();
            let delayed = strip.send_extra.get_mut(i).is_some_and(|line| delay_send(line, wait, tap, &mut strip.outbuf, frames, heard));
            // Mute, a muted VCA master and solo-in-place silence what comes after the fader: a
            // pre-fader send taps the signal before them and keeps sending.
            if strip.muted && !snd.pre_fader {
                continue;
            }
            let tap: &[Vec<f32>] = if delayed { &strip.outbuf } else { tap };
            let aligned_by = if snd.pre_fader { strip.align_pre.len } else { strip.align.len };
            let waited = age.delayed(if delayed { wait } else { 0 });
            // A send goes to a bus or to an output path, in that path's width.
            // The solo leaves pre-fader sends alone, except in a stem. An aux that is a ghost plays what others do.
            let silenced = strip.soloed_out && (self.stem || !snd.pre_fader || (strip.ghost && is_aux(t)));
            let to = Hearers { silenced, ghost: strip.ghost };
            let busses = (&mut self.busses, &mut self.ghost_busses);
            let Some((dst, dst_fmt, mut dst_age)) = destination(s, &snd.target, to, &mut self.main, self.main_fmt, busses, &mut self.physical) else {
                continue;
            };
            // Send pan and mute automation is read on bus sends (docs/send-automation.md); a send
            // to an output path keeps its static controls.
            let ordinary = dst_age.is_some() && !src_fmt.is_ambisonic() && !dst_fmt.is_ambisonic();
            for (span, live) in nonempty(spans) {
                let clock = blk.clock(if live { age.sooner(aligned_by) } else { waited });
                let mute = ordinary.then(|| send_automation::Reader::for_send(t, AutoParam::SendMute, i, clock.at(span.start))).flatten();
                if mute.is_none() && snd.mute {
                    continue;
                }
                let (gain, moving) = send_gain(t, i, snd.level_db, ramp, clock, span.clone());
                if gain <= 0.0 {
                    continue;
                }
                // Held shut for the whole span by its mute lane, or after the fader by the track's, nothing goes in
                // that the return could play later. A pre-fader send taps the strip before the track's mute lane.
                if let Some(dst_age) = &mut dst_age {
                    let track_delay = if live { 0 } else { strip.align.len + if delayed { wait } else { 0 } };
                    let open =
                        mute.as_ref().is_none_or(|mute| mute.opens(clock, span.clone())) && (snd.pre_fader || !shut_by_lane(&span, track_delay));
                    dst_age.include(waited.delayed(skipped), strip.resting, open);
                }
                let src = with_level(moving, clock, span.clone(), tap, &mut self.send_buf);
                let pan = (ordinary && src.len() == 1 && dst_fmt == ChannelFormat::Stereo)
                    .then(|| send_automation::Reader::for_send(t, AutoParam::SendPan, i, clock.at(span.start)))
                    .flatten();
                if let Some(pan) = pan {
                    send_automation::apply_mono_stereo(src, span, &mut *dst, gain, law, clock, pan, mute);
                    continue;
                }
                // Mono sends use the send's own pan; stereo sends go straight to L/R.
                let stereo = if src.len() == 1 { [snd.pan, 0.0] } else { [-1.0, 1.0] };
                let surround = snd.surround.as_ref().or(if snd.follow_main_pan { t.mixer.surround.as_ref() } else { None });
                let spec = PanSpec { stereo, surround };
                // With the session's LFE low-pass on, the panner's LFE send goes through it apart.
                let lfe_send = (lfe_hz > 0.0).then(|| lfe::split(src_fmt, src.len(), dst_fmt, dst.len(), &spec, law)).flatten();
                let m = match &lfe_send {
                    Some(split) => split.rest,
                    None => build_matrix(src_fmt, src.len(), dst_fmt, dst.len(), &spec, law),
                };
                let filtered = match (&lfe_send, strip.lfe.sends.get_mut(i)) {
                    (Some(split), Some(feed)) => {
                        feed.aim(route_number(&snd.target));
                        // The low-pass keeps what went through, so it hears the signal without the level.
                        feed.filter(lfe_hz, sample_rate, tap, span.clone(), &split.gains);
                        apply_gain_span(moving.as_slice().as_flattened(), clock, span.clone(), SEND_LEVEL_MAX_DB, &mut feed.buf);
                        // A pre-fader send taps the strip before the mute and keeps sending.
                        if !snd.pre_fader
                            && let Some(muted) = muted_at(if live { 0 } else { strip.align.len + wait })
                        {
                            feed.gate(span.clone(), muted);
                        }
                        Some((&feed.buf, lfe::onto(split.channel)))
                    }
                    _ => None,
                };
                if let Some(mute) = mute {
                    // The filtered send is gated by the same mute, read with a cursor of its own.
                    if let Some((feed, onto)) = filtered
                        && let Some(mute) = send_automation::Reader::for_send(t, AutoParam::SendMute, i, clock.at(span.start))
                    {
                        send_automation::apply_gated(feed, span.clone(), &mut *dst, &onto, gain, clock, mute);
                    }
                    send_automation::apply_gated(src, span, &mut *dst, &m, gain, clock, mute);
                } else {
                    if let Some((feed, onto)) = filtered {
                        apply_matrix_span(feed, span.clone(), &mut *dst, &onto, gain);
                    }
                    apply_matrix_span(src, span, &mut *dst, &m, gain);
                }
            }
        }
    }
}

/// How long the main output takes to go over to the tracks that are listened to, and back.
const LISTEN_FADE_SECONDS: f32 = 0.005;

/// The spans of `spans` that have frames.
fn nonempty(spans: &[(std::ops::Range<usize>, bool); 3]) -> impl Iterator<Item = (std::ops::Range<usize>, bool)> + '_ {
    spans.iter().filter(|(span, _)| !span.is_empty()).map(|(span, live)| (span.clone(), *live))
}

std::thread_local! {
    static AUDIO_THREAD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether a track of this kind has a pan and sends. A master fader processes the main mix where it is, and a VCA
/// passes no audio at all.
pub fn has_pan_and_sends(kind: TrackKind) -> bool {
    !matches!(kind, TrackKind::Master | TrackKind::Vca)
}

/// How late the sound of the aux or late track at `i` is by itself, before it is aligned to its level.
fn natural_delay(plan: &key::Plan, targets: &[usize], i: usize, t: &Track, st: &Strip) -> usize {
    let input = if is_aux(t) { plan.input.get(i).and_then(|l| targets.get(*l)).copied().unwrap_or(0) } else { 0 };
    input.saturating_add(st.latency)
}

/// Whether a send waits as a track output to the main mix or an output path does.
fn waits_as_output(send: &orion_model::SendSlot) -> bool {
    matches!(send.target, Route::Main | Route::Hardware(_))
}

fn is_live(t: &Track) -> bool {
    !t.inactive && has_pan_and_sends(t.kind)
}

/// Who hears what a strip puts out: everybody, or, `silenced` by the solo, only the sidechains when it is a `ghost`.
#[derive(Clone, Copy)]
struct Hearers {
    silenced: bool,
    ghost: bool,
}

/// The buffers a track output or send to `route` mixes into, their format, and for a bus its
/// signal age (which bus send automation reads by): the main mix (also for the main path by name),
/// a bus, or a named output path's hardware channels. `None` when there is nowhere to play it: no
/// route, a missing bus or path, a path that does not fit the device, or offline rendering (no
/// hardware channels: a bounce of the main mix takes only what is routed to the main path).
#[allow(clippy::type_complexity)]
fn destination<'a>(
    s: &Session,
    route: &Route,
    to: Hearers,
    main: &'a mut [Vec<f32>],
    main_fmt: ChannelFormat,
    (busses, ghosts): (&'a mut HashMap<BusId, BusBuf>, &'a mut HashMap<BusId, BusBuf>),
    physical: &'a mut [Vec<f32>],
) -> Option<(&'a mut [Vec<f32>], ChannelFormat, Option<BusAge<'a>>)> {
    let busses = match (to.silenced, to.ghost, route) {
        (false, ..) => busses,
        (true, true, Route::Bus(_)) => ghosts,
        _ => return None,
    };
    match route {
        Route::Main => Some((main, main_fmt, None)),
        Route::Hardware(name) if s.outputs.first().is_some_and(|path| path.name.eq_ignore_ascii_case(name)) => Some((main, main_fmt, None)),
        Route::Bus(b) => busses.get_mut(b).map(|d| {
            let (buf, fmt, age) = d.parts();
            (buf, fmt, Some(age))
        }),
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

/// A number that stands for where an LFE feed goes ([`lfe::LfeFeed::aim`]): the main mix (2; the
/// others are odd), a bus or an output path.
fn route_number(route: &Route) -> u64 {
    match route {
        Route::Bus(b) => lfe::bus_number(b),
        Route::Hardware(name) => lfe::bus_number(name),
        _ => 2,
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

/// Take a send's block `tap` into its `line`. With a `wait`, the delayed copy is in `out` and the
/// answer is true. The frames `heard`, live input, are neither delayed nor kept.
fn delay_send(
    line: &mut strip::DelayLine,
    wait: usize,
    tap: &mut [Vec<f32>],
    out: &mut Vec<Vec<f32>>,
    frames: usize,
    heard: std::ops::Range<usize>,
) -> bool {
    if wait == 0 && !line.has_room(tap.len()) {
        // A send to a bus never waits, so it may be without rings, or have those of another width.
        line.clear();
        return false;
    }
    line.set(wait, tap.len());
    if wait == 0 {
        line.process_around(tap, frames, heard);
        return false;
    }
    fill_from(out, tap, frames);
    line.process_around(out, frames, heard);
    true
}

/// Index of the named output path `name` in `Session::outputs`.
fn output_index(s: &Session, name: &str) -> Option<usize> {
    s.outputs.iter().position(|path| path.name.eq_ignore_ascii_case(name))
}

/// Physical channels of a named output path (not the main mix's) on a device of `channels`
/// outputs, or `None` when it does not fit there: then nothing is played on it.
fn fitted_channels(path: &orion_model::OutputPath, channels: usize) -> Option<std::ops::Range<usize>> {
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

/// Supported explicit metronome note denominators, shared by playback and the control API.
pub const CLICK_NOTE_DENOMINATORS: [f64; 7] = [1.0, 2.0, 4.0, 8.0, 16.0, 32.0, 64.0];

#[cfg(test)]
mod tests;

#[cfg(test)]
mod key_tests;
#[cfg(test)]
mod send_age_tests;
