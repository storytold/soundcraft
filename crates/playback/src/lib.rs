//! Realtime playback through the system audio device (cpal: CoreAudio, WASAPI, ALSA/Pulse/
//! PipeWire via ALSA, JACK, WebAudio).
//!
//! The UI thread owns a [`Player`]; the audio callback owns the [`MixEngine`] and a snapshot of
//! the session (`Arc<Session>`) that the UI swaps whenever the document changes. Commands go to
//! the callback through a channel; position and meters come back through atomics and a
//! `try_lock`ed snapshot, so the callback never blocks. When no device is available the player
//! falls back to a silent clock thread so the transport, meters and automation still run.
//!
//! Surround: the device is opened with as many output channels as it offers, up to the width of
//! the session's main format. Main channels (SMPTE/WAV order) go to device channels in order; when
//! the device has fewer channels than the main mix, surround is folded down to stereo (ITU-R
//! BS.775). A mono device receives the average of the stereo channels, before output clipping.
//!
//! Plugins and threads: hosted third-party plugins (CLAP/VST3) are created, given their stored
//! state and prepared on the thread that calls [`Player::update_session`] (the UI thread), and
//! travel to the audio thread together with the session snapshot that needs them; the mix
//! engine adopts them (see `soundcraft_mix`'s crate docs). Instances the engine retires, and the
//! session snapshots the callback replaces, come back in the single outstanding publication envelope and are dropped on the control
//! thread ([`Player::idle`]). Plugin editors are driven, and plugin states for saving read
//! ([`Player::capture_states`]), on the UI thread
//! through handles taken from each instance before it leaves ([`Player::open_editor`]).
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

/// Whether playback goes round `range` as a loop: a range of 64 frames or less is too short,
/// and is played once.
pub fn loops(range: Range) -> bool {
    range.len() > 64
}

pub mod devices;
pub mod midi;
pub mod record;

pub use devices::AudioConfig;

use soundcraft_dsp::{Plugin, PluginEditor, PluginStateReader};
use soundcraft_mix::{MAX_CHANNELS, MixEngine, PreparedInstance, StripMeter, itu_stereo_fold, main_channels};
use soundcraft_model::{Session, TrackId};
use soundcraft_time::{Range, Samples};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender, TryRecvError, TrySendError, channel, sync_channel};
use std::sync::{Arc, Mutex, PoisonError};

const BLOCK: usize = 512;

/// Playback cannot admit another update or start. This usually means the owner's channels
/// disconnected or the device failed. Reopen the player rather than retrying that owner.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct PublicationClosed;

impl std::fmt::Display for PublicationClosed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("playback publication owner is closed")
    }
}
impl std::error::Error for PublicationClosed {}

/// Created on the control thread. The callback returns the same allocation, now holding
/// any displaced media, plugins, engine and scratch buffers.
struct Publication {
    revision: u64,
    session: Option<Arc<Session>>,
    instances: Vec<PreparedInstance>,
    gone: Vec<TrackId>,
    old_session: Option<Arc<Session>>,
    old_pending: Option<Vec<Vec<f32>>>,
    old_mix: Option<MixEngine>,
    retired: Vec<Box<dyn Plugin>>,
}

impl Publication {
    fn new(session: Arc<Session>, instances: Vec<PreparedInstance>) -> Box<Self> {
        Box::new(Self {
            revision: 0,
            session: Some(session),
            instances,
            gone: Vec::new(),
            old_session: None,
            old_pending: None,
            old_mix: None,
            retired: Vec::new(),
        })
    }
}

// Player owns a strong reference until the stream is closed or the silent clock is joined.
type StateSlot = Arc<Mutex<Option<OutputState>>>;

struct OutputState {
    state: AudioState,
    scratch: Vec<f32>,
}

fn reclaim_output(slot: &StateSlot) {
    let state = slot.lock().unwrap_or_else(PoisonError::into_inner).take();
    drop(state);
}

pub use callback::AudioHealth;
/// The realtime audio thread marker lives in the mix engine, which renders every strip on the
/// marked thread itself; the cpal callbacks here set it.
pub use soundcraft_mix::{mark_audio_thread, on_audio_thread};

mod callback;
mod stream;

use callback::{AudioState, Fault, Side, take_meter_snapshot};
#[cfg(test)]
use callback::{STALL, copy_meter_snapshot};
#[cfg(not(target_arch = "wasm32"))]
use callback::{guarded_block, stalled};
#[cfg(test)]
use stream::pick_output_config;
use stream::{Opened, build_output, first_started, open_device, running_buffer, start_stream};

/// Meter values for the UI: the highest peak (and gain reduction) of every block rendered since
/// the UI last took them with [`Player::take_meters`]. The audio thread renders blocks faster than
/// the UI draws (about 94 blocks a second at 512 frames and 48 kHz against 20-60 polls), so
/// keeping only the latest block would miss most transients.
#[derive(Debug, Clone, Default)]
pub struct MeterSnapshot {
    pub tracks: HashMap<TrackId, StripMeter>,
    pub main: StripMeter,
    /// Something was written since the UI last took the values.
    fresh: bool,
}

impl MeterSnapshot {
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

    /// Start a new accumulation period, keeping every entry and its storage.
    fn reset_levels(&mut self) {
        self.main.reset_levels();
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

    /// Drop the entries of deleted tracks.
    fn forget(&mut self, gone: &[TrackId]) {
        for id in gone {
            self.tracks.remove(id);
        }
    }
}

/// Plugin states read from the live instances: `(track, slot or INSTRUMENT_SLOT, state)`.
pub type PluginStates = Vec<(TrackId, usize, Vec<u8>)>;

/// A parameter edit made in a plugin's own editor: `(track, slot, param id, value)`.
pub type EditorEdit = (TrackId, usize, String, f32);

/// Copy-only transport request: a selection must not consume even one frame from an older session.
#[derive(Clone, Copy)]
struct Start {
    serial: u64,
    record: Option<bool>, // Some(audio): this Play starts a prepared recording pass.
    revision: u64,
    from: Samples,
    end: Option<Samples>,
    looped: Option<Range>,
}

const ACCEPTING_START: u64 = u64::MAX;
const RECORD_IDLE: u8 = 0;
const RECORD_PENDING: u8 = 1;
const RECORD_ACCEPTED: u8 = 2;

enum Cmd {
    /// Ordered marker for the one-slot publication pipe.
    InstallPublication,
    #[cfg(test)]
    Session(Box<Publication>),
    Input(Arc<record::InputRing>),
    Midi(Arc<midi::MidiFeed>),
    /// Recording on or off. Switching it off carries the number of the pass that ends
    /// (`MidiFeed::end_pass`; 0: nobody waits for it), which the callback acknowledges.
    Recording(bool, u64),
    Start(Start),
    #[cfg(test)]
    Play {
        from: Samples,
        end: Option<Samples>,
        looped: Option<Range>,
    },
    Stop,
    Locate(Samples),
    /// Tracks the latest session no longer has (worked out on the UI thread): their meters go.
    #[cfg(test)]
    Forget(Vec<TrackId>),
}

struct Shared {
    position: AtomicI64,
    playing: AtomicBool,
    /// The newest Play still waiting for the audio thread (0 means no pending start).
    starting: AtomicU64,
    start_position: AtomicI64,
    record_phase: AtomicU8,
    /// Speed × 1000.
    speed: AtomicU32,
    meters: Mutex<MeterSnapshot>,
    /// What the output stream's callbacks report (see [`OutputLatency`]).
    output_latency: OutputLatency,
}

/// The output latency the stream's callbacks report: from a callback to when its first frame is
/// heard (cpal's playback instant less its callback instant: Core Audio the I/O buffer plus the
/// safety offset and device latency, ASIO the driver's output latency). WASAPI's is not taken (see
/// [`OutputLatency::report_of`]). Written by the audio callback, read by it and the UI.
#[derive(Debug, Default)]
struct OutputLatency(
    /// Nanoseconds + 1; 0 before the first plausible report (and for the silent clock and
    /// WASAPI), so a zero report stays a report.
    AtomicU64,
);

impl OutputLatency {
    /// A report longer than this is treated as missing: it would come from a mismatched clock.
    const PLAUSIBLE: std::time::Duration = std::time::Duration::from_secs(1);

    /// The report of one callback of a stream of the audio system `host` (cpal's host name), as it
    /// is taken: `None` (not reported) on WASAPI and where the system is not known.
    ///
    /// cpal 0.18 gives WASAPI's playback instant as the frames written less the device position,
    /// plus the stream latency. The device position is already the sample playing at the
    /// speakers (IAudioClock::GetPosition), so the stream latency is counted twice, and the sum
    /// was not the same from one launch to the next (#1893: 2250 to 2650 frames at 48 kHz on a
    /// TASCAM Model 12, whose shared-mode period is 480). Taking nothing leaves the recorded
    /// position where the engine rendered it, as before.
    fn report_of(host: Option<&str>, report: Option<std::time::Duration>) -> Option<std::time::Duration> {
        host.filter(|h| *h != "WASAPI").and(report)
    }

    /// Record one callback's report. A missing or implausible one keeps the last valid report.
    fn observe(&self, report: Option<std::time::Duration>) {
        if let Some(l) = report.filter(|l| *l <= Self::PLAUSIBLE) {
            let nanos = u64::try_from(l.as_nanos()).unwrap_or(u64::MAX - 1);
            self.0.store(nanos + 1, Ordering::Relaxed);
        }
    }

    /// The last plausible report, `None` before the first.
    fn get(&self) -> Option<std::time::Duration> {
        match self.0.load(Ordering::Relaxed) {
            0 => None,
            v => Some(std::time::Duration::from_nanos(v - 1)),
        }
    }
}

/// What stopped the audio output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputTrouble {
    /// A block panicked; the output stays silent.
    Bug,
    /// The device went away, or the stream was invalidated and must be rebuilt.
    Gone,
    /// The device stopped asking for audio while playing.
    Stalled,
}

/// The transport and audio device.
pub struct Player {
    shared: Arc<Shared>,
    fault: Arc<Fault>,
    /// The block count last seen while playing, and since when.
    #[cfg(not(target_arch = "wasm32"))]
    watch: Mutex<Option<(u64, std::time::Instant)>>,
    tx: Sender<Cmd>,
    side: Mutex<Side>,
    publication_tx: SyncSender<Box<Publication>>,
    state_slot: Option<StateSlot>,
    #[cfg(not(target_arch = "wasm32"))]
    clock: Option<(Arc<AtomicBool>, std::thread::JoinHandle<()>)>,
    #[cfg(not(target_arch = "wasm32"))]
    _stream: Option<cpal::Stream>,
    #[cfg(target_arch = "wasm32")]
    _stream: Option<cpal::Stream>,
    pub device_name: String,
    pub device_rate: u32,
    /// Output channels the device was opened with (0 for the silent clock).
    pub device_channels: u16,
    /// The device buffer in frames when one was chosen (`None`: the device default).
    pub device_buffer: Option<u32>,
    /// The buffer range the output device's driver reports, when it reports one.
    pub device_buffer_range: Option<(u32, u32)>,
    /// The buffer the open output stream reports it runs at (`None` when it reports none).
    pub device_buffer_running: Option<u32>,
    /// True when no audio device could be opened (silent clock).
    pub silent: bool,
}

impl Player {
    /// Open the default output device. Never fails: without a device it runs a silent clock.
    pub fn new(session: Arc<Session>) -> Player {
        Player::with_config(session, &AudioConfig::default())
    }

    /// Open the output device `cfg` chooses (system, device, rate, buffer size), falling back to the
    /// defaults for whatever is unavailable. Never fails: without a device it runs a silent clock.
    pub fn with_config(session: Arc<Session>, cfg: &AudioConfig) -> Player {
        let p = Player::open(Arc::clone(&session), cfg);
        // Hand the initial session's third-party plugins over.
        p.update_session(session);
        p
    }

    /// What stopped the audio output, once: a bug in the engine, or the device went away or
    /// stopped asking for audio while playing.
    pub fn trouble(&self) -> Option<OutputTrouble> {
        #[cfg(not(target_arch = "wasm32"))]
        let stalled = {
            let playing = (self.shared.starting.load(Ordering::Acquire) != 0 || self.shared.playing.load(Ordering::Relaxed)) && !self.silent;
            stalled(&mut self.watch.lock().unwrap_or_else(PoisonError::into_inner), self.fault.beats.load(Ordering::Relaxed), playing)
        };
        #[cfg(target_arch = "wasm32")]
        let stalled = false;
        self.fault.trouble(stalled)
    }

    /// How the realtime path has kept up since the output opened or the last
    /// [`Player::take_health`]: callbacks, device-reported underruns, late callbacks and the
    /// worst callback load.
    pub fn health(&self) -> AudioHealth {
        self.fault.health()
    }

    /// [`Player::health`] so far, then count afresh (a stress run measures from a take). No
    /// event is lost between the reading and the restart.
    pub fn take_health(&self) -> AudioHealth {
        self.fault.take_health()
    }

    fn side(&self) -> std::sync::MutexGuard<'_, Side> {
        self.side.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Open the output device for `session`, trying the requested buffer size before the device default, then build
    /// the shared player state. If no configuration starts or the device cannot open, fall back to a silent clock at
    /// the session rate.
    fn open(session: Arc<Session>, cfg: &AudioConfig) -> Player {
        let shared = Arc::new(Shared {
            position: AtomicI64::new(0),
            playing: AtomicBool::new(false),
            starting: AtomicU64::new(0),
            start_position: AtomicI64::new(0),
            record_phase: AtomicU8::new(RECORD_IDLE),
            speed: AtomicU32::new(1000),
            meters: Mutex::new(MeterSnapshot::default()),
            output_latency: Default::default(),
        });
        let want = session.sample_rate.hz();
        let want_ch = u16::try_from(main_channels(&session)).unwrap_or(2);
        let side_rate = session.sample_rate.as_f64() as f32;
        let new_side = |garbage| Mutex::new(Side::new(side_rate, garbage));
        match open_device(want, want_ch, cfg) {
            Ok((device, config, format, name, buffer_range)) => {
                // The chosen buffer size first; if the device refuses it, its default.
                let mut attempts = vec![config];
                if config.buffer_size != cpal::BufferSize::Default {
                    attempts.push(cpal::StreamConfig { buffer_size: cpal::BufferSize::Default, ..config });
                }
                let opened = first_started(
                    attempts,
                    |config: &cpal::StreamConfig| -> Result<Opened, cpal::Error> {
                        let rate = config.sample_rate;
                        let channels = usize::from(config.channels);
                        let (tx, rx) = channel();
                        let (gtx, grx) = sync_channel(1);
                        let mut state = AudioState::new(rx, Arc::clone(&shared), Arc::clone(&session), f64::from(rate), gtx);
                        let publication_tx = state.publication_sender();
                        let state_slot = Arc::new(Mutex::new(Some(OutputState { state, scratch: vec![0.0; 8192 * channels.max(1)] })));
                        let fault = Arc::new(Fault::default());
                        let stream = match format {
                            cpal::SampleFormat::I32 => build_output::<i32>(&device, *config, &state_slot, channels, &fault, &shared),
                            cpal::SampleFormat::I16 => build_output::<i16>(&device, *config, &state_slot, channels, &fault, &shared),
                            _ => build_output::<f32>(&device, *config, &state_slot, channels, &fault, &shared),
                        };
                        match stream {
                            Ok(stream) => Ok(Opened { stream, tx, grx, fault, state_slot, publication_tx }),
                            Err(err) => {
                                reclaim_output(&state_slot);
                                Err(err)
                            }
                        }
                    },
                    |opened| {
                        let started = start_stream(&opened.stream);
                        if !started {
                            reclaim_output(&opened.state_slot);
                        }
                        started
                    },
                );
                match opened {
                    Some((config, Opened { stream, tx, grx, fault, state_slot, publication_tx })) => {
                        let rate = config.sample_rate;
                        let channels = usize::from(config.channels);
                        let buffer = match config.buffer_size {
                            cpal::BufferSize::Fixed(n) => Some(n),
                            cpal::BufferSize::Default => None,
                        };
                        let running = running_buffer(&stream);
                        log::info!(
                            "audio device: {name} @ {rate} Hz, {channels} ch, {format}, buffer {}{}",
                            buffer.map_or("default".to_string(), |n| n.to_string()),
                            running.map_or(String::new(), |n| format!(" (runs at {n})"))
                        );
                        Player {
                            shared,
                            fault,
                            #[cfg(not(target_arch = "wasm32"))]
                            watch: Mutex::new(None),
                            tx,
                            side: new_side(grx),
                            publication_tx,
                            state_slot: Some(state_slot),
                            #[cfg(not(target_arch = "wasm32"))]
                            clock: None,
                            _stream: Some(stream),
                            device_name: name,
                            device_rate: rate,
                            device_channels: config.channels,
                            device_buffer: buffer,
                            device_buffer_range: buffer_range,
                            device_buffer_running: running,
                            silent: false,
                        }
                    }
                    None => {
                        log::warn!("no usable audio stream; using a silent clock");
                        let (tx, rx) = channel();
                        let (gtx, grx) = sync_channel(1);
                        Player::silent_clock(shared, tx, rx, want, new_side(grx), gtx)
                    }
                }
            }
            Err(e) => {
                log::warn!("no audio output: {e}; using a silent clock");
                let (tx, rx) = channel();
                let (gtx, grx) = sync_channel(1);
                Player::silent_clock_with(shared, tx, rx, Arc::clone(&session), new_side(grx), gtx)
            }
        }
    }

    fn silent_clock(
        shared: Arc<Shared>,
        tx: Sender<Cmd>,
        rx: Receiver<Cmd>,
        rate: u32,
        side: Mutex<Side>,
        gtx: SyncSender<Box<Publication>>,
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
        side: Mutex<Side>,
        gtx: SyncSender<Box<Publication>>,
    ) -> Player {
        let rate = session.sample_rate.hz();
        let mut state = AudioState::new(rx, Arc::clone(&shared), session, f64::from(rate), gtx);
        let publication_tx = state.publication_sender();
        let state_slot = Arc::new(Mutex::new(Some(OutputState { state, scratch: vec![0.0; 4096] })));
        let running = Arc::clone(&state_slot);
        let fault = Arc::new(Fault::default());
        let failed = Arc::clone(&fault);
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let spawn = std::thread::Builder::new().name("soundcraft-clock".into()).spawn(move || {
            let mut last = std::time::Instant::now();
            while !stopped.load(Ordering::Acquire) {
                std::thread::sleep(std::time::Duration::from_millis(10));
                let now = std::time::Instant::now();
                let Ok(mut slot) = running.try_lock() else { continue };
                let Some(OutputState { state, scratch }) = slot.as_mut() else { break };
                let frames = ((now - last).as_secs_f64() * state.device_rate) as usize;
                last = now;
                let n = frames.saturating_mul(2).min(scratch.len());
                if let Some(b) = scratch.get_mut(..n) {
                    let shared = Arc::clone(&state.shared);
                    guarded_block(&failed, &shared, b, |b| state.fill(b, 2));
                }
            }
        });
        let clock = match spawn {
            Ok(join) => Some((stop, join)),
            Err(e) => {
                log::warn!("clock thread failed: {e}");
                // Disconnect publication instead of accepting work no owner can consume.
                return Player::silent_without_worker(shared, tx, rate, side);
            }
        };
        Player {
            shared,
            fault,
            watch: Mutex::new(None),
            tx,
            side,
            publication_tx,
            state_slot: Some(state_slot),
            clock,
            _stream: None,
            device_name: "No audio device (silent)".into(),
            device_rate: rate,
            device_channels: 0,
            device_buffer: None,
            device_buffer_range: None,
            device_buffer_running: None,
            silent: true,
        }
    }

    #[cfg(target_arch = "wasm32")]
    fn silent_clock_with(
        shared: Arc<Shared>,
        tx: Sender<Cmd>,
        _rx: Receiver<Cmd>,
        session: Arc<Session>,
        side: Mutex<Side>,
        _gtx: SyncSender<Box<Publication>>,
    ) -> Player {
        Player::silent_without_worker(shared, tx, session.sample_rate.hz(), side)
    }

    fn silent_without_worker(shared: Arc<Shared>, tx: Sender<Cmd>, rate: u32, side: Mutex<Side>) -> Player {
        Player {
            shared,
            fault: Arc::default(),
            #[cfg(not(target_arch = "wasm32"))]
            watch: Mutex::new(None),
            tx,
            side,
            publication_tx: sync_channel(1).0,
            state_slot: None,
            #[cfg(not(target_arch = "wasm32"))]
            clock: None,
            _stream: None,
            device_name: "No audio device".into(),
            device_rate: rate,
            device_channels: 0,
            device_buffer: None,
            device_buffer_range: None,
            device_buffer_running: None,
            silent: true,
        }
    }

    /// Submit the latest snapshot from the control thread. If one is outstanding, only the
    /// newest waiting snapshot is kept until `idle` or a state read can admit it. A closed
    /// owner drops the update; call `try_update_session` if the caller needs the outcome.
    pub fn update_session(&self, s: Arc<Session>) {
        if self.try_update_session(s).is_err() {
            log::debug!("playback no longer accepts session updates");
        }
    }

    /// Prepare one publication at a time and retain only the latest waiting raw snapshot.
    /// Returns true when admitted, false when coalesced for later polling, or an error when a
    /// channel has disconnected. On disconnect the waiting update is dropped; reopen playback
    /// rather than polling the closed owner.
    pub fn try_update_session(&self, s: Arc<Session>) -> Result<bool, PublicationClosed> {
        self.submit(&mut self.side(), s)
    }

    fn submit(&self, side: &mut Side, s: Arc<Session>) -> Result<bool, PublicationClosed> {
        let revision = side.revision.checked_add(1).ok_or(PublicationClosed)?;
        side.revision = revision;
        side.latest = Some(s);
        let result = side.publish_latest(&self.tx, &self.publication_tx);
        if result.is_err() {
            side.latest = None;
        }
        result
    }

    /// Reads the state of every live third-party plugin, for saving the session.
    pub fn capture_states(&self) -> PluginStates {
        let mut side = self.side();
        let _ = side.publish_latest(&self.tx, &self.publication_tx);
        side.capture_states()
    }

    /// The plugins that said their state changed since the last call, so the session can keep
    /// changes made only in plugin editors.
    pub fn changed_states(&self) -> Vec<(TrackId, usize)> {
        let mut side = self.side();
        let _ = side.publish_latest(&self.tx, &self.publication_tx);
        side.changed_states()
    }

    /// Reads the state of the plugins in `slots`.
    pub fn capture_states_of(&self, slots: &[(TrackId, usize)]) -> PluginStates {
        let mut side = self.side();
        let _ = side.publish_latest(&self.tx, &self.publication_tx);
        side.capture_states_of(slots)
    }

    /// Per-UI-frame housekeeping: drops retired instances and services plugin editors. Returns
    /// the parameter edits made in open editors since the last call. Also retries a coalesced
    /// publication when the previous one has returned.
    pub fn idle(&self) -> Vec<EditorEdit> {
        let mut side = self.side();
        let _ = side.publish_latest(&self.tx, &self.publication_tx);
        side.idle_editors(None)
    }

    /// Service editors against the current document, including control edits not submitted yet.
    pub fn idle_for(&self, current: &Session) -> Vec<EditorEdit> {
        let mut side = self.side();
        let _ = side.publish_latest(&self.tx, &self.publication_tx);
        side.idle_editors(Some(current))
    }

    /// Permanent callback/device fault; don't wait for that owner to return a publication.
    pub fn output_unavailable(&self) -> bool {
        self.fault.unavailable() || self.state_slot.is_none()
    }

    /// The current hosted insert cannot yet be checked for native editor support.
    pub fn editor_deferred(&self, track: TrackId, slot: usize) -> bool {
        if self.output_unavailable() {
            return false;
        }
        let mut side = self.side();
        let _ = side.publish_latest(&self.tx, &self.publication_tx);
        side.permitted_slots().is_some_and(|slots| !slots.contains(&(track, slot)))
    }

    /// True when the plugin in this slot has its own editor and matches the waiting publication.
    pub fn has_editor(&self, track: TrackId, slot: usize) -> bool {
        let side = self.side();
        side.permitted_slots().as_ref().is_none_or(|a| a.contains(&(track, slot))) && side.editors.contains_key(&(track, slot))
    }

    /// Gives a slot this editor in place of its instance's own, for tests driving a fake one (an
    /// editor that can't open here, say). Main thread only.
    #[doc(hidden)]
    pub fn set_editor(&self, track: TrackId, slot: usize, editor: Box<dyn PluginEditor>) {
        self.side().add_editor((track, slot), editor);
    }

    /// Opens the plugin's own editor window. Main thread only. Returns an error while a waiting
    /// publication replaces the slot or when the requested editor is not available.
    pub fn open_editor(&self, track: TrackId, slot: usize) -> Result<(), String> {
        if self.output_unavailable() {
            return Err("audio output is unavailable".into());
        }
        self.side().open_editor((track, slot))
    }

    pub fn close_editor(&self, track: TrackId, slot: usize) {
        if let Some(e) = self.side().editors.get_mut(&(track, slot)) {
            e.close();
        }
    }

    /// Closes every plugin editor window (main thread). Call before replacing the player: its
    /// instances may be dropped on the audio thread, where editor windows cannot be closed.
    pub fn close_editors(&self) {
        for e in self.side().editors.values_mut() {
            e.close();
        }
    }

    /// Reports whether the previous handle still has a window, including during publication
    /// backpressure, so its use can be tracked until the replacement is actually admitted.
    pub fn editor_open(&self, track: TrackId, slot: usize) -> bool {
        self.side().editors.get(&(track, slot)).is_some_and(|e| e.is_open())
    }

    pub fn any_editor_open(&self) -> bool {
        self.side().editors.values().any(|e| e.is_open())
    }

    /// Shows a parameter change made elsewhere in the plugin's open editor, unless a waiting
    /// publication replaces that editor's slot.
    pub fn editor_set_param(&self, track: TrackId, slot: usize, id: &str, value: f32) {
        let mut side = self.side();
        if side.permitted_slots().as_ref().is_none_or(|a| a.contains(&(track, slot)))
            && let Some(e) = side.editors.get_mut(&(track, slot))
        {
            e.set_param(id, value);
        }
    }

    /// The plugin's own text for a parameter value when SoundCraft's format would be wrong for it
    /// (see `PluginEditor::value_text`). Main thread only.
    pub fn editor_value_text(&self, track: TrackId, slot: usize, id: &str, value: f32) -> Option<String> {
        let mut side = self.side();
        if side.permitted_slots().is_some_and(|a| !a.contains(&(track, slot))) {
            return None;
        }
        side.editors.get_mut(&(track, slot))?.value_text(id, value)
    }

    /// Start playback at `from`, stopping at `end`, or looping `looped`.
    pub fn play(&self, from: Samples, end: Option<Samples>, looped: Option<Range>) {
        let _ = self.start(&mut self.side(), from, end, looped, None);
    }

    /// Submit the exact session used to choose the selection, and start on its installed
    /// publication or the newer one that supersedes it, never on a previous snapshot.
    pub fn play_session(&self, session: Arc<Session>, from: Samples, end: Option<Samples>, looped: Option<Range>) -> Result<(), PublicationClosed> {
        self.start_session(session, from, end, looped, None)
    }

    /// Start the prepared take and backing from the same accepted start, not from the UI poll.
    pub fn record_session(
        &self,
        session: Arc<Session>,
        from: Samples,
        end: Option<Samples>,
        looped: Option<Range>,
        audio: bool,
    ) -> Result<(), PublicationClosed> {
        self.shared.record_phase.store(RECORD_PENDING, Ordering::Release);
        let start = self.start_session(session, from, end, looped, Some(audio));
        if start.is_err() {
            self.shared.record_phase.store(RECORD_IDLE, Ordering::Release);
        }
        start
    }

    fn start_session(
        &self,
        session: Arc<Session>,
        from: Samples,
        end: Option<Samples>,
        looped: Option<Range>,
        record: Option<bool>,
    ) -> Result<(), PublicationClosed> {
        if self.output_unavailable() {
            return Err(PublicationClosed);
        }
        let mut side = self.side();
        self.submit(&mut side, session)?;
        self.start(&mut side, from, end, looped, record)
    }

    fn start(
        &self,
        side: &mut Side,
        from: Samples,
        end: Option<Samples>,
        looped: Option<Range>,
        record: Option<bool>,
    ) -> Result<(), PublicationClosed> {
        let serial = side.play_serial.checked_add(1).filter(|serial| *serial != ACCEPTING_START).ok_or(PublicationClosed)?;
        side.play_serial = serial;
        let start = Start { serial, revision: side.revision, from, end, looped, record };
        self.shared.start_position.store(from, Ordering::Relaxed);
        self.shared.starting.store(start.serial, Ordering::Release);
        if self.tx.send(Cmd::Start(start)).is_err() {
            self.shared.starting.store(0, Ordering::Release);
            return Err(PublicationClosed);
        }
        Ok(())
    }

    /// Whether the audio owner started the record pass requested at rest.
    pub fn record_start_accepted(&self) -> bool {
        self.shared.record_phase.load(Ordering::Acquire) == RECORD_ACCEPTED
    }

    /// Cancel the unaccepted record start, or return true if the callback already claimed it.
    pub fn finish_record_start(&self) -> bool {
        self.shared.record_phase.swap(RECORD_IDLE, Ordering::AcqRel) == RECORD_ACCEPTED
    }

    /// Feed live input (from a `record::Recorder`) into the mix for input monitoring.
    pub fn set_input(&self, ring: Arc<record::InputRing>) {
        let _ = self.tx.send(Cmd::Input(ring));
    }

    /// Play MIDI devices through record-enabled and input-monitored MIDI and instrument tracks.
    pub fn set_midi(&self, feed: Arc<midi::MidiFeed>) {
        let _ = self.tx.send(Cmd::Midi(feed));
    }

    pub fn set_recording(&self, on: bool) {
        let _ = self.tx.send(Cmd::Recording(on, 0));
    }

    /// Switch recording off at the end of record pass `pass` ([`midi::MidiFeed::end_pass`]). The
    /// audio thread answers on the feed once the MIDI played up to here is written down
    /// ([`midi::MidiFeed::captured`]).
    pub fn end_recording(&self, pass: u64) {
        let _ = self.tx.send(Cmd::Recording(false, pass));
    }

    pub fn stop(&self) {
        let _side = self.side();
        self.shared.starting.store(0, Ordering::Release);
        self.shared.playing.store(false, Ordering::Relaxed);
        let _ = self.tx.send(Cmd::Stop);
    }

    pub fn locate(&self, at: Samples) {
        let _side = self.side();
        self.shared.start_position.store(at, Ordering::Relaxed);
        self.shared.position.store(at, Ordering::Relaxed);
        let _ = self.tx.send(Cmd::Locate(at));
    }

    pub fn set_speed(&self, speed: f32) {
        let v = if speed.is_finite() { (speed.clamp(0.1, 4.0) * 1000.0) as u32 } else { 1000 };
        self.shared.speed.store(v, Ordering::Relaxed);
    }

    /// Playback rate last requested, 1.0 at full speed.
    pub fn speed(&self) -> f32 {
        self.shared.speed.load(Ordering::Relaxed) as f32 / 1000.0
    }

    pub fn position(&self) -> Samples {
        if self.shared.starting.load(Ordering::Acquire) != 0 {
            self.shared.start_position.load(Ordering::Relaxed)
        } else {
            self.shared.position.load(Ordering::Relaxed)
        }
    }

    /// True while a Play request has not yet been started or cancelled by the audio owner.
    pub fn start_pending(&self) -> bool {
        self.shared.starting.load(Ordering::Acquire) != 0
    }

    pub fn is_playing(&self) -> bool {
        if self.start_pending() {
            // The UI polls transport even when native editors are not open.
            let mut side = self.side();
            if side.publish_latest(&self.tx, &self.publication_tx).is_err() {
                self.shared.starting.store(0, Ordering::Release);
            }
        }
        self.start_pending() || self.shared.playing.load(Ordering::Relaxed)
    }

    /// How far behind the audio engine's playhead the player hears, in session frames at
    /// `rate` Hz and the transport speed: the output latency the stream reports, 0 while none is
    /// reported. A record pass places MIDI by the heard playhead (see `AudioState::capture_midi`).
    pub fn heard_lag(&self, rate: u32) -> Samples {
        self.shared.output_latency.get().map_or(0, |l| (l.as_secs_f64() * f64::from(rate) * f64::from(self.speed())).round() as Samples)
    }

    /// A copy of the meters accumulated since the last [`Player::take_meters`], leaving them in
    /// place (for inspection; the UI takes them instead).
    pub fn meters(&self) -> MeterSnapshot {
        self.shared.meters.lock().unwrap_or_else(PoisonError::into_inner).clone()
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
}

#[cfg(test)]
mod tests;

impl Drop for Player {
    fn drop(&mut self) {
        self.close_editors();
        drop(self._stream.take());
        #[cfg(not(target_arch = "wasm32"))]
        if let Some((stop, join)) = self.clock.take() {
            stop.store(true, Ordering::Release);
            let _ = join.join();
        }
        if let Some(slot) = self.state_slot.take() {
            // Only teardown takes this lock on the owner. A device callback never waits.
            reclaim_output(&slot);
        }
        self.side().collect_garbage();
        *self.shared.meters.lock().unwrap_or_else(PoisonError::into_inner) = MeterSnapshot::default();
    }
}
