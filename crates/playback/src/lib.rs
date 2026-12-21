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
//! session snapshots the callback replaces, come back on return channels and are dropped on the UI
//! thread ([`Player::idle`]). Plugin editors are driven, and plugin states for saving read
//! ([`Player::capture_states`]), on the UI thread
//! through handles taken from each instance before it leaves ([`Player::open_editor`]).
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

/// Whether playback goes round `range` as a loop: a range of 64 frames or less is too short,
/// and is played once.
pub fn loops(range: Range) -> bool {
    range.len() > 64
}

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
pub mod midi;
pub mod record;

pub use devices::AudioConfig;

use soundcraft_dsp::{Plugin, PluginEditor, PluginStateReader};
use soundcraft_mix::{MAX_CHANNELS, MixEngine, PreparedInstance, StripMeter, itu_stereo_fold, main_channels};
use soundcraft_model::{Session, TrackId};
use soundcraft_time::{Range, Samples};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::sync::{Arc, Mutex, PoisonError};

const BLOCK: usize = 512;

/// Room for replaced snapshots on their way back; `update_session` empties it before each send.
const OLD_SESSIONS: usize = 16;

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

/// Per plugin slot `(track, slot or INSTRUMENT_SLOT)`, the generation of the state the session
/// holds for it (absent = 0), as the engine keeps them: a slot whose generation is not the one its
/// live instance was made for gets a new instance from the stored state.
pub type StateGenerations = BTreeMap<(TrackId, usize), u64>;

/// A parameter edit made in a plugin's own editor: `(track, slot, param id, value)`.
pub type EditorEdit = (TrackId, usize, String, f32);

enum Cmd {
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    Clock(Option<sync_clock::Publisher>),
    /// A new snapshot (with the revision the MIDI outputs know it by) plus the third-party
    /// instances it needs (created on the UI thread).
    Session(u64, Arc<Session>, Vec<PreparedInstance>),
    /// Where the callback sends the snapshots it replaces (freeing one takes thousands of frees).
    OldSessions(SyncSender<Arc<Session>>),
    Input(Arc<record::InputRing>),
    Midi(Arc<midi::MidiFeed>),
    /// Recording on or off. Switching it off carries the number of the pass that ends
    /// (`MidiFeed::end_pass`; 0: nobody waits for it), which the callback acknowledges.
    Recording(bool, u64),
    /// The range a recording punches into ([`Player::set_punch`]).
    Punch(Option<Range>),
    Play {
        from: Samples,
        end: Option<Samples>,
        looped: Option<Range>,
    },
    Stop,
    Locate(Samples),
    /// Tracks the latest session no longer has (worked out on the UI thread): their meters go.
    Forget(Vec<TrackId>),
    /// Slots given a new state whose new instance could not be made: their old one goes.
    Unload(Vec<(TrackId, usize)>),
}

struct Shared {
    position: AtomicI64,
    playing: AtomicBool,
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
    #[cfg(not(target_arch = "wasm32"))]
    _stream: Option<cpal::Stream>,
    #[cfg(target_arch = "wasm32")]
    _stream: Option<cpal::Stream>,
    // Hold the publication storage until the native callback has shut down.
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    sync_output: Mutex<sync_output::Output>,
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
        Player::with_generations(session, &StateGenerations::new(), cfg)
    }

    /// [`Player::with_config`] for a session whose plugin slots have state generations already
    /// (see [`Player::update_session`]), so its instances aren't made again on the next update.
    pub fn with_generations(session: Arc<Session>, gens: &StateGenerations, cfg: &AudioConfig) -> Player {
        let p = Player::open(Arc::clone(&session), cfg);
        p.side().return_old_sessions(&p.tx);
        // Hand the initial session's third-party plugins over.
        p.update_session(session, gens);
        p
    }

    /// What stopped the audio output, once: a bug in the engine, or the device went away or
    /// stopped asking for audio while playing.
    pub fn trouble(&self) -> Option<OutputTrouble> {
        #[cfg(not(target_arch = "wasm32"))]
        let stalled = {
            let playing = self.shared.playing.load(Ordering::Relaxed) && !self.silent;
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
            speed: AtomicU32::new(1000),
            meters: Mutex::new(MeterSnapshot::default()),
            output_latency: Default::default(),
        });
        let want = session.sample_rate.hz();
        let want_ch = u16::try_from(main_channels(&session)).unwrap_or(2);
        let side_rate = session.sample_rate.as_f64() as f32;
        let new_side = |garbage: Receiver<Vec<Box<dyn Plugin>>>| {
            let mut side = Side::new(side_rate, garbage);
            side.gone_tracks(&session);
            Mutex::new(side)
        };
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
                        let (gtx, grx) = channel();
                        let state = AudioState::new(rx, Arc::clone(&shared), Arc::clone(&session), f64::from(rate), gtx);
                        let fault = Arc::new(Fault::default());
                        let stream = match format {
                            cpal::SampleFormat::I32 => build_output::<i32>(&device, *config, state, channels, &fault, &shared),
                            cpal::SampleFormat::I16 => build_output::<i16>(&device, *config, state, channels, &fault, &shared),
                            _ => build_output::<f32>(&device, *config, state, channels, &fault, &shared),
                        }?;
                        Ok(Opened { stream, tx, grx, fault })
                    },
                    |opened| start_stream(&opened.stream),
                );
                match opened {
                    Some((config, Opened { stream, tx, grx, fault })) => {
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
                            _stream: Some(stream),
                            #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
                            sync_output: Mutex::default(),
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
                        let (gtx, grx) = channel();
                        Player::silent_clock(shared, tx, rx, want, new_side(grx), gtx)
                    }
                }
            }
            Err(e) => {
                log::warn!("no audio output: {e}; using a silent clock");
                let (tx, rx) = channel();
                let (gtx, grx) = channel();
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
        side: Mutex<Side>,
        gtx: Sender<Vec<Box<dyn Plugin>>>,
    ) -> Player {
        let rate = session.sample_rate.hz();
        let mut state = AudioState::new(rx, Arc::clone(&shared), session, f64::from(rate), gtx);
        let fault = Arc::new(Fault::default());
        let failed = Arc::clone(&fault);
        let spawn = std::thread::Builder::new().name("soundcraft-clock".into()).spawn(move || {
            let mut buf = vec![0.0f32; 4096];
            let mut last = std::time::Instant::now();
            loop {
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
        if let Err(e) = spawn {
            log::warn!("clock thread failed: {e}");
        }
        Player {
            shared,
            fault,
            watch: Mutex::new(None),
            tx,
            side,
            _stream: None,
            #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
            sync_output: Mutex::default(),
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
        _gtx: Sender<Vec<Box<dyn Plugin>>>,
    ) -> Player {
        Player {
            shared,
            fault: Arc::default(),
            tx,
            side,
            _stream: None,
            device_name: "No audio device".into(),
            device_rate: session.sample_rate.hz(),
            device_channels: 0,
            device_buffer: None,
            device_buffer_range: None,
            device_buffer_running: None,
            silent: true,
        }
    }

    /// Sends a new session snapshot to the audio thread, with freshly created (state-restored,
    /// prepared) instances of any third-party plugin it newly needs: a new plugin, or a state
    /// given to its slot on purpose, which `gens` (the engine's) tells from a live instance's own
    /// state read back. Call on the UI thread.
    pub fn update_session(&self, s: Arc<Session>, gens: &StateGenerations) {
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        let generation = self.sync_output.lock().unwrap_or_else(PoisonError::into_inner).configure(&s, &self.tx);
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        let generation = 0;
        let (instances, failed, gone) = {
            let mut side = self.side();
            let instances = side.prepare(&s, gens);
            (instances, side.take_failed(), side.gone_tracks(&s))
        };
        let _ = self.tx.send(Cmd::Session(generation, s, instances));
        if !failed.is_empty() {
            let _ = self.tx.send(Cmd::Unload(failed));
        }
        if !gone.is_empty() {
            let _ = self.tx.send(Cmd::Forget(gone));
        }
    }

    /// The state generation the live instance in this slot was made for (`None` when it has
    /// none). A state read from it is that generation's: store it with this number
    /// (`mix.insert_state`'s `generation`), so it can't replace a state given to the slot since.
    pub fn state_generation(&self, track: TrackId, slot: usize) -> Option<u64> {
        self.side().generation((track, slot))
    }

    /// Reads the state of every live third-party plugin, for saving the session.
    pub fn capture_states(&self) -> PluginStates {
        self.side().capture_states()
    }

    /// As [`Player::capture_states`], also naming the slots whose live instance failed to give
    /// its state (their stored state may be out of date).
    pub fn capture_states_checked(&self) -> (PluginStates, Vec<(TrackId, usize)>) {
        self.side().capture_states_checked()
    }

    /// The plugins that said their state changed since the last call, so the session can keep
    /// changes made only in plugin editors.
    pub fn changed_states(&self) -> Vec<(TrackId, usize)> {
        self.side().changed_states()
    }

    /// Reads the state of the plugins in `slots`.
    pub fn capture_states_of(&self, slots: &[(TrackId, usize)]) -> PluginStates {
        self.side().capture_states_of(slots)
    }

    /// Per-UI-frame housekeeping: drops retired instances and services plugin editors. Returns
    /// the parameter edits made in open editors since the last call.
    pub fn idle(&self) -> Vec<EditorEdit> {
        let mut side = self.side();
        side.collect_garbage();
        let mut out = Vec::new();
        for (&(t, slot), e) in side.editors.iter_mut() {
            for (id, v) in e.idle() {
                out.push((t, slot, id, v));
            }
        }
        out
    }

    /// True when the plugin in this slot has its own editor.
    pub fn has_editor(&self, track: TrackId, slot: usize) -> bool {
        self.side().editors.contains_key(&(track, slot))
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

    /// Opens the plugin's own editor window. Main thread only.
    pub fn open_editor(&self, track: TrackId, slot: usize) -> Result<(), String> {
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

    pub fn editor_open(&self, track: TrackId, slot: usize) -> bool {
        self.side().editors.get(&(track, slot)).is_some_and(|e| e.is_open())
    }

    pub fn any_editor_open(&self) -> bool {
        self.side().editors.values().any(|e| e.is_open())
    }

    /// Shows a parameter change made elsewhere in the plugin's open editor. False when there is
    /// no editor, or it can't show a value the host gives it (`PluginEditor::shows_host_values`).
    pub fn editor_set_param(&self, track: TrackId, slot: usize, id: &str, value: f32) -> bool {
        self.side().editor_set_param((track, slot), id, value)
    }

    /// The plugin's own text for a parameter value when SoundCraft's format would be wrong for it
    /// (see `PluginEditor::value_text`). Main thread only.
    pub fn editor_value_text(&self, track: TrackId, slot: usize, id: &str, value: f32) -> Option<String> {
        self.side().editors.get_mut(&(track, slot))?.value_text(id, value)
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

    fn send_transport(&self, command: Cmd) {
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        self.sync_output.lock().unwrap_or_else(PoisonError::into_inner).send_transport(&self.tx, command);
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        let _ = self.tx.send(command);
    }

    /// Start playback at `from`, stopping at `end`, or looping `looped`.
    pub fn play(&self, from: Samples, end: Option<Samples>, looped: Option<Range>) {
        self.shared.position.store(from, Ordering::Relaxed);
        self.shared.playing.store(true, Ordering::Release);
        self.send_transport(Cmd::Play { from, end, looped });
    }

    /// Feed live input (from a `record::Recorder`) into the mix for input monitoring.
    pub fn set_input(&self, ring: Arc<record::InputRing>) {
        let _ = self.tx.send(Cmd::Input(ring));
    }

    /// Play MIDI devices through record-enabled and input-monitored MIDI and instrument tracks.
    /// Its input also goes out on the MIDI output of those tracks (MIDI Thru).
    pub fn set_midi(&self, feed: Arc<midi::MidiFeed>) {
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        self.sync_output.lock().unwrap_or_else(PoisonError::into_inner).set_feed(feed.clone());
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

    /// The range the recording under way punches into (after [`Player::set_recording`], which
    /// clears it, and before Play): record-armed tracks play their clips through the pre- and
    /// post-roll and, inside it, hear their input with Options > Monitor Input on Record-Enabled
    /// Tracks on, or nothing with it off. The whole pass is still captured.
    pub fn set_punch(&self, punch: Option<Range>) {
        let _ = self.tx.send(Cmd::Punch(punch));
    }

    pub fn stop(&self) {
        self.shared.playing.store(false, Ordering::Relaxed);
        self.send_transport(Cmd::Stop);
    }

    pub fn locate(&self, at: Samples) {
        self.shared.position.store(at, Ordering::Relaxed);
        self.send_transport(Cmd::Locate(at));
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
        self.shared.position.load(Ordering::Relaxed)
    }

    pub fn is_playing(&self) -> bool {
        self.shared.playing.load(Ordering::Relaxed)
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
