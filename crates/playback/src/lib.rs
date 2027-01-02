//! Realtime playback through the system audio device (cpal: CoreAudio, WASAPI, ALSA/Pulse/
//! PipeWire via ALSA, JACK, WebAudio).
//!
//! The UI thread owns a [`Player`]; the audio callback owns the [`MixEngine`] and a snapshot of
//! the session (`Arc<Session>`) that the UI swaps whenever the document changes. Commands go to
//! the callback through a channel; position and meters come back through atomics and a
//! `try_lock`ed snapshot, so the callback never blocks. When no device is available the player
//! falls back to a silent clock thread so the transport, meters and automation still run.
//!
//! Rate: the device is opened at the chosen rate (else the session rate) when it offers it; if it
//! does not, or a stream at that rate will not build or start, at its default configuration, and
//! the mix resamples. On Core Audio, a device that runs at another rate is first switched by a
//! throwaway stream, whose late report of the switch is waited for, so the stream that plays opens
//! with no switch. Other hosts open without that step.
//!
//! Surround: the device is opened with as many output channels as it offers, up to the width of
//! the session's main format; a device that offers the rate only wider than the mix (some
//! multichannel interfaces list just their full width) is opened with the fewest such channels,
//! and the channels past the mix stay silent. Main channels (SMPTE/WAV order) go to device
//! channels in order; when the device has fewer channels than the main mix, surround is folded
//! down to stereo (ITU-R BS.775). A mono device receives the average of the stereo channels,
//! before output clipping.
//!
//! Plugins and threads: hosted third-party plugins (CLAP/VST3) are created, given their stored
//! state and prepared on the thread that calls [`Player::update_session`] (the UI thread), and
//! travel to the audio thread together with the session snapshot that needs them; the mix
//! engine adopts them (see `soundcraft_mix`'s crate docs). Instances the engine retires, and the
//! session snapshots the callback replaces, are retained in control-owned publications and dropped on the UI
//! thread ([`Player::idle`]). Plugin editors are driven, and plugin states for saving read
//! ([`Player::capture_states`]), on the UI thread
//! through handles taken from each instance before it leaves ([`Player::open_editor`]).
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

/// Whether playback goes round `range` as a loop: a range of 64 frames or less is too short,
/// and is played once.
pub fn loops(range: Range) -> bool {
    range.len() > 64
}

/// The width of the input the recorder would open at the selected rate, and the names of its
/// channels (see [`Player::device_channel_names`]), both of one device and configuration, without
/// opening a recording stream: for new-track defaults, the input menu and the selectors' tooltips.
/// This asks the audio driver, which may never answer: call it off the UI thread. Names are read
/// only where [`names_channels`] says so.
pub fn input_layout(cfg: &AudioConfig) -> (usize, Vec<String>) {
    let Some((device, config)) = configured_input(cfg) else { return (0, Vec::new()) };
    let channels = usize::from(config.channels());
    let names =
        devices::names_where_given(std::env::consts::OS, || devices::host(cfg).id().name(), || devices::channel_names(&device, true, channels));
    (channels, names)
}

/// Whether the audio system `cfg` chooses names the channels of its devices (only Core Audio on
/// macOS does). No device is asked.
pub fn names_channels(cfg: &AudioConfig) -> bool {
    devices::gives_names(std::env::consts::OS, || devices::host(cfg).id().name())
}

/// The first input candidate with a usable configuration, without opening a stream.
fn configured_input(cfg: &AudioConfig) -> Option<(cpal::Device, cpal::SupportedStreamConfig)> {
    devices::candidates(cfg, false).0.find_map(|device| record::input_config(&device, cfg).ok().map(|config| (device, config)))
}

mod asked;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub mod sync_clock;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
mod sync_output;
mod sync_status;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
mod thru;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
mod track_midi;
pub use sync_status::{MidiSyncStatus, OutputLeadSource, OutputTimingIssue, ThruStatus};

/// Bound per-device compensation in time when a session changes sample rate.
pub fn max_sync_offset_samples(sr: soundcraft_time::SampleRate) -> i64 {
    sr.samples(0.25)
}
/// Labels of the MIDI output ports a track can play to. Two ports with the same name get
/// numbered labels ("DIN", "DIN (2)").
pub fn midi_sync_outputs() -> Result<Vec<String>, String> {
    Ok(midi_sync_output_ids(&BTreeMap::new())?.into_keys().collect())
}

/// Resolve output labels while reserving the identity of saved, offline devices.
pub fn midi_sync_output_ids(saved: &BTreeMap<String, String>) -> Result<BTreeMap<String, String>, String> {
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    {
        sync_output::output_ids(saved)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = saved;
        Err("MIDI output is not available on this system".into())
    }
}

/// Lists the MIDI output ports as [`midi_sync_output_ids`] does, with one MIDI client made when
/// first needed and kept for the scanner's life, so repeated listings do not make a client each.
#[derive(Default)]
pub struct MidiOutputScanner {
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    inner: sync_output::Scanner,
}

impl MidiOutputScanner {
    /// Each port's label and its native port; `saved` keeps the labels of known devices.
    pub fn ids(&mut self, saved: &BTreeMap<String, String>) -> Result<BTreeMap<String, String>, String> {
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        {
            self.inner.ids(saved)
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        {
            let _ = saved;
            Err("MIDI output is not available on this system".into())
        }
    }
}
pub mod devices;
pub mod drift;
pub mod extra;
pub mod latency;
mod load;
pub mod loopback;
pub mod midi;
pub mod record;
mod record_clock;

#[cfg(not(target_arch = "wasm32"))]
pub mod headless;
pub mod midi_pass;

pub use devices::AudioConfig;
pub use load::AudioLoad;
pub use preview::{PreviewFile, PreviewStatus, Wanted};

use queue::{Sender, channel};
use soundcraft_dsp::{Plugin, PluginEditor, PluginStateReader};
use soundcraft_mix::{
    Auditions, Loudness, MAX_MAIN_CHANNELS, MixEngine, PreparedInstance, PreparedPathPdc, StripMeter, itu_stereo_fold, main_channels,
};
use soundcraft_model::{LivePlugins, LiveSlot, Session, TrackId};
use soundcraft_time::{Range, Samples};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
#[cfg(test)]
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Mutex, PoisonError};

const BLOCK: usize = 512;

/// The legacy fixtures drive direct commands; production reserves a return slot per publication.
#[cfg(test)]
const OLD_SESSIONS: usize = 16;

pub use callback::{AudioHealth, OwnValues};
/// The realtime audio thread marker lives in the mix engine, which renders every strip on the
/// marked thread itself; the cpal callbacks here set it.
pub use soundcraft_mix::{mark_audio_thread, on_audio_thread};

#[cfg(any(test, all(windows, feature = "asio")))]
mod asio_recovery;
mod audition;
mod callback;
mod line;
mod preview;
#[cfg(not(target_arch = "wasm32"))]
mod priority;
mod queue;
mod stream;
#[cfg(windows)]
mod wasapi;

use callback::{AudioState, Fault, PublicationSlot, Side, take_meter_snapshot};
#[cfg(test)]
use callback::{OPENING, STALL, copy_meter_snapshot};
#[cfg(not(target_arch = "wasm32"))]
use callback::{guarded_block, stalled};
#[cfg(test)]
use stream::{NoneWorked, first_open, first_started, pick_output_config, pick_wider_output_config, requested_rates, throwaway_read};
use stream::{
    Opened, Output, OutputAttempt, RATE_SETTLE, ReturnedOnDrop, Source, Throwaway, after_open_error, build_format, first_output_started,
    first_working, output_attempts, output_config, probe_config, running_buffer, settle_rate_switch, start_stream, throwaway_output,
};

/// The highest peak of each channel of the AFL/PFL listen bus (an array this wide has no `Default`).
#[derive(Debug, Clone, Copy)]
pub struct ListenPeaks(pub [f32; soundcraft_mix::MAX_CHANNELS]);

impl Default for ListenPeaks {
    fn default() -> Self {
        ListenPeaks([0.0; soundcraft_mix::MAX_CHANNELS])
    }
}

impl std::ops::Deref for ListenPeaks {
    type Target = [f32; soundcraft_mix::MAX_CHANNELS];
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for ListenPeaks {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

/// Meter values for the UI: the highest peak (and gain reduction) of every block rendered since
/// the UI last took them with [`Player::take_meters`]. The audio thread renders blocks faster than
/// the UI draws (about 94 blocks a second at 512 frames and 48 kHz against 20-60 polls), so
/// keeping only the latest block would miss most transients.
#[derive(Debug, Clone, Default)]
pub struct MeterSnapshot {
    pub tracks: HashMap<TrackId, StripMeter>,
    pub main: StripMeter,
    /// The highest peak of each channel of the AFL/PFL listen bus, after its level (zero while
    /// nothing is listened).
    pub listen: ListenPeaks,
    /// Loudness of the main mix as of the latest block played: measured after the master fader,
    /// without the metronome, since the last [`Player::reset_loudness`]. Unlike the peaks it is
    /// not started again by a take, and it stays when playback stops.
    pub loudness: Loudness,
    /// Loudness resets asked for ([`Player::reset_loudness`]) and those the audio callback has
    /// answered here. While they differ, `loudness` is still the reading from before the reset
    /// and is not shown ([`MeterSnapshot::shown_loudness`]).
    loudness_resets_asked: u64,
    loudness_resets_done: u64,
    /// Something was written since the UI last took the values.
    fresh: bool,
}

impl MeterSnapshot {
    /// The loudness to show: `loudness`, or nothing measured while a reset is on its way to the
    /// audio callback, so a reading taken right after a reset is never the old programme's.
    fn shown_loudness(&self) -> Loudness {
        if self.loudness_resets_asked > self.loudness_resets_done { Loudness::default() } else { self.loudness }
    }
}

impl MeterSnapshot {
    /// With room for a main mix in any format: the audio thread fills it in.
    fn with_room() -> Self {
        MeterSnapshot { main: StripMeter::with_channels(0), ..Default::default() }
    }

    /// Fold one rendered block's meters in (max). Allocation-free once the tracks are known.
    fn accumulate(&mut self, main: &StripMeter, tracks: &HashMap<TrackId, StripMeter>) {
        self.main.accumulate(main);
        for (k, v) in tracks {
            match self.tracks.get_mut(k) {
                Some(d) => d.accumulate(v),
                None => {
                    self.tracks.insert(*k, v.clone());
                }
            }
        }
        self.fresh = true;
    }

    /// Fold the listen bus's peaks of a block in (max).
    fn accumulate_listen(&mut self, peaks: &[f32; soundcraft_mix::MAX_CHANNELS]) {
        for (d, p) in self.listen.iter_mut().zip(peaks) {
            *d = d.max(*p);
        }
    }

    /// Start a new accumulation period, keeping every entry and its storage.
    fn reset_levels(&mut self) {
        self.main.reset_levels();
        self.listen = ListenPeaks::default();
        self.tracks.values_mut().for_each(StripMeter::reset_levels);
        self.fresh = false;
    }

    /// Nothing is playing or monitored: every meter reads silence. Levels are zeroed in place,
    /// so starting again does not allocate the tracks' entries anew.
    fn silence(&mut self) {
        self.reset_levels();
        self.fresh = true;
    }

    /// Zero every level, keeping the entries and their storage: for a reader whose readings went
    /// stale because no block has arrived for a while (the device stopped calling back).
    pub fn clear_levels(&mut self) {
        self.reset_levels();
    }

    /// Take out the entries of deleted tracks. They go to `old` as far as it has the room.
    fn forget(&mut self, gone: &[TrackId], old: &mut Vec<StripMeter>) {
        for m in gone.iter().filter_map(|id| self.tracks.remove(id)) {
            if old.len() < old.capacity() {
                old.push(m);
            }
        }
    }

    /// Take in the empty entries of new tracks, made ahead in a map with room for every track. `new` is left with the
    /// map it replaced, and with the entries of tracks that had one already.
    fn expect(&mut self, new: &mut HashMap<TrackId, StripMeter>) {
        if new.capacity() > self.tracks.capacity() {
            std::mem::swap(&mut self.tracks, new);
        }
        new.retain(|id, m| {
            let known = self.tracks.contains_key(id);
            if !known {
                self.tracks.insert(*id, std::mem::take(m));
            }
            known
        });
    }
}

/// Plugin states read from the live instances: `(track, slot or INSTRUMENT_SLOT, state)`.
pub type PluginStates = Vec<(TrackId, usize, Vec<u8>)>;

/// How [`Player::update_session_with`] reads the settings of the live plugin in a slot: given the slot and the read
/// itself, which the plugin can hold up for good. `None` keeps those the session has.
pub type ReadState<'a> = &'a mut dyn FnMut((TrackId, usize), &mut dyn FnMut() -> Option<Vec<u8>>) -> Option<Vec<u8>>;

/// Per plugin slot `(track, slot or INSTRUMENT_SLOT)`, the generation of the state the session
/// holds for it (absent = 0), as the engine keeps them: a slot whose generation is not the one its
/// live instance was made for gets a new instance from the stored state.
pub type StateGenerations = BTreeMap<(TrackId, usize), u64>;

/// A parameter edit made in a plugin's own editor: `(track, slot, param id, value)`.
pub type EditorEdit = (TrackId, usize, String, f32);

/// Why a third-party plugin doesn't play as the session has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginTrouble {
    /// It isn't installed, or didn't load or start.
    NotLoaded,
    /// It refused its stored settings and plays with its defaults.
    SettingsRefused,
}

enum Cmd {
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    Clock(Option<sync_clock::Publisher>),
    /// The control thread retains the exact slot until it is no longer owned by the callback.
    Publish(Arc<PublicationSlot>),
    #[cfg(test)]
    Session(Arc<Session>, Vec<PreparedInstance>, Option<Auditions>),
    #[cfg(test)]
    OldSessions(SyncSender<Arc<Session>>),
    /// Where the callback counts the Play, Stop and Locate commands it has taken ([`asked`]).
    Taken(Arc<AtomicU64>),
    /// Live input, and whether the interface can monitor it directly (Low Latency Monitoring).
    Input(Arc<record::InputRing>, bool),
    Midi(Arc<midi::MidiFeed>),
    /// Recording on or off. Switching it off carries the number of the pass that ends
    /// (`MidiFeed::end_pass`; 0: nobody waits for it), which the callback acknowledges.
    Recording(bool, u64),
    /// The next `Recording(true, _)` starts a MIDI-only pass ([`Player::set_recording_midi_only`]).
    MidiOnlyPass,
    /// The range a recording punches into ([`Player::set_punch`]).
    Punch(Option<Range>, bool),
    /// The takes of busses a record pass fills ([`Player::record_busses`]).
    Busses(Arc<[record::BusTap]>),
    Play {
        /// The number of this Play ([`Player::play`]), handed on to Retrospective Record.
        id: u64,
        from: Samples,
        end: Option<Samples>,
        looped: Option<Range>,
    },
    /// [`Cmd::Play`] for a record pass that began with the MIDI event that arrived at `at`
    /// (Wait for Note, on the clock of the feed's stamps): that event is at `from`.
    PlayFromEvent {
        /// The number of this Play, as [`Cmd::Play`]'s.
        id: u64,
        from: Samples,
        end: Option<Samples>,
        looped: Option<Range>,
        at: i64,
    },
    Stop,
    Locate(Samples),
    /// Auditions queued before this place in the audition queue never sound
    /// ([`audition::AuditionQueue::cut`]): sent just ahead of a Play, Stop or Locate, which cancels them.
    CutAuditions(usize),
    #[cfg(test)]
    Forget(Vec<TrackId>),
    /// Bands held soloed for listening, outside the session (see [`soundcraft_mix::BandAudition`]).
    Auditions(Auditions),
    /// Measure the level before and after these inserts (see [`MixEngine::watch_inserts`]).
    WatchInserts(TrackId, u32),
    /// Start the loudness measurement of the main mix again from nothing.
    ResetLoudness,
    /// The session no longer stores this parameter: its plugin gets its own value again.
    GiveOwn(TrackId, usize, &'static str),
    /// A plugin may have left the session's value of this parameter: it gets that value again.
    ResendParam(TrackId, usize, &'static str),
}

struct Shared {
    /// Where the callback is, and whether it plays, as it last said: only it writes these two, and what it was
    /// asked for since is in [`Player::asked`].
    position: AtomicI64,
    playing: AtomicBool,
    /// Speed × 1000.
    speed: AtomicU32,
    meters: Mutex<MeterSnapshot>,
    /// How far past its start point the audio engine started the playhead of the last
    /// [`Cmd::PlayFromEvent`], once it has (`i64::MIN` until then).
    event_start: AtomicI64,
    /// What the output stream's callbacks report (see [`Player::output_latency`] and
    /// [`latency::report_of`]).
    output_latency: latency::ReportedLatency,
    probe: Arc<loopback::Port<loopback::Emitted>>,
    /// The output still plays on the device it opened on, and that is one interface as far as is known: not once
    /// Core Audio has moved the stream to a new default output, which leaves [`Player::device_id`] as it was, and
    /// not where one id stands for several devices ([`devices::one_device`]).
    one_device: AtomicBool,
    /// Core Audio has moved the stream to a new default output: what was read of the device it
    /// opened on ([`Player::device_channel_names`]) no longer says what it plays on.
    moved: AtomicBool,
    /// When session samples are heard, from the output callbacks (see [`Player::heard_at`]).
    heard: latency::HeardStamps,
    /// Notes the editor auditions, for the callback ([`Player::audition`]).
    audition: audition::AuditionQueue,
    /// The file being listened to ([`Player::preview`]).
    preview: Arc<preview::PreviewRing>,
    /// The hardware outputs no device can play now, for the mix ([`Player::refresh_unplayable_outputs`]).
    unplayable: [AtomicU64; soundcraft_mix::MAX_HARDWARE_CHANNELS / 64],
    /// While set, the callback leaves what is queued for it unread, and plays silence: it ends
    /// when [`Player::stop`] has sent its Stop ([`Player::hold_callbacks_until_stop_for_tests`]).
    held: Arc<AtomicBool>,
}

impl Shared {
    fn new() -> Arc<Shared> {
        Arc::new(Shared {
            position: AtomicI64::new(0),
            playing: AtomicBool::new(false),
            speed: AtomicU32::new(1000),
            meters: Mutex::new(MeterSnapshot::with_room()),
            event_start: AtomicI64::new(i64::MIN),
            output_latency: latency::ReportedLatency::default(),
            probe: Arc::default(),
            one_device: AtomicBool::new(true),
            moved: AtomicBool::new(false),
            heard: latency::HeardStamps::default(),
            audition: audition::AuditionQueue::default(),
            preview: Arc::default(),
            unplayable: Default::default(),
            held: Arc::default(),
        })
    }
}

/// What stopped the audio output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputTrouble {
    /// A block panicked; the output stays silent.
    Bug,
    /// The device went away.
    Gone,
    /// The device is still present but asked for the stream to be rebuilt (cpal's
    /// `StreamInvalidated` on any audio system: for example an ASIO driver's reset request after
    /// its buffer size changed in the driver's own settings, or a Core Audio device whose sample
    /// rate another app changed). Reopening the device restores audio.
    Reset,
    /// The device stopped asking for audio while playing.
    Stalled,
    /// The ASIO driver is still calling back but is no longer keeping up with its audio clock.
    ClockTooSlow,
}

/// What an idle ASIO recovery attempt did (see [`Player::recover_idle_asio`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdleRecovery {
    /// Nothing was due.
    None,
    /// The device was away and is back: the stream was opened again and audio flows.
    Reopened,
    /// The stream was open but ran slow: it was closed and opened again, and audio flows. The
    /// device was never away.
    ReopenedSlow,
    /// The device is not back yet; another attempt follows in a few seconds.
    Waiting,
    /// The stream stayed slow after the reopens allowed in a row; it is left to the user.
    GaveUp,
}

/// The transport and audio device.
pub struct Player {
    shared: Arc<Shared>,
    asked: asked::Asked,
    fault: Arc<Fault>,
    load: Arc<load::LoadMeter>,
    /// The block count last seen while playing, and since when.
    #[cfg(not(target_arch = "wasm32"))]
    watch: Mutex<Option<(u64, std::time::Instant)>>,
    tx: Sender<Cmd>,
    /// Play commands sent so far: the number of the last one ([`Player::play`]).
    plays: AtomicU64,
    side: Arc<Mutex<Side>>,
    _stream: Option<Held>,
    /// Render passes skipped by a WASAPI Exclusive output (`AUDCLNT_E_BUFFER_ERROR`).
    skipped_passes: Option<Arc<dyn Fn(bool) -> u64 + Send + Sync>>,
    /// The output device's answer when it had not come within [`OPEN_LIMIT`] (see
    /// [`Player::late_output`]), or the open that has yet to ask for it; `None` once the answer was
    /// taken, and when it came in time.
    #[cfg(not(target_arch = "wasm32"))]
    late: Mutex<Option<Late>>,
    /// The audio state the stream's callback hands back when cpal drops it ([`ReturnedOnDrop`]).
    returned: Receiver<AudioState>,
    /// The silent clock's stop flag and thread, when it runs instead of a stream.
    clock: Option<(Arc<AtomicBool>, std::thread::JoinHandle<()>)>,
    /// That state once it has come back: the output is gone, nothing renders sessions any more.
    held: Mutex<Option<AudioState>>,
    /// After the stream: it holds what the callback publishes to until the callback has shut down.
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    sync_output: Mutex<sync_output::Output>,
    #[cfg(all(windows, feature = "asio"))]
    asio_recovery: Option<asio_recovery::native::Recovery>,
    pub device_name: String,
    /// The audio system (cpal host name) the device was opened on (`None` for the silent clock).
    pub audio_system: Option<String>,
    /// The open device's id in [`devices::DeviceInfo::id`]: another device can have the same name
    /// (empty for the silent clock, and when the system gives none).
    pub device_id: String,
    #[cfg(all(windows, feature = "asio"))]
    asio_device: Option<cpal::Device>,
    /// Frames the ASIO output had asked for at the start of the window, when it started, and the
    /// last look (`asio_clock_slow`).
    #[cfg(all(windows, feature = "asio"))]
    asio_watch: Mutex<Option<(u64, std::time::Instant, std::time::Instant)>>,
    pub device_rate: u32,
    /// The further output devices ([`Player::extra_outputs`]).
    extras: extra::Extras,
    /// The channels the main device was opened with, the first of `device_channels`.
    pub main_device_channels: u16,
    /// Hardware outputs: the channels the device was opened with, and those of the further devices
    /// (0 for the silent clock).
    pub device_channels: u16,
    /// The names read when the device opened (see [`Player::device_channel_names`]).
    channel_names: Vec<String>,
    /// The buffer in frames the device was opened with when one was chosen, which is longer than a
    /// choice too short to run (`None`: the device default, also when the chosen size was refused or
    /// the default had to be asked for by size).
    pub device_buffer: Option<u32>,
    /// The buffer range the output device's driver reports, when it reports one.
    pub device_buffer_range: Option<(u32, u32)>,
    /// The buffer the open output stream reports it runs at (`None` when it reports none).
    pub device_buffer_running: Option<u32>,
    /// True when no audio device could be opened (silent clock).
    pub silent: bool,
    /// On WASAPI, the mode the output opened in; `None` on other systems.
    pub wasapi_mode: Option<devices::WasapiMode>,
    /// Why the chosen device did not open, when the reason should reach the user (an exclusive
    /// open the device refused); the player then runs the silent clock.
    pub open_error: Option<String>,
    /// WASAPI Exclusive: the output did not keep up at the period it first opened at and runs at
    /// a larger one (#1963); the status says so.
    pub exclusive_pace: Option<PaceNote>,
    /// The input opened before the output on its device, until the app takes it
    /// ([`Player::take_opened_input`]).
    opened_input: Mutex<Option<record::Recorder>>,
    /// Opened by a reopen after a reset ([`Player::reopened_after_reset`],
    /// [`Player::reopened_after_reset_with_input`]): the input does not ask for the chosen rate
    /// either.
    keeps_device_rate: bool,
}

/// A WASAPI Exclusive output that did not keep up at the buffer it first opened at, and what it
/// runs at instead (#1963; `soundcraft_wasapi_host::PaceNote` on Windows): the driver signalled
/// only every `event_interval_hns`, so its frames (and the device position) went out at `ratio` × the rate and the
/// output did not play.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PaceNote {
    /// The buffer (frames) that did not keep up.
    pub slow_frames: u32,
    /// The mean time between the driver's events there, in 100 ns units (0: no event came).
    pub event_interval_hns: u64,
    /// How fast the frames went out there, as a share of the rate.
    pub ratio: f64,
    /// The buffer (frames) the output runs at now.
    pub running: u32,
    /// Whether it keeps up at `running` (false: no larger period was left to try).
    pub keeps_up: bool,
}

impl PaceNote {
    /// The time between the driver's events in milliseconds, to 0.1 ms.
    pub fn event_interval_ms(&self) -> f64 {
        (self.event_interval_hns as f64 / 1_000.0).round() / 10.0
    }
}

#[cfg(any(test, all(windows, feature = "asio")))]
fn reuses_output_device(selected_input: Option<&str>, opened_output: &str, id: &str) -> bool {
    selected_input.is_none_or(|saved| devices::saved_as(saved, opened_output, id))
}

#[test]
fn shared_asio_capture_requires_the_opened_output_or_default_input() {
    assert!(reuses_output_device(None, "USB Mixer", "usb"));
    assert!(reuses_output_device(Some("USB Mixer"), "USB Mixer", "usb"));
    assert!(reuses_output_device(Some("USB Mixer (usb)"), "USB Mixer", "usb"), "a choice saved with the device's id");
    assert!(!reuses_output_device(Some("Other Input"), "USB Mixer", "usb"));
}

/// How long opening the output device may hold the calling thread (the UI thread: at startup the
/// window is not up yet). A device that takes longer is taken up when it answers
/// ([`Player::late_output`]). Core Audio opens a cold device in about half a second; an audio
/// system that is stuck does not answer at all (#2222).
#[cfg(not(target_arch = "wasm32"))]
const OPEN_LIMIT: std::time::Duration = std::time::Duration::from_secs(3);

/// How many output opens that did not answer within their time limit may be running at once. Each
/// holds a thread and a session until the audio system answers, which a stuck one never does.
#[cfg(not(target_arch = "wasm32"))]
const MAX_STUCK_OPENS: usize = 4;

/// The output opens still running past their time limit, each known by the token its thread holds
/// until it ends.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Default)]
struct StuckOpens(Arc<Mutex<Vec<std::sync::Weak<()>>>>);

#[cfg(not(target_arch = "wasm32"))]
impl StuckOpens {
    /// Whether another open may start beside those still running.
    fn has_room(&self) -> bool {
        let mut stuck = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        stuck.retain(|running| running.strong_count() > 0);
        stuck.len() < MAX_STUCK_OPENS
    }

    fn add(&self, running: std::sync::Weak<()>) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).push(running);
    }
}

/// The process's: every player the app opens counts here.
#[cfg(not(target_arch = "wasm32"))]
static STUCK_OPENS: std::sync::LazyLock<StuckOpens> = std::sync::LazyLock::new(StuckOpens::default);

/// Run `open` on a thread of its own: where its answer arrives, and a token that lives as long as
/// the thread does.
#[cfg(not(target_arch = "wasm32"))]
fn spawn_open(open: impl FnOnce() -> Tried + Send + 'static) -> std::io::Result<(Receiver<Tried>, std::sync::Weak<()>)> {
    let (answer, answered) = mpsc::channel();
    let running = Arc::new(());
    let token = Arc::downgrade(&running);
    std::thread::Builder::new().name("soundcraft-audio-open".into()).spawn(move || {
        let _running = running;
        // Nobody listening: the player was replaced meanwhile, and the stream closes here.
        let _ = answer.send(open());
    })?;
    Ok((answered, token))
}

/// The open output stream as the player keeps it: it plays until it is dropped. Off the browser it
/// is built on the opening thread and handed over, and a test stands something else in for it.
#[cfg(not(target_arch = "wasm32"))]
type Held = Box<dyn Send + Sync>;
#[cfg(target_arch = "wasm32")]
type Held = cpal::Stream;

/// An output stream that was built and started, and what its callback shares with the player.
struct OpenOutput {
    shared: Arc<Shared>,
    stream: Held,
    /// Where the callback's audio state comes back once `stream` is dropped ([`ReturnedOnDrop`]). It must reach the
    /// player with the stream: with any other receiver there, the state would be dropped on the audio system's thread.
    returned: Receiver<AudioState>,
    tx: Sender<Cmd>,
    grx: Receiver<Vec<Box<dyn Plugin>>>,
    fault: Arc<Fault>,
    load: Arc<load::LoadMeter>,
    name: String,
    /// For [`Player::audio_system`].
    audio_system: Option<String>,
    /// For [`Player::device_id`].
    id: String,
    config: cpal::StreamConfig,
    channel_names: Vec<String>,
    extras: extra::Extras,
    buffer_range: Option<(u32, u32)>,
    running: Option<u32>,
    wasapi_mode: Option<devices::WasapiMode>,
    exclusive_pace: Option<PaceNote>,
    skipped_passes: Option<Arc<dyn Fn(bool) -> u64 + Send + Sync>>,
    /// The input opened before the output on its device (see [`Player::with_input`]).
    input: Option<record::Recorder>,
    /// The ASIO device the stream runs on, which a shared input opens on ([`Player::open_input`]).
    #[cfg(all(windows, feature = "asio"))]
    asio_device: Option<cpal::Device>,
    /// What reopens an idle ASIO stream that ran slow or whose device was away.
    #[cfg(all(windows, feature = "asio"))]
    recovery: Option<asio_recovery::native::Recovery>,
}

/// An output device's answer that did not come within the time limit.
#[cfg(not(target_arch = "wasm32"))]
enum Late {
    /// Not asked for yet: [`MAX_STUCK_OPENS`] earlier opens are still running. The open starts when
    /// one of them ends.
    Queued(Box<dyn FnOnce() -> Tried + Send>, StuckOpens),
    /// Not here yet: where it will arrive.
    Awaited(Receiver<Tried>),
    /// Here, and not taken up yet.
    Here(Tried),
}

/// What opening the output device came to.
enum Tried {
    Opened(Box<OpenOutput>),
    /// WASAPI Exclusive mode refused or the chosen device was missing; do not fall back.
    #[cfg(windows)]
    ExclusiveFailed(String),
    /// The device is there, but no stream configuration starts on it.
    NoStream,
    NoDevice,
}

impl Player {
    /// Open the default output device. Never fails: without a device it runs a silent clock.
    pub fn new(session: Arc<Session>) -> Player {
        Player::with_config(session, &AudioConfig::default())
    }

    /// Open the output device `cfg` chooses (system, device, rate, buffer size), falling back to the
    /// defaults for whatever is unavailable. Never fails: without a device it runs a silent clock.
    pub fn with_config(session: Arc<Session>, cfg: &AudioConfig) -> Player {
        Player::with_generations(session, &StateGenerations::new(), cfg)
    }

    /// [`Player::with_config`] for a session whose plugin slots have state generations already
    /// (see [`Player::update_session`]), so its instances aren't made again on the next update.
    pub fn with_generations(session: Arc<Session>, gens: &StateGenerations, cfg: &AudioConfig) -> Player {
        Player::start(OwnValues::default(), session, gens, cfg, false, false)
    }

    /// [`Player::with_generations`] that, where the audio system calls a device's callbacks in the
    /// order its streams opened (ASIO, Core Audio) and the input `cfg` chooses is the output's own
    /// device (by its identity, not its name), opens that input first: the output callback then
    /// mixes the input of the same device cycle, so input monitoring waits for no device buffer of
    /// its own. The input asks for the rate the output is about to open at. Elsewhere, on two
    /// devices, or when the input does not open, the player opens alone, and the input opens on
    /// the first record or monitor. The input comes with the player ([`Player::take_opened_input`]),
    /// also when the output answers late ([`Player::late_output`]). On ASIO an input whose buffers
    /// a failed output build took is closed again (see `input_survives_output_open`).
    pub fn with_input(session: Arc<Session>, gens: &StateGenerations, cfg: &AudioConfig) -> Player {
        Player::start(OwnValues::default(), session, gens, cfg, false, true)
    }

    /// The input [`Player::with_input`] opened first, once.
    pub fn take_opened_input(&self) -> Option<record::Recorder> {
        self.opened_input.lock().unwrap_or_else(PoisonError::into_inner).take()
    }

    /// [`Player::with_generations`], for a player that replaces the one `before` is from
    /// ([`Player::own_values`]); with `after_reset` as [`Player::reopened_after_reset`], and with
    /// `input_first` as [`Player::with_input`].
    pub fn in_place_of(
        before: OwnValues,
        session: Arc<Session>,
        gens: &StateGenerations,
        cfg: &AudioConfig,
        after_reset: bool,
        input_first: bool,
    ) -> Player {
        Player::start(before, session, gens, cfg, after_reset, input_first)
    }

    /// [`Player::with_config`] for a reopen after the device asked for it (a reset). It asks the
    /// device for the rate it runs at now, not the chosen or session rate: on a system that sets
    /// the hardware rate with the stream (Core Audio), another application may have changed the
    /// device's rate, and opening at the session rate would set it back while that application
    /// uses it. The mix resamples when the rate differs from the session's. When the present rate
    /// cannot be read, the output opens as with `with_config`. The input this player opens later
    /// ([`Player::open_input`]) does not ask for the chosen rate either, for the same reason. No
    /// input opens first here; [`Player::reopened_after_reset_with_input`] opens one.
    pub fn reopened_after_reset(session: Arc<Session>, cfg: &AudioConfig) -> Player {
        Player::reopened_after_reset_with_generations(session, &StateGenerations::new(), cfg)
    }

    /// [`Player::reopened_after_reset`] for a session whose plugin slots have state generations
    /// already (see [`Player::with_generations`]).
    pub fn reopened_after_reset_with_generations(session: Arc<Session>, gens: &StateGenerations, cfg: &AudioConfig) -> Player {
        Player::start(OwnValues::default(), session, gens, cfg, true, false)
    }

    /// [`Player::reopened_after_reset_with_generations`] that opens the input first where it is
    /// the output's own device, as [`Player::with_input`] does, at the rate the device runs at
    /// now: the automatic reopen keeps the order of launch, Apply and Reconnect.
    pub fn reopened_after_reset_with_input(session: Arc<Session>, gens: &StateGenerations, cfg: &AudioConfig) -> Player {
        Player::start(OwnValues::default(), session, gens, cfg, true, true)
    }

    fn start(
        before: OwnValues,
        session: Arc<Session>,
        gens: &StateGenerations,
        cfg: &AudioConfig,
        keep_device_rate: bool,
        input_first: bool,
    ) -> Player {
        let mut p = Player::open(Arc::clone(&session), cfg, keep_device_rate, input_first);
        p.keeps_device_rate = keep_device_rate;
        p.started_after(before, session, gens)
    }

    /// Hand the player the session it starts with, whose plugin slots are at `gens`.
    fn started(self, session: Arc<Session>, gens: &StateGenerations) -> Player {
        self.started_after(OwnValues::default(), session, gens)
    }

    /// [`Player::started`], for a player that replaces the one `before` is from.
    fn started_after(self, before: OwnValues, session: Arc<Session>, gens: &StateGenerations) -> Player {
        self.side().own_before = before;
        // Hand the initial session's third-party plugins over.
        self.update_session(session, gens);
        self.side().own_before.owed.clear();
        self
    }

    /// The names the main device gives its output channels ("Analog 1", "ADAT 3"), an empty
    /// string for a channel without one; empty when the audio system names none (only Core Audio
    /// does), and once the stream has moved to a new default output, whose names were not read.
    pub fn device_channel_names(&self) -> &[String] {
        if self.shared.moved.load(Ordering::Relaxed) { &[] } else { &self.channel_names }
    }

    /// The values the plugins had of their own before any stored one was sent to them. The plugins of
    /// the next player are made from settings that hold the stored ones, so they can't tell, and
    /// Undo of a knob's first move goes back to them.
    pub fn own_values(&self) -> OwnValues {
        self.side().own_values()
    }

    /// The input width when the input `cfg` chooses opens on the open ASIO output device
    /// ([`Player::open_input`]), read from that driver: listing the drivers, as [`input_layout`]
    /// does, finds nothing while one is loaded. `None` when the input is not shared that way.
    pub fn shared_input_channels(&self, cfg: &AudioConfig) -> Option<usize> {
        #[cfg(all(windows, feature = "asio"))]
        if let Some(device) = self.shared_input_device(cfg) {
            let cfg = &self.input_config(cfg);
            return Some(record::shared_input_channels(device, cfg, self.device_rate));
        }
        let _ = cfg;
        None
    }

    /// The ASIO device the output plays on, when the input `cfg` chooses is that device too.
    #[cfg(all(windows, feature = "asio"))]
    fn shared_input_device(&self, cfg: &AudioConfig) -> Option<&cpal::Device> {
        // While an idle recovery waits for the device, the old one may be gone: nothing to read yet.
        self.asio_device
            .as_ref()
            .filter(|_| !self.awaiting_asio_output() && reuses_output_device(cfg.input.as_deref(), &self.device_name, &self.device_id))
    }

    /// Whether the input `cfg` chooses opens on the open ASIO output device ([`Player::open_input`]).
    /// While an ASIO output holds its driver, cpal's ASIO host may list no device up to it, so the
    /// device that plays counts as there for that input (see `record::input_listed`).
    pub fn input_on_output_device(&self, cfg: &AudioConfig) -> bool {
        #[cfg(all(windows, feature = "asio"))]
        return self.shared_input_device(cfg).is_some();
        #[cfg(not(all(windows, feature = "asio")))]
        {
            let _ = cfg;
            false
        }
    }

    /// The further output devices ([`AudioConfig::extra_outputs`]) and how each is doing.
    pub fn extra_outputs(&self) -> Vec<extra::ExtraStatus> {
        self.extras.status()
    }

    /// Whether each hardware output of `outputs`, from 0, belongs to an output device: the numbers of
    /// a further device that was removed stay free.
    pub fn has_outputs(&self, outputs: std::ops::Range<usize>) -> bool {
        self.extras.have(usize::from(self.main_device_channels), outputs)
    }

    /// Tell the mix which hardware outputs no device can play now ([`Player::has_outputs`]), so it
    /// hears the AFL/PFL path only where all of it plays, as the solo status says. Cheap; called
    /// once a frame, as further devices come and go on their own.
    pub fn refresh_unplayable_outputs(&self) {
        let main = usize::from(self.main_device_channels);
        let end = usize::from(self.device_channels).min(soundcraft_mix::MAX_HARDWARE_CHANNELS);
        let mut mask: soundcraft_mix::OutputMask = [0; soundcraft_mix::MAX_HARDWARE_CHANNELS / 64];
        for c in main..end {
            if !self.extras.have(main, c..c + 1)
                && let Some(w) = mask.get_mut(c / 64)
            {
                *w |= 1 << (c % 64);
            }
        }
        for (word, bits) in self.shared.unplayable.iter().zip(mask) {
            word.store(bits, Ordering::Relaxed);
        }
    }

    /// What [`Player::refresh_unplayable_outputs`] last told the mix.
    pub fn unplayable_outputs(&self) -> soundcraft_mix::OutputMask {
        let mut mask: soundcraft_mix::OutputMask = [0; soundcraft_mix::MAX_HARDWARE_CHANNELS / 64];
        for (bits, word) in mask.iter_mut().zip(&self.shared.unplayable) {
            *bits = word.load(Ordering::Relaxed);
        }
        mask
    }

    /// [`Player::has_outputs`], but only for outputs whose device has already asked for audio: one
    /// still opening may yet be refused.
    pub fn confirmed_outputs(&self, outputs: std::ops::Range<usize>) -> bool {
        self.extras.confirmed(usize::from(self.main_device_channels), outputs)
    }

    /// The further output devices that leave outputs silent, each told once.
    pub fn extra_trouble(&self) -> Vec<extra::ExtraStatus> {
        self.extras.trouble()
    }

    /// How much of each device callback's time the render takes, and how many were late
    /// (dropouts). Not measured without a device.
    pub fn audio_load(&self) -> AudioLoad {
        self.load.snapshot()
    }

    /// [`Player::audio_load`] so far, then count afresh. No dropout is lost between the reading and
    /// the restart. The in-progress window is dropped on the next callback.
    pub fn take_audio_load(&self) -> AudioLoad {
        self.load.take()
    }

    /// [`Player::with_config`] without the plugins: it opens only the output device. Safe to call
    /// off the UI thread; the caller hands the session over with [`Player::update_session`] on the
    /// UI thread, where the plugins are created, so no plugin lives on (or is dropped from) a
    /// short-lived thread.
    pub fn open_device(session: Arc<Session>, cfg: &AudioConfig) -> Player {
        Player::open_device_with(session, cfg, false, false)
    }

    /// [`Player::open_device`] for the reopen `after_reset` ([`Player::reopened_after_reset`]) and
    /// with the input opened first where `input_first` ([`Player::with_input`]). The player starts
    /// with [`Player::started_in_place_of`].
    pub fn open_device_with(session: Arc<Session>, cfg: &AudioConfig, after_reset: bool, input_first: bool) -> Player {
        let mut p = Player::open(session, cfg, after_reset, input_first);
        p.keeps_device_rate = after_reset;
        #[cfg(test)]
        p.side().return_old_sessions(&p.tx);
        p
    }

    /// Hand a player of [`Player::open_device`] the session it starts with, as
    /// [`Player::in_place_of`] does for the one it replaces (`before`): its third-party plugins
    /// are made on the calling thread, which is the UI thread.
    pub fn started_in_place_of(self, before: OwnValues, session: Arc<Session>, gens: &StateGenerations) -> Player {
        self.started_after(before, session, gens)
    }

    /// Whether the plugin instance of `track`'s `slot` has been made (or tried) by this player.
    #[cfg(test)]
    fn has_prepared(&self, track: TrackId, slot: usize) -> bool {
        self.side().shadow.contains_key(&(track, slot))
    }

    /// Whether the main output still plays: its device is there and asks for audio, and the engine runs.
    pub fn output_works(&self) -> bool {
        self.fault.works()
    }

    /// Whether this player holds an ASIO driver, or is waiting for its device to come back: an ASIO
    /// driver is loaded once per process, so a new player for it can open only after this one is
    /// dropped.
    pub fn uses_asio(&self) -> bool {
        #[cfg(all(windows, feature = "asio"))]
        return self.asio_device.is_some() || self.asio_recovery.is_some();
        #[cfg(not(all(windows, feature = "asio")))]
        false
    }

    /// Whether this player was opened by [`Player::reopened_after_reset`], so that an output
    /// rebuilt in its place is opened the same way.
    pub fn keeps_device_rate(&self) -> bool {
        self.keeps_device_rate
    }

    /// What this player opens its input with. After a reset reopen the chosen rate is left out,
    /// so the input opens at the rate its device runs at now.
    fn input_config(&self, cfg: &AudioConfig) -> AudioConfig {
        AudioConfig { sample_rate: cfg.sample_rate.filter(|_| !self.keeps_device_rate), ..cfg.clone() }
    }

    /// Open recording and monitoring on the configured input. Reuse the active ASIO device
    /// when it is the selected input. Enumerating other drivers can fail with an active stream.
    /// A player from [`Player::reopened_after_reset`] opens it at the device's present rate.
    pub fn open_input(&self, cfg: &AudioConfig) -> Result<record::Recorder, record::InputOpenError> {
        let cfg = &self.input_config(cfg);
        #[cfg(all(windows, feature = "asio"))]
        if let Some(device) = self.shared_input_device(cfg) {
            // The size the output runs at: one opened at the device's own size by number reports
            // `Default`, and asking the driver for its default could then ask for another size.
            let buffer = self.device_buffer.or(self.device_buffer_running).map_or(cpal::BufferSize::Default, cpal::BufferSize::Fixed);
            return record::Recorder::open_synced(device, cfg, (self.device_rate, buffer), Arc::clone(&self.fault.record_clock));
        }
        record::Recorder::open_with(cfg).map_err(Into::into)
    }

    /// What stopped the audio output: a bug in the engine, the device went away or asked for a
    /// reset, stopped asking for audio while playing, or (ASIO) fell behind its clock. A bug, a
    /// lost device and a reset are told once; a stall or a slow clock once for each
    /// [`Player::play`], so a second Play on a stream that is still slow is stopped again. A
    /// reset is told once more after any other trouble, so it is still reopened automatically. A
    /// preview it was playing ends.
    pub fn trouble(&self) -> Option<OutputTrouble> {
        #[cfg(not(target_arch = "wasm32"))]
        let clock = {
            let playing = (self.is_playing() || self.preview_status().is_some()) && !self.silent;
            let beats = self.fault.beats.load(Ordering::Relaxed);
            let stopped = stalled(&mut self.watch.lock().unwrap_or_else(PoisonError::into_inner), beats, playing);
            if stopped {
                self.fault.stalled_at.store(beats.wrapping_add(1), Ordering::Relaxed);
            }
            #[cfg(all(windows, feature = "asio"))]
            let slow = self.asio_device.is_some()
                && callback::asio_clock_slow(
                    &mut self.asio_watch.lock().unwrap_or_else(PoisonError::into_inner),
                    self.fault.asio_frames.load(Ordering::Relaxed),
                    std::time::Instant::now(),
                    self.device_rate,
                    playing,
                );
            #[cfg(not(all(windows, feature = "asio")))]
            let slow = false;
            if stopped { Some(OutputTrouble::Stalled) } else { slow.then_some(OutputTrouble::ClockTooSlow) }
        };
        #[cfg(target_arch = "wasm32")]
        let clock = None;
        let trouble = self.fault.trouble(clock);
        if trouble.is_some() {
            self.stop_preview();
        } else if clock.is_some() || self.output_stopped() {
            // Told before; this preview was started since.
            self.shared.preview.fail("the audio output stopped: use Reconnect audio device in Setup › Playback Engine");
        }
        trouble
    }

    /// Rebuild an abnormally slow ASIO endpoint only after transport and capture are idle.
    /// The input shares the ASIO driver and must be released before rebuilding the output.
    pub fn recover_idle_asio(&mut self, playing: bool, recording: bool, pending: bool, release_input: impl FnOnce()) -> IdleRecovery {
        #[cfg(all(windows, feature = "asio"))]
        return self.recover_idle_stream(playing, recording, pending, release_input);
        #[cfg(not(all(windows, feature = "asio")))]
        {
            let _ = (playing, recording, pending, release_input);
            IdleRecovery::None
        }
    }

    /// Wait for the original output device before attempting to attach the input.
    pub fn awaiting_asio_output(&self) -> bool {
        #[cfg(all(windows, feature = "asio"))]
        return self.asio_recovery.is_some() && self._stream.is_none();
        #[cfg(not(all(windows, feature = "asio")))]
        false
    }

    /// Whether the output is known to have stopped for good: a bug in the engine, or the device
    /// went away. Only a new player makes sound again.
    pub fn output_stopped(&self) -> bool {
        self.fault.failed.load(Ordering::Relaxed) || self.fault.gone.load(Ordering::Relaxed)
    }

    /// Whether [`Player::trouble`] found the output no longer asking for audio, and it has not
    /// asked since. Unlike [`Player::output_stopped`], it may recover by itself.
    pub fn output_stalled(&self) -> bool {
        self.fault.stalled_at.load(Ordering::Relaxed) == self.fault.beats.load(Ordering::Relaxed).wrapping_add(1)
    }

    /// How the realtime path has kept up since the output opened or the last
    /// [`Player::take_health`]: callbacks, device-reported underruns, late callbacks and the
    /// worst callback load. A WASAPI Exclusive render pass skipped because the device had no
    /// buffer for it counts as an underrun.
    pub fn health(&self) -> AudioHealth {
        let mut h = self.fault.health();
        h.xruns += self.skipped_passes.as_ref().map_or(0, |f| f(false));
        h
    }

    /// Dropouts the output device has reported since it opened. Unlike [`Player::health`] this never
    /// starts over, so two readings tell whether there was one in between.
    pub fn dropouts(&self) -> u64 {
        self.fault.dropouts()
    }

    /// [`Player::health`] so far, then count afresh (a stress run measures from a take). No
    /// event is lost between the reading and the restart.
    pub fn take_health(&self) -> AudioHealth {
        let mut h = self.fault.take_health();
        h.xruns += self.skipped_passes.as_ref().map_or(0, |f| f(true));
        h
    }

    fn side(&self) -> std::sync::MutexGuard<'_, Side> {
        self.side.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Open the output device for `session` and build the player on it; a silent clock at the
    /// session rate when the device cannot be opened, has not answered within [`OPEN_LIMIT`], or is
    /// not asked yet ([`MAX_STUCK_OPENS`]). `keep_device_rate`: see [`Player::reopened_after_reset`].
    #[cfg(not(target_arch = "wasm32"))]
    fn open(session: Arc<Session>, cfg: &AudioConfig, keep_device_rate: bool, input_first: bool) -> Player {
        let (for_open, cfg) = (Arc::clone(&session), cfg.clone());
        Player::open_within(session, OPEN_LIMIT, &STUCK_OPENS, move || try_output(&for_open, &cfg, keep_device_rate, input_first))
    }

    /// The browser has one thread, and its audio answers at once or not at all.
    #[cfg(target_arch = "wasm32")]
    fn open(session: Arc<Session>, cfg: &AudioConfig, keep_device_rate: bool, input_first: bool) -> Player {
        Player::on(try_output(&session, cfg, keep_device_rate, input_first), &session)
    }

    /// Run `open` on a thread of its own and build the player on what it comes to. The audio
    /// system is asked from there because a stuck one (Core Audio in #2222) never returns, and the
    /// caller is the UI thread. When `open` has not answered within `limit`, the player runs the
    /// silent clock and keeps listening: [`Player::late_output`] has the device once it answers.
    ///
    /// An open that is still running when its player is replaced keeps running, and closes what it
    /// opened when it ends. On ASIO, where a process holds one driver, an open of another driver
    /// started meanwhile can therefore fail to find its device and leave the silent clock, until
    /// Reconnect is used again. Opens do not wait for one another, or a stuck one (the case this is
    /// for) would hold up every later one, until [`MAX_STUCK_OPENS`] are in `stuck`. The player then
    /// runs the silent clock without having started `open`: [`Player::output_answered`] starts it
    /// when one of those ends, and drops it with the player if that is replaced first.
    #[cfg(not(target_arch = "wasm32"))]
    fn open_within(session: Arc<Session>, limit: std::time::Duration, stuck: &StuckOpens, open: impl FnOnce() -> Tried + Send + 'static) -> Player {
        if !stuck.has_room() {
            log::warn!("{MAX_STUCK_OPENS} earlier audio output opens have not answered; using a silent clock and asking when one of them does");
            return Player::waiting(&session, Late::Queued(Box::new(open), stuck.clone()));
        }
        let (answered, running) = match spawn_open(open) {
            Ok(spawned) => spawned,
            Err(e) => {
                log::warn!("audio open thread failed: {e}; using a silent clock");
                return Player::on(Tried::NoDevice, &session);
            }
        };
        match answered.recv_timeout(limit) {
            Ok(tried) => Player::on(tried, &session),
            // The opening thread ended without an answer (it panicked): none will come, so
            // nothing is pending.
            Err(RecvTimeoutError::Disconnected) => {
                log::warn!("the audio output could not be opened (the opening thread ended without an answer); using a silent clock");
                Player::on(Tried::NoDevice, &session)
            }
            Err(RecvTimeoutError::Timeout) => {
                log::warn!("the audio output has not answered after {limit:?}; using a silent clock until it does");
                stuck.add(running);
                Player::waiting(&session, Late::Awaited(answered))
            }
        }
    }

    /// A silent clock that still has `late` to come.
    #[cfg(not(target_arch = "wasm32"))]
    fn waiting(session: &Arc<Session>, late: Late) -> Player {
        let mut p = Player::on(Tried::NoDevice, session);
        p.late = Mutex::new(Some(late));
        p
    }

    /// A player whose output device does not answer until `answer` does, for tests of what the
    /// app shows meanwhile: `true` and the device opens (a stand-in that plays nothing), anything
    /// else and it cannot be opened.
    #[doc(hidden)]
    #[cfg(not(target_arch = "wasm32"))]
    pub fn waiting_for_output(session: Arc<Session>, answer: Receiver<bool>) -> Player {
        let rate = session.sample_rate.hz();
        let open = move || {
            if answer.recv() != Ok(true) {
                return Tried::NoDevice;
            }
            let (tx, rx) = channel();
            let (_, grx) = channel();
            let config = cpal::StreamConfig { channels: 2, sample_rate: rate, buffer_size: cpal::BufferSize::Default };
            // The stand-in holds the callback's end of the commands, as a stream does: a session that cannot be sent
            // gives the player no plugin instances.
            let stream: Held = Box::new(Mutex::new(rx));
            let (shared, fault, load) = (Shared::new(), Arc::default(), Arc::default());
            let (name, id) = ("Late device".to_string(), "late".to_string());
            // No callback has an audio state to hand back: the sender is gone already, so nobody waits for one.
            let returned = mpsc::channel().1;
            Tried::Opened(Box::new(OpenOutput {
                shared,
                stream,
                returned,
                tx,
                grx,
                fault,
                load,
                name,
                audio_system: None,
                id,
                config,
                channel_names: Vec::new(),
                extras: extra::Extras::default(),
                buffer_range: None,
                running: None,
                wasapi_mode: None,
                exclusive_pace: None,
                skipped_passes: None,
                input: None,
                #[cfg(all(windows, feature = "asio"))]
                asio_device: None,
                #[cfg(all(windows, feature = "asio"))]
                recovery: None,
            }))
        };
        // A count of its own: tests that hold their answers back don't make one another wait.
        Player::open_within(Arc::clone(&session), std::time::Duration::ZERO, &StuckOpens::default(), open).started(session, &StateGenerations::new())
    }

    /// True once the output device that had not answered in time has (that it opened, or that it
    /// cannot be opened): [`Player::late_output`] then settles it. The host can bring the session
    /// up to date first (plugin state that is only in this player's instances), since the new
    /// player is built from the session. An open that had to wait for earlier ones starts here,
    /// once there is room for it.
    pub fn output_answered(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        {
            use std::sync::mpsc::TryRecvError;
            let mut late = self.late.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(Late::Queued(_, stuck)) = late.as_ref()
                && stuck.has_room()
                && let Some(Late::Queued(open, stuck)) = late.take()
            {
                *late = Some(match spawn_open(open) {
                    // Nobody waits for it here, so it counts from the start.
                    Ok((answered, running)) => {
                        stuck.add(running);
                        Late::Awaited(answered)
                    }
                    Err(e) => {
                        log::warn!("audio open thread failed: {e}; using a silent clock");
                        Late::Here(Tried::NoDevice)
                    }
                });
            }
            let answer = match late.as_ref() {
                Some(Late::Awaited(answered)) => answered.try_recv(),
                Some(Late::Here(_)) => return true,
                Some(Late::Queued(..)) | None => return false,
            };
            match answer {
                Ok(tried) => *late = Some(Late::Here(tried)),
                // The opening thread ended without an answer: the device cannot be opened.
                Err(TryRecvError::Disconnected) => *late = Some(Late::Here(Tried::NoDevice)),
                Err(TryRecvError::Empty) => return false,
            }
            true
        }
        #[cfg(target_arch = "wasm32")]
        false
    }

    /// True while the output device's late answer has not been taken up with
    /// [`Player::late_output`]: it has not come yet (or the device has yet to be asked, while
    /// earlier opens are stuck), or it has and waits to be settled. The player runs the silent
    /// clock meanwhile.
    pub fn output_pending(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        return self.late.lock().unwrap_or_else(PoisonError::into_inner).is_some();
        #[cfg(target_arch = "wasm32")]
        false
    }

    /// The player on the output device that answered after the time limit, once, ready to take
    /// this one's place with `session`, whose plugin slots are at `gens` (the engine's, as for
    /// [`Player::with_generations`]: with others, a state read from the new player's instances
    /// would be taken for an older one and dropped). `None` while the device has not answered,
    /// and when its answer was that it cannot be opened (this player's silent clock then stays).
    pub fn late_output(&self, session: Arc<Session>, gens: &StateGenerations) -> Option<Player> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            if !self.output_answered() {
                return None;
            }
            let late = self.late.lock().unwrap_or_else(PoisonError::into_inner).take();
            match late {
                Some(Late::Here(tried @ Tried::Opened(_))) => {
                    let mut late = Player::on(tried, &session);
                    late.keeps_device_rate = self.keeps_device_rate;
                    Some(late.started_after(self.own_values(), session, gens))
                }
                _ => None,
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (session, gens);
            None
        }
    }

    /// The player on what opening the output came to: the device, else a silent clock.
    fn on(tried: Tried, session: &Arc<Session>) -> Player {
        // It learns of the opening session, its tracks included, when `started` publishes it.
        let new_side = |garbage: Receiver<Vec<Box<dyn Plugin>>>| Side::new(session.sample_rate.as_f64() as f32, garbage);
        let shared_side = |garbage| Arc::new(Mutex::new(new_side(garbage)));
        match tried {
            Tried::Opened(output) => {
                let OpenOutput {
                    shared,
                    stream,
                    returned,
                    tx,
                    grx,
                    fault,
                    load,
                    name,
                    audio_system,
                    id,
                    config,
                    channel_names,
                    extras,
                    buffer_range,
                    running,
                    wasapi_mode,
                    exclusive_pace,
                    skipped_passes,
                    input,
                    #[cfg(all(windows, feature = "asio"))]
                    asio_device,
                    #[cfg(all(windows, feature = "asio"))]
                    recovery,
                } = *output;
                let player = Player {
                    keeps_device_rate: false,
                    shared,
                    asked: asked::Asked::new(&tx),
                    fault,
                    load,
                    #[cfg(not(target_arch = "wasm32"))]
                    watch: Mutex::new(None),
                    tx,
                    plays: AtomicU64::new(0),
                    side: Arc::new(Mutex::new(new_side(grx).with_device_channels(usize::from(config.channels)))),
                    _stream: Some(stream),
                    skipped_passes,
                    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
                    sync_output: Mutex::default(),
                    #[cfg(not(target_arch = "wasm32"))]
                    late: Mutex::new(None),
                    clock: None,
                    returned,
                    held: Mutex::new(None),
                    #[cfg(all(windows, feature = "asio"))]
                    asio_device,
                    #[cfg(all(windows, feature = "asio"))]
                    asio_watch: Mutex::new(None),
                    #[cfg(all(windows, feature = "asio"))]
                    asio_recovery: recovery,
                    device_name: name,
                    audio_system,
                    device_id: id,
                    device_rate: config.sample_rate,
                    device_channels: u16::try_from(extras.width(usize::from(config.channels))).unwrap_or(config.channels),
                    extras,
                    main_device_channels: config.channels,
                    channel_names,
                    device_buffer: match config.buffer_size {
                        cpal::BufferSize::Fixed(n) => Some(n),
                        cpal::BufferSize::Default => None,
                    },
                    device_buffer_range: buffer_range,
                    device_buffer_running: running,
                    silent: false,
                    wasapi_mode,
                    open_error: None,
                    exclusive_pace,
                    opened_input: Mutex::new(input),
                };
                // The mix knows from its first blocks which outputs no device plays (the numbers
                // of a removed device stay free), not only from the UI's next frame.
                player.refresh_unplayable_outputs();
                player
            }
            #[cfg(windows)]
            Tried::ExclusiveFailed(e) => {
                let (tx, rx) = channel();
                let (gtx, grx) = channel();
                let mut p = Player::silent_clock_with(Shared::new(), tx, rx, Arc::clone(session), shared_side(grx), gtx);
                p.wasapi_mode = Some(devices::WasapiMode::Exclusive);
                p.open_error = Some(e);
                p
            }
            Tried::NoStream => {
                let (tx, rx) = channel();
                let (gtx, grx) = channel();
                Player::silent_clock(Shared::new(), tx, rx, session.sample_rate.hz(), shared_side(grx), gtx)
            }
            Tried::NoDevice => {
                let (tx, rx) = channel();
                let (gtx, grx) = channel();
                Player::silent_clock_with(Shared::new(), tx, rx, Arc::clone(session), shared_side(grx), gtx)
            }
        }
    }

    fn silent_clock(
        shared: Arc<Shared>,
        tx: Sender<Cmd>,
        rx: Receiver<Cmd>,
        rate: u32,
        side: Arc<Mutex<Side>>,
        gtx: Sender<Vec<Box<dyn Plugin>>>,
    ) -> Player {
        let s = Arc::new(Session::new("Untitled", soundcraft_time::SampleRate::new(rate).unwrap_or_default()));
        Player::silent_clock_with(shared, tx, rx, s, side, gtx)
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn silent_clock_with(
        shared: Arc<Shared>,
        tx: Sender<Cmd>,
        rx: Receiver<Cmd>,
        session: Arc<Session>,
        side: Arc<Mutex<Side>>,
        gtx: Sender<Vec<Box<dyn Plugin>>>,
    ) -> Player {
        let rate = session.sample_rate.hz();
        // Handed back when the clock stops, like a stream's callback ([`ReturnedOnDrop`]).
        let (back, returned) = mpsc::channel();
        let mut state = ReturnedOnDrop::new(AudioState::new(rx, Arc::clone(&shared), session, f64::from(rate), gtx), back);
        let fault = Arc::new(Fault::default());
        let failed = Arc::clone(&fault);
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let spawn = std::thread::Builder::new().name("soundcraft-clock".into()).spawn(move || {
            let mut buf = vec![0.0f32; 4096];
            let mut last = std::time::Instant::now();
            while !stopped.load(Ordering::Relaxed) {
                let Some(state) = state.state() else { break };
                std::thread::sleep(std::time::Duration::from_millis(10));
                let now = std::time::Instant::now();
                let frames = ((now - last).as_secs_f64() * state.device_rate) as usize;
                last = now;
                let n = (frames * 2).min(buf.len());
                if let Some(b) = buf.get_mut(..n) {
                    let shared = Arc::clone(&state.shared);
                    guarded_block(&failed, &shared, b, |b| state.fill(b, 2));
                }
                if Arc::strong_count(&state.shared) <= 1 {
                    break;
                }
            }
        });
        let clock = match spawn {
            Ok(thread) => Some((stop, thread)),
            Err(e) => {
                log::warn!("clock thread failed: {e}");
                None
            }
        };
        Player {
            keeps_device_rate: false,
            shared,
            asked: asked::Asked::new(&tx),
            fault,
            load: Arc::default(),
            watch: Mutex::new(None),
            tx,
            plays: AtomicU64::new(0),
            side,
            _stream: None,
            skipped_passes: None,
            #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
            sync_output: Mutex::default(),
            #[cfg(all(windows, feature = "asio"))]
            asio_recovery: None,
            late: Mutex::new(None),
            clock,
            returned,
            held: Mutex::new(None),
            #[cfg(all(windows, feature = "asio"))]
            asio_device: None,
            #[cfg(all(windows, feature = "asio"))]
            asio_watch: Mutex::new(None),
            device_name: "No audio device (silent)".into(),
            audio_system: None,
            device_id: String::new(),
            device_rate: rate,
            device_channels: 0,
            channel_names: Vec::new(),
            extras: extra::Extras::default(),
            main_device_channels: 0,
            device_buffer: None,
            device_buffer_range: None,
            device_buffer_running: None,
            silent: true,
            wasapi_mode: None,
            open_error: None,
            exclusive_pace: None,
            opened_input: Mutex::new(None),
        }
    }

    #[cfg(target_arch = "wasm32")]
    fn silent_clock_with(
        shared: Arc<Shared>,
        tx: Sender<Cmd>,
        _rx: Receiver<Cmd>,
        session: Arc<Session>,
        side: Arc<Mutex<Side>>,
        _gtx: Sender<Vec<Box<dyn Plugin>>>,
    ) -> Player {
        Player {
            keeps_device_rate: false,
            shared,
            asked: asked::Asked::new(&tx),
            fault: Arc::default(),
            load: Arc::default(),
            tx,
            plays: AtomicU64::new(0),
            side,
            _stream: None,
            skipped_passes: None,
            clock: None,
            returned: mpsc::channel().1,
            held: Mutex::new(None),
            device_name: "No audio device".into(),
            audio_system: None,
            device_id: String::new(),
            device_rate: session.sample_rate.hz(),
            device_channels: 0,
            channel_names: Vec::new(),
            extras: extra::Extras::default(),
            main_device_channels: 0,
            device_buffer: None,
            device_buffer_range: None,
            device_buffer_running: None,
            silent: true,
            wasapi_mode: None,
            open_error: None,
            exclusive_pace: None,
            opened_input: Mutex::new(None),
        }
    }

    /// Sends a new session snapshot to the audio thread, with freshly created (state-restored,
    /// prepared) instances of any third-party plugin it newly needs: a new plugin, or a state
    /// given to its slot on purpose, which `gens` (the engine's) tells from a live instance's own
    /// state read back. Call on the UI thread.
    pub fn update_session(&self, s: Arc<Session>, gens: &StateGenerations) {
        let _ = self.send_session(s, gens, None, false, &mut |_, read| read());
    }

    /// [`Player::update_session`], with the auditions that changed with it (`Some`). The callback
    /// takes both at once, so it never plays an audition on the slot the old session had (an insert
    /// moved while it is auditioned). False when the output is gone or failed: the player then keeps the instances it
    /// has, so what it says about them ([`Player::state_refused`]) isn't about `s`. On a thread that takes turns
    /// ([`soundcraft_dsp::load_turn`]) it makes one third-party plugin of several, and the next calls make the others
    /// ([`Player::waiting_plugins`]). A plugin made again for a track's new width goes on from its settings of now, which
    /// are read through `read`.
    pub fn update_session_with(&self, s: Arc<Session>, gens: &StateGenerations, auditions: Option<Auditions>, read: ReadState<'_>) -> bool {
        self.send_session(s, gens, auditions, true, read)
    }

    /// Another document is open now: its plugins take over from none of those here.
    pub fn session_replaced(&self) {
        self.side().replaced = true;
    }

    /// The plugins (by id, one per slot) that aren't loaded yet: being tried in a helper process, or waiting for their
    /// turn.
    pub fn waiting_plugins(&self) -> Vec<String> {
        // Nothing takes a plugin any more (see `send_session`).
        if self.output_released() || self.fault.gone.load(Ordering::Relaxed) || self.fault.failed.load(Ordering::Relaxed) {
            return Vec::new();
        }
        let side = self.side();
        side.waiting.iter().filter_map(|k| side.shadow.get(k)).map(|(id, ..)| id.clone()).collect()
    }

    fn send_session(&self, s: Arc<Session>, gens: &StateGenerations, auditions: Option<Auditions>, by_turns: bool, read: ReadState<'_>) -> bool {
        if self.output_released() || self.fault.gone.load(Ordering::Relaxed) || self.fault.failed.load(Ordering::Relaxed) {
            // Nothing would take the snapshot or its instances; they would pile up until the
            // player goes. A reconnect makes a new player for the current session. The editors
            // of plugins removed or replaced meanwhile still go, and the others still learn a
            // new track name.
            let mut side = self.side();
            side.forget_removed(&s);
            side.name_tracks(&s);
            drop(side);
            // The MIDI output worker goes on serving live input (MIDI Thru to external gear)
            // without the audio output: it takes the current session all the same, so that a
            // disarmed track or Options › MIDI Thru switched off ends what is played through.
            #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
            self.sync_output.lock().unwrap_or_else(PoisonError::into_inner).follow_session(&s);
            return false;
        }
        let mut side = self.side();
        side.by_turns = by_turns;
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        {
            side.revision = self.sync_output.lock().unwrap_or_else(PoisonError::into_inner).configure(&s, &self.tx);
        }
        side.publish_session(&self.tx, s, gens, auditions, read)
    }

    /// The third-party plugins that didn't start as the session has them, of those the player was to start since the
    /// last call. One that is inactive in `s`, or on an inactive track or one that plays its render, is among them once it
    /// would play.
    pub fn take_plugin_trouble(&self, s: &Session) -> Vec<((TrackId, usize), PluginTrouble)> {
        self.side().take_trouble(s)
    }

    /// True once cpal has released the stream's callback (the device went away) and the audio
    /// state is back here, kept until the player is dropped.
    fn output_released(&self) -> bool {
        let mut held = self.held.lock().unwrap_or_else(PoisonError::into_inner);
        if held.is_none() {
            *held = self.returned.try_recv().ok();
        }
        held.is_some()
    }

    /// The state generation the live instance in this slot was made for (`None` when it has
    /// none). A state read from it is that generation's: store it with this number
    /// (`mix.insert_state`'s `generation`), so it can't replace a state given to the slot since.
    pub fn state_generation(&self, track: TrackId, slot: usize) -> Option<u64> {
        self.side().generation((track, slot))
    }

    /// Whether this slot's live instance can give its state at all: a plugin without a state
    /// reader (a CLAP plugin without the state extension) never does, so a failed read says nothing.
    pub fn reads_state(&self, track: TrackId, slot: usize) -> bool {
        self.side().states.contains_key(&(track, slot))
    }

    /// Whether this slot's live instance refused its stored state, which saves keep until the plugin has other settings.
    pub fn state_refused(&self, track: TrackId, slot: usize) -> bool {
        self.side().refused.contains_key(&(track, slot))
    }

    /// Whether the player keeps its instance in this slot when it takes a session that needs
    /// `spec` there: `(plugin id, channel count, state generation)` (see
    /// [`soundcraft_mix::instance_specs`]), or `None` for a slot with no instance of that kind.
    /// False when taking that session replaces or drops the instance.
    pub fn holds_instance(&self, track: TrackId, slot: usize, spec: Option<(&str, usize, u64)>) -> bool {
        self.side().holds((track, slot), spec)
    }

    /// Reads the state of every live third-party plugin, for saving the session.
    pub fn capture_states(&self) -> PluginStates {
        self.side().capture_states()
    }

    /// The id of the plugin whose instance is live in this slot, which can be another than the session's until the player
    /// has that session.
    pub fn live_plugin(&self, track: TrackId, slot: usize) -> Option<String> {
        self.side().shadow.get(&(track, slot)).map(|(id, ..)| id.clone())
    }

    /// The plugins with these ids never came back from giving their state: the player doesn't ask them for it by itself
    /// when one is touched on a frozen track. [`Player::capture_states_of`] still does.
    pub fn leave_alone(&self, ids: std::collections::BTreeSet<String>) {
        self.side().left_alone = ids;
    }

    /// As [`Player::capture_states`], also naming the slots whose live instance failed to give
    /// its state (their stored state may be out of date).
    pub fn capture_states_checked(&self) -> (PluginStates, Vec<(TrackId, usize)>) {
        self.side().capture_states_checked()
    }

    /// As [`Player::capture_states_checked`]: a state read while automation holds one of its parameters under a lane
    /// the insert doesn't store has the value the parameter returns to, not the lane's. Where the plugin can't be made
    /// to give that, it gives what the plain read gives. It makes another instance of each such plugin, which can take
    /// a second or more, so it must not run on the window's thread: the app's saves and exports use
    /// [`Player::capture_states_checked`].
    pub fn capture_base_states_checked(&self) -> (PluginStates, Vec<(TrackId, usize)>) {
        self.side().capture_base_states_checked()
    }

    /// The stored values this slot's instance had played with when its state was last read, which
    /// that state then holds (`mix.insert_state`'s `values`).
    pub fn captured_values(&self, track: TrackId, slot: usize) -> Vec<(&'static str, f32)> {
        self.side().captured_values((track, slot))
    }

    /// The plugins that said their state changed since the last call, so the session can keep
    /// changes made only in plugin editors.
    pub fn changed_states(&self) -> Vec<(TrackId, usize)> {
        self.side().changed_states()
    }

    /// The plugins on frozen tracks that someone may have changed and that nobody can change any
    /// more, each once: read their state now. They stay [`Player::touched`]: what was
    /// started in them, like a preset that loads for a while, may still come.
    pub fn take_settled(&self) -> Vec<(TrackId, usize)> {
        self.side().take_settled()
    }

    /// The slots whose live plugins can be asked for their state ([`Player::capture_states_of_checked`]).
    pub fn state_slots(&self) -> Vec<(TrackId, usize)> {
        self.side().state_slots()
    }

    /// Reads the state of the plugins in `slots`.
    pub fn capture_states_of(&self, slots: &[(TrackId, usize)]) -> PluginStates {
        self.side().capture_states_of(slots)
    }

    /// As [`Player::capture_states_of`], also naming the slots whose live instance failed to give its state.
    pub fn capture_states_of_checked(&self, slots: &[(TrackId, usize)]) -> (PluginStates, Vec<(TrackId, usize)>) {
        self.side().capture_states_of_checked(slots)
    }

    /// The parameters someone is moving in an open plugin editor, or let go of since the last call
    /// (see `PluginEditor::gestures`). Call after [`Player::idle`]. Nobody can hold a control of a
    /// closed editor, so whatever its plugin says about one is dropped.
    pub fn gestures(&self) -> Vec<(TrackId, usize, soundcraft_dsp::ParamGesture)> {
        let mut out = Vec::new();
        for (&(t, slot), e) in self.side().editors.iter_mut() {
            let gestures = e.gestures();
            if e.is_open() {
                out.extend(gestures.into_iter().map(|g| (t, slot, g)));
            }
        }
        out
    }

    /// Whether someone may have changed what this slot's instance holds, in its editor or from a
    /// MIDI input. A state it gives otherwise is the one it loaded, maybe written differently.
    pub fn touched(&self, track: TrackId, slot: usize) -> bool {
        self.side().touched.contains(&(track, slot))
    }

    /// The states plugins on frozen tracks had just before they were first touched, and right after
    /// their window opened, each once.
    pub fn take_untouched_states(&self) -> PluginStates {
        self.side().take_untouched()
    }

    /// Call when the session has just taken every plugin's state but the `unread` ones, to freeze
    /// what `tracks` play: their editors that are closed no longer count for [`Player::touched`].
    pub fn forget_touched(&self, tracks: &[TrackId], unread: &[(TrackId, usize)]) {
        self.side().forget_touched(tracks, unread);
    }

    /// Passes on the commands that found no room because the device stood still, as far as there is room now.
    /// [`Player::idle`] does it too: this is for who waits for the callback's answer without calling that.
    pub fn send_waiting(&self) {
        self.tx.flush();
    }

    /// Per-UI-frame housekeeping: drops retired instances and services hosted plugins and their
    /// editors (a hosted plugin's new latency is found here, a CLAP plugin's after a restart). Returns
    /// the parameter edits made in open editors since the last call.
    pub fn idle(&self) -> Vec<EditorEdit> {
        self.send_waiting();
        let mut side = self.side();
        side.collect_garbage();
        side.playing = self.shared.playing.load(Ordering::Relaxed);
        side.service_windows();
        side.editor_edits()
    }

    /// Gives every open editor window its turn, where [`Self::idle`] leaves some for the next frame.
    /// For just before the last [`Self::idle`] that counts, as when the instances are about to be
    /// replaced; not for every frame, since slow windows hold SoundCraft up meanwhile.
    pub fn service_every_window(&self) {
        self.side().service_every_window();
    }

    /// Whether any plugin needs [`Player::idle`], with or without an editor.
    pub fn has_hosted_plugins(&self) -> bool {
        !self.side().editors.is_empty()
    }

    /// True when the plugin in this slot has an editor window. Handles without one (some
    /// hosted plugins) stay in the map so text can be read and the plugin serviced, and do not count.
    pub fn has_editor(&self, track: TrackId, slot: usize) -> bool {
        self.side().editors.get(&(track, slot)).is_some_and(|editor| editor.has_window())
    }

    /// Gives a slot this editor in place of its instance's own, for tests driving a fake one (an
    /// editor that can't open here, say). Main thread only.
    #[doc(hidden)]
    pub fn set_editor(&self, track: TrackId, slot: usize, editor: Box<dyn PluginEditor>) {
        self.side().add_editor((track, slot), editor);
    }

    /// Gives a slot this state reader in place of its instance's own, for tests driving a fake one
    /// (a plugin that can't give its state now, say). Main thread only.
    #[doc(hidden)]
    pub fn set_state_reader(&self, track: TrackId, slot: usize, reader: Box<dyn PluginStateReader>) {
        self.side().states.insert((track, slot), reader);
    }

    #[doc(hidden)]
    pub fn set_state_refused(&self, track: TrackId, slot: usize) {
        self.side().refused.insert((track, slot), callback::Refused::Unopened(Vec::new()));
    }

    /// Makes the output count as failed, as when its callback panicked, for tests of what the app does then.
    #[doc(hidden)]
    pub fn fail_output(&self) {
        self.fault.failed.store(true, Ordering::Relaxed);
    }

    /// Opens the plugin's own editor window. Main thread only.
    pub fn open_editor(&self, track: TrackId, slot: usize) -> Result<(), String> {
        self.side().open_editor((track, slot))
    }

    /// Where the plugin's own editor goes (see `PluginEditor::dock`). Main thread only.
    pub fn dock_editor(&self, track: TrackId, slot: usize, dock: Option<&soundcraft_dsp::Dock>) {
        if let Some(e) = self.side().editors.get_mut(&(track, slot)) {
            e.dock(dock);
        }
    }

    /// The open editor's size inside SoundCraft's window (see `PluginEditor::docked`). Main thread only.
    pub fn docked_editor(&self, track: TrackId, slot: usize) -> Option<soundcraft_dsp::Docked> {
        self.side().editors.get(&(track, slot)).filter(|e| e.is_open())?.docked()
    }

    /// Offers the docked editor another size. Main thread only.
    pub fn resize_docked_editor(&self, track: TrackId, slot: usize, width: u32, height: u32) {
        if let Some(e) = self.side().editors.get_mut(&(track, slot)) {
            e.resize_docked(width, height);
        }
    }

    /// Why the plugin's own editor didn't open when last asked to; `None` once it opens.
    pub fn editor_error(&self, track: TrackId, slot: usize) -> Option<String> {
        self.side().editor_errors.get(&(track, slot)).cloned()
    }

    pub fn close_editor(&self, track: TrackId, slot: usize) {
        self.side().close_editor((track, slot));
    }

    /// Closes every plugin editor window (main thread). Call before replacing the player: its
    /// instances may be dropped on the audio thread, where editor windows cannot be closed.
    pub fn close_editors(&self) {
        let mut side = self.side();
        for key in side.editors.keys().copied().collect::<Vec<_>>() {
            side.close_editor(key);
        }
    }

    pub fn editor_open(&self, track: TrackId, slot: usize) -> bool {
        self.side().editors.get(&(track, slot)).is_some_and(|e| e.is_open())
    }

    /// Hides the open editor windows while SoundCraft asks something, or brings them back (see
    /// `PluginEditor::set_aside`). Main thread only.
    pub fn set_editors_aside(&self, aside: bool) {
        for e in self.side().editors.values_mut() {
            e.set_aside(aside);
        }
    }

    pub fn any_editor_open(&self) -> bool {
        self.side().editors.values().any(|e| e.is_open())
    }

    /// The slots whose plugin has its window open.
    pub fn open_editors(&self) -> Vec<(TrackId, usize)> {
        self.side().editors.iter().filter(|(_, e)| e.is_open()).map(|(&k, _)| k).collect()
    }

    /// The pixels of `plugin`'s open editor window in that slot, for its thumbnail. Main thread only.
    /// An error says why not (no editor open, a window SoundCraft can't read, an unsupported system,
    /// or a slot whose plugin was replaced and whose new instance isn't loaded yet).
    pub fn capture_editor(&self, track: TrackId, slot: usize, plugin: &str) -> Result<soundcraft_dsp::EditorImage, String> {
        self.side().capture((track, slot), plugin)
    }

    /// Shows a parameter change made elsewhere in the plugin's open editor. False when there is
    /// no editor, or it can't show a value the host gives it (`PluginEditor::shows_host_values`).
    pub fn editor_set_param(&self, track: TrackId, slot: usize, id: &str, value: f32) -> bool {
        self.side().editor_set_param((track, slot), id, value)
    }

    /// Gives the plugin in this slot its own value of a parameter back, once Undo or Redo took the
    /// stored one out of the session: the plugin may have it from its window or our sliders already,
    /// while the audio thread never saw it stored.
    pub fn give_own_param(&self, track: TrackId, slot: usize, id: &'static str) {
        let gone = self.output_released() || self.fault.gone.load(Ordering::Relaxed) || self.fault.failed.load(Ordering::Relaxed);
        let mut side = self.side();
        if gone && let Some(generation) = side.generation((track, slot)) {
            // Nothing takes it any more: the plugin of the next player gets it.
            side.own_before.owed.push((track, slot, generation, id));
            return;
        }
        side.seal_publication();
        let _ = self.tx.send(Cmd::GiveOwn(track, slot, id));
    }

    /// As [`Player::editor_set_param`], for a value Undo or Redo brought back: other values the plugin
    /// reports because of it don't count as edits.
    pub fn editor_show_param(&self, track: TrackId, slot: usize, id: &str, value: f32) -> bool {
        self.side().editor_show_param((track, slot), id, value)
    }

    /// Whether the plugin in this slot has an editor that shows the values it is given.
    pub fn editor_shows_values(&self, track: TrackId, slot: usize) -> bool {
        self.side().editors.get(&(track, slot)).is_some_and(|e| e.shows_host_values())
    }

    /// Sends the plugin in this slot the session's value of a parameter again, in case it changed it
    /// by itself: the audio thread sends only values that changed in the session.
    pub fn resend_param(&self, track: TrackId, slot: usize, id: &'static str) {
        if !self.output_released() {
            let _ = self.tx.send(Cmd::ResendParam(track, slot, id));
        }
    }

    /// Tells the player that a value of the plugin in this slot was just set in SoundCraft's own panel,
    /// so the others it moves count as edits. [`Player::editor_set_param`] does this by itself.
    pub fn value_set(&self, track: TrackId, slot: usize) {
        self.side().value_set((track, slot));
    }

    /// Passes an edit made in the plugin's window on to its live instance (`PluginEditor::pass_on`).
    pub fn editor_pass_on(&self, track: TrackId, slot: usize, id: &str, value: f32) {
        if let Some(e) = self.side().editors.get_mut(&(track, slot)) {
            e.pass_on(id, value);
        }
    }

    /// The plugin's own text for a parameter value when SoundCraft's format would be wrong for it
    /// (see `PluginEditor::value_text`). Main thread only.
    pub fn editor_value_text(&self, track: TrackId, slot: usize, id: &str, value: f32) -> Option<String> {
        self.side().editors.get_mut(&(track, slot))?.value_text(id, value)
    }

    /// A parameter's value in the live plugin, as its editor handle reads it (`None` for a built-in
    /// plugin, which has none). Main thread only.
    pub fn editor_param(&self, track: TrackId, slot: usize, id: &str) -> Option<f32> {
        self.side().editors.get(&(track, slot))?.param(id)
    }

    pub fn restore_sync_output_ids(&self, ids: &BTreeMap<String, String>) {
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        self.sync_output.lock().unwrap_or_else(PoisonError::into_inner).restore_port_ids(ids);
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        let _ = ids;
    }

    pub fn take_opened_sync_output_ids(&self) -> Option<BTreeMap<String, String>> {
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        return self.sync_output.lock().unwrap_or_else(PoisonError::into_inner).opened_port_ids();
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        None
    }

    /// The MIDI output ports that MIDI and instrument tracks play their clips to (each track's
    /// port and channel are in the session, `soundcraft_model::MidiOutput`). `compensate` delays
    /// them by the audio output latency and the mixer's plug-in delay, so the notes sound with
    /// the audio. Whether the worker accepted them: a transient startup failure can be retried.
    pub fn try_set_midi_note_outputs(&self, ports: Vec<String>, compensate: bool) -> bool {
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        {
            let ports = ports.into_iter().map(|name| (name, 0)).collect();
            self.sync_output.lock().unwrap_or_else(PoisonError::into_inner).set_routes(
                sync_output::RouteKind::Notes,
                ports,
                compensate,
                track_midi::TrackMidi::boxed,
            )
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        {
            let _ = compensate;
            ports.is_empty()
        }
    }

    /// All MIDI Notes Off on the MIDI output ports: a Note-Off for every note the tracks hold,
    /// then, on every channel, sustain pedal up, All Notes Off and All Sound Off. Returns the
    /// number of connected ports.
    pub fn midi_output_panic(&self) -> usize {
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        {
            self.sync_output.lock().unwrap_or_else(PoisonError::into_inner).panic(track_midi::panic_messages)
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        {
            0
        }
    }

    pub fn midi_sync_status(&self) -> MidiSyncStatus {
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        {
            self.sync_output.lock().unwrap_or_else(PoisonError::into_inner).status()
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        {
            MidiSyncStatus::default()
        }
    }

    /// Whether the audio device has reported no output timing since it was opened. Compensated
    /// MIDI output cannot be timed then; the UI sends it uncompensated instead, as with the silent
    /// clock.
    pub fn output_timing_unknown(&self) -> bool {
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        {
            self.sync_output.lock().unwrap_or_else(PoisonError::into_inner).timing_unknown()
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        {
            false
        }
    }

    /// An unusable output timestamp affecting a configured, latency-compensated MIDI destination.
    pub fn output_timing_issue(&self) -> Option<OutputTimingIssue> {
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        {
            self.sync_output.lock().unwrap_or_else(PoisonError::into_inner).timing_issue()
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        {
            None
        }
    }

    /// Current MIDI output errors: every failing destination joined with `"; "`, or a worker
    /// startup error.
    pub fn midi_output_error(&self) -> Option<String> {
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        {
            self.sync_output.lock().unwrap_or_else(PoisonError::into_inner).trouble()
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        {
            None
        }
    }

    /// Send Play, Stop or Locate with `send`, which says whether the callback will get it. The MIDI
    /// outputs then look out for what the callback does with it. Call it with `side` locked.
    fn send_transport(&self, stop: bool, send: impl FnOnce() -> bool) {
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        self.sync_output.lock().unwrap_or_else(PoisonError::into_inner).send_transport(stop, send);
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        let _ = (stop, send());
    }

    /// Start playback at `from`, stopping at `end`, or looping `looped`. Like [`Player::stop`], it
    /// resets the instruments and cancels the auditions sent before it, and it ends a preview.
    /// Returns false, and does nothing, while the output is [lost](Player::lost): nothing would
    /// advance the playhead.
    pub fn play(&self, from: Samples, end: Option<Samples>, looped: Option<Range>) -> bool {
        self.play_numbered(from, end, looped).is_some()
    }

    /// [`Player::play`], returning the number of this Play: once the audio thread has applied it,
    /// a mark with that number follows what was played before it in the queue for Retrospective
    /// Record ([`midi::RetroMidi::PLAY`]). None, and nothing done, while the output is lost.
    pub fn play_numbered(&self, from: Samples, end: Option<Samples>, looped: Option<Range>) -> Option<u64> {
        if self.lost() {
            return None;
        }
        // A stream still slow from an earlier Play is reported again, and stopped.
        self.fault.playing_again();
        self.stop_preview();
        let mut side = self.side();
        side.seal_publication();
        let _ = self.tx.send(Cmd::CutAuditions(self.shared.audition.cut()));
        let id = self.plays.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        self.send_transport(false, || self.asked.ask(&self.tx, Some(true), Some(from), Cmd::Play { id, from, end, looped }));
        Some(id)
    }

    /// Silent callback clock with a known device latency for recording tests.
    #[doc(hidden)]
    #[cfg(not(target_arch = "wasm32"))]
    pub fn latent_for_tests(session: Arc<Session>, latency: std::time::Duration) -> Player {
        let (tx, rx) = channel();
        let (gtx, grx) = channel();
        let side = Arc::new(Mutex::new(Side::new(session.sample_rate.as_f64() as f32, grx)));
        let shared = Shared::new();
        shared.output_latency.observe(Some(latency), 480, session.sample_rate.hz());
        Player::silent_clock_with(shared, tx, rx, session, side, gtx)
    }

    /// A player on the silent clock whose output `name` is already lost (or, with `stalled`, has
    /// reported that it stopped asking for audio), for tests of what the UI refuses on such an
    /// output. Not for use outside tests.
    #[doc(hidden)]
    #[cfg(not(target_arch = "wasm32"))]
    pub fn lost_for_tests(session: Arc<Session>, name: &str, stalled: bool) -> Player {
        let (tx, rx) = channel();
        let (gtx, grx) = channel();
        let side = Arc::new(Mutex::new(Side::new(session.sample_rate.as_f64() as f32, grx)));
        let mut p = Player::silent_clock_with(Shared::new(), tx, rx, session, side, gtx);
        p.device_name = name.into();
        p.silent = false;
        if stalled {
            let _ = p.fault.trouble(Some(OutputTrouble::Stalled));
        } else {
            p.fault.gone.store(true, Ordering::Relaxed);
        }
        p
    }

    /// Ends the silent clock thread, if it runs, so that nothing takes the queued auditions out
    /// any more: for tests that fill the audition queue and need it to stay full. The player keeps
    /// the audio state, so its commands still go somewhere. Not for use outside tests.
    #[doc(hidden)]
    #[cfg(not(target_arch = "wasm32"))]
    pub fn stop_clock_for_tests(&mut self) {
        if let Some((stop, thread)) = self.clock.take() {
            stop.store(true, Ordering::Relaxed);
            let _ = thread.join();
        }
    }

    /// True while the output cannot play until the device is reopened: its stream was lost, the
    /// device stopped asking for audio, or the engine hit an internal error. Unlike
    /// [`Player::trouble`], it keeps answering after the problem has been reported.
    pub fn lost(&self) -> bool {
        self.fault.lost()
    }

    /// Feed a recorder's live input into the mix for input monitoring. Low Latency Monitoring leaves it
    /// to the interface when [`Player::shares_interface`] says so.
    pub fn set_input(&self, recorder: &record::Recorder) {
        let direct = self.shares_interface(recorder);
        self.side().send_input(&self.tx, Arc::clone(&recorder.monitor), direct);
    }

    /// Whether the interface `recorder` captures from is known to be the one that plays, so that its
    /// own monitor mix, where it has one, can be heard beside the session.
    pub fn shares_interface(&self, recorder: &record::Recorder) -> bool {
        !self.silent
            && self.shared.one_device.load(Ordering::Relaxed)
            && devices::one_clock((&self.device_name, &self.device_id), (&recorder.device_name, &recorder.device_id))
    }

    /// [`Self::play`] for a record pass that Wait for Note started: the MIDI event that arrived
    /// at `at` ([`midi::MidiFeed::waited_event`]) is at `from`. The playhead starts as far past
    /// `from` as the time since then plus the output latency ([`Self::heard_lag`]), so what the
    /// player hears and what was played after that event keep their places relative to it, and
    /// the events that arrived before this command are written into the take at their places from
    /// `from` on. Recording has to be on already. Unlike [`Self::play`] it does not reset the
    /// instruments: the key that started the pass is still down. Returns the number of this Play
    /// ([`Self::play_numbered`]); None, and nothing done, while the output is [lost](Player::lost).
    pub fn play_from_event(&self, from: Samples, end: Option<Samples>, looped: Option<Range>, at: i64) -> Option<u64> {
        if self.lost() {
            return None;
        }
        // A stream still slow from an earlier Play is reported again, and stopped.
        self.fault.playing_again();
        self.stop_preview();
        let mut side = self.side();
        side.seal_publication();
        self.shared.event_start.store(i64::MIN, Ordering::Relaxed);
        let _ = self.tx.send(Cmd::CutAuditions(self.shared.audition.cut()));
        let id = self.plays.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        self.send_transport(false, || self.asked.ask(&self.tx, Some(true), Some(from), Cmd::PlayFromEvent { id, from, end, looped, at }));
        Some(id)
    }

    /// Play MIDI devices through record-enabled and input-monitored MIDI and instrument tracks.
    /// Its input also goes out on the MIDI output of those tracks (MIDI Thru).
    pub fn set_midi(&self, feed: Arc<midi::MidiFeed>) {
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        self.sync_output.lock().unwrap_or_else(PoisonError::into_inner).set_feed(feed.clone());
        self.side().send_midi(&self.tx, feed);
    }

    /// Sound or release a note on `track`'s instrument, whether or not the track is
    /// record-enabled or monitored (the editor's piano keys and frets). The callback plays it at
    /// its next block, also while the transport is stopped. False when the queue was full: the
    /// note is dropped, and every auditioned note is released at the next block, as the dropped
    /// one may have been a release. With the silent clock (no device) nothing is heard.
    pub fn audition(&self, track: TrackId, event: soundcraft_mix::AuditionEvent) -> bool {
        self.shared.audition.push(soundcraft_mix::Audition { track, event })
    }

    /// Listen to a file that is not in the session, from second `at` of it on: `open` opens it, on a thread of its own, and
    /// gives up once [`Wanted`] says no. It is added to the device's output as it is, past the
    /// session's mix, and replaces the preview under way. A Play or Stop ends it.
    pub fn preview<F>(&self, at: f64, open: F) -> Result<(), String>
    where
        F: FnOnce(Wanted) -> Result<PreviewFile, String> + Send + 'static,
    {
        preview::start(&self.shared.preview, self.device_rate, at, open)
    }

    /// How previews sound from here on, also the one under way: their level, as a factor, and
    /// whether a file starts over at its end.
    pub fn set_preview(&self, gain: f32, looped: bool) {
        self.shared.preview.set(gain, looped);
    }

    pub fn stop_preview(&self) {
        self.shared.preview.stop();
    }

    /// How the preview stands: `None` without one, and once it was stopped or has played to its end.
    pub fn preview_status(&self) -> Option<PreviewStatus> {
        self.shared.preview.status()
    }

    /// Why the last preview could not be played, or not to its end; told once.
    pub fn take_preview_error(&self) -> Option<String> {
        self.shared.preview.take_error()
    }

    /// Switch recording on or off. A record pass begun here gets its record stamp from the first
    /// output callback that plays after it (see [`Player::record_start_heard`]).
    pub fn set_recording(&self, on: bool) {
        if on {
            self.shared.heard.begin_record();
        }
        let mut side = self.side();
        side.seal_publication();
        let _ = self.tx.send(Cmd::Recording(on, 0));
    }

    /// Switch recording on for a pass that records MIDI only: the record-enabled audio tracks are
    /// not recorded, so they keep playing their clips instead of hearing their input.
    pub fn set_recording_midi_only(&self) {
        self.shared.heard.begin_record();
        let mut side = self.side();
        side.seal_publication();
        let _ = self.tx.send(Cmd::MidiOnlyPass);
        let _ = self.tx.send(Cmd::Recording(true, 0));
    }

    /// Switch recording off at the end of record pass `pass` ([`midi::MidiFeed::end_pass`]). The
    /// audio thread answers on the feed once the MIDI played up to here is written down
    /// ([`midi::MidiFeed::captured`]).
    pub fn end_recording(&self, pass: u64) {
        let mut side = self.side();
        side.seal_publication();
        let _ = self.tx.send(Cmd::Recording(false, pass));
    }

    /// The range the recording under way punches into (after [`Player::set_recording`], which
    /// clears it, and before Play): record-armed tracks play their clips through the pre- and
    /// post-roll and, inside it, hear their input with Options > Monitor Input on Record-Enabled
    /// Tracks on, or nothing with it off. A selected bus take keeps the pre-roll and ends
    /// at punch-out. An open-ended pass or a loop keeps recording.
    pub fn set_punch(&self, punch: Option<Range>) {
        self.set_recording_punch(punch, false);
    }

    /// A selected MIDI pass also waits for the last punched frames to reach the output.
    pub fn set_recording_punch(&self, punch: Option<Range>, midi: bool) {
        let mut side = self.side();
        side.seal_publication();
        let _ = self.tx.send(Cmd::Punch(punch, midi));
    }

    /// The takes of busses ([`record::Recorder::of_bus`]) that the next record pass fills, armed; none
    /// lets go of the last pass's. Call it before [`Player::set_recording`]. They start at `start` on the
    /// timeline, or without one where the next Play does. Each lines up with the tracks its bus was made
    /// from, however late delay compensation makes the bus; a pass that ends by itself plays on for
    /// that long, so that a take reaches the end too.
    pub fn record_busses(&self, takes: &[record::Recorder], start: Option<Samples>) {
        let taps = takes.iter().filter_map(|take| take.tap(start)).collect();
        self.side().give_busses(&self.tx, taps);
    }

    /// Stop. Auditions sent before this never sound after it, even when they reach the audio
    /// thread in the same callback as the Stop. A preview ends too.
    pub fn stop(&self) {
        self.stop_preview();
        let mut side = self.side();
        side.seal_publication();
        let _ = self.tx.send(Cmd::CutAuditions(self.shared.audition.cut()));
        self.send_transport(true, || self.asked.ask(&self.tx, Some(false), None, Cmd::Stop));
        // Held callbacks read the Play and the Stop together, whatever the time between them.
        self.shared.held.store(false, Ordering::Release);
    }

    /// For tests of a Stop that reaches the audio thread in the callback that reads the Play
    /// before it: a flag that, once set, keeps the callbacks from reading anything until
    /// [`Player::stop`] has sent its Stop. Not for use outside tests.
    #[doc(hidden)]
    pub fn hold_callbacks_until_stop_for_tests(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.shared.held)
    }

    /// Hold `a` over the instances it names (see [`soundcraft_mix::BandAudition`]) until the next
    /// call; the session is not touched.
    pub fn set_auditions(&self, a: Auditions) {
        let mut side = self.side();
        side.seal_publication();
        let _ = self.tx.send(Cmd::Auditions(a));
    }

    /// Measure the level before and after these inserts of `track`, one bit per slot, until the next call for it;
    /// 0 stops it (see [`MixEngine::watch_inserts`]). The readings come with the meters
    /// ([`soundcraft_mix::StripMeter::insert_levels`]).
    pub fn watch_inserts(&self, track: TrackId, slots: u32) {
        let _ = self.tx.send(Cmd::WatchInserts(track, slots));
    }

    /// Start the loudness measurement of the main mix ([`MeterSnapshot::loudness`]) again from
    /// nothing: the integrated loudness, the highest momentary loudness and the true peak
    /// otherwise build up across stops and locates.
    pub fn reset_loudness(&self) {
        let mut side = self.side();
        side.seal_publication();
        self.shared.meters.lock().unwrap_or_else(PoisonError::into_inner).loudness_resets_asked += 1;
        let _ = self.tx.send(Cmd::ResetLoudness);
    }

    /// Move to `at`. Like [`Player::stop`], it cancels the auditions sent before it.
    pub fn locate(&self, at: Samples) {
        let mut side = self.side();
        side.seal_publication();
        let _ = self.tx.send(Cmd::CutAuditions(self.shared.audition.cut()));
        self.send_transport(false, || self.asked.ask(&self.tx, None, Some(at), Cmd::Locate(at)));
    }

    /// How many Plays, Stops and Locates have cancelled the auditions before them: when it changes
    /// while auditions wait to be sent ([`Player::audition`]), one of them went out after
    /// they were asked for, and they are not to sound.
    pub fn audition_cuts(&self) -> u64 {
        self.shared.audition.cuts()
    }

    pub fn set_speed(&self, speed: f32) {
        let v = if speed.is_finite() { (speed.clamp(0.1, 4.0) * 1000.0) as u32 } else { 1000 };
        // Release: the callback that renders at this speed also sees what was sent before it,
        // so a Stop sent first stops that callback before it publishes a stamp at this speed.
        self.shared.speed.store(v, Ordering::Release);
    }

    /// Playback rate last requested, 1.0 at full speed.
    pub fn speed(&self) -> f32 {
        self.shared.speed.load(Ordering::Relaxed) as f32 / 1000.0
    }

    /// Where the playhead is: where it was asked to go, until the audio callback has taken that.
    pub fn position(&self) -> Samples {
        self.asked.position().unwrap_or_else(|| self.shared.position.load(Ordering::Relaxed))
    }

    /// How far past `from` the audio engine started the playhead of the last
    /// [`Self::play_from_event`] (the time from the event to the block it started in, plus the
    /// output latency), once it has.
    pub fn event_start(&self) -> Option<Samples> {
        Some(self.shared.event_start.load(Ordering::Relaxed)).filter(|s| *s != i64::MIN)
    }

    /// Whether the transport plays, or was asked to, while the audio callback has not taken that yet.
    pub fn is_playing(&self) -> bool {
        // A failed engine takes no command any more.
        !self.fault.failed.load(Ordering::Relaxed) && self.asked.playing().unwrap_or_else(|| self.shared.playing.load(Ordering::Relaxed))
    }

    /// The output device's clock and rate, for takes to keep in time with
    /// ([`record::Recorder::follow`]). `None` without an output device, and when the input
    /// is known to run on the same clock: there is no drift then, and the take stays as it came.
    /// Where that can't be told, a take is followed: late callbacks can move it by a few ms for a
    /// while, but left alone it could slide away without end.
    pub fn output_clock(&self, input: &record::Recorder) -> Option<(Arc<drift::FrameClock>, u32)> {
        (!self.silent && !self.shares_interface(input)).then(|| (Arc::clone(&self.shared.output_latency.clock), self.device_rate))
    }

    /// The output latency the audio backend reports: from an output callback to when its first
    /// frame is heard. `None` for the silent clock and WASAPI (see [`latency::report_of`]) and
    /// before the stream reported one. The last callback's report, for timing: kept after the
    /// stream was marked lost, as the stamps keep it (see [`latency::ReportedLatency::last_report`]);
    /// the window shows [`Player::recent_output_latency`].
    pub fn output_latency(&self) -> Option<std::time::Duration> {
        self.shared.output_latency.last_report()
    }

    /// How long a punch's input keeps taking in after the punch-out for the main mix's delay
    /// compensation (zero with compensation off), at the session's `rate`: the longer of what
    /// the latest output callback's stamp included and what the stamp of `record_start` did, the
    /// latest record pass's start, each at the transport speed it rendered at (see
    /// [`latency::HeardStamps::punch_compensation`]).
    pub fn punch_compensation(&self, record_start: Samples, rate: f64) -> std::time::Duration {
        self.shared.heard.punch_compensation(record_start as f64, rate)
    }

    /// When the session sample `sample` was (or will be) heard at the output, at the session's
    /// `rate`: exact for the first sample of the latest Play, projected from the latest output
    /// callback otherwise. With it, the transport speed of the stamp it comes from, read in the
    /// same look (stamps are published only while playing, so a Stop that puts the speed back
    /// leaves the speed a pass played). `None` until an output callback with a device has run.
    pub fn heard_at(&self, sample: Samples, rate: f64) -> Option<(latency::Moment, f64)> {
        self.shared.heard.heard_at(sample as f64, rate)
    }

    /// When the record start `sample` of the latest record pass was heard, at the session's `rate`,
    /// in the round of the loop played then that pass began in, and the speed then: from the
    /// moment latched as the pass began, not from a later callback. `None` until that moment is
    /// published.
    pub fn record_start_heard(&self, sample: Samples, rate: f64) -> Option<(latency::Moment, f64)> {
        self.shared.heard.record_start_heard(sample as f64, rate)
    }

    /// When the record start `sample` of the latest record pass was heard, at the session's `rate`,
    /// to place the take whose first sample was `captured`: the moment latched as the pass began
    /// ([`Player::record_start_heard`], in the round it began in), which a PlayFrom, a Locate or
    /// a loop round since does not move; projected only while there is none yet, then in the
    /// round of `looped` nearest `captured` (see [`latency::HeardStamps::take_start_heard`]).
    /// With it, the output latency that moment includes (`None`: the stream had reported none).
    pub fn take_start_heard(
        &self,
        sample: Samples,
        rate: f64,
        looped: Option<Range>,
        captured: Option<latency::Moment>,
        input_latency: Option<std::time::Duration>,
    ) -> Option<(latency::Moment, Option<std::time::Duration>)> {
        self.shared.heard.take_start_heard(sample as f64, rate, looped.map(|l| l.len() as f64), captured, input_latency)
    }

    /// The latest record pass's record stamp, and the stamp the record start of a take first
    /// `captured` with `input_latency` is projected from at the session `rate` (see
    /// [`Player::take_start_heard`]).
    pub fn take_start_stamps(
        &self,
        captured: Option<latency::Moment>,
        input_latency: Option<std::time::Duration>,
        rate: f64,
    ) -> Option<(latency::Heard, latency::Heard)> {
        self.shared.heard.take_start_stamps(captured, input_latency, rate)
    }

    /// The main mix's delay compensation, in session samples, that the stamp of the record start
    /// `sample` included (see [`latency::HeardStamps::take_start_compensation`]): what is heard
    /// is that much later than rendered, whether or not the devices report their latency.
    pub fn take_start_compensation(&self, sample: Samples, rate: f64) -> Samples {
        Samples::try_from(self.shared.heard.take_start_compensation(sample as f64, rate)).unwrap_or(0)
    }

    /// The typical full-period output latency reported over the last half to one second of audio,
    /// for display: a backend's report can vary from one callback to the next (see [`latency`]).
    pub fn recent_output_latency(&self) -> Option<std::time::Duration> {
        self.shared.output_latency.recent()
    }

    /// How far behind the audio engine's playhead the player hears, in session frames at
    /// `rate` Hz and the transport speed: the output latency the stream reports, 0 while none is
    /// reported. A record pass places MIDI by the heard playhead (see `AudioState::capture_midi`).
    pub fn heard_lag(&self, rate: u32) -> Samples {
        self.shared.output_latency.last_report().map_or(0, |l| (l.as_secs_f64() * f64::from(rate) * f64::from(self.speed())).round() as Samples)
    }

    /// Whether a device callback has read MIDI through the heard end of the selected punch.
    /// The published position is already at the next buffer, whose input has yet to arrive.
    pub fn midi_punch_read(&self) -> bool {
        self.asked.position().is_none() && self.shared.heard.midi_punch_read.load(Ordering::Acquire)
    }

    /// The outputs of each instrument that reports several, with the plugin's names for them: what the input menu offers.
    /// Empty until such an instrument has loaded.
    pub fn instrument_outs(&self) -> Vec<(TrackId, Vec<soundcraft_dsp::OutputBus>)> {
        self.side().instrument_outs().to_vec()
    }

    /// A copy of the meters accumulated since the last [`Player::take_meters`], leaving them in
    /// place (for inspection; the UI takes them instead).
    pub fn meters(&self) -> MeterSnapshot {
        self.shared.meters.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// The loudness of the main mix as of the latest block played ([`MeterSnapshot::loudness`]),
    /// without taking the meters. Right after [`Player::reset_loudness`] it is nothing measured,
    /// also before the audio callback has run again.
    pub fn loudness(&self) -> Loudness {
        self.shared.meters.lock().unwrap_or_else(PoisonError::into_inner).shown_loudness()
    }

    /// Take the meters accumulated since the last call into reusable UI storage and start a new
    /// period: `out` gets the highest peak of every block rendered in between. If no block was
    /// rendered since (a large device buffer renders several blocks per callback), `out` keeps
    /// the previous values rather than dropping to silence, and the call returns `false`: when
    /// that goes on for longer than any device buffer lasts, the device has stopped calling back
    /// and the reader should clear the readings ([`MeterSnapshot::clear_levels`]). Call it from
    /// one place only (two readers would split the peaks between them). Once track/channel
    /// counts are stable this performs no allocation. The audio thread only ever `try_lock`s, so
    /// holding the lock here never blocks it; blocks rendered meanwhile reach the next call.
    pub fn take_meters(&self, out: &mut MeterSnapshot) -> bool {
        let mut source = self.shared.meters.lock().unwrap_or_else(PoisonError::into_inner);
        take_meter_snapshot(&mut source, out)
    }

    /// Live parameter text and values for the engine. The handle shares this player's UI-thread
    /// bookkeeping; each call locks it only for that call.
    pub fn live_plugins(&self) -> Box<dyn LivePlugins> {
        Box::new(PlayerLive { side: Arc::clone(&self.side) })
    }
}

/// Forwards [`LivePlugins`] to the editor handles in [`Side`].
struct PlayerLive {
    side: Arc<Mutex<Side>>,
}

impl PlayerLive {
    fn side(&self) -> std::sync::MutexGuard<'_, Side> {
        self.side.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Side {
    /// The editor handle of `at`, only when that slot's created instance is `at.plugin`. The
    /// caller holds the lock for the check and the call that follows, so they see the same slot.
    fn live_editor(&mut self, at: LiveSlot<'_>) -> Option<&mut (dyn PluginEditor + 'static)> {
        let key = (at.track, at.slot);
        let (id, _, created) = self.shadow.get(&key)?;
        if !created || id != at.plugin {
            return None;
        }
        self.editors.get_mut(&key).map(|editor| &mut **editor)
    }
}

impl LivePlugins for PlayerLive {
    fn plugin_id(&mut self, track: TrackId, slot: usize) -> Option<String> {
        let side = self.side();
        let (id, _, created) = side.shadow.get(&(track, slot))?;
        if !created || !side.editors.contains_key(&(track, slot)) {
            return None;
        }
        Some(id.clone())
    }

    fn value_text(&mut self, at: LiveSlot<'_>, id: &str, value: f32) -> Option<String> {
        self.side().live_editor(at)?.value_text(id, value)
    }

    fn value_from_text(&mut self, at: LiveSlot<'_>, id: &str, text: &str) -> Option<f32> {
        self.side().live_editor(at)?.value_from_text(id, text)
    }

    fn value(&mut self, at: LiveSlot<'_>, id: &str) -> Option<f32> {
        self.side().live_editor(at)?.param(id)
    }
}

/// What [`open_input_first`] found: the output device to open on, the input opened on it (if it
/// opened), and what the output's open need not do again.
struct InputFirst {
    device: cpal::Device,
    input: Option<record::Recorder>,
    /// The output's configuration as read before the device was switched to its rate (see
    /// [`settle_output_rate`]), with the buffer size a throwaway stream of that switch read: read
    /// again afterwards it would list the device's new default rate as the fallback, and the
    /// output's open would wait for the switch a second time. `None` when it was not read.
    configured: Option<Configured>,
}

/// An output device's configuration ([`output_config`]) and the buffer size a rate switch's
/// throwaway stream read (see [`settle_output_rate`]).
type Configured = (Vec<stream::OutputConfig>, Option<stream::OutputConfig>, String, Option<Option<u32>>);

/// On Core Audio, switch `device` to the rate of the first configuration `picked` before any
/// stream that stays open is built on it, and wait for the device's late report of the switch (see
/// [`settle_rate_switch`]): a stream built before that report ends on it. `read` gets the buffer
/// size the throwaway read. Other audio systems build nothing.
fn settle_output_rate(device: &cpal::Device, picked: &[stream::OutputConfig], name: &str, read: &std::cell::Cell<Option<Option<u32>>>) {
    use cpal::traits::DeviceTrait;
    let Some((config, format, _)) = picked.first().copied() else { return };
    let current = || device.default_output_config().ok().map(|c| c.sample_rate());
    let target = config.sample_rate;
    let build = |device_buffer: bool, report| {
        let buffer_size = if device_buffer { cpal::BufferSize::Default } else { config.buffer_size };
        let stream = throwaway_output(device, cpal::StreamConfig { buffer_size, ..config }, format, report)?;
        Some(Throwaway { stream, sets_no_size: buffer_size == cpal::BufferSize::Default, read })
    };
    if settle_rate_switch(std::env::consts::OS, current, target, build, RATE_SETTLE) {
        log::info!("audio device: {name} switched to {target} Hz before opening");
    }
}

/// Open an input first at the rate the output opens at (`at`), where the input `offers` it, after
/// `settle` ran: on Core Audio a stream built on a device that is still to switch to that rate ends
/// on the device's late report of the switch, so the switch and its wait come first. `open` gets
/// the rate. Nothing is settled or opened when the input does not offer the rate.
fn open_first_input<I>(at: u32, offers: impl Fn(u32) -> bool, settle: impl FnOnce(), open: impl FnOnce(u32) -> Option<I>) -> Option<I> {
    let Some(rate) = input_first_rate(at, offers) else {
        log::info!("audio input not opened with the output: it does not offer {at} Hz, the rate the output opens at");
        return None;
    };
    settle();
    open(rate)
}

/// Look up the output and input `cfg` chooses on `host` and, where they are one device the input
/// opens first on (see [`devices::open_in_order`]), open the input at the rate the output is about
/// to open at (`want`: the session's, `want_ch`: the main mix's width), after the device has been
/// switched to that rate ([`settle_output_rate`]). An input left at Default under ASIO is the
/// output's device ([`devices::input_follows_output`]). `clock`: the callback clock of the ASIO
/// output about to open, which the input shares (see [`record::Recorder::open_first`]). `Some` when
/// the two are one device, else `None`.
fn open_input_first(
    host: &cpal::Host,
    cfg: &AudioConfig,
    want: u32,
    want_ch: u16,
    clock: Option<Arc<record_clock::OutputClock>>,
) -> Option<InputFirst> {
    let name = host.id().name();
    let find = |output| devices::chosen_or_default(host, cfg, output);
    // The rates the output tries: the chosen one, then the session's.
    let rates: Vec<u32> = cfg.sample_rate.into_iter().chain(Some(want)).collect();
    let set_rate = |d: &cpal::Device| name == "ASIO" && stream::set_driver_rate(d, &rates);
    let configured = std::cell::RefCell::new(None);
    let open = |output: &cpal::Device, input: &cpal::Device| {
        // The rate the output opens at first: the first configuration picked for the chosen
        // rate, else the device's default (see `output_attempts`).
        let (picked, default, device_name) = output_config(output, want, want_ch, cfg).ok()?;
        let at = first_output_rate(&picked, default.as_ref())?;
        let read = std::cell::Cell::new(None);
        let opened = open_first_input(
            at,
            |rate| record::offers_input_rate(input, rate),
            || settle_output_rate(output, &picked, &device_name, &read),
            |rate| {
                record::Recorder::open_first(cfg, input, rate, clock)
                    .inspect(|r| log::info!("audio input opened first with the output: {} @ {rate} Hz", r.device_name))
                    .inspect_err(|e| log::info!("audio input not opened with the output: {e}"))
                    .ok()
            },
        );
        // Kept as read here, switched or not: the output's open goes on from it.
        *configured.borrow_mut() = Some((picked, default, device_name, read.get()));
        opened
    };
    let (device, input) = devices::open_in_order(name, find, set_rate, open)?;
    Some(InputFirst { device, input, configured: configured.into_inner() })
}

/// What the output asks for: `cfg` at the session's rate `want`, or, on a reopen after a reset
/// with the rate the device runs at now read (`present`), no chosen rate and that rate alone (see
/// [`Player::reopened_after_reset`]).
fn output_request(cfg: &AudioConfig, want: u32, present: Option<u32>) -> (AudioConfig, u32) {
    match present {
        Some(present) => (AudioConfig { sample_rate: None, ..cfg.clone() }, present),
        None => (cfg.clone(), want),
    }
}

/// What [`try_output`] asks for: the output's request ([`output_request`]: a configuration at a
/// rate), and whether the input opens first with that same request. It does when `input_first`,
/// also on a reopen after a reset (`present`: the rate the device runs at now), so every reopen
/// keeps the order of launch.
fn open_requests(cfg: &AudioConfig, want: u32, present: Option<u32>, input_first: bool) -> (AudioConfig, u32, bool) {
    let (asked, rate) = output_request(cfg, want, present);
    (asked, rate, input_first)
}

/// The rate the output opens at first (see `stream::output_attempts`): that of the first
/// configuration picked for the chosen rate, else the device's default configuration's.
fn first_output_rate(picked: &[stream::OutputConfig], default: Option<&stream::OutputConfig>) -> Option<u32> {
    picked.first().or(default).map(|(c, ..)| c.sample_rate)
}

/// The rate an input opened first asks for: the rate the output is about to open at (`output`:
/// the chosen one when the device offers it, else the session's), when the input offers it
/// (`offers`). Asked for another rate (the chosen one the device lacks, or its own), the input
/// would open at a rate the output then changes under it: on Core Audio that invalidates the input
/// as soon as it opened. An input that does not offer the output's rate is not opened first.
fn input_first_rate(output: u32, offers: impl Fn(u32) -> bool) -> Option<u32> {
    offers(output).then_some(output)
}

/// Whether an input opened first under audio system `host` still captures once the output opened,
/// `retried` saying whether the output that runs is not the first stream tried (a build or start
/// failed first). cpal's ASIO host runs both on one set of driver buffers: the output build takes
/// the input's buffers to make them, and when that build fails they are gone, so the input stream
/// stays open but is never called again. Elsewhere each stream has its own.
fn input_survives_output_open(host: &str, retried: bool) -> bool {
    !(host == "ASIO" && retried)
}

/// Why an input opened first at `input_rate` is not kept once the output opened at
/// `output_rate` under audio system `host` (`retried`: see [`input_survives_output_open`]), if it
/// is not. An output that fell back to another rate (its first configuration did not open)
/// changed the device's rate under the input: on Core Audio that invalidates the input, and it
/// would no longer be one device cycle at one rate.
fn input_first_dropped(host: &str, retried: bool, input_rate: u32, output_rate: u32) -> Option<&'static str> {
    if !input_survives_output_open(host, retried) {
        Some("lost its driver buffers to a failed output build")
    } else if input_rate != output_rate {
        Some("runs at another rate than the output that opened")
    } else {
        None
    }
}

/// Open the output device `cfg` chooses for `session` and start its stream, trying the configurations
/// picked for the chosen rate (empty when none matches; a direct ALSA device tries narrower widths
/// only after `UnsupportedConfig`) before the device's default configuration, each at the requested
/// buffer size, then the device default by size when it is known, then cpal's default
/// (`output_attempts`, `devices::buffer_attempts`). On Core Audio, a device at another rate than
/// the first picked configuration is switched first (`settle_rate_switch`), before an input opened
/// first on it too (see `settle_output_rate`), and not again for the output. When the system default
/// device cannot open or start, the fallback outputs are tried (see [`devices::fallback_devices`]).
///
/// `keep_device_rate` (a reopen after a device reset, [`Player::reopened_after_reset`]): the devices
/// are asked for the rate the first one runs at now and no other, so a device that another
/// application set to its own rate is left there and the mix resamples. When that rate cannot be
/// read, the open is the normal one.
///
/// `input_first` ([`Player::with_input`]): where the input is the output's own device and the
/// audio system calls the callbacks in open order, the input opens before the output (see
/// `open_input_first`), asking for what the output asks for ([`output_request`]), also on a
/// reopen after a reset.
fn try_output(session: &Arc<Session>, cfg: &AudioConfig, keep_device_rate: bool, input_first: bool) -> Tried {
    let want = session.sample_rate.hz();
    let present = keep_device_rate.then(|| stream::present_output_rate(cfg)).flatten();
    let want_ch = u16::try_from(main_channels(session)).unwrap_or(2);
    let shared = Shared::new();
    // The audio system every candidate is found on. It does not depend on the device's own id.
    let host = devices::host(cfg);
    let host_name = host.id().name();
    // WASAPI Exclusive opens through the host of its own, and its input opens beside it.
    #[cfg(windows)]
    if devices::exclusive_applies(cfg.wasapi_mode, host_name) {
        return wasapi::try_output(&host, shared, session, cfg);
    }
    // What the output asks for; the input opened first asks for the same, so that it opens at the
    // rate the output opens at, also on a reopen after a reset.
    let (asked, rate, opens_first) = open_requests(cfg, want, present, input_first);
    // Under ASIO the output's callback clock exists before either stream does: the input opened
    // first shares it, and the first output stream built runs on it (a later attempt has its own,
    // for an input opened first is closed again then, see `input_survives_output_open`).
    #[cfg(all(windows, feature = "asio"))]
    let first_clock: Option<Arc<record_clock::OutputClock>> = (host_name == "ASIO").then(Arc::default);
    #[cfg(not(all(windows, feature = "asio")))]
    let first_clock: Option<Arc<record_clock::OutputClock>> = None;
    let first = if opens_first { open_input_first(&host, &asked, rate, want_ch, first_clock.clone()) } else { None };
    let (first_device, mut input, mut configured) = match first {
        Some(InputFirst { device, input, configured }) => (Some(device), input, configured),
        None => (None, None, None),
    };
    // The output streams built: one built after another failed (or would not start) is not the
    // first stream tried, which an input opened first on ASIO does not survive.
    let builds = std::cell::Cell::new(0usize);
    // The output device the input opened on is the one to open: looked up again now, an ASIO
    // device could be missing while the input holds its driver. On ASIO and Core Audio the list
    // `devices::candidates` gives is that one device too (the chosen one, else the default).
    let (candidates, is_default, expected): (Box<dyn Iterator<Item = cpal::Device>>, bool, usize) = match first_device {
        Some(device) => (Box::new(std::iter::once(device)), cfg.output.is_none(), 1),
        None => {
            let (candidates, is_default, expected) = devices::candidates(cfg, true);
            (Box::new(candidates), is_default, expected)
        }
    };
    let opened = first_working(
        candidates,
        |device| {
            // The device the input opened first on was configured, and switched to its rate, before
            // that input opened: what was read then is what the open goes on from.
            if let Some(carried) = configured.take() {
                return Ok(carried);
            }
            output_config(device, rate, want_ch, &asked).map(|(picked, default, name)| (picked, default, name, None)).inspect_err(|e| {
                log::warn!("cannot open audio output {}: {e}", devices::device_name(device).unwrap_or_default());
            })
        },
        |device, (picked, default, name, switched_read)| {
            // On Core Audio, a device at another rate switches on a throwaway stream first,
            // so the stream that plays does not end on the device's late report of its own
            // switch. `settle_rate_switch` does nothing on other hosts, which open as before.
            // A throwaway that sets no buffer size also gives the size the device runs at, read
            // after the wait, for `devices::default_buffer` below, saving a second stream within
            // the open's time limit (see `Throwaway`).
            // A reopen after a reset asks for the first device's present rate, so that device,
            // already at it, is not switched; a fallback device at another rate is switched to it.
            // A device an input opened first on was switched before that input opened: it is at
            // the rate now, and nothing is waited for again.
            let read = std::cell::Cell::new(*switched_read);
            settle_output_rate(device, picked, name, &read);
            // The device's own buffer by size (`devices::default_buffer`; Core Audio only), read
            // at the picked rate, which a settle that built a throwaway has switched it to.
            let (probe, format, want) = probe_config(picked.first().copied(), *default)?;
            let read = read.get();
            let device_buffer = devices::default_buffer(device, want, {
                let device = device.clone();
                move || match read {
                    Some(size) => size,
                    None => stream::buffer_now(&device, probe, format),
                }
            });
            // The configs picked for the chosen rate first, then the device default, each at the
            // buffer sizes in order (see `output_attempts`).
            first_output_started(
                output_attempts(picked.iter().copied(), *default, device_buffer),
                |attempt: &OutputAttempt| -> Result<(Opened, extra::Extras), cpal::Error> {
                    builds.set(builds.get() + 1);
                    let config = attempt.config;
                    let rate = config.sample_rate;
                    let channels = usize::from(config.channels);
                    // The further devices take the outputs past this attempt's own.
                    let extras = extra::Extras::new(host_name, cfg, channels);
                    let (tx, rx) = channel();
                    let (gtx, grx) = channel();
                    let (back, returned) = mpsc::channel();
                    let state = ReturnedOnDrop::new(AudioState::new(rx, Arc::clone(&shared), Arc::clone(session), f64::from(rate), gtx), back);
                    #[cfg(all(windows, feature = "asio"))]
                    let fault = Arc::new(match &first_clock {
                        Some(clock) if builds.get() == 1 => Fault::with_record_clock(Arc::clone(clock)),
                        _ => Fault::default(),
                    });
                    #[cfg(not(all(windows, feature = "asio")))]
                    let fault = Arc::new(Fault::default());
                    let load = Arc::new(load::LoadMeter::new(Some(host_name)));
                    let out = Output {
                        channels,
                        rate: f64::from(rate),
                        fault: &fault,
                        shared: &shared,
                        load: &load,
                        width: extras.width(channels),
                        feeds: extras.feeds(),
                    };
                    // An ASIO output keeps its audio state apart from the stream, so that the idle
                    // recovery can open a new stream on it.
                    #[cfg(all(windows, feature = "asio"))]
                    let (stream, recovery) = if let Some(id) = asio_recovery::native::asio_id(device) {
                        let recovery = asio_recovery::native::Recovery::new(id, config, attempt.format, state, &out);
                        (recovery.build(device, &out)?, Some(recovery))
                    } else {
                        (build_format(device, config, attempt.format, Source::Own(state), &out, |_| {})?, None)
                    };
                    #[cfg(not(all(windows, feature = "asio")))]
                    let stream = build_format(device, config, attempt.format, Source::Own(state), &out, |_| {})?;
                    Ok((
                        Opened {
                            stream,
                            tx,
                            grx,
                            fault,
                            load,
                            returned,
                            #[cfg(all(windows, feature = "asio"))]
                            recovery,
                        },
                        extras,
                    ))
                },
                |(opened, _)| start_stream(&opened.stream),
                after_open_error,
            )
        },
    );
    let (i, device, (_, _, name, _), (attempt, (opened, mut extras))) = match opened {
        Ok(found) => found,
        Err(none) => {
            if let Some(e) = &none.first_error {
                log::warn!("no audio output: {e}");
            }
            if none.configured {
                log::warn!("no usable audio stream; using a silent clock");
                return Tried::NoStream;
            }
            log::warn!("no output device could be set up; using a silent clock");
            return Tried::NoDevice;
        }
    };
    if i >= expected && is_default {
        log::warn!("the default audio output did not open; playing through {name} instead");
    }
    if record::fell_back(is_default, cfg.output.is_some(), i, expected) {
        // Playback may continue on a substitute. Never send a test pulse to it.
        shared.probe.interrupt(true);
    }
    // The default stays reported as the default when it was asked for by size.
    let OutputAttempt { format, default, buffer_range, .. } = attempt;
    let config = attempt.reported();
    // A build that fails before it touches the driver also counts as a retry here: the input then
    // only opens later, after the output, as it does on two devices.
    if let Some(why) = input.as_ref().and_then(|r| input_first_dropped(host_name, i > 0 || builds.get() > 1, r.sample_rate, config.sample_rate)) {
        log::info!("audio input opened first {why}; it opens again on the next record or monitor");
        input = None;
    }
    let running = running_buffer(&opened.stream);
    log::info!(
        "audio device: {name} @ {} Hz, {} ch, {format}, buffer {}{} ({} config)",
        config.sample_rate,
        config.channels,
        match config.buffer_size {
            cpal::BufferSize::Fixed(n) => n.to_string(),
            cpal::BufferSize::Default => "default".to_string(),
        },
        running.map_or(String::new(), |n| format!(" (runs at {n})")),
        if default { "device default" } else { "chosen-rate" }
    );
    let Opened {
        stream,
        tx,
        grx,
        fault,
        load,
        returned,
        #[cfg(all(windows, feature = "asio"))]
        recovery,
    } = opened;
    #[cfg(not(target_arch = "wasm32"))]
    let stream: Held = Box::new(stream);
    devices::keep_opened(&device, true, is_default && i < expected);
    let audio_system = devices::system_of(&device);
    let id = devices::device_id(&device);
    if !devices::one_device(&device) {
        shared.one_device.store(false, Ordering::Relaxed);
    }
    let wasapi_mode = host_name.eq_ignore_ascii_case("WASAPI").then_some(devices::WasapiMode::Shared);
    extras.open(cfg, config.sample_rate, id.clone());
    let channel_names = devices::channel_names(&device, false, usize::from(config.channels));
    #[cfg(all(windows, feature = "asio"))]
    let asio_device = asio_recovery::native::asio_id(&device).map(|_| device);
    Tried::Opened(Box::new(OpenOutput {
        shared,
        stream,
        returned,
        tx,
        grx,
        fault,
        load,
        name,
        audio_system,
        id,
        config,
        channel_names,
        extras,
        buffer_range,
        running,
        wasapi_mode,
        exclusive_pace: None,
        skipped_passes: None,
        input,
        #[cfg(all(windows, feature = "asio"))]
        asio_device,
        #[cfg(all(windows, feature = "asio"))]
        recovery,
    }))
}

/// How long a dropped player waits for its stream to hand the audio state back.
const RETURN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);

/// Waits up to `timeout` for the audio state a stream hands back and drops it on this thread.
/// False if it did not come in time (a stream that never had one is disconnected: true).
fn drop_returned(returned: &Receiver<AudioState>, timeout: std::time::Duration) -> bool {
    match returned.recv_timeout(timeout) {
        Ok(state) => {
            drop(state);
            true
        }
        Err(RecvTimeoutError::Disconnected) => true,
        Err(RecvTimeoutError::Timeout) => false,
    }
}

impl Drop for Player {
    /// The stream's callback owns the audio state, and with it the plugin instances. Close the
    /// editors first, on the thread dropping the player (the UI thread), then stop the stream and
    /// drop here the state it hands back, rather than on cpal's thread. A state handed back
    /// earlier (the device went away) has waited here until now, with its editors still usable.
    fn drop(&mut self) {
        self.shared.probe.interrupt(true);
        self.close_editors();
        // Its thread ends by itself, once it sees this.
        self.stop_preview();
        // The error counter of an exclusive stream shares the stream (WASAPI): let go of it first,
        // or the stream outlives this call and its audio state is not handed back in time.
        self.skipped_passes = None;
        // Stops the stream: the taken value is a temporary, dropped at the end of the statement.
        let mut had_output = self._stream.take().is_some();
        // An ASIO output's audio state is shared with its recovery: that goes too, so the state
        // is handed back once the stream's callback is gone.
        #[cfg(all(windows, feature = "asio"))]
        {
            had_output |= self.asio_recovery.take().is_some();
        }
        if let Some((stop, thread)) = self.clock.take() {
            // The clock hands its state back as it ends, so it is already here after the join.
            stop.store(true, Ordering::Relaxed);
            let _ = thread.join();
            had_output = true;
        }
        // A state that came back earlier (the device went away) needs no waiting for.
        let came_back = self.held.get_mut().unwrap_or_else(PoisonError::into_inner).take().is_some();
        // cpal may release the callback a moment after the stream is dropped, on another thread
        // (CoreAudio's device monitors briefly hold the stream): wait for it, so the receiver is
        // still here. The wasm player renders on this thread and cannot block.
        if had_output && !came_back && cfg!(not(target_arch = "wasm32")) && !drop_returned(&self.returned, RETURN_TIMEOUT) {
            log::warn!("audio state not handed back in time; its plugins are released once it is");
        }
        self.returned.try_iter().for_each(drop);
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod input_first_tests {
    use super::{
        first_output_rate, input_first_dropped, input_first_rate, input_survives_output_open, open_first_input, open_requests, output_request,
    };
    use crate::AudioConfig;

    /// A reopen after a reset asks for the rate the device runs at now and no chosen rate, for the
    /// output and for the input opened first with it; otherwise the chosen configuration at the
    /// session's rate.
    #[test]
    fn the_input_opened_first_after_a_reset_asks_for_the_rate_the_device_runs_at() {
        let cfg = AudioConfig { sample_rate: Some(96_000), ..AudioConfig::default() };
        let (asked, rate) = output_request(&cfg, 48_000, Some(44_100));
        assert_eq!((asked.sample_rate, rate), (None, 44_100), "another app's rate stays");
        let (asked, rate) = output_request(&cfg, 48_000, None);
        assert_eq!((asked.sample_rate, rate), (Some(96_000), 48_000));
        // The input opens first with that same request, after a reset too.
        let (asked, rate, first) = open_requests(&cfg, 48_000, Some(44_100), true);
        assert_eq!((asked.sample_rate, rate, first), (None, 44_100, true), "the reset reopen keeps the launch order");
        assert!(open_requests(&cfg, 48_000, None, true).2, "launch, Apply, Reconnect");
        assert!(!open_requests(&cfg, 48_000, Some(44_100), false).2, "a rebuild after a failed input opens none first");
    }

    #[test]
    fn an_input_opened_first_is_dropped_when_the_output_fell_back_to_another_rate() {
        assert_eq!(input_first_dropped("CoreAudio", false, 48_000, 48_000), None);
        assert!(input_first_dropped("CoreAudio", true, 48_000, 44_100).is_some(), "the output's default rate changed the device under the input");
        assert!(input_first_dropped("ASIO", true, 48_000, 48_000).is_some(), "the failed build took the input's buffers");
        assert_eq!(input_first_dropped("CoreAudio", true, 48_000, 48_000), None, "a retry at the same rate keeps it on Core Audio");
    }

    /// The input asks for the rate of the output's first configuration: the one picked for the
    /// chosen (else the session's) rate, and the device's default only where none was picked.
    #[test]
    fn the_input_opened_first_follows_the_outputs_first_configuration() {
        let at =
            |rate| (cpal::StreamConfig { channels: 2, sample_rate: rate, buffer_size: cpal::BufferSize::Default }, cpal::SampleFormat::F32, None);
        assert_eq!(first_output_rate(&[at(44_100), at(48_000)], Some(&at(96_000))), Some(44_100), "the first picked");
        assert_eq!(first_output_rate(&[], Some(&at(96_000))), Some(96_000), "none picked: the device's default");
        assert_eq!(first_output_rate(&[], None), None);
    }

    #[test]
    fn an_asio_input_whose_buffers_a_failed_output_build_took_is_not_kept() {
        assert!(input_survives_output_open("ASIO", false));
        assert!(!input_survives_output_open("ASIO", true), "the failed build took the input's buffers");
        assert!(input_survives_output_open("CoreAudio", true), "Core Audio streams have buffers of their own");
    }

    /// Core Audio reports a rate switch late and ends the stream built before the report. The input
    /// opened first is built after the switch and its report, and the output's own settle then
    /// finds the device at the rate: no stream of the input is built on a device still to switch,
    /// and nothing is waited for twice.
    #[test]
    fn a_delayed_rate_report_reaches_the_throwaway_before_the_input_opens() {
        use crate::stream::settle_rate_switch;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::time::Duration;
        let rate = std::cell::Cell::new(44_100);
        let reported = Arc::new(AtomicBool::new(false));
        // The device switches as the throwaway builds and reports it 50 ms later.
        let settle = |wait: Duration, built: &std::cell::Cell<u32>| {
            settle_rate_switch(
                "macos",
                || Some(rate.get()),
                48_000,
                |_, report| {
                    built.set(built.get() + 1);
                    rate.set(48_000);
                    let reported = Arc::clone(&reported);
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(50));
                        reported.store(true, Ordering::SeqCst);
                        let _ = report.send(());
                    });
                    Some(())
                },
                wait,
            )
        };
        let built = std::cell::Cell::new(0);
        let opened = open_first_input(
            48_000,
            |_| true,
            || {
                assert!(settle(Duration::from_secs(5), &built));
            },
            |_| Some((rate.get(), reported.load(Ordering::SeqCst))),
        );
        assert_eq!(opened, Some((48_000, true)), "the input opened at the new rate, after the report");
        assert_eq!(built.get(), 1);
        // The output's open: the device is at the rate, so nothing is built and nothing waited for.
        let start = std::time::Instant::now();
        assert!(!settle(Duration::from_secs(5), &built));
        assert_eq!(built.get(), 1, "the output builds no second throwaway");
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    /// An input that lacks the output's rate is not opened first, and the device is not switched
    /// for it: the output's own open does that.
    #[test]
    fn an_input_that_lacks_the_outputs_rate_switches_nothing() {
        let switched = std::cell::Cell::new(false);
        let opened = open_first_input(48_000, |_| false, || switched.set(true), |_| Some(()));
        assert_eq!(opened, None);
        assert!(!switched.get());
    }

    #[test]
    fn an_input_opened_first_asks_for_the_rate_the_output_opens_at() {
        // 96 kHz chosen on another interface; this one runs at 48 kHz and offers 44.1 and 48 kHz; the
        // session is at 44.1 kHz, which is what the output opens at.
        let offers = |rate| matches!(rate, 44_100 | 48_000);
        assert_eq!(input_first_rate(44_100, offers), Some(44_100), "the output's rate, not the chosen 96 kHz nor the device's 48 kHz");
        assert_eq!(input_first_rate(96_000, offers), None, "an input that lacks the output's rate is not opened first");
    }
}

#[cfg(test)]
mod bus_take_tests;
