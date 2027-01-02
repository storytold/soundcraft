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
//! A built-in insert that plays an impulse response (the Convolution Reverb with a response loaded, see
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
mod freeze;
mod instances;
mod lfe;
mod listen;
mod live_midi;
mod meter;
mod midi;
pub use midi::{GLOBAL_MIDI_OFFSET, GLOBAL_MIDI_OFFSET_LIMIT};
mod offline;
#[cfg(not(target_arch = "wasm32"))]
mod overview;
mod pan;
mod param_steps;
mod parts;
mod path_pdc;
pub use path_pdc::PreparedPathPdc;
#[cfg(target_os = "linux")]
mod priority;
mod routing;
mod send_automation;
mod settled;
pub use send_automation::PreparedSendSession;
#[cfg(not(target_arch = "wasm32"))]
mod stream;
#[cfg(target_arch = "wasm32")]
#[path = "stream_wasm.rs"]
mod stream;
mod strip;
mod threads;
pub mod track_bounce;

use automation::{
    Level, apply_gain_span, copy_with_gain, fader_ramp, pan_pair, pan_segment, send_fader, send_gain, send_ramp, transport_at, volume_level,
    with_level,
};
pub use clips::{clip_gain_bypassed, without_bypassed_gain};
pub use freeze::{
    FreezeError, FreezeRender, MAX_TAIL_SECS, can_freeze, feeds as freeze_feeds, frozen_source, has_render, plays_render, same_freeze,
    set_frozen_late, set_frozen_source,
};
pub use instances::{
    INSTRUMENT_SLOT, InstanceSpec, NewInstance, PluginFailures, PreparedInstance, TryWaiting, create_instance, create_spec_instance,
    instance_channels, instance_specs, is_third_party, load_put_off_plugin, made_outside, param_text_on_this_thread, plugin_tries, plugin_trying,
    same_settings, start_instance,
};
pub use lfe::{LFE_LOWPASS_KEY, LFE_LOWPASS_RANGE, lfe_lowpass_hz};
pub use listen::{
    AFL_LEVEL_KEY, AFL_PFL_PATH_KEY, FADE as LISTEN_FADE, LISTEN_LEVEL_RANGE_DB, ListenMode, PFL_LEVEL_KEY, afl_pfl_path, afl_pfl_path_index,
    listen_level_db, listen_mode, listened, solo_shades, stored_listen_mode,
};
pub use live_midi::{
    AUDITION_QUIET_SECS, AUDITION_RING_CAP_SECS, AUDITION_SILENT, AUDITION_TAIL_SECS, Audition, AuditionEvent, LiveMidi, MAX_MIDI_PORTS, MAX_OWNERS,
    MONITOR_ARMED_INPUT, MidiPorts, NO_MIDI_THRU, midi_port_bit, midi_thru, midi_thru_enabled, monitors_armed_input, own_echo,
};
pub use meter::{InsertLevels, Late, Loudness, StripMeter};
pub use midi::{
    ClipEvent, MOST_RING_SECS, chase_events, clip_events, delayed_tick, end_note_at, midi_offset, notes_end, notes_ringing_at, notes_ringing_up_to,
    rtp_delay,
};
use midi::{sync_impulse, sync_sample};
pub use offline::{
    Alignment, ClipsRender, MAX_RENDER_SAMPLES, PreFader, PreFaderRender, RangeRender, fold_down_stereo, render_bus, render_clips, render_one_clip,
    render_range, render_track_pre_fader, source_channels,
};
#[cfg(not(target_arch = "wasm32"))]
pub use overview::{BuiltOverview, Keep, OverviewStore, RecordedOverview, forget_recorded};
use pan::{PanSpec, apply_matrix_span, build_matrix};
pub use pan::{itu_stereo_fold, mono_instrument_pan};
use param_steps::run_plugin;
pub use parts::{MAX_OFFERS, Parts, PartsMaker, offers, swap_larger_map};
use parts::{Offered, bus_channels, new_bus, structure_key};
#[cfg(target_os = "linux")]
pub use priority::{PriorityRefused, lower_audio_priority, raise_audio_priority};
use routing::{FolderSolo, Vcas, active_vca, any_solo, processing_order, solo_muted_tracks};
pub use routing::{
    can_play_bus, feeds_itself, has_mix_input, hears_audio_input, live_input_start, midi_output_muted, midi_output_muted_fixed, plays_its_bus,
    plays_live_input, reads_bus, returns_behind, solo_mutes,
};
pub use settled::{LiveValues, SETTLED_FLAG, note_settled, settled_flag, settled_flags, settled_values};
pub use stream::disk_trouble;
pub use stream::playback_reading;
#[cfg(not(target_arch = "wasm32"))]
pub use stream::{MAX_STREAM_CHANNELS, Scan, can_stream, open_streamed_audio, open_streamed_kept, open_streamed_mono, open_streamed_mono_until};
pub use stream::{
    OVERVIEW_FRAMES, STREAM_BLOCK, STREAM_CACHE_BLOCKS, STREAM_CACHE_MAX, STREAM_CACHE_MIN, StreamedAudio, cue_streams, hand_over, open_streamed,
    open_streamed_until, prime_streams, read_failures, read_failures_by_source, read_failures_in, read_failures_since, registry_misses,
    set_stream_cache_limit, source_frames, source_span, stream_cache_default, stream_cache_limit, stream_cache_used, streamed, track_read_failures,
    whole,
};

/// What went wrong in playing and reading files from disk in the whole run ([`disk_trouble`]).
/// Neither count ever goes down, so what two readings differ by happened between them, whichever
/// files were opened, released or removed from a session meanwhile.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DiskTrouble {
    /// Samples the audio thread wanted before they were read, each played as silence: the
    /// [`StreamedAudio::misses`] of every stream, and the [`registry_misses`].
    pub late_samples: u64,
    /// Failed reads: every stream's [`StreamedAudio::background_failures`] and
    /// [`StreamedAudio::read_failures`] (none on the web, where nothing streams).
    pub failed_reads: u64,
}
#[cfg(target_arch = "wasm32")]
pub use stream::{RecordedOverview, forget_recorded};
use strip::{
    ArmedInput, Block, BusAge, BusBuf, Feeds, LiveInput, SlotCtx, Strip, apply_params, contain_failure, hears_bus, note_insert_latency,
    process_strip, strip_channels, strip_format,
};
#[cfg(test)]
use strip::{DelayLine, MAX_LATENCY};
use threads::run_strips;
pub use threads::{mark_audio_thread, on_audio_thread};

/// How many times [`MixEngine::continue_warm_up`] waits for an instrument that keeps restarting.
const WARM_UP_ROUNDS: usize = 3;

/// How long [`MixEngine::continue_warm_up`] sleeps before it looks after the instruments again.
const WARM_UP_STEP: std::time::Duration = std::time::Duration::from_millis(5);

/// Hosted instruments that warm up before a render, see [`MixEngine::start_warm_up`].
pub(crate) struct WarmUp {
    pos: Samples,
    /// How much silence they run on at a time.
    frames: usize,
    /// All of them, with the latency each had before.
    warmed: Vec<(TrackId, Option<usize>)>,
    /// Those that are still waited for.
    waiting: Vec<TrackId>,
    /// Those that were restarted during this wait.
    restarted: Vec<TrackId>,
    /// How many waits are over.
    rounds: usize,
    /// When this wait began.
    round: std::time::Instant,
}

/// How long the warm-ups of one render may wait for hosted instruments, see [`MixEngine::continue_warm_up`].
pub(crate) struct Wait {
    /// How long each wait is at least, and how long once the process has read a file.
    settle: std::time::Duration,
    quiet: std::time::Duration,
    /// Whether to wait longer while files are being read.
    pub(crate) for_files: bool,
    /// How long all of them may take together, and how long those that are over took, without the
    /// processing in between. A start that is tried again goes on with what is left.
    limit: std::time::Duration,
    waited: std::time::Duration,
    /// Whether the log says that the limit was reached.
    warned: bool,
    /// How much the process had read from files, and when it was last seen to load something.
    reads: Option<u64>,
    read: Option<std::time::Instant>,
    /// How much memory it took up at the last sign of loading, or the least since.
    memory: Option<u64>,
}

/// How much more memory is a sign of loading: more than what drawing the window makes it go up and down by (some 6 MB).
const LOADED_BYTES: u64 = 16 << 20;

impl Wait {
    pub(crate) fn new(settle: std::time::Duration, quiet: std::time::Duration, limit: std::time::Duration) -> Self {
        Wait { settle, quiet, for_files: true, limit, waited: std::time::Duration::ZERO, warned: false, reads: None, read: None, memory: None }
    }

    /// Files read from now on count.
    pub(crate) fn watch_files(&mut self) {
        self.reads = soundcraft_vst3_host::reads_of_process();
        self.memory = soundcraft_vst3_host::memory_of_process();
        // Where memory is counted, a file that the system still had in it isn't, and a plugin's second copy may load into
        // what the first let go of. So making the plugins counts as loading there, as it nearly always does on Windows.
        self.read = self.memory.map(|_| std::time::Instant::now());
    }

    /// Whether a wait that began at `round` goes on.
    fn goes_on(&mut self, round: std::time::Instant) -> bool {
        let reads = soundcraft_vst3_host::reads_of_process();
        let memory = soundcraft_vst3_host::memory_of_process();
        let grew = memory.zip(self.memory).is_some_and(|(now, before)| now >= before.saturating_add(LOADED_BYTES));
        if reads != self.reads || grew {
            (self.reads, self.read) = (reads, Some(std::time::Instant::now()));
            self.memory = memory;
        }
        self.memory = self.memory.min(memory);
        match self.read.filter(|_| self.for_files) {
            Some(read) => read.max(round).elapsed() < self.quiet,
            None => round.elapsed() < self.settle,
        }
    }
}

/// Top of the clip effects gain slider; a stored or wired gain is clamped to it (#884).
pub const CLIP_FX_MAX_GAIN_DB: f32 = 24.0;
/// Top of a send fader, the same +12 dB `AutoParam::SendLevel` ranges up to (#884).
pub const SEND_LEVEL_MAX_DB: f32 = 12.0;

/// Where a track's fader stops in playback: its volume, trim and VCA levels together go no higher.
pub const FADER_MAX_DB: f32 = 12.0;

/// Default (stereo) main mix width. The actual width is [`main_channels`].
pub const MAIN_CHANNELS: usize = 2;

/// Widest strip, bus or output path: 7th-order Ambisonics, the widest [`ChannelFormat`].
pub const MAX_CHANNELS: usize = 64;
/// Widest main mix: [`Session::main_format`] reads a wider one as stereo.
pub const MAX_MAIN_CHANNELS: usize = 16;
/// Channels of the widest speaker layout (9.1.6), and so the most that are panned. See `pan::Matrix`.
pub(crate) const PANNED_CHANNELS: usize = 16;
/// Bound realtime routing buffers and the session's physical channel addresses.
pub const MAX_HARDWARE_CHANNELS: usize = 1024;

/// A bit for each hardware output, from 0: set for one that no device can play now (see
/// [`MixEngine::set_unplayable_outputs`]).
pub type OutputMask = [u64; MAX_HARDWARE_CHANNELS / 64];

/// Whether `mask` has none of `outputs` set.
fn all_playable(mask: &OutputMask, outputs: std::ops::Range<usize>) -> bool {
    outputs.into_iter().all(|c| mask.get(c / 64).is_none_or(|w| w & (1 << (c % 64)) == 0))
}

/// Number of channels of a session's main mix.
pub fn main_channels(s: &Session) -> usize {
    s.main_format().channels().clamp(MAIN_CHANNELS, MAX_MAIN_CHANNELS)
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

/// How many tracks can have watched inserts at once ([`MixEngine::watch_inserts`]).
pub const MAX_WATCHED_TRACKS: usize = 64;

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
    /// The tracks with watched inserts, and which slots, one bit each ([`Self::watch_inserts`]).
    watched: Box<[Option<(TrackId, u32)>]>,
    sample_rate: f32,
    max_block: usize,
    strips: HashMap<TrackId, Strip>,
    busses: HashMap<BusId, BusBuf>,
    main: Vec<Vec<f32>>,
    /// Independent hardware paths, indexed by physical channel. Empty for offline rendering.
    physical: Vec<Vec<f32>>,
    /// The device's output channels ([`MixEngine::set_hardware_channels`]); 0 for offline rendering.
    device_channels: usize,
    /// How many of them, from the first on, are of the device the main mix plays on
    /// ([`MixEngine::set_main_device_outputs`]); 0 for all.
    main_device_channels: usize,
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
    /// Structure key the frozen tracks' [`freeze::feeds`] are for.
    fed: (usize, usize, usize),
    order: Vec<usize>,
    /// The tracks a soloed folder holds, worked out again for each block.
    folder_solo: FolderSolo,
    /// Snapshot key of the session `order` was worked out for. Every edit sent to playback re-syncs
    /// (see [`MixEngine::adopt`]), on the audio thread: one that leaves the session's structure
    /// alone (a fader or a knob) keeps the order it has instead of allocating a new one.
    ordered: (usize, usize, usize),
    /// Whether the solo mutes each track of the session in this block.
    solo_muted: Vec<bool>,
    /// The active VCA masters in this block.
    vcas: Vcas,
    /// Current total compensation delay (samples) of the main mix: the slowest track and aux
    /// returns, and the master faders' inserts. With no Main route, take placement
    /// also accounts for the latest named output on the device.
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
    /// Per track (by index): when its live input reaches the main mix's sum, if it plays there,
    /// directly or through busses and auxes ([`MixEngine::find_on_main`]). Sized by `sync`, so
    /// filling it takes no memory.
    on_main: Vec<Option<usize>>,
    /// As `on_main` with the track's mute, its VCA master's and the solo ignored: when its input
    /// would reach the main mix's sum, which the listen bus lines it up with, so a mute (heard in
    /// PFL) does not move it. Filled only in AFL and PFL.
    listen_on_main: Vec<Option<usize>>,
    /// Latency of the master faders' inserts.
    master_latency: usize,
    aux_latency: usize,
    path_pdc: Option<PreparedPathPdc>,
    path_pdc_controlled: bool,
    path_pdc_active: bool,
    /// The path plan took over from the strip delay lines in this block (or started with them holding audio).
    path_entering: bool,
    /// Delay compensation waits at least this long (see [`RangeRender::set_alignment`]).
    least: Alignment,
    /// Live input for the next block (planar), set by the audio host for input monitoring.
    pub input: Vec<Vec<f32>>,
    /// The live input is captured on the interface that also plays, so Low Latency Monitoring can leave it to the interface.
    pub direct_monitor_available: bool,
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
    /// Recording: plug-ins see a recording transport. Input-monitored tracks hear their input;
    /// record-armed tracks do too with Options > Monitor Input on Record-Enabled Tracks, and are
    /// silent where they record with it off (see `punch`), except the audio tracks of a
    /// [`Self::midi_only`] pass.
    pub recording: bool,
    /// Recording into this range (a punch with pre/post-roll). Record-armed tracks play their clips
    /// before and after it and never the take it replaces inside it: with Options > Monitor Input
    /// on Record-Enabled Tracks on they hear their input there, to the sample; with it off their
    /// source is silent there and their input is only captured. Either way only the source is
    /// replaced: their inserts keep running, so reverb and delay tails from the pre-roll decay
    /// naturally into the punch. `None`: they hear their input for the whole
    /// recording with the option on, and are silent with it off (input captured, never the old take).
    pub punch: Option<Range>,
    /// The record pass records MIDI only (no audio track is punched in): record-armed audio tracks
    /// play their clips as during playback instead of hearing their input.
    pub midi_only: bool,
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
    /// The AFL/PFL listen bus ([`listen`]).
    listen: Box<listen::Listen>,
    /// The last block listened in AFL or PFL (rather than soloing in place).
    listened_before: bool,
    /// The engine was reset (a play or a locate): the next block takes the solos' targets at once.
    fresh: bool,
}

/// How long a strip takes to fade out, and back in, when its solo mute changes with a switch of
/// solo mode into or out of Solo In Place.
const SOLO_MUTE_SECS: f32 = 0.003;
const SOLO_UNMUTE_SECS: f32 = 0.008;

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

/// A solo mutes some tracks: one is on, in Solo In Place. In AFL and PFL nothing is muted by it, so a
/// frozen aux or routing folder goes on playing its render (in SIP it plays live while a solo is on:
/// the solo has to reach what feeds it).
fn solo_mutes_some(s: &Session) -> bool {
    any_solo(s) && listen::listen_mode(s).is_none()
}

/// Room for the listen bus's lines of a live strip: those the path plan's blocks line it up with, an aux's
/// pre-fader one (in AFL and PFL its pre-fader signal is lined up with its output, in `outbuf`), and a
/// track's for its input without the plan. True when any of it had to be made.
fn reserve_listen(strip: &mut Strip, t: &Track, ch: usize, mb: usize) -> bool {
    if !is_live(t) {
        return false;
    }
    let mut made = !(strip.listen_post.has_room(ch) && strip.listen_pre.has_room(ch) && strip.listen_buf.len() == ch);
    strip.listen_post.reserve(ch);
    strip.listen_pre.reserve(ch);
    strip.listen_buf.resize_with(ch, || Vec::with_capacity(mb));
    // An audio track that may hear a bus is tapped as an aux while it does.
    if is_aux(t) || can_play_bus(t) {
        made |= !strip.listen_align.has_room(ch);
        strip.listen_align.reserve(ch);
        strip.outbuf.resize_with(ch, || Vec::with_capacity(mb));
    }
    if !is_aux(t) {
        // A track's input waiting on the bus without the path plan ([`Strip::listen_kept`]).
        made |= !(strip.listen_kept.has_room(ch) && strip.listen_kept_pre.has_room(ch));
        strip.listen_kept.reserve(ch);
        strip.listen_kept_pre.reserve(ch);
    }
    made
}

/// Room for the delays that line this strip up with the others, before a plugin asks for
/// any: the session's latency can then change in a playing block without allocating, and
/// so can delay compensation and a send's pre-fader switch. A track that is left out of
/// the blocks forgets what it played before.
fn reserve_delays(strip: &mut Strip, t: &Track, ch: usize, mb: usize) {
    if !is_live(t) {
        strip.forget_all_delay();
    } else {
        strip.align.reserve(ch);
        strip.pre.resize_with(ch, || Vec::with_capacity(mb));
        // Made with the track, needed yet or not: the first aux, or a send added to every
        // track at once, would otherwise make them for the whole session in one block.
        if !is_aux(t) {
            strip.align_pre.reserve(ch);
            strip.out_extra.reserve(ch);
            strip.out_kept.reserve(ch);
            strip.outbuf.resize_with(ch, || Vec::with_capacity(mb));
        } else if t.frozen {
            // Its frozen audio waits here for the bus it reads.
            strip.align_pre.reserve(ch);
        }
    }
}

/// Gives the strip's instrument main-thread time. True when it was restarted in it.
fn idle_restarts(strip: &mut Strip) -> bool {
    strip.instrument.as_mut().is_some_and(|inst| {
        let restarts = inst.plugin.restarts();
        inst.plugin.idle();
        inst.plugin.restarts() != restarts
    })
}

struct SendPlan<'a> {
    plan: Option<&'a mut PreparedPathPdc>,
    validity: Option<&'a send_automation::TrackValidity>,
}

impl MixEngine {
    pub fn new(sample_rate: f32, max_block: usize) -> Self {
        let max_block = max_block.clamp(16, 16_384);
        MixEngine {
            auditions: [None; MAX_AUDITIONS],
            watched: vec![None; MAX_WATCHED_TRACKS].into_boxed_slice(),
            sample_rate: if sample_rate.is_finite() && sample_rate > 0.0 { sample_rate } else { 48_000.0 },
            max_block,
            strips: HashMap::new(),
            busses: HashMap::new(),
            main: vec![vec![0.0; max_block]; MAIN_CHANNELS],
            physical: Vec::new(),
            device_channels: 0,
            main_device_channels: 0,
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
            fed: (usize::MAX, usize::MAX, usize::MAX),
            order: Vec::new(),
            folder_solo: FolderSolo::default(),
            ordered: (usize::MAX, usize::MAX, usize::MAX),
            solo_muted: Vec::new(),
            vcas: Vcas::default(),
            latency: 0,
            track_latency: 0,
            aux_fed: Vec::new(),
            aux_fed_outputs: Vec::new(),
            main_outputs: Vec::new(),
            overlaps: Overlaps::default(),
            on_main: Vec::new(),
            listen_on_main: Vec::new(),
            master_latency: 0,
            aux_latency: 0,
            path_pdc: None,
            path_pdc_controlled: false,
            path_pdc_active: false,
            path_entering: false,
            least: Alignment::default(),
            input: Vec::new(),
            direct_monitor_available: false,
            midi: Vec::new(),
            midi_ports: None,
            midi_lost: 0,
            audition: Vec::new(),
            audition_lost: false,
            monitor_only: false,
            recording: false,
            midi_only: false,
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
            listen: Box::default(),
            listened_before: false,
            fresh: false,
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

    /// Sends a plugin its own value of a parameter the session no longer stores. A plugin whose
    /// window shares its values with this instance can have one that was set and undone before the
    /// next block, so no session this engine rendered held it. Does not allocate.
    pub fn give_own(&mut self, track: TrackId, slot: usize, id: &str) {
        let Some(strip) = self.strips.get_mut(&track) else { return };
        let live = if slot == INSTRUMENT_SLOT { strip.instrument.as_mut() } else { strip.plugins.get_mut(slot).and_then(Option::as_mut) };
        if let Some(live) = live {
            strip::give_own(live, id);
        }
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
        live.send_again(ins, id);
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
        // Only a device plays the AFL/PFL path: its bus is made with the device's channels.
        if channels > 0 {
            self.listen.prepare(self.max_block, self.sample_rate);
        }
    }

    /// Goes on with the device's output channels of `old`, an engine for blocks of the same length, and leaves it its
    /// own. Allocates and frees nothing.
    pub fn take_hardware_channels(&mut self, old: &mut MixEngine) {
        std::mem::swap(&mut self.device_channels, &mut old.device_channels);
        std::mem::swap(&mut self.main_device_channels, &mut old.main_device_channels);
        std::mem::swap(&mut self.physical, &mut old.physical);
        std::mem::swap(&mut self.listen, &mut old.listen);
        self.listen.set_sample_rate(self.sample_rate);
        self.listen.reset();
        self.clear_hardware_output(self.max_block);
    }

    /// The device's output channels, as given to [`MixEngine::set_hardware_channels`].
    pub fn hardware_channels(&self) -> usize {
        self.device_channels
    }

    /// Keep the main mix on the first `channels` hardware outputs, those of the main device: outputs
    /// that other devices add neither move nor widen it.
    pub fn set_main_device_outputs(&mut self, channels: usize) {
        self.main_device_channels = channels;
    }

    /// The hardware outputs no device can play now: a further device that is missing, stopped or
    /// narrower than it was given. The AFL/PFL path is heard only where all its outputs play: on
    /// one that isn't, nothing is listened and the main mix plays on, as on a path the device
    /// lacks.
    pub fn set_unplayable_outputs(&mut self, mask: OutputMask) {
        self.listen.unplayable = mask;
    }

    /// What [`MixEngine::set_unplayable_outputs`] last set.
    pub fn unplayable_outputs(&self) -> &OutputMask {
        &self.listen.unplayable
    }

    /// The hardware outputs the main mix may play on, of `channels` there are.
    pub fn main_device_outputs(&self, channels: usize) -> usize {
        if self.main_device_channels == 0 { channels } else { self.main_device_channels.min(channels) }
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

    /// Select host-provided plans: never allocate a path graph in realtime render.
    pub fn set_path_pdc_controlled(&mut self) {
        self.path_pdc_controlled = true;
    }

    /// Adopt a control-prepared graph, returning retired memory for the caller to
    /// destroy away from the callback. Compatible rings move with their history.
    pub fn replace_path_pdc(&mut self, mut next: Option<PreparedPathPdc>) -> Option<PreparedPathPdc> {
        if let (Some(next), Some(old)) = (&mut next, &mut self.path_pdc) {
            next.inherit(old);
        }
        std::mem::replace(&mut self.path_pdc, next)
    }

    /// A transport which already has audio should not emit a zero-filled block
    /// when it adopts its first graph part way through playback.
    pub fn warm_path_pdc_on_edit(&mut self) {
        if let Some(p) = &mut self.path_pdc {
            p.warm_on_edit();
        }
    }

    /// Reset all plugin state (on stop / seek).
    pub fn reset(&mut self) {
        self.path_pdc_active = false;
        if let Some(path) = &mut self.path_pdc {
            path.reset();
        }
        for s in self.strips.values_mut() {
            for p in s.plugins.iter_mut().flatten() {
                p.plugin.reset();
                p.starting = true;
                if p.failed && !p.retried {
                    p.failed = false;
                    p.retried = true;
                }
            }
            if let Some(i) = &mut s.instrument {
                i.plugin.all_notes_off();
                i.plugin.reset();
                i.starting = true;
                if i.failed && !i.retried {
                    i.failed = false;
                    i.retried = true;
                }
            }
            s.held.clear();
            s.chase = true;
            s.forget_faders();
            s.live.clear();
            (s.running, s.joins_frozen, s.held_latency) = (false, false, 0);
            // A solo changed while nothing played is in place in the next block, not faded into.
            (s.solo_ramp, s.solo_drain) = (None, 0);
            s.forget_listen();
            s.forget_all_delay();
            s.lfe.reset();
            s.started = false;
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
        self.listen.reset();
        self.fresh = true;
    }

    /// Start playback at `pos` from a stopped transport without [`Self::reset`]: the instruments
    /// are not silenced and the notes played live go on sounding, as do the plugins. A record
    /// pass that the first note played starts this way, with that key still down. The rest is as
    /// after a seek to `pos`: clip notes are chased from there and faders start at their level.
    pub fn start_at(&mut self, pos: Samples) {
        for s in self.strips.values_mut() {
            s.chase = true;
            s.forget_faders();
            (s.running, s.joins_frozen, s.held_latency) = (false, false, 0);
        }
        self.moved_to = pos;
        self.last_end = pos;
    }

    /// While stopped: lets one hosted plugin that isn't processing start ([`Plugin::start_ahead`]), whether
    /// a reset stopped it or it hasn't played yet,
    /// so that the first block of the next pass does not have to start them all. One per call,
    /// as each may take a good part of a block. Only those the next block runs: not a bypassed or
    /// inactive insert, nor anything on an inactive track, nor anything on a VCA track (none of its
    /// plugins runs), nor an instrument on a track that renders none (only Instrument and MIDI
    /// tracks do). The caller leaves it out when [`MixEngine::flush_edits`] started one in the
    /// same callback: this adds at most one start to a callback, on top of the instruments whose
    /// pending edits the flush starts (each as in a block). No allocation.
    pub fn start_one_ahead(&mut self, s: &Session) {
        for t in s.tracks.iter().filter(|t| !t.inactive && t.kind != TrackKind::Vca) {
            let Some(strip) = self.strips.get_mut(&t.id) else { continue };
            let inserts = t.mixer.inserts.iter().zip(&mut strip.plugins);
            let playing = inserts.filter(|(ins, _)| ins.as_ref().is_some_and(|i| i.active && !i.bypass)).filter_map(|(_, p)| p.as_mut());
            let instrument = if matches!(t.kind, TrackKind::Instrument | TrackKind::Midi) { strip.instrument.as_mut() } else { None };
            if playing.chain(instrument).any(|p| !p.failed && p.plugin.start_ahead()) {
                return;
            }
        }
    }

    /// Measure the loudness of the main mix while rendering ([`MixEngine::main_loudness`]), or stop
    /// measuring. Starts from nothing measured. Allocates: call it outside the realtime thread.
    /// The meter has room for every main format, so a later format change allocates nothing.
    pub fn measure_loudness(&mut self, on: bool) {
        self.loudness = on.then(|| soundcraft_dsp::meter::LoudnessMeter::new(self.sample_rate, MAX_MAIN_CHANNELS));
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
        for c in 0..MAX_MAIN_CHANNELS {
            m.set_channel_weight(c, speakers.get(c).map_or(1.0, |sp| loudness_weight(*sp)));
        }
    }

    /// Rendering pauses (stopped, nothing monitored): drop the live input still in the delay
    /// compensation of the tracks that were hearing it, so monitoring that starts again does not
    /// replay it. Only those tracks: the rest keep their state. No allocation.
    pub fn forget_live_input(&mut self) {
        for s in self.strips.values_mut().filter(|s| s.listening) {
            s.forget_all_delay();
            // The LFE low-pass heard that input too, and would ring it out when monitoring starts again.
            s.lfe.reset();
            s.listening = false;
        }
        // The listen bus heard that input too.
        self.listen.reset();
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
            // Preparing switched the instrument's extra outputs off.
            s.forget_taps();
        }
    }

    /// Warms the hosted instruments up before a render that starts at `pos`: they run on `seconds` of
    /// silence (see [`strip::warm_up_instrument`]), and [`MixEngine::continue_warm_up`] does the rest.
    /// Some (MODO BASS 2) finish setting up in the background once they process audio, and then cut off
    /// every note that sounds. A render is far ahead by then, so silence alone doesn't cover it, and they
    /// are waited for, once for all of them. What they processed before that doesn't warm them up either
    /// (Ample Guitar VC), so they run on silence once more after the wait. `None` without such an
    /// instrument: that of a frozen track isn't played. Offline only: it allocates.
    pub(crate) fn start_warm_up(&mut self, s: &Session, pos: Samples, seconds: f64) -> Option<WarmUp> {
        self.ensure_synced(s);
        let frames = (f64::from(self.sample_rate) * seconds) as usize;
        let mut warmed = Vec::new();
        for t in s.tracks.iter().filter(|t| is_live(t)) {
            let Some(strip) = self.strips.get_mut(&t.id).filter(|st| !st.plays_frozen) else { continue };
            let before = strip.instrument.as_ref().map(|i| i.plugin.latency());
            if strip::warm_up_instrument(s, t, strip, pos, frames, self.max_block) {
                warmed.push((t.id, before));
            }
        }
        if warmed.is_empty() {
            return None;
        }
        Some(WarmUp {
            pos,
            frames,
            waiting: warmed.iter().map(|(id, _)| *id).collect(),
            warmed,
            restarted: Vec::new(),
            rounds: 0,
            round: std::time::Instant::now(),
        })
    }

    /// Waits a moment for the instruments of `w` and gives them main-thread time, where some load their
    /// sounds. `None` while that goes on, so a window can draw in between: call it again. The wait is over
    /// after `wait.settle`, or once the process has read a file, after `wait.quiet` without another read;
    /// and always once the waits of the render took `wait.limit` together. No plugin says when it has
    /// loaded, and EZdrummer reads its kit for seconds; what is still missing at the first block is missing
    /// from the render.
    ///
    /// Some ask to be restarted once they process (CLAP), which [`Plugin::idle`] does. A restarted
    /// instrument starts anew, so it runs on silence and is waited for again, a few times at most.
    /// In the end they are reset, and it's true when an instrument's latency changed meanwhile, in `idle`
    /// or while processing (VST3): it may only delay by it once prepared again. Offline only: it allocates
    /// and sleeps.
    pub(crate) fn continue_warm_up(&mut self, s: &Session, w: &mut WarmUp, wait: &mut Wait) -> Option<bool> {
        for id in &w.waiting {
            if self.strips.get_mut(id).is_some_and(idle_restarts) && !w.restarted.contains(id) {
                w.restarted.push(*id);
            }
        }
        let goes_on = wait.goes_on(w.round);
        let waited = w.round.elapsed();
        if goes_on {
            if wait.waited.saturating_add(waited) < wait.limit {
                std::thread::sleep(WARM_UP_STEP);
                return None;
            }
            if !std::mem::replace(&mut wait.warned, true) {
                log::warn!("hosted instruments had {} s to load: one may miss sounds at the start of the render", wait.limit.as_secs());
            }
        }
        wait.waited = wait.waited.saturating_add(waited);
        let WarmUp { pos, frames, ref restarted, .. } = *w;
        w.waiting.retain(|id| {
            let (Some(t), Some(strip)) = (s.track(*id), self.strips.get_mut(id)) else { return false };
            let warm = strip::warm_up_instrument(s, t, strip, pos, frames, self.max_block);
            // It may only ask for a restart now that it has loaded.
            let again = warm && idle_restarts(strip);
            if again {
                strip::warm_up_instrument(s, t, strip, pos, frames, self.max_block);
            }
            warm && (again || restarted.contains(id))
        });
        w.restarted.clear();
        w.rounds += 1;
        w.round = std::time::Instant::now();
        if !w.waiting.is_empty() && w.rounds < WARM_UP_ROUNDS {
            return None;
        }
        let mut changed = false;
        for (id, before) in &w.warmed {
            if let Some(inst) = self.strips.get_mut(id).and_then(|strip| strip.instrument.as_mut()) {
                changed |= Some(inst.plugin.latency()) != *before;
                inst.plugin.reset();
            }
        }
        Some(changed)
    }

    /// Runs the hosted inserts the session moves knobs of on `seconds` of silence before a render that
    /// starts at `pos`, and resets them (see [`strip::settle_inserts`]). Only on the tracks `heard` in it
    /// that don't play their frozen audio. True when that changed a latency. Offline only, on the thread that owns
    /// the plugins: it allocates and gives them main-thread time.
    pub(crate) fn settle_inserts(&mut self, s: &Session, heard: &HashSet<TrackId>, pos: Samples, seconds: f64) -> bool {
        self.ensure_synced(s);
        let frames = (f64::from(self.sample_rate) * seconds) as usize;
        let solo = solo_mutes_some(s);
        let mut changed = false;
        for t in s.tracks.iter().filter(|t| heard.contains(&t.id)) {
            if let Some(strip) = self.strips.get_mut(&t.id).filter(|st| !freeze::plays_frozen(s, t, st, false, solo)) {
                changed |= strip::settle_inserts(s, t, strip, pos, frames, self.max_block);
            }
        }
        changed
    }

    /// Main-thread time for every plugin ([`Plugin::idle`]): offline renders give it between
    /// blocks, the audio thread never does. Not for those of a track that plays its frozen audio: they
    /// aren't heard, and some would load their sounds in it. True when an insert's or an instrument's
    /// latency changed (both are delay-compensated).
    pub(crate) fn idle_plugins(&mut self) -> bool {
        let mut changed = false;
        for s in self.strips.values_mut().filter(|s| !s.plays_frozen) {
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
            self.offered.main(&mut self.main, main_ch);
            if self.main.len() != main_ch {
                self.main = vec![vec![0.0; self.max_block]; main_ch];
            }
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

    /// Lets every plugin that asked for it apply its own parameter changes without processing any
    /// audio (`Plugin::flush`, CLAP `request_flush`): what a plugin that `render` does not process
    /// needs (nothing is rendered, or it is bypassed or inactive). A plugin processed since the
    /// last call is left alone, as processing answers its request. Audio thread, at most once per
    /// callback; no allocation, never blocks (at most a `try_lock` on a CLAP plugin's editor-edit
    /// queue). Call it outside `render` (which takes strips out of the map while it runs). Covers
    /// the instruments and inserts of every track, aux and master strip.
    pub fn flush_requested(&mut self) {
        for strip in self.strips.values_mut() {
            strip.flush_plugins();
        }
    }

    /// Sends each hosted (third-party) insert's stored parameter values to its plugin where they
    /// changed since the last send. `render` does that only for the inserts it processes; a host
    /// calls this after it swaps sessions so that the others follow an Undo or a control too, as
    /// their own editor may have moved them since (see [`MixEngine::flush_requested`]). `pos` is
    /// where automation is read. Call it after [`MixEngine::ensure_synced`] with the same session.
    /// Instruments are left out: edits in their editors are not written back to their stored
    /// values. Built-in inserts are left out too: they have no editor to reconcile and get their
    /// values from `render`, at the position it plays from.
    pub fn apply_insert_params(&mut self, s: &Session, pos: Samples) {
        for t in &s.tracks {
            if let Some(strip) = self.strips.get_mut(&t.id) {
                strip.apply_insert_params(t, pos);
            }
        }
    }

    /// Bring plugin instances in line with the session (creates/destroys as needed). Allocates;
    /// call outside the realtime thread when the document changes, or let `render` do it.
    pub fn sync(&mut self, s: &Session) {
        self.vcas.reserve(s);
        self.solo_muted.clear();
        self.solo_muted.reserve(s.tracks.len());
        let key = structure_key(s);
        // An edit that keeps the structure comes without parts: what each frozen track hears stays too.
        let same_feeds = key == self.fed;
        self.fed = key;
        self.start_values = true;
        self.on_main.resize(s.tracks.len(), None);
        self.listen_on_main.resize(s.tracks.len(), None);
        let mb = self.max_block;
        // Here, so that soloing a folder later does not allocate while rendering.
        self.folder_solo.reserve(s.tracks.len());
        let main_ch = main_channels(s);
        if self.external && self.main.len() != main_ch && !self.offered.has_main(main_ch) {
            self.offered.made_here();
        }
        self.fit_main(s);
        let mut cx = SlotCtx {
            sr: self.sample_rate,
            mb,
            external: self.external,
            offline: self.offline,
            session: s,
            adopt: &mut self.adopt,
            unload: &self.unload,
            retired: &mut self.retired,
            offered: &mut self.offered,
        };
        for (id, mut st) in self.strips.extract_if(|id, _| !s.track(*id).is_some_and(has_strip)) {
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
        for t in s.tracks.iter().filter(|t| has_strip(t)) {
            let ch = strip_channels(t, main_ch);
            let strip = self.strips.entry(t.id).or_insert_with(|| {
                if let Some((strip, meter)) = cx.offered.strip(t.id) {
                    self.meters.insert(t.id, meter);
                    return strip;
                }
                cx.offered.made_here();
                Strip::new()
            });
            strip.started &= strip.buf.len() == ch;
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
                // Nothing measures it now: its last reading would stay on the strip.
                if let Some(m) = self.meters.get_mut(&t.id) {
                    m.reset_levels();
                }
                strip.clip_fx.values_mut().for_each(clips::ClipFx::end_block);
                strip.forget_faders();
                // Nor is it on the listen bus: once active again it starts there from nothing.
                strip.forget_listen();
            } else if lfe_hz > 0.0 {
                cx.offered.lfe(t.id, &mut strip.lfe, t.mixer.sends.len(), mb);
            }
            reserve_delays(strip, t, ch, mb);
            // The listen bus's own lines. A strip made ahead has their room already.
            if reserve_listen(strip, t, ch, mb) && cx.external {
                cx.offered.made_here();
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
                        // Put in while the track plays, it glides in from its defaults.
                        if let Some(p) = slot.as_mut() {
                            p.starting = !strip.started;
                        }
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
                // Unlike an insert it starts with its settings also while the track plays: nothing of it
                // sounded yet, so there is no level to step from.
                strip.instrument = want.and_then(|i| cx.make(t.id, INSTRUMENT_SLOT, i, ich));
                strip.sample = None;
                strip.forget_taps();
                cx.offered.hand_back_sample(strip.sample_source.take());
                // The notes sounding went with the old instance: the new one is struck with the
                // clip notes held where it starts, and given their controllers, as after a seek.
                strip.held.clear();
                strip.chase = true;
            }
            sync_sample(t.id, strip, want, s, cx.offered);
            strip.frozen = freeze::frozen_audio(s, t, ch);
            strip.frozen_age = freeze::frozen_age(s, t.id);
            if strip.frozen.is_none() || !same_feeds {
                let feeds = match strip.frozen {
                    Some(_) => cx.offered.frozen_feeds(t.id).unwrap_or_else(|| {
                        cx.offered.made_here();
                        freeze::feeds(s, t.id)
                    }),
                    None => Vec::new(),
                };
                cx.offered.hand_back_feeds(std::mem::replace(&mut strip.frozen_feeds, feeds));
            }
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
        self.sync_busses(s, mb);
        // The listen bus's lookup tables, sized with the strips: the first solo heard finds their room.
        if self.external && !self.listen.tables_fit(s.tracks.len()) {
            self.offered.made_here();
        }
        self.listen.fit_tables(s.tracks.len());
        self.place_auditions();
        self.place_watched();
    }

    /// Gives each bus of the session its buffers, `mb` frames long, and hands back those of the busses gone.
    fn sync_busses(&mut self, s: &Session, mb: usize) {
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
    }

    /// Measure the level before and after these inserts of `track` ([`StripMeter::insert_levels`]), one bit per slot;
    /// 0 stops it. It holds while the track comes and goes. Past [`MAX_WATCHED_TRACKS`] tracks, another one isn't
    /// measured. No allocation, and no change to the sound.
    pub fn watch_inserts(&mut self, track: TrackId, slots: u32) {
        for entry in self.watched.iter_mut() {
            if entry.is_some_and(|(id, _)| id == track) {
                *entry = None;
            }
        }
        if slots != 0
            && let Some(free) = self.watched.iter_mut().find(|entry| entry.is_none())
        {
            *free = Some((track, slots));
        }
        if let Some(strip) = self.strips.get_mut(&track) {
            strip.watched = 0;
        }
        self.place_watched();
    }

    /// Watch the inserts `old` watched: this engine takes its place.
    pub fn watch_as(&mut self, old: &MixEngine) {
        self.watched.copy_from_slice(&old.watched);
        self.place_watched();
    }

    /// Tells each strip which of its inserts are watched.
    fn place_watched(&mut self) {
        for (track, slots) in self.watched.iter().flatten() {
            if let Some(strip) = self.strips.get_mut(track) {
                strip.watched = *slots;
            }
        }
    }

    /// The hosted plugins of `s` this engine could not make, each as its track and slot (an insert index or
    /// [`INSTRUMENT_SLOT`]), in track order: only those on tracks heard over `range` in the main mix, or in `bus` when one is named,
    /// and none that is bypassed or inactive. For an engine that makes its own plugins, after a block.
    pub fn missing_plugins(&self, s: &Session, bus: Option<BusId>, range: Range) -> Vec<(TrackId, usize)> {
        let wanted = |i: &soundcraft_model::Insert| i.active && !i.bypass && is_third_party(&i.plugin);
        let mut out = Vec::new();
        for t in s.tracks.iter().filter(|t| !t.inactive) {
            let Some(strip) = self.strips.get(&t.id) else { continue };
            if strip.instrument.is_none() && t.instrument.as_ref().is_some_and(wanted) {
                out.push((t.id, INSTRUMENT_SLOT));
            }
            let slots = strip.plugins.iter().zip(&t.mixer.inserts).enumerate();
            out.extend(slots.filter(|(_, (made, ins))| made.is_none() && ins.as_ref().is_some_and(wanted)).map(|(i, _)| (t.id, i)));
        }
        if !out.is_empty() {
            let heard = self.tracks_heard(s, bus, range);
            out.retain(|(t, _)| heard.contains(t));
        }
        out
    }

    /// The auditions in force.
    pub fn auditions(&self) -> Auditions {
        self.auditions
    }

    /// While nothing is rendered: instruments take in what was edited in their own windows
    /// ([`Plugin::flush_edits`]). True when that had to start an instrument.
    pub fn flush_edits(&mut self) -> bool {
        let mut started = false;
        for i in self.strips.values_mut().filter_map(|s| s.instrument.as_mut()).filter(|i| !i.failed) {
            started |= i.plugin.flush_edits();
        }
        started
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
                if !self.offered.order(key, &mut self.order) {
                    self.offered.made_here();
                    processing_order(s, &mut self.order);
                    // An audio track that starts or stops hearing its bus goes over to the other phase: neither list grows then.
                    self.work.reserve(s.tracks.len());
                    self.aux_fed.reserve(s.busses.len());
                }
                self.ordered = key;
            }
            self.synced = key;
            if !self.path_pdc_controlled {
                let next = PreparedPathPdc::prepare(s, self.max_block);
                self.replace_path_pdc(next);
            }
        }
        self.offered.place_lfe(&mut self.strips);
        self.offered.place_clip_fx(s, &mut self.strips);
        self.offered.place_taps(&mut self.strips);
        if resynced {
            // Clip effects, like the inserts, are made for a number of channels.
            for strip in self.strips.values_mut() {
                let ch = strip.buf.len();
                strip.clip_fx.retain(|_, fx| fx.channels() == ch);
            }
        }
    }

    /// The tracks of `s` whose clips and plugins are heard over `range` in the main mix, or in `bus` when
    /// one is named, muted as in the last block played. A frozen track plays its render: neither its own
    /// nor those of what feeds it are heard through it.
    pub fn tracks_heard(&self, s: &Session, bus: Option<BusId>, range: Range) -> HashSet<TrackId> {
        let muted = |t: &Track| self.strips.get(&t.id).is_some_and(|strip| strip.muted);
        let frozen = |t: &Track| self.strips.get(&t.id).is_some_and(|strip| strip.plays_frozen);
        let mut heard = routing::tracks_heard_in(s, bus.map_or(Route::Main, Route::Bus), range, muted, frozen);
        heard.retain(|id| !self.strips.get(id).is_some_and(|strip| strip.plays_frozen));
        heard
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
        ArmedInput::of_block(self.recording && !self.midi_only, self.punch, pos, frames)
    }

    /// Render `frames` (≤ max_block) samples starting at `pos` into `out` (≥ 2 channels).
    pub fn render(&mut self, s: &Session, pos: Samples, frames: usize, out: &mut [Vec<f32>]) {
        self.render_inner(s, pos, frames, out, None);
    }

    /// The same render with send-lane validity prepared outside the callback. A refused
    /// preparation uses the original reader on the same document, not a stale index.
    pub fn render_prepared(&mut self, prepared: &PreparedSendSession, pos: Samples, frames: usize, out: &mut [Vec<f32>]) {
        self.render_inner(prepared.source(), pos, frames, out, prepared.tracks.as_deref());
    }

    fn render_inner(&mut self, s: &Session, pos: Samples, frames: usize, out: &mut [Vec<f32>], prepared: Option<&[send_automation::TrackValidity]>) {
        let frames = frames.min(self.max_block);
        self.begin_block(s, pos, frames);
        stream::next_render_round();
        let start = (!self.monitor_only).then_some(self.moved_to);
        self.vcas.find(s);
        let mut folders = std::mem::take(&mut self.folder_solo);
        folders.update(s);
        solo_muted_tracks(s, &self.vcas, &folders, &mut self.solo_muted);
        self.folder_solo = folders;
        // AFL and PFL listen to the solos on their path: the main mix plays on, soloed or not.
        let listening = listen::listen_mode(s);
        if listening.is_some() {
            self.solo_muted.iter_mut().for_each(|muted| *muted = false);
        }
        let main_device = self.main_device_outputs(self.device_channels);
        self.listen.armed_hear = self.monitor_only || (self.recording && !self.midi_only);
        self.listen.begin(s, &self.folder_solo, frames, (self.device_channels, main_device), self.lfe_lowpass_hz);
        // In AFL and PFL (and while what was listened fades out) the strips keep their pre-fader
        // signal lined up, so PFL, or a switch to it, finds it ready.
        let pre_tap = self.listen.wants_pre();
        // A switch into or out of Solo In Place: the strips whose solo mute changes with it fade,
        // muting over ~3 ms and coming back over ~8 ms.
        // Not in the first block after a reset (a play or a locate): what changed while nothing played
        // is in place at once.
        let fresh = std::mem::take(&mut self.fresh);
        let switched = listening.is_some() != std::mem::replace(&mut self.listened_before, listening.is_some()) && !fresh;
        let solo_ramp = switched.then_some((1.0 / (self.sample_rate * SOLO_MUTE_SECS), 1.0 / (self.sample_rate * SOLO_UNMUTE_SECS)));
        let blk = Block { pos, start, frames, soloed_out: false, vca: None, pre_tap, solo_ramp };
        let armed_input = self.armed_input(pos, frames);
        self.pick_frozen(s, solo_mutes_some(s), pos);
        self.drop_silent_auditions(s);
        let order = std::mem::take(&mut self.order);
        // Phase 1: independent strips (audio, instrument, MIDI), in parallel except on the audio thread.
        let mut work = std::mem::take(&mut self.work);
        work.clear();
        for (i, t) in s.tracks.iter().enumerate() {
            if !is_live(t) || self.plays_bus(s, t) {
                continue;
            }
            if let Some(st) = self.strips.remove(&t.id) {
                work.push((i, st));
            }
        }
        for (i, st) in work.iter_mut() {
            if st.scratch.len() < self.max_block {
                st.scratch.resize(self.max_block, 0.0);
            }
            if self.lfe_lowpass_hz > 0.0
                && let Some(t) = s.tracks.get(*i)
            {
                self.offered.lfe(t.id, &mut st.lfe, t.mixer.sends.len(), self.max_block);
            }
        }
        let mut plan = self.path_pdc.take();
        let busses = std::mem::take(&mut self.busses);
        let first = std::mem::take(&mut self.start_values);
        let live_in = self.live_input(armed_input, pos);
        if let Some(p) = &mut plan {
            for (i, st) in &work {
                if let Some(t) = s.tracks.get(*i)
                    && st.listening
                    && !strip::listens(s, t, live_in.armed_listens())
                {
                    p.forget_track(t.id);
                }
            }
        }
        let (solo_muted, vcas) = (&self.solo_muted, &self.vcas);
        // A frozen track plays its render: its plugins get nothing.
        let here = |(i, st): &(usize, Strip)| !st.plays_frozen && s.tracks.get(*i).is_some_and(|t| moves_hosted_knobs(t, first));
        run_strips(&mut work, here, |(i, st)| {
            if let Some(t) = s.tracks.get(*i) {
                let blk = Block { soloed_out: solo_muted.get(*i).copied().unwrap_or(false), vca: vcas.index_of(t), ..blk };
                process_strip(s, t, st, Feeds { busses: &busses, strips: None }, &live_in, blk);
            }
        });
        self.busses = busses;
        // Delay compensation: align every strip to the slowest, except monitored inputs, which are
        // heard without waiting. Direct-to-main outputs also wait for the slowest aux return. Aux
        // latency has to be read before those outputs are routed, or the first block (and a
        // one-block bounce probe) still sees zero.
        let was_path_active = self.path_pdc_active;
        self.path_pdc_active = plan.as_mut().is_some_and(|p| self.path_latencies(s, &work, blk, p));
        self.path_entering = self.path_pdc_active && !was_path_active;
        if was_path_active
            && !self.path_pdc_active
            && let Some(p) = &mut plan
        {
            p.reset();
            if self.path_pdc_controlled {
                p.warm_on_edit();
            }
        }
        if self.path_pdc_active {
            let mut path = plan.as_mut();
            for (i, mut strip) in work.drain(..) {
                if let Some(t) = s.tracks.get(i) {
                    for tap in &mut strip.tapped {
                        // Each path has its own wait: the output goes on as it is.
                        tap.wait(if s.edit.delay_compensation { tap.latency } else { 0 }, blk.frames);
                    }
                    self.route_strip(s, t, &mut strip, blk, path.as_deref_mut(), prepared.and_then(|p| p.get(i)));
                    self.strips.insert(t.id, strip);
                }
            }
            self.render_auxes(s, &order, blk, path, prepared);
        } else {
            self.compensate_delay(s, &mut work, blk, prepared);
            self.render_auxes(s, &order, blk, None, prepared);
        }
        self.path_pdc = plan;

        self.work = work;
        self.order = order;
        self.render_masters(s, blk);
        self.write_output(s, blk, out);
        // From here on, settings glide. Also those of a bypassed plugin, which had no part in this block.
        for st in self.strips.values_mut() {
            st.started = true;
            st.plugins.iter_mut().flatten().chain(&mut st.instrument).for_each(|p| p.starting = false);
        }
        // A reverb on an aux or a master rings on after the auditioned track itself is silent.
        if self.auditioning() {
            let peak = strip::loudest(&self.main, frames).max(strip::loudest(&self.physical, frames));
            self.strips.values_mut().filter(|st| st.live.auditioning()).for_each(|st| st.live.hear(peak));
        }
    }

    /// Whether an instrument holds an auditioned note, or still rings after one: a stopped host
    /// keeps rendering meanwhile, though nothing is monitored.
    pub fn auditioning(&self) -> bool {
        self.strips.values().any(|s| s.live.auditioning())
    }

    /// Decides which strips play their frozen audio in this block.
    fn pick_frozen(&mut self, s: &Session, any_solo: bool, pos: Samples) {
        for t in &s.tracks {
            let Some(st) = self.strips.get_mut(&t.id) else { continue };
            let frozen = freeze::plays_frozen(s, t, st, self.monitor_only, any_solo);
            if frozen && !st.plays_frozen {
                st.joins_frozen = st.running;
                st.held_latency = if st.running { st.latency } else { 0 };
                st.rest_plugins();
            }
            if !frozen {
                st.held_latency = 0;
                // It may play again in any block, when a solo or its live input ends.
                if let Some(audio) = &st.frozen {
                    stream::hint_audio(audio, pos);
                    // Then its delays are filled with what came before, as far back as they are long.
                    let behind = st.bus_latency.saturating_add(st.latency).saturating_add(st.align.len);
                    if behind > stream::STREAM_BLOCK {
                        stream::hint_audio(audio, pos.saturating_sub_unsigned(behind as u64));
                    }
                }
            }
            st.plays_frozen = frozen;
        }
    }

    /// A track that renders nothing in this block (inactive, removed, frozen, or without a working
    /// instrument) would never see its auditions' releases: forget what they hold, or the engine
    /// would go on rendering for them and the instrument would keep the note for when it plays
    /// again.
    fn drop_silent_auditions(&mut self, s: &Session) {
        for (id, st) in &mut self.strips {
            if !st.live.auditioning() {
                continue;
            }
            let instrument = st.instrument.as_mut().filter(|i| !i.failed);
            if instrument.is_some() && !st.plays_frozen && s.track(*id).is_some_and(|t| is_live(t) && !is_aux(t)) {
                continue;
            }
            let reset = match instrument {
                Some(i) => st.live.drop_auditions(Some(i.plugin.as_mut())),
                None => st.live.drop_auditions(None),
            };
            st.restore_controllers |= reset;
        }
    }

    /// Whether `t` plays a bus in this block, and so comes after the tracks that fill it: an aux or folder, or an audio
    /// track that hears a bus as its input.
    fn plays_bus(&self, s: &Session, t: &Track) -> bool {
        is_aux(t) || hears_bus(s, t, &self.live_input(ArmedInput::Clips, 0))
    }

    /// The live audio and MIDI input of the block.
    fn live_input(&self, armed_input: ArmedInput, bus_pos: Samples) -> LiveInput<'_> {
        LiveInput {
            input: &self.input,
            midi: &self.midi,
            ports: self.midi_ports.as_deref(),
            midi_lost: self.midi_lost,
            direct_monitor_available: self.direct_monitor_available,
            audition: &self.audition,
            audition_lost: self.audition_lost,
            monitor_only: self.monitor_only,
            recording: self.recording,
            midi_only: self.midi_only,
            armed_input,
            bus_pos,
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
        // An instrument that doesn't render this block (stopped, inactive or failed) leaves its extra outputs silent, instead
        // of the last block played again and again.
        let taps = self.strips.values_mut().flat_map(|st| &mut st.tapped).map(|tap| &mut tap.out);
        for b in self.busses.values_mut().chain(taps) {
            (b.age, b.resting_age, b.fed) = (send_automation::SignalAge::Empty, send_automation::SignalAge::Empty, false);
            for c in b.buf.iter_mut() {
                c.iter_mut().take(frames).for_each(|x| *x = 0.0);
            }
        }
        for c in self.main.iter_mut().chain(&mut self.physical) {
            c.iter_mut().take(frames).for_each(|x| *x = 0.0);
        }
    }

    fn path_latencies(&mut self, s: &Session, work: &[(usize, Strip)], blk: Block, plan: &mut PreparedPathPdc) -> bool {
        if self.monitor_only || !plan.matches(self.synced.0, s.sample_rate.hz(), self.max_block) {
            return false;
        }
        if !s.edit.delay_compensation {
            // A bypassed block still contributes to future delay reads.
            plan.bypass();
            self.track_latency = 0;
            self.aux_latency = 0;
            self.master_latency = 0;
            self.latency = 0;
            return true;
        }
        // Stems of a session that used the legacy alignment also use it, even if removing
        // unused sends makes their smaller route graph fit the independent-path solver.
        if self.least.path.is_none() && (self.least.tracks != 0 || self.least.auxes != 0) {
            return false;
        }
        // A monitored input that is heard on a path sharing the main mix's channels waits there
        // as its copy on the main mix does, which only the strip delay lines can do.
        if self.monitored_input_shares_main(s) {
            return false;
        }
        for (i, st) in work {
            if let Some(t) = s.tracks.get(*i) {
                let latency = self.least.path_latency(t, self.solo_muted.get(*i).copied().unwrap_or(false), st.latency);
                plan.set_hears_bus(t.id, false);
                plan.set_latency(t.id, latency);
                plan.set_held(t.id, st.held_latency);
            }
        }
        for (i, t) in s.tracks.iter().enumerate().filter(|(_, t)| is_live(t)) {
            if !self.plays_bus(s, t) {
                continue;
            }
            if !is_aux(t) && !plan.set_hears_bus(t.id, true) {
                return false;
            }
            if let Some(st) = self.strips.get_mut(&t.id) {
                note_insert_latency(t, st, blk, st.input_age);
                // An instrument's output comes as late as the instrument makes it. The plan knows of no bus there.
                let tapped = match &t.mixer.input {
                    Route::Instrument { track, bus } => {
                        let from = work.iter().find(|(i, _)| s.tracks.get(*i).is_some_and(|t| t.id == *track));
                        from.and_then(|(_, st)| st.tap(*bus)).map_or(0, |tap| tap.latency)
                    }
                    _ => 0,
                };
                let latency = self.least.path_latency(t, self.solo_muted.get(i).copied().unwrap_or(false), st.latency.saturating_add(tapped));
                plan.set_latency(t.id, latency);
                plan.set_held(t.id, st.held_latency);
            }
        }
        if !plan.propagate(self.least.path.as_deref()) {
            return false;
        }
        let mut latency = plan.main;
        for t in s.tracks.iter().filter(|t| !t.inactive && t.kind == TrackKind::Master) {
            if let Some(st) = self.strips.get_mut(&t.id) {
                note_insert_latency(t, st, blk, send_automation::SignalAge::Known(0).delayed(latency));
                latency = latency.saturating_add(st.latency);
            }
        }
        let master = latency - plan.main;
        let main_device = self.main_device_outputs(self.device_channels);
        if latency > strip::MAX_LATENCY || !plan.solve(s, self.device_channels, main_device, master) {
            return false;
        }
        self.track_latency = plan.main;
        self.aux_latency = 0;
        self.master_latency = master;
        self.latency = plan.main + master;
        true
    }

    fn track_pdc_latency(&self, pdc: bool, work: &[(usize, Strip)]) -> usize {
        if !pdc {
            return 0;
        }
        let latency = work.iter().map(|(_, st)| st.latency.max(st.held_latency)).max().unwrap_or(0);
        // Even when an insert uses up all the parallel wait, Commit's primary
        // output still waits for the signal through its slower return.
        let waited = if self.least.commit_wait == 0 { latency } else { latency.saturating_add(self.least.commit_wait).min(strip::MAX_LATENCY) };
        waited.max(self.least.tracks)
    }

    /// Delay compensation for the independent strips (`work`), then route them back into the engine.
    fn compensate_delay(&mut self, s: &Session, work: &mut Vec<(usize, Strip)>, blk: Block, prepared: Option<&[send_automation::TrackValidity]>) {
        let frames = blk.frames;
        let pdc = s.edit.delay_compensation;
        if pdc {
            for t in s.tracks.iter().filter(|t| !t.inactive) {
                if !self.plays_bus(s, t) {
                    continue;
                }
                if let Some(st) = self.strips.get_mut(&t.id) {
                    // The buses of this block are not mixed yet: they are as late as in the last one.
                    let age = st.input_age;
                    note_insert_latency(t, st, blk, age);
                }
            }
        }
        let lmax_t = self.track_pdc_latency(pdc, work);
        // An inactive return isn't rendered: its strip keeps the latency it had last, which nothing waits for.
        let returns = self.strips.iter().filter(|(id, _)| s.track(**id).is_some_and(|t| is_live(t) && self.plays_bus(s, t)));
        let lmax_a = if pdc { returns.map(|(_, st)| st.latency.max(st.held_latency)).max().unwrap_or(0).max(self.least.auxes) } else { 0 };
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
        self.master_latency = lmax_m;
        self.aux_fed.clear();
        self.aux_fed_outputs.clear();
        self.main_outputs.clear();
        if pdc {
            // The first path is the main mix's, where playback puts it: on the main device only.
            let main_device = self.main_device_outputs(self.device_channels);
            let main_first = main_first_channel(s, main_device);
            let main = main_first..(main_first + main_channels(s)).min(main_device);
            if !s.outputs.is_empty() {
                self.main_outputs.push(0);
                close_overlaps(s, main.clone(), self.device_channels, &mut self.main_outputs, &mut self.overlaps);
                self.main_outputs.retain(|&i| i != 0);
                self.aux_fed_outputs.push(0);
            }
            for t in s.tracks.iter().filter(|t| is_live(t)) {
                if !self.plays_bus(s, t) {
                    continue;
                }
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
            close_overlaps(s, main, self.device_channels, &mut self.aux_fed_outputs, &mut self.overlaps);
        }
        let may_hear = s.tracks.iter().any(|t| strip::may_hear_input(s, t));
        if pdc && !self.main_outputs.is_empty() && may_hear {
            self.find_on_main(s);
        }
        self.find_listen_on_main(s, pdc && may_hear);
        // A monitored input is heard as soon as its own inserts let it, not lined up with the
        // slowest track: delay compensation is suspended on record-enabled, TrackInput and
        // punched-in tracks automatically, with no option, so a latent plugin elsewhere does not
        // delay what the performer hears (#1754). Only while the track hears its input: an armed
        // track that plays its clips, or that is silent, stays lined up with the others. A block
        // that a punch edge splits lines up all but its input frames.
        for (i, st) in work.iter_mut() {
            let Some(t) = s.tracks.get(*i) else { continue };
            for tap in &mut st.tapped {
                tap.wait(lmax_t, frames);
            }
            if st.direct_monitor {
                continue;
            }
            let ch = st.buf.len();
            let skip = st.heard_whole_block();
            let align = if skip { 0 } else { lmax_t.saturating_sub(st.latency) };
            // Pre-fader sends, or AFL/PFL, which may tap the pre-fader signal.
            let sends_pre = blk.pre_tap || t.mixer.sends.iter().flatten().any(|x| x.pre_fader);
            st.align.set(align, ch);
            if sends_pre {
                st.align_pre.set(align, ch);
            }
            strip::refill_alignment(s, t, st, blk);
            st.align.process_around(&mut st.buf, frames, st.heard.clone());
            st.send_post_age = st.send_post_age.delayed(st.align.len);
            if sends_pre {
                st.align_pre.process_around(&mut st.pre, frames, st.heard.clone());
                st.send_pre_age = st.send_pre_age.delayed(st.align_pre.len);
            } else {
                // Nothing goes in: what it holds is no longer the audio just before.
                st.align_pre.clear();
            }
            // A monitored input does not wait on a named output path or beside an aux return either,
            // but for what lines it up with its own copy on the main mix (`kept_wait`); its outputs
            // and sends do that in `route_strip_feeds`.
            st.on_main = if strip::may_hear_input(s, t) { self.on_main.get(*i).copied().flatten() } else { None };
            st.listen_on_main = if strip::may_hear_input(s, t) { self.listen_on_main.get(*i).copied().flatten() } else { None };
            if skip {
                // What it played was heard without waiting: once it waits again, it starts from
                // silence rather than play that a second time.
                st.align.clear();
                st.align_pre.clear();
            }
        }
        for (i, st) in work.iter_mut() {
            if let Some(t) = s.tracks.get(*i) {
                self.route_strip(s, t, st, blk, None, prepared.and_then(|p| p.get(*i)));
            }
        }
        for (i, st) in work.drain(..) {
            if let Some(t) = s.tracks.get(i) {
                self.strips.insert(t.id, st);
            }
        }
    }

    /// Phase 2: auxes, and audio tracks that hear a bus, in dependency order (they read busses and instrument outputs).
    fn render_auxes(
        &mut self,
        s: &Session,
        order: &[usize],
        blk: Block,
        mut plan: Option<&mut PreparedPathPdc>,
        prepared: Option<&[send_automation::TrackValidity]>,
    ) {
        let Block { pos, frames, .. } = blk;
        let pdc = s.edit.delay_compensation;
        let lmax_a = self.aux_latency;
        for (i, t) in order.iter().filter_map(|&i| Some((i, s.tracks.get(i)?))).filter(|(_, t)| is_live(t)) {
            if !self.plays_bus(s, t) {
                continue;
            }
            let Some(mut st) = self.strips.remove(&t.id) else { continue };
            let blk = Block { soloed_out: self.solo_muted.get(i).copied().unwrap_or(false), vca: self.vcas.index_of(t), ..blk };
            if st.scratch.len() < self.max_block {
                st.scratch.resize(self.max_block, 0.0);
            }
            if self.lfe_lowpass_hz > 0.0 {
                self.offered.lfe(t.id, &mut st.lfe, t.mixer.sends.len(), self.max_block);
            }
            // Leave an empty bus empty. The strip retains the clock of
            // its last actual feed for tails, and forgets it on reset.
            // Only a frozen aux or folder waits for the bus. An audio track rejoins its render as a clip.
            st.bus_latency = if is_aux(t) { self.input_wait(t) } else { 0 };
            let late = match &t.mixer.input {
                Route::Bus(b) => plan.as_deref().and_then(|p| p.bus(*b)).unwrap_or_else(|| self.bus_latency(*b)),
                input => self.input_latency(input),
            };
            let bus_pos = pos.saturating_sub(i64::try_from(late).unwrap_or(i64::MAX));
            let live_in = self.live_input(self.armed_input(bus_pos, frames), bus_pos);
            process_strip(s, t, &mut st, Feeds { busses: &self.busses, strips: Some(&self.strips) }, &live_in, blk);
            let ch = st.buf.len();
            if plan.is_none() {
                st.align.set(if pdc { lmax_a.saturating_sub(st.latency) } else { 0 }, ch);
                strip::refill_alignment(s, t, &mut st, blk);
                st.align.process(&mut st.buf, frames);
                st.send_post_age = st.send_post_age.delayed(st.align.len);
                st.out_extra.set(self.route_wait(s, t, &t.mixer.output), ch);
            }
            self.route_strip(s, t, &mut st, blk, plan.as_deref_mut(), prepared.and_then(|p| p.get(i)));
            self.strips.insert(t.id, st);
        }
    }

    /// Master faders process the main mix.
    fn render_masters(&mut self, s: &Session, blk: Block) {
        let Block { pos, frames, .. } = blk;
        // Master faders process the main mix.
        let transport = transport_at(s, pos, !self.monitor_only, self.recording);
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
                strip.readings = meter::InsertReadings::default();
                for (i, ins) in t.mixer.inserts.iter().enumerate() {
                    if let Some(at) = strip.insert_ages.get_mut(i) {
                        *at = age;
                    }
                    if let (Some(ins), Some(Some(slot))) = (ins, strip.plugins.get_mut(i)) {
                        if !slot.plays(ins) {
                            if strip::is_watched(strip.watched, i) && slot.is_bypassed(ins) {
                                strip.readings.note_passed(i, meter::insert_peaks(&strip.buf, frames));
                            }
                            continue;
                        }
                        let clock = blk.clock(age);
                        apply_params(slot, ins, t, i, clock.at(0));
                        slot.plugin.set_transport(&transport);
                        let before = strip::is_watched(strip.watched, i).then(|| meter::insert_peaks(&strip.buf, frames));
                        let ran = run_plugin(slot, ins, t, i, (clock, frames, transport.playing), &mut strip.buf, &mut strip.steps);
                        if contain_failure(slot, &mut strip.buf, frames) {
                            strip.failures.record(i);
                        } else {
                            if let (Some(before), Some(levels)) = (before, strip.readings.levels.get_mut(i)) {
                                *levels = InsertLevels { before, after: meter::insert_peaks(&strip.buf, frames) };
                            }
                            age = age.delayed(ran.latency);
                            strip.readings.note_reduction(i, ran.gain_reduction_db, ran.least_reduction_db);
                        }
                    }
                }
                // Read at every sample, like track faders: a breakpoint acts on its own sample.
                let clock = blk.clock(age);
                let level = volume_level(t);
                let ramp = fader_ramp(&mut strip.fader_db, [level, Level::Fixed(0.0)], clock, frames);
                copy_with_gain(&[level, ramp], clock, 0..frames, f32::INFINITY, &strip.buf, &mut self.main);
                let m = self.meters.entry(t.id).or_default();
                m.measure(&self.main, frames, &strip.readings);
                m.plugin_failures = strip.failures;
                m.late = Late { fader: clock.late(), inserts: strip.insert_ages.map(|age| blk.clock(age).late()), ..Late::default() };
            }
        }
    }

    /// Copy the main mix to `out`, let the AFL/PFL bus play, and add the metronome.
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
        let main = listen::main_device_channels(s, self.main_device_outputs(self.device_channels));
        // With delay compensation off nothing waits, but the master faders' inserts still delay
        // the main mix: the bus waits as long, so it is not ahead of it.
        let master = if s.edit.delay_compensation { self.master_latency } else { self.master_insert_latency(s) };
        let waits = (self.aux_latency, master);
        self.listen.planned = self.path_pdc_active;
        self.listen.finish(s, frames, waits, main, out, &mut self.physical);
        // Metronome: summed after the master fader, so it reaches the speakers without passing
        // through any track, send or insert, and after the AFL/PFL bus mutes the main mix: it is no
        // track, so no solo can mute it. Only the playback engine sets `metronome`.
        // Not while monitoring only (transport stopped): the position does not advance there, so the
        // start of the same beat would repeat every block as a buzz.
        if self.metronome && !self.monitor_only && s.edit.click && (!s.edit.flag("click.only_during_record") || self.recording) {
            let width = out.len().min(self.main.len());
            click::render(s, pos, frames, out.get_mut(..width).unwrap_or_default());
            click::render(s, pos, frames, &mut self.main);
        }
        self.main_meter.measure(&self.main, frames, &meter::InsertReadings::default());
    }

    /// How long the master faders' working inserts delay the main mix now, whether or not delay
    /// compensation is on. No allocation.
    fn master_insert_latency(&self, s: &Session) -> usize {
        let masters = s.tracks.iter().filter(|t| t.kind == TrackKind::Master && !t.inactive);
        masters
            .filter_map(|t| Some((t, self.strips.get(&t.id)?)))
            .map(|(t, strip)| {
                let working = t.mixer.inserts.iter().zip(&strip.plugins).filter_map(|(ins, slot)| Some((ins.as_ref()?, slot.as_ref()?)));
                working.filter(|(ins, slot)| ins.active && !ins.bypass && !slot.failed).map(|(_, slot)| slot.plugin.latency()).sum::<usize>()
            })
            .sum()
    }

    /// The loudest sample of each channel of the AFL/PFL listen bus in the last block, after its level.
    pub fn listen_peaks(&self) -> [f32; MAX_CHANNELS] {
        self.listen.peaks()
    }

    /// The delay-compensation latency written onto `bus`: the slowest track insert, plus the
    /// slowest aux return when an aux returns onto this bus. What the bus holds after a block is
    /// that much behind the block's position.
    pub fn bus_latency(&self, bus: BusId) -> usize {
        if self.path_pdc_active
            && let Some(latency) = self.path_pdc.as_ref().and_then(|p| p.bus(bus))
        {
            return latency;
        }
        self.track_latency + if self.aux_fed.contains(&bus) { self.aux_latency } else { 0 }
    }

    /// How late what the input `route` holds is by the delay compensation: [`MixEngine::bus_latency`] for a bus, and the
    /// same for an instrument's output. 0 for any other.
    pub fn input_latency(&self, route: &Route) -> usize {
        match route {
            Route::Bus(bus) => self.bus_latency(*bus),
            Route::Instrument { track, bus } => self.strips.get(track).and_then(|st| st.tap(*bus)).map_or(0, |tap| tap.late),
            _ => 0,
        }
    }

    /// What a track of `format` hears of `input`, a bus or an instrument's output, in the block just rendered, in the first
    /// `frames` of `out` (its channels). Silence when there is no such one. Never allocates.
    pub fn read_input(&self, input: &Route, format: ChannelFormat, frames: usize, out: &mut [Vec<f32>]) {
        match (Feeds { busses: &self.busses, strips: Some(&self.strips) }).get(input) {
            Some(src) => src.write_to(out, format, 0..frames),
            None => out.iter_mut().for_each(|channel| channel.iter_mut().take(frames).for_each(|x| *x = 0.0)),
        }
    }

    /// How late what `track` plays before its fader is: its own latency, after that of the bus or instrument output an aux
    /// reads.
    fn pre_fader_latency(&self, s: &Session, track: TrackId) -> usize {
        if !s.edit.delay_compensation {
            return 0;
        }
        let own = self.strips.get(&track).map_or(0, |st| st.latency);
        own + s.track(track).filter(|t| is_aux(t)).map_or(0, |t| self.input_wait(t))
    }

    /// How late the bus an aux reads is: the sound of a return on the bus is as late as that. In
    /// independent paths each bus has its own wait, otherwise it is the slowest track's.
    fn input_wait(&self, t: &Track) -> usize {
        match &t.mixer.input {
            Route::Bus(bus) if self.path_pdc_active => self.bus_latency(*bus),
            input @ Route::Instrument { .. } => self.input_latency(input),
            _ => self.track_latency,
        }
    }

    /// Copy what `track` played before its fader in the last block into `out`.
    fn copy_pre_fader(&self, track: TrackId, frames: usize, out: &mut [Vec<f32>]) {
        for (c, o) in out.iter_mut().enumerate() {
            let src = self.strips.get(&track).and_then(|st| st.pre.get(c)).map_or(&[][..], Vec::as_slice);
            for (i, x) in o.iter_mut().take(frames).enumerate() {
                *x = src.get(i).copied().filter(|v| v.is_finite()).unwrap_or(0.0);
            }
        }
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
        let (aux, master) = self.wait_parts(s, t, route);
        aux + master
    }

    /// [`MixEngine::route_wait`] in its two parts: for the aux returns, and for the master inserts.
    fn wait_parts(&self, s: &Session, t: &Track, route: &Route) -> (usize, usize) {
        let path = match route {
            Route::Hardware(name) => output_index(s, name),
            _ => None,
        };
        let aux_wait = !self.plays_bus(s, t)
            && match route {
                Route::Main => true,
                Route::Bus(b) => self.aux_fed.contains(b),
                Route::Hardware(_) => path.is_some_and(|path| self.aux_fed_outputs.contains(&path)),
                _ => false,
            };
        let master_wait = path.is_some_and(|path| self.main_outputs.contains(&path));
        (if aux_wait { self.aux_latency } else { 0 }, if master_wait { self.master_latency } else { 0 })
    }

    /// The part of [`MixEngine::route_wait`] that live input heard at once keeps on `route`, a path
    /// that shares the main mix's channels (directly, or through paths the track itself plays on,
    /// see [`MixEngine::links_to_main_by`]), when the track also plays on the main mix: its copy
    /// there reaches the main mix's sum `on_main` frames after the input (through the auxes on the
    /// way, see [`MixEngine::find_on_main`]) and then goes through the master inserts, which it
    /// cannot skip. The path's copy waits as long, so the input is heard once on those channels;
    /// never longer than the route's whole wait, which lines up playback. The rest only lines it
    /// up with other tracks and aux returns, which a monitored input does not wait for: the return
    /// of an aux it feeds comes later by the slowest aux return's latency. Only for a track that
    /// may hear its input (`on_main` is `None` for any other), and the same while it plays its
    /// clips, so its lines do not jump at a punch edge.
    fn kept_wait(&self, s: &Session, t: &Track, silenced: bool, on_main: Option<usize>, route: &Route) -> usize {
        let shares_main = match route {
            // The main mix's own path, by name, is the main mix as `Route::Main` is: its copy
            // there is the one that waits for nothing here.
            Route::Hardware(name) => output_index(s, name).is_some_and(|i| i != 0 && self.links_to_main_by(s, t, silenced, i)),
            _ => false,
        };
        match on_main {
            Some(at) if shares_main && !is_aux(t) => (at + self.master_latency).min(self.route_wait(s, t, route)),
            _ => 0,
        }
    }

    /// The physical channels the main mix plays on: where its path puts it, on the main device only.
    fn main_channels_on_device(&self, s: &Session) -> std::ops::Range<usize> {
        let main_device = self.main_device_outputs(self.device_channels);
        let main_first = main_first_channel(s, main_device);
        main_first..(main_first + main_channels(s)).min(main_device)
    }

    /// Whether a track may hear its input while a named output path other than the main mix's own
    /// shares its channels, directly or through other such paths. Then the strip delay lines line
    /// the session up, as they keep the input heard once there ([`MixEngine::kept_wait`]); the
    /// independent-path plan has no such wait. No allocation.
    fn monitored_input_shares_main(&mut self, s: &Session) -> bool {
        if s.outputs.len() < 2 || !s.tracks.iter().any(|t| strip::may_hear_input(s, t)) {
            return false;
        }
        let main = self.main_channels_on_device(s);
        self.main_outputs.clear();
        self.main_outputs.push(0);
        close_overlaps(s, main, self.device_channels, &mut self.main_outputs, &mut self.overlaps);
        let shares = self.main_outputs.iter().any(|&i| i != 0);
        self.main_outputs.clear();
        shares
    }

    /// Whether output path `path` shares a physical channel with the main mix's, directly or
    /// through paths `t` itself plays on (its output and audible sends): only then does a copy of
    /// its input from the main mix reach the path's channels. A path that links to the main mix
    /// only through paths the track does not play on gets no such copy. The channels that the main
    /// mix and the paths the track plays on that overlap it cover are one run, so it is kept as a
    /// range; no allocation.
    fn links_to_main_by(&self, s: &Session, t: &Track, silenced: bool, path: usize) -> bool {
        let channels = self.device_channels;
        let main = self.main_channels_on_device(s);
        let Some(mut run) = path_channels(s, 0, &main, channels) else { return false };
        let range = |route: &Route| match route {
            Route::Hardware(name) => output_index(s, name).and_then(|i| path_channels(s, i, &main, channels)),
            _ => None,
        };
        let touches = |a: &std::ops::Range<usize>, b: &std::ops::Range<usize>| a.start < b.end && b.start < a.end;
        // Each pass takes in the played paths that touch the run; at most one pass per route.
        for _ in 0..=t.mixer.sends.len() {
            let mut grown = false;
            for r in audible_routes(s, t, silenced).filter_map(|(r, _)| range(r)) {
                if !r.is_empty() && touches(&r, &run) && (r.start < run.start || r.end > run.end) {
                    run = run.start.min(r.start)..run.end.max(r.end);
                    grown = true;
                }
            }
            if !grown {
                break;
            }
        }
        path_channels(s, path, &main, channels).is_some_and(|own| !own.is_empty() && touches(&own, &run))
    }

    /// Fill `on_main`: for each track that plays on the main mix, how many frames after its live
    /// input (heard without a wait) that reaches the main mix's sum. By its output or an audible
    /// send (see [`audible_routes`]) at once; only without such a way, through a bus to a live
    /// aux, the earliest of those. Each aux on the way adds the aux's alignment with the other
    /// auxes for what it plays after its fader (its output and post-fader sends), but only its own
    /// latency for a pre-fader send, which is tapped before the alignment. A way through an aux
    /// returns a different (wet) signal later, so it never moves the dry copy. A track that can't
    /// hear its input has no time: nothing asks for it, and only auxes are on the way. Passes until
    /// nothing changes, at most one per track; no allocation.
    fn find_on_main(&mut self, s: &Session) {
        let mut at = std::mem::take(&mut self.on_main);
        self.times_on_main(s, true, &mut at);
        self.on_main = at;
    }

    /// Fill `listen_on_main`. The listen bus plays where the main mix does whatever paths share its
    /// channels: in AFL and PFL, when each input would reach the main mix (`waits`: delay
    /// compensation is on and a track may hear its input), else nothing waits there.
    fn find_listen_on_main(&mut self, s: &Session, waits: bool) {
        let mut at = std::mem::take(&mut self.listen_on_main);
        if waits && listen::listen_mode(s).is_some() {
            self.times_on_main(s, false, &mut at);
        } else {
            at.iter_mut().for_each(|x| *x = None);
        }
        self.listen_on_main = at;
    }

    /// [`MixEngine::find_on_main`] into `at`; with `heed_silence` false, as if nothing silenced a
    /// track (see `listen_on_main`).
    fn times_on_main(&self, s: &Session, heed_silence: bool, at: &mut [Option<usize>]) {
        let main_like = |r: &Route| match r {
            Route::Main => true,
            Route::Hardware(name) => output_index(s, name) == Some(0),
            _ => false,
        };
        // What an aux adds on the way: its own latency and its alignment with the other auxes
        // for what it plays after its fader; a pre-fader send is tapped before the alignment, so
        // it has only the aux's own latency.
        let own = |t: &Track, pre_fader: bool| match (is_aux(t), pre_fader) {
            (false, _) => 0,
            (true, false) => self.aux_latency,
            (true, true) => self.strips.get(&t.id).map_or(0, |st| st.latency),
        };
        // Whether nothing of the track plays after its fader: its mute, its VCA master's, or the solo.
        let silenced = |i: usize, t: &Track| {
            heed_silence && (t.mixer.mute || self.solo_muted.get(i).copied().unwrap_or(false) || active_vca(s, t).is_some_and(|vca| vca.mixer.mute))
        };
        let counts = |t: &Track| is_live(t) && (is_aux(t) || strip::may_hear_input(s, t));
        for (i, (at, t)) in at.iter_mut().zip(&s.tracks).enumerate() {
            *at = if counts(t) { audible_routes(s, t, silenced(i, t)).filter(|(r, _)| main_like(r)).map(|(_, pre)| own(t, pre)).min() } else { None };
        }
        for _ in 0..s.tracks.len() {
            let mut changed = false;
            for i in 0..at.len().min(s.tracks.len()) {
                // A track that plays on the main mix directly keeps its own time.
                let Some(t) = s.tracks.get(i).filter(|t| counts(t) && !audible_routes(s, t, silenced(i, t)).any(|(r, _)| main_like(r))) else {
                    continue;
                };
                let via = audible_routes(s, t, silenced(i, t))
                    .filter_map(|(r, pre)| match r {
                        Route::Bus(b) => Some((*b, pre)),
                        _ => None,
                    })
                    .flat_map(|(b, pre)| {
                        s.tracks
                            .iter()
                            .zip(at.iter())
                            .filter(move |(a, _)| is_aux(a) && is_live(a) && a.mixer.input == Route::Bus(b))
                            .filter_map(move |(_, x)| x.map(|x| x + own(t, pre)))
                    })
                    .min();
                let Some(via) = via else { continue };
                if let Some(slot) = at.get_mut(i)
                    && slot.is_none_or(|x| x > via)
                {
                    *slot = Some(via);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
    }

    /// Send, meter and pan a processed strip into the busses / main mix.
    fn route_strip(
        &mut self,
        s: &Session,
        t: &Track,
        strip: &mut Strip,
        blk: Block,
        mut plan: Option<&mut PreparedPathPdc>,
        validity: Option<&send_automation::TrackValidity>,
    ) {
        let mut rejoined = false;
        if let Some(p) = plan.as_deref_mut() {
            if strip.direct_monitor {
                // The interface owns this input. Keep metering it, but discard queued
                // disk audio and keep the meter signal out of both delay histories.
                p.forget_track(t.id);
            } else {
                let rejoins = strip.joins_frozen && strip.frozen.is_some();
                rejoined = rejoins;
                if rejoins {
                    // Its routes held the live audio, as late as the plugins made it. They start
                    // again from the frozen audio, put in the strip's delay lines for them to take.
                    let pre_fader = |i: usize| t.mixer.sends.get(i).and_then(Option::as_ref).is_some_and(|send| send.pre_fader);
                    let (post, pre) = p.rejoin_track(t.id, pre_fader);
                    let ch = strip.buf.len();
                    strip.align.set(post, ch);
                    if !reads_bus(t) {
                        strip.align_pre.set(pre, ch);
                    }
                }
                strip::refill_alignment(s, t, strip, blk);
                self.prime_cold_edges(t, strip, blk, p, rejoins);
                // Keep the preallocated legacy lines current even when path edges supply
                // the delay. A later fallback must never read pre-edit or empty history.
                strip.align.set(0, strip.buf.len());
                strip.align.process_around(&mut strip.buf, blk.frames, strip.heard.clone());
                strip.out_extra.len = 0;
                // Fed for AFL/PFL too: the listen bus and a fallback to the legacy alignment find its history.
                if !is_aux(t) && (blk.pre_tap || t.mixer.sends.iter().flatten().any(|send| send.pre_fader)) {
                    strip.align_pre.set(0, strip.pre.len());
                    strip.align_pre.process_around(&mut strip.pre, blk.frames, strip.heard.clone());
                } else if !reads_bus(t) {
                    // A frozen return reading a bus keeps its wait for it in this line.
                    strip.align_pre.clear();
                }
            }
        }
        strip.lfe.mutes.mark(strip.muted);
        // Under the path plan the listen bus waits for the main mix strip by strip: as long as the main
        // mix is ready after this strip's output. (A strip that reaches no output the device plays can be
        // later than the main mix; it then waits nothing.)
        let wait = plan.as_deref().and_then(|p| Some(p.main.saturating_sub(p.arrival(t.id)?)));
        if let Some(wait) = wait.filter(|_| rejoined && blk.pre_tap) {
            strip::refill_listen(s, t, strip, blk, wait);
        }
        // Without it, a track's input heard at once waits on the bus as its copy on the main mix does
        // (`kept_wait`; the bus plays where the main mix does), never longer than the other tracks there.
        let kept = if plan.is_none() && !is_aux(t) { strip.listen_on_main.map_or(0, |at| at.min(self.aux_latency)) } else { 0 };
        let plays_bus = self.plays_bus(s, t);
        self.listen.tap(t, strip, blk, self.pan_law, (wait, kept), plays_bus);
        self.route_strip_feeds(s, t, strip, blk, plan, validity);
        strip.lfe.settle(blk.frames);
    }

    /// Routes that wait and lack history take the strip's own recent audio from its delay lines,
    /// which the path plan keeps feeding: an output newly routed or moved to another destination,
    /// every route when the plan takes over from the strip delay lines, and a route that kept only
    /// part of its history (a ring that came over from a smaller plan, or a delay that grew). The
    /// strip's audio goes in before what the route holds. Without it they would play their first
    /// frames early and again when the delay is over, or stay silent for as long. A send that is
    /// new in a live edit has no earlier contribution and waits. What the strip cannot give stays
    /// silent.
    fn prime_cold_edges(&mut self, t: &Track, strip: &mut Strip, blk: Block, plan: &mut PreparedPathPdc, rejoins: bool) {
        let channels = strip.buf.len();
        if channels == 0 || strip.align.bufs.len() != channels {
            // No history to take. The output's gap stays silent.
            if let Some(edge) = plan.edge(t.id, 0)
                && plan.cold_delay(edge).is_some()
            {
                plan.leave_gap(edge);
            }
            return;
        }
        let src_fmt = strip_format(t, channels);
        let clock = blk.clock(strip.send_post_age);
        if let Some(edge) = plan.edge(t.id, 0)
            && let Some(missing) = Self::missing_history(strip, plan, edge, false)
        {
            let dst_fmt = plan.format(edge);
            let spec = PanSpec { stereo: pan_pair(t, channels, clock.at(0)), surround: t.mixer.surround.as_ref() };
            let front = front_feed(t, channels, dst_fmt);
            self.prime_edge(strip, plan, edge, Feed { pre_fader: false, src_fmt, dst_fmt, gain: 1.0, front }, &spec, missing);
        }
        for (i, snd) in t.mixer.sends.iter().enumerate() {
            let Some(snd) = snd else { continue };
            let Some(edge) = plan.edge(t.id, i + 1) else { continue };
            if snd.mute || (strip.muted && !snd.pre_fader) {
                continue;
            }
            let Some(missing) = Self::missing_history(strip, plan, edge, snd.pre_fader) else { continue };
            // A send with no history at all is new, unless the plan has just taken over, or the
            // strip started to play its frozen audio.
            if missing.have == 0 && !self.path_entering && !rejoins {
                continue;
            }
            let (gain, _) =
                send_gain(t, i, snd.level_db, None, blk.clock(if snd.pre_fader { strip.send_pre_age } else { strip.send_post_age }), 0..1);
            let stereo = if channels == 1 { [snd.pan, 0.0] } else { [-1.0, 1.0] };
            let surround = snd.surround.as_ref().or(if snd.follow_main_pan { t.mixer.surround.as_ref() } else { None });
            let spec = PanSpec { stereo, surround };
            let feed = Feed { pre_fader: snd.pre_fader, src_fmt, dst_fmt: plan.format(edge), gain, front: false };
            self.prime_edge(strip, plan, edge, feed, &spec, missing);
        }
    }

    /// What the strip's delay line can add to a route's history, if anything. A route whose delay
    /// is longer than the line holds keeps a gap, and plays it silent.
    fn missing_history(strip: &Strip, plan: &mut PreparedPathPdc, edge: usize, pre_fader: bool) -> Option<Missing> {
        let (have, wanted) = plan.cold_delay(edge)?;
        let held = (if pre_fader { &strip.align_pre } else { &strip.align }).held();
        if held < wanted {
            plan.leave_gap(edge);
        }
        let frames = wanted.min(held).saturating_sub(have);
        (frames > 0).then_some(Missing { have, frames })
    }

    fn prime_edge(&self, strip: &mut Strip, plan: &mut PreparedPathPdc, edge: usize, feed: Feed, spec: &PanSpec<'_>, missing: Missing) {
        let Feed { pre_fader, src_fmt, dst_fmt, gain, front } = feed;
        let line = if pre_fader { &strip.align_pre } else { &strip.align };
        let channels = line.bufs.len();
        if channels == 0 || channels != strip.buf.len() || gain <= 0.0 {
            return;
        }
        if strip.outbuf.len() != channels {
            strip.outbuf.clear();
            strip.outbuf.resize_with(channels, || Vec::with_capacity(self.max_block));
        }
        let lfe = (self.lfe_lowpass_hz > 0.0).then(|| lfe::split(src_fmt, channels, dst_fmt, dst_fmt.channels(), spec, self.pan_law)).flatten();
        let m = match lfe {
            Some(split) => split.rest,
            None => build_matrix(src_fmt, channels, dst_fmt, dst_fmt.channels(), spec, self.pan_law),
        };
        // The newest missing frames go in first, each block before the last.
        let mut done = 0;
        while done < missing.frames {
            let frames = (missing.frames - done).min(self.max_block);
            line.read_back(&mut strip.outbuf, missing.have + done + frames, frames);
            let dst = plan.scratch(edge, frames, front);
            apply_matrix_span(&strip.outbuf, 0..frames, dst, &m, gain);
            plan.prime(edge, frames);
            done += frames;
        }
    }

    fn route_strip_feeds(
        &mut self,
        s: &Session,
        t: &Track,
        strip: &mut Strip,
        blk: Block,
        mut plan: Option<&mut PreparedPathPdc>,
        validity: Option<&send_automation::TrackValidity>,
    ) {
        let frames = blk.frames;
        let m = self.meters.entry(t.id).or_default();
        m.measure(&strip.buf, frames, &strip.readings);
        m.raise(&strip.input_level);
        m.plugin_failures = strip.failures;
        if strip.direct_monitor {
            m.late = Late::default();
            return;
        }
        m.late = Late {
            fader: strip.clock.late(),
            pre_fader_sends: blk.clock(strip.send_pre_age).late(),
            post_fader_sends: blk.clock(strip.send_post_age).late(),
            inserts: strip.insert_ages.map(|age| blk.clock(age).late()),
        };
        let src_fmt = strip_format(t, strip.buf.len());
        let law = self.pan_law;
        let (lfe_hz, sample_rate) = (self.lfe_lowpass_hz, self.sample_rate);
        // Mute automation gates the strip before its alignment delays; the filtered LFE feeds
        // are gated at the same frames, or the low-pass would ring on into the mute.
        let track_muted = strip::mute_automation_at(t, self.vcas.index_of(t).and_then(|i| s.tracks.get(i)));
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
        // A track that may hear its input goes through its written-ahead lines, which a change of
        // its waits or of what it hears never makes play anything twice; any other through the
        // plain ones. Switching hands over what they hold. Only the strip delay lines wait: the
        // path plan has no wait here.
        let legacy = plan.is_none();
        let hears = legacy && strip::may_hear_input(s, t);
        self.route_sends(s, t, strip, blk, &spans, SendPlan { plan: plan.as_deref_mut(), validity });
        let routed = matches!(t.mixer.output, Route::Main | Route::Bus(_) | Route::Hardware(_));
        let (wait, kept) = if routed && legacy {
            (self.route_wait(s, t, &t.mixer.output), if hears { self.kept_wait(s, t, strip.muted, strip.on_main, &t.mixer.output) } else { 0 })
        } else {
            (0, 0)
        };
        if hears != strip.hears {
            if hears {
                strip.out_kept.take_from(&mut strip.out_extra);
            } else {
                strip.out_kept.hand_to(&mut strip.out_extra, wait);
            }
        }
        strip.hears = hears;
        let whole = strip.heard_whole_block();
        // How long the frames outside the input wait (all of a block heard whole wait as the input),
        // and the input frames.
        let (out_delay, live_delay) = match (routed, hears) {
            (false, _) => (0, 0),
            (true, true) => (if whole { kept } else { wait }, kept),
            // An aux or folder is aligned by `render_auxes` even when it plays a hardware input,
            // so its output keeps the whole wait.
            (true, false) => (if whole && !is_aux(t) { 0 } else { wait }, 0),
        };
        let src: &[Vec<f32>] = match (routed, hears) {
            (true, true) if wait > 0 || kept > 0 || !strip.out_kept.is_empty() => {
                fill_from(&mut strip.outbuf, &strip.buf, frames);
                strip.out_kept.process(&mut strip.outbuf, frames, strip.heard.clone(), wait, kept);
                &strip.outbuf
            }
            (true, true) => &strip.buf,
            (true, false) => {
                strip.out_extra.set(out_delay, strip.buf.len());
                if out_delay > 0 {
                    fill_from(&mut strip.outbuf, &strip.buf, frames);
                    strip.out_extra.process_around(&mut strip.outbuf, frames, strip.heard.clone());
                    &strip.outbuf
                } else {
                    // No delay: this only takes the block in, and forgets its input frames.
                    strip.out_extra.process_around(&mut strip.buf, frames, strip.heard.clone());
                    &strip.buf
                }
            }
            (false, _) => {
                strip.out_extra.clear();
                strip.out_kept.clear();
                &strip.buf
            }
        };
        let out_to = route_number(&t.mixer.output);
        // As for the sends above: what it skipped of the bus's latency.
        let skipped = match &t.mixer.output {
            Route::Bus(b) if strip.heard_whole_block() => self.bus_latency(*b).saturating_sub(strip.latency + out_delay),
            _ => 0,
        };
        let Some((target, dst_fmt, dst_age)) = destination(s, &t.mixer.output, &mut self.main, self.main_fmt, &mut self.busses, &mut self.physical)
        else {
            return;
        };
        let edge = plan.as_ref().and_then(|p| p.edge(t.id, 0));
        let path_active = plan.is_some();
        let dst = match (&mut plan, edge) {
            (Some(p), Some(edge)) => {
                // Without surround pan, mono/stereo feeds only L/R in a speaker
                // layout. Use the same stereo coefficients and keep the rest zero.
                let front = front_feed(t, src.len(), dst_fmt);
                p.scratch(edge, frames, front)
            }
            _ => &mut *target,
        };
        let lined_up = blk.clock(strip.send_post_age.delayed(out_delay));
        // The input frames of a split block skipped the alignment and waited what they keep.
        let heard_clock = blk.clock(strip.send_post_age.sooner(strip.align.len).delayed(live_delay));
        for (span, live) in nonempty(&spans) {
            let clock = if live { heard_clock } else { lined_up };
            let mut start = span.start;
            while start < span.end {
                let (at, end) = pan_segment(t, clock, start, span.end);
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
                        let delay = if path_active {
                            0
                        } else if live {
                            live_delay
                        } else {
                            strip.align.len + out_delay
                        };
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
        let age = if let (Some(p), Some(edge)) = (plan, edge) {
            p.add(edge, target, frames, strip.send_post_age, !strip.muted, strip.heard.clone())
        } else {
            strip.send_post_age.delayed(out_delay + skipped)
        };
        if let Some(mut dst_age) = dst_age {
            let open = nonempty(&spans).any(|(span, live)| {
                !muted_at(if live { live_delay } else { strip.align.len + out_delay }).is_some_and(|muted| span.clone().all(muted))
            });
            dst_age.include(age, strip.resting, open);
        }
    }

    /// Only the fallback lines need an extra output wait here: how long a send to `target` waits,
    /// what of that a monitored input that `hears` keeps (see [`MixEngine::kept_wait`]), and what
    /// a monitored input skips, but the Aux clock still follows aligned playback.
    fn send_waits(&self, s: &Session, t: &Track, strip: &Strip, target: &Route, hears: bool, prepared: bool) -> (usize, usize, usize) {
        if prepared {
            return (0, 0, 0);
        }
        // A monitored input did not wait, but the aux on its bus goes by the tracks that did. A
        // split block is already lined up by its age.
        let skipped = if strip.heard_whole_block() { self.track_latency.saturating_sub(strip.latency) } else { 0 };
        // A send to the main mix or an output path waits as a track output there does, so it
        // stays in step with the aux returns and master inserts that reach those channels.
        match target {
            Route::Main | Route::Hardware(_) => {
                (self.route_wait(s, t, target), if hears { self.kept_wait(s, t, strip.muted, strip.on_main, target) } else { 0 }, skipped)
            }
            _ => (0, 0, skipped),
        }
    }

    /// The strip's sends, for [`MixEngine::route_strip_feeds`]: each of the block's `spans` is
    /// read at its own time (`true` for the input frames of a block a punch edge splits).
    fn route_sends(
        &mut self,
        s: &Session,
        t: &Track,
        strip: &mut Strip,
        blk: Block,
        spans: &[(std::ops::Range<usize>, bool); 3],
        SendPlan { mut plan, validity }: SendPlan<'_>,
    ) {
        // As for the track output: only the strip delay lines have the written-ahead ones.
        let hears = plan.is_none() && strip::may_hear_input(s, t);
        let src_fmt = strip_format(t, strip.buf.len());
        let law = self.pan_law;
        let (lfe_hz, sample_rate) = (self.lfe_lowpass_hz, self.sample_rate);
        let track_muted = strip::mute_automation_at(t, self.vcas.index_of(t).and_then(|i| s.tracks.get(i)));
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
                strip.send_extra.get_mut(i).into_iter().for_each(strip::DelayLine::clear);
                strip.send_kept.get_mut(i).into_iter().for_each(strip::AheadLine::clear);
                continue;
            };
            // An input heard without a wait does not wait here either, but for what lines it up with
            // its own copy on the main mix (`kept`, see `kept_wait`). The lines are fed while the
            // send is silent too, so they never play out older audio. The copy goes through
            // `outbuf`, which the track output below refills.
            let (wait, kept, skipped) = self.send_waits(s, t, strip, &snd.target, hears, plan.is_some());
            let whole = strip.heard_whole_block();
            let tap = if snd.pre_fader { &mut strip.pre } else { &mut strip.buf };
            let heard = strip.heard.clone();
            let lines = strip.send_extra.get_mut(i).zip(strip.send_kept.get_mut(i));
            let delayed = lines.is_some_and(|(line, ahead)| {
                if hears != strip.hears {
                    if hears {
                        ahead.take_from(line);
                    } else {
                        ahead.hand_to(line, wait);
                    }
                }
                if hears {
                    if wait == 0 && kept == 0 && ahead.is_empty() {
                        return false;
                    }
                    fill_from(&mut strip.outbuf, tap, frames);
                    ahead.process(&mut strip.outbuf, frames, heard, wait, kept);
                    return true;
                }
                delay_send(line, if whole { 0 } else { wait }, tap, &mut strip.outbuf, frames, heard)
            });
            // Mute, a muted VCA master and solo-in-place silence what comes after the fader: a
            // pre-fader send taps the signal before them and keeps sending.
            let tap: &[Vec<f32>] = if delayed { &strip.outbuf } else { tap };
            let aligned_by = if snd.pre_fader { strip.align_pre.len } else { strip.align.len };
            // How long the frames outside the input wait (all of a block heard whole wait as the
            // input), and the input frames.
            let (wait, kept) = match (delayed, hears) {
                (false, _) => (0, 0),
                (true, true) => (if whole { kept } else { wait }, kept),
                (true, false) => (wait, 0),
            };
            let waited = age.delayed(wait);
            // A send goes to a bus or to an output path, in that path's width.
            let Some((target, dst_fmt, dst_age)) = destination(s, &snd.target, &mut self.main, self.main_fmt, &mut self.busses, &mut self.physical)
            else {
                continue;
            };
            // Send pan and mute automation is read on bus sends (docs/send-automation.md); a send
            // to an output path keeps its static controls.
            let ordinary = dst_age.is_some() && !src_fmt.is_ambisonic() && !dst_fmt.is_ambisonic();
            let edge = plan.as_ref().and_then(|p| p.edge(t.id, i + 1));
            let dst = match (&mut plan, edge) {
                (Some(p), Some(edge)) => p.scratch(edge, frames, false),
                _ => &mut *target,
            };
            let mut aged = false;
            let mut opened = false;
            for (span, live) in nonempty(spans) {
                // Even a muted tap drains the contribution already in flight.
                if strip.muted && !snd.pre_fader {
                    continue;
                }
                let clock = blk.clock(if live { age.sooner(aligned_by).delayed(kept) } else { waited });
                let mute =
                    ordinary.then(|| send_automation::Reader::for_send_prepared(t, AutoParam::SendMute, i, clock.at(span.start), validity)).flatten();
                if mute.is_none() && snd.mute {
                    continue;
                }
                let (gain, moving) = send_gain(t, i, snd.level_db, ramp, clock, span.clone());
                if gain <= 0.0 {
                    continue;
                }
                // Held shut for the whole span by its mute lane, or after the fader by the track's, nothing goes in
                // that the return could play later. A pre-fader send taps the strip before the track's mute lane.
                aged = true;
                let track_delay = if live { kept } else { strip.align.len + wait };
                opened |= mute.as_ref().is_none_or(|mute| mute.opens(clock, span.clone())) && (snd.pre_fader || !shut_by_lane(&span, track_delay));
                let src = with_level(moving, clock, span.clone(), tap, &mut self.send_buf);
                let pan = (ordinary && src.len() == 1 && dst_fmt == ChannelFormat::Stereo)
                    .then(|| send_automation::Reader::for_send_prepared(t, AutoParam::SendPan, i, clock.at(span.start), validity))
                    .flatten();
                if let Some(pan) = pan {
                    send_automation::apply_mono_stereo(src, span, &mut *dst, gain, law, clock, pan, mute);
                    continue;
                }
                // Keep gated and potentially filtered sends on the general path.
                if mute.is_none()
                    && (lfe_hz <= 0.0 || (snd.surround.is_none() && !snd.follow_main_pan))
                    && add_matching_send(src, src_fmt, dst, dst_fmt, span.clone(), gain)
                {
                    continue;
                }
                // Mono sends use the send's own pan; stereo sends go straight to L/R.
                let stereo = if src.len() == 1 { [snd.pan, 0.0] } else { [-1.0, 1.0] };
                let surround = snd.surround.as_ref().or(if snd.follow_main_pan { t.mixer.surround.as_ref() } else { None });
                let spec = PanSpec { stereo, surround };
                // With the session's LFE low-pass on, the panner's LFE send goes through it apart.
                let lfe_send = (lfe_hz > 0.0).then(|| lfe::split(src_fmt, src.len(), dst_fmt, dst.len(), &spec, law)).flatten();
                let whole = || build_matrix(src_fmt, src.len(), dst_fmt, dst.len(), &spec, law);
                let m = lfe_send.as_ref().map_or_else(whole, |split| split.rest);
                let filtered = match (&lfe_send, strip.lfe.sends.get_mut(i)) {
                    (Some(split), Some(feed)) => {
                        feed.aim(route_number(&snd.target));
                        // The low-pass keeps what went through, so it hears the signal without the level.
                        feed.filter(lfe_hz, sample_rate, tap, span.clone(), &split.gains);
                        apply_gain_span(moving.as_slice().as_flattened(), clock, span.clone(), SEND_LEVEL_MAX_DB, &mut feed.buf);
                        // A pre-fader send taps the strip before the mute and keeps sending.
                        if !snd.pre_fader
                            && let Some(muted) = muted_at(if live { kept } else { strip.align.len + wait })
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
                        && let Some(mute) = send_automation::Reader::for_send_prepared(t, AutoParam::SendMute, i, clock.at(span.start), validity)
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
            if let (Some(p), Some(edge)) = (&mut plan, edge) {
                let tap_age = if p.bypassed() && !aged { send_automation::SignalAge::Empty } else { age };
                let shifted = p.add(edge, target, frames, tap_age, aged, strip.heard.clone());
                if let Some(mut dst_age) = dst_age {
                    dst_age.include(shifted, strip.resting, opened);
                }
            } else if aged && let Some(mut dst_age) = dst_age {
                dst_age.include(waited.delayed(skipped), strip.resting, opened);
            }
        }
    }
}

/// The spans of `spans` that have frames.
fn nonempty(spans: &[(std::ops::Range<usize>, bool); 3]) -> impl Iterator<Item = (std::ops::Range<usize>, bool)> + '_ {
    spans.iter().filter(|(span, _)| !span.is_empty()).map(|(span, live)| (span.clone(), *live))
}

/// One route's tap and format, for priming its history from a strip's delay line.
struct Feed {
    pre_fader: bool,
    src_fmt: ChannelFormat,
    dst_fmt: ChannelFormat,
    gain: f32,
    front: bool,
}

/// The history a route lacks that a strip's delay line can give: the frames the route holds, and how
/// many older ones to add before them.
#[derive(Clone, Copy)]
struct Missing {
    have: usize,
    frames: usize,
}

/// Without surround pan, a mono or stereo output feeds only L/R of a speaker layout: the rest stays zero.
fn front_feed(t: &Track, src_channels: usize, dst_fmt: ChannelFormat) -> bool {
    src_channels <= 2 && t.mixer.surround.is_none() && matches!(dst_fmt.speakers(), [Speaker::L, Speaker::R, _, ..])
}

std::thread_local! {
    static AUDIO_THREAD: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Tracks the engine keeps a strip for (buffers, meters, plugin instances). A basic folder only
/// groups tracks and has no audio path: it gets none, and its members play through their own
/// outputs.
pub(crate) fn has_strip(t: &Track) -> bool {
    t.kind != TrackKind::BasicFolder
}

/// Whether a track of this kind has a pan and sends. A master fader processes the main mix where it is; a VCA and a
/// basic folder pass no audio at all.
pub fn has_pan_and_sends(kind: TrackKind) -> bool {
    !matches!(kind, TrackKind::Master | TrackKind::Vca | TrackKind::BasicFolder)
}

/// Stereo sends are hard left/right and wider equal layouts map channel for
/// channel. Return false when the send still needs a conversion matrix.
fn add_matching_send(
    src: &[Vec<f32>],
    src_fmt: ChannelFormat,
    dst: &mut [Vec<f32>],
    dst_fmt: ChannelFormat,
    span: std::ops::Range<usize>,
    gain: f32,
) -> bool {
    if src.len() != dst.len() || src_fmt != dst_fmt || !(src.len() > 2 || (src.len() == 2 && src_fmt == ChannelFormat::Stereo)) {
        return false;
    }
    for (input, output) in src.iter().zip(dst.iter_mut()).take(MAX_CHANNELS) {
        if let (Some(input), Some(output)) = (input.get(span.clone()), output.get_mut(span.clone())) {
            for (x, y) in input.iter().zip(output) {
                // Match the matrix accumulator, including signed zero.
                *y += 0.0 + *x * gain;
            }
        }
    }
    true
}

/// Whether a send waits as a track output to the main mix or an output path does.
fn waits_as_output(send: &soundcraft_model::SendSlot) -> bool {
    matches!(send.target, Route::Main | Route::Hardware(_))
}

/// Which delay lines a send slot of `t` needs room in before playback: its plain line where the send may wait
/// ([`waits_as_output`]), and its written-ahead line ([`strip::AheadLine`]) for any send of a track that may come to
/// hear its input, a bus send too.
fn send_room(t: &Track, send: &Option<soundcraft_model::SendSlot>) -> (bool, bool) {
    let live = is_live(t);
    (live && send.as_ref().is_some_and(waits_as_output), live && !is_aux(t) && send.is_some())
}

/// Tracks whose strip renders this block.
fn is_live(t: &Track) -> bool {
    !t.inactive && has_pan_and_sends(t.kind)
}

/// Whether a track hears its audio input while the transport is stopped: a bus, or a device's when that is open.
pub fn monitors_audio_input(s: &Session, device_open: bool) -> bool {
    s.tracks.iter().any(|t| is_live(t) && (device_open || has_mix_input(t)) && strip::listens(s, t, true))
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
) -> Option<(&'a mut [Vec<f32>], ChannelFormat, Option<BusAge<'a>>)> {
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

/// Whether the named output path `path` (not the main mix's) has its channels on a device of
/// `channels` outputs: one that doesn't plays nothing.
pub fn output_path_fits(path: &soundcraft_model::OutputPath, channels: usize) -> bool {
    fitted_channels(path, channels).is_some()
}

/// Physical channels of a named output path (not the main mix's) on a device of `channels`
/// outputs, or `None` when it does not fit there: then nothing is played on it.
fn fitted_channels(path: &soundcraft_model::OutputPath, channels: usize) -> Option<std::ops::Range<usize>> {
    let width = path.format.channels();
    let first = usize::from(path.first_channel);
    ((1..=MAX_CHANNELS).contains(&width) && first + width <= channels.min(MAX_HARDWARE_CHANNELS)).then_some(first..first + width)
}

/// Physical channels of output path `i` on a device of `channels` outputs; the main mix's (the
/// first) are `main`. `None` for a path
/// that does not fit the device ([`fitted_channels`]), as nothing is played on it.
fn path_channels(s: &Session, i: usize, main: &std::ops::Range<usize>, channels: usize) -> Option<std::ops::Range<usize>> {
    let path = s.outputs.get(i)?;
    if i == 0 { Some(main.clone()) } else { fitted_channels(path, channels) }
}

/// Add to `paths` (indices into `Session::outputs`) every path that shares a physical channel
/// with one of them on a device of `channels` outputs, directly or through a chain of such paths:
/// they sum there. A path that does not fit the device plays nothing, so it links no others.
fn close_overlaps(s: &Session, main: std::ops::Range<usize>, channels: usize, paths: &mut Vec<usize>, scratch: &mut Overlaps) {
    scratch.close(s.outputs.len(), |i| path_channels(s, i, &main, channels), paths);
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
        overlap_groups(&self.spans, |group| {
            if group.iter().any(|&(_, _, i)| self.member[i]) {
                for &(_, _, i) in group {
                    if !self.member[i] {
                        self.member[i] = true;
                        paths.push(i);
                    }
                }
            }
        });
    }
}

/// Sorted device spans form a join wherever their channels overlap, even transitively.
fn overlap_groups(mut spans: &[(usize, usize, usize)], mut visit: impl FnMut(&[(usize, usize, usize)])) {
    while let Some(&(_, mut end, _)) = spans.first() {
        let mut count = 1;
        for &(start, stop, _) in &spans[1..] {
            if start >= end {
                break;
            }
            end = end.max(stop);
            count += 1;
        }
        let (group, rest) = spans.split_at(count);
        visit(group);
        spans = rest;
    }
}

/// Where track `t` plays, each with whether it is a pre-fader send: its output, and each send its
/// static controls do not keep silent. A muted send plays only where its mute automation is read
/// (bus sends, as `route_sends` reads it), and one at the silent floor only with level automation
/// read. A `silenced` track (its own mute, its active VCA master's, or the solo; automation only
/// adds mutes) plays nowhere but by its pre-fader sends.
fn audible_routes<'a>(s: &'a Session, t: &'a Track, silenced: bool) -> impl Iterator<Item = (&'a Route, bool)> {
    let sends = t.mixer.sends.iter().enumerate().filter_map(move |(i, snd)| {
        let snd = snd.as_ref().filter(|snd| !silenced || snd.pre_fader)?;
        let ordinary = match &snd.target {
            Route::Bus(b) => !t.format.is_ambisonic() && !s.busses.iter().any(|x| x.id == *b && x.format.is_ambisonic()),
            _ => false,
        };
        let unmutes = ordinary && send_automation::Reader::for_send(t, AutoParam::SendMute, i, 0).is_some();
        let automated =
            t.mixer.automation_mode.reads() && t.lane(&AutoParam::SendLevel(u8::try_from(i).unwrap_or(0))).is_some_and(|l| !l.points.is_empty());
        ((!snd.mute || unmutes) && (automated || snd.level_db > soundcraft_dsp::MIN_DB)).then_some((&snd.target, snd.pre_fader))
    });
    (!silenced).then_some((&t.mixer.output, false)).into_iter().chain(sends)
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

#[cfg(test)]
mod listen_tests;

#[cfg(test)]
mod listen_fuzz_tests;

#[cfg(test)]
mod bus_input_tests;

#[cfg(test)]
mod instrument_outs_tests;
