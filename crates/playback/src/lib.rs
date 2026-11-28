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
mod beat_clock;
pub mod clock_follow;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub mod sync_clock;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
mod sync_output;
mod sync_status;
pub use sync_status::{MidiSyncStatus, OutputLeadSource, OutputTimingIssue};

/// Bound per-device compensation in time when a session changes sample rate.
pub fn max_sync_offset_samples(sr: soundcraft_time::SampleRate) -> i64 {
    sr.samples(0.25)
}
/// Named destinations offered by the native MIDI Beat Clock setup dialog.
pub fn midi_clock_outputs() -> Result<Vec<String>, String> {
    midi_sync_outputs()
}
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
        Ok(BTreeMap::new())
    }
}
pub mod devices;
pub mod midi;
pub mod mtc;
pub mod mtc_input;
mod mtc_preroll;
pub mod record;
pub mod sync_input;

pub use devices::AudioConfig;

use soundcraft_dsp::{Plugin, PluginEditor, PluginStateReader};
use soundcraft_mix::{MAX_CHANNELS, MixEngine, PreparedInstance, StripMeter, itu_stereo_fold, main_channels};
use soundcraft_model::{Session, TrackId};
use soundcraft_time::{Range, Samples};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::sync::{Arc, Mutex, PoisonError};

const BLOCK: usize = 512;

/// Room for replaced snapshots on their way back; `update_session` empties it before each send.
const OLD_SESSIONS: usize = 16;

/// The realtime audio thread marker lives in the mix engine, which carries it into the strips it
/// renders on worker threads; the cpal callbacks here set it.
pub use soundcraft_mix::{mark_audio_thread, on_audio_thread};

mod callback;
mod stream;
#[cfg(target_os = "windows")]
mod stream_recovery;

use callback::{AudioState, Fault, Side, take_meter_snapshot};
#[cfg(test)]
use callback::{STALL, copy_meter_snapshot};
#[cfg(not(target_arch = "wasm32"))]
use callback::{guarded_block, stalled};
#[cfg(test)]
use stream::pick_output_config;
use stream::{Opened, build_format, first_started, open_device, running_buffer, start_stream};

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

/// Always retire the unused snapshot on the host. On a missed update deadline also
/// return the map that kept rendering so the next correction can start from it.
type GridReturn = Arc<std::sync::OnceLock<(Arc<Session>, Option<Arc<Session>>)>>;

enum Cmd {
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    Clock(Option<sync_clock::Publisher>),
    /// A new snapshot plus the third-party instances it needs (created on the UI thread).
    Session(u64, Arc<Session>, Vec<PreparedInstance>),
    /// Host-built copy of the last published snapshot with only its live tempo changed.
    FollowGrid(u64, Samples, Option<(Samples, Samples)>, Arc<Session>, GridReturn),
    /// Where the callback sends the snapshots it replaces (freeing one takes thousands of frees).
    OldSessions(SyncSender<Arc<Session>>),
    Input(Arc<record::InputRing>),
    Midi(Arc<midi::MidiFeed>),
    /// Recording on or off. Switching it off carries the number of the pass that ends
    /// (`MidiFeed::end_pass`; 0: nobody waits for it), which the callback acknowledges.
    Recording(bool, u64),
    Play {
        from: Samples,
        end: Option<Samples>,
        looped: Option<Range>,
    },
    PlayMtc(Samples),
    PlayClock {
        origin: Samples,
        render_from: Samples,
        /// Arrival of the starting pulse (MIDI feed microseconds) and the manual input offset.
        /// The callback that begins playback places its first frame from them; `render_from`
        /// is the fallback when that callback has no device presentation time.
        arrival: Option<(i64, Samples)>,
    },
    EndChase(Option<u64>),
    Stop,
    Locate(Samples),
    /// Tracks the latest session no longer has (worked out on the UI thread): their meters go.
    Forget(Vec<TrackId>),
}

struct Shared {
    position: AtomicI64,
    playing: AtomicBool,
    /// Speed × 1000.
    speed: AtomicU32,
    meters: Mutex<MeterSnapshot>,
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
    tx: Arc<Sender<Cmd>>,
    prepared_clock_feed: Mutex<std::sync::Weak<midi::MidiFeed>>,
    #[cfg(not(target_arch = "wasm32"))]
    _stream: Option<cpal::Stream>,
    #[cfg(target_arch = "wasm32")]
    _stream: Option<cpal::Stream>,
    #[cfg(target_os = "windows")]
    recovery: Option<stream_recovery::Recovery>,
    // Both streams must release their snapshot-return tickets before the host reclaims them.
    side: Mutex<Side>,
    // Hold the publication storage until the native callback has shut down.
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    beat_clock: Arc<Mutex<sync_output::Output>>,
    pub device_name: String,
    /// Audio system on which this output was actually opened, including a fallback to the default host.
    pub device_system: Option<&'static str>,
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

/// Latest safe adoption sample and, after a historical compaction, a later stretch
/// with an unchanged sample position and slope. The callback may move between submit
/// and receipt; checking both ends keeps a seek or late edit from entering this window.
fn follow_grid_window(
    old: &soundcraft_time::TempoMap,
    tempo: &soundcraft_time::TempoMap,
    sr: soundcraft_time::SampleRate,
    join: Option<i64>,
) -> (Samples, Option<(Samples, Samples)>) {
    let prior = old.tempos();
    let next = tempo.tempos();
    let first_change = |prior: &[soundcraft_time::TempoEvent], next: &[soundcraft_time::TempoEvent]| {
        let common = prior.iter().zip(next).take_while(|(a, b)| a == b).count();
        prior.get(common).into_iter().chain(next.get(common)).map(|event| event.tick).min().map_or(Samples::MAX, |tick| old.tick_to_samples(tick, sr))
    };
    let boundary = first_change(prior, next);
    let compacted = join.and_then(|tick| {
        let start = old.tick_to_samples(tick, sr);
        if old.tempo_at_tick(tick) != tempo.tempo_at_tick(tick) || start != tempo.tick_to_samples(tick, sr) {
            return None;
        }
        let prior = prior.get(prior.partition_point(|e| e.tick <= tick)..)?;
        let next = next.get(next.partition_point(|e| e.tick <= tick)..)?;
        Some((start, first_change(prior, next)))
    });
    (boundary, compacted)
}

impl Player {
    /// Open the default output device. Never fails: without a device it runs a silent clock.
    pub fn new(session: Arc<Session>) -> Player {
        Player::with_config(session, &AudioConfig::default())
    }

    /// Open the output device `cfg` chooses (system, device, rate, buffer size), falling back to the
    /// defaults for whatever is unavailable. Never fails: without a device it runs a silent clock.
    pub fn with_config(session: Arc<Session>, cfg: &AudioConfig) -> Player {
        Self::open_configured(session, cfg, None)
    }

    /// Reconnect the named physical output. If it is still unavailable, use the silent
    /// clock. An explicit device change belongs to Setup > Playback Engine.
    pub fn reconnect_output(session: Arc<Session>, cfg: &AudioConfig, name: &str) -> Player {
        Self::open_configured(session, cfg, Some(name))
    }

    fn open_configured(session: Arc<Session>, cfg: &AudioConfig, required_output: Option<&str>) -> Player {
        let p = Player::open(Arc::clone(&session), cfg, required_output);
        p.side().return_old_sessions(&p.tx);
        // Hand the initial session's third-party plugins over.
        p.update_session(session);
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

    /// Service a stopped transport's output timing recovery. The caller includes any
    /// pending transport starts and active recording in the safety check.
    pub fn service_output_recovery(&mut self, safe_to_switch: bool) -> bool {
        #[cfg(target_os = "windows")]
        if let Some(recovery) = &mut self.recovery {
            return recovery.service(safe_to_switch, &self.shared, &mut self._stream, &mut self.fault);
        }
        let _ = safe_to_switch;
        false
    }

    fn side(&self) -> std::sync::MutexGuard<'_, Side> {
        self.side.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Open the output device for `session`, trying the requested buffer size before the device default, then build
    /// the shared player state. If no configuration starts or the device cannot open, fall back to a silent clock at
    /// the session rate.
    fn open(session: Arc<Session>, cfg: &AudioConfig, required_output: Option<&str>) -> Player {
        let shared = Arc::new(Shared {
            position: AtomicI64::new(0),
            playing: AtomicBool::new(false),
            speed: AtomicU32::new(1000),
            meters: Mutex::new(MeterSnapshot::default()),
        });
        let want = session.sample_rate.hz();
        let want_ch = u16::try_from(main_channels(&session)).unwrap_or(2);
        let side_rate = session.sample_rate.as_f64() as f32;
        let new_side = |garbage: Receiver<Vec<Box<dyn Plugin>>>| {
            let mut side = Side::new(side_rate, garbage);
            side.gone_tracks(&session);
            Mutex::new(side)
        };
        match open_device(want, want_ch, cfg, required_output) {
            Ok((device, config, format, name, system, buffer_range)) => {
                // The chosen buffer size first; if the device refuses it, its default.
                let mut attempts = vec![config];
                if config.buffer_size != cpal::BufferSize::Default {
                    attempts.push(cpal::StreamConfig { buffer_size: cpal::BufferSize::Default, ..config });
                }
                let opened = first_started(
                    attempts,
                    |config: &cpal::StreamConfig| -> Result<Opened, cpal::Error> {
                        let rate = config.sample_rate;
                        let (tx, rx) = channel();
                        let (gtx, grx) = channel();
                        let state = AudioState::new(rx, Arc::clone(&shared), Arc::clone(&session), f64::from(rate), gtx);
                        let fault = Arc::new(Fault::default());
                        #[cfg(target_os = "windows")]
                        let (stream, recovery) = stream_recovery::open(&device, *config, format, state, &fault, &shared)?;
                        #[cfg(not(target_os = "windows"))]
                        let stream = build_format(&device, *config, format, state, &fault, &shared)?;
                        Ok(Opened {
                            stream,
                            tx,
                            grx,
                            fault,
                            #[cfg(target_os = "windows")]
                            recovery,
                        })
                    },
                    |opened| start_stream(&opened.stream),
                );
                match opened {
                    Some((
                        config,
                        Opened {
                            stream,
                            tx,
                            grx,
                            fault,
                            #[cfg(target_os = "windows")]
                            recovery,
                        },
                    )) => {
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
                            #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
                            beat_clock: Arc::default(),
                            tx: Arc::new(tx),
                            prepared_clock_feed: Mutex::default(),
                            side: new_side(grx),
                            _stream: Some(stream),
                            #[cfg(target_os = "windows")]
                            recovery,
                            device_name: name,
                            device_system: Some(system),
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
            #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
            beat_clock: Arc::default(),
            tx: Arc::new(tx),
            prepared_clock_feed: Mutex::default(),
            side,
            _stream: None,
            #[cfg(target_os = "windows")]
            recovery: None,
            device_system: None,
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
            tx: Arc::new(tx),
            prepared_clock_feed: Mutex::default(),
            side,
            _stream: None,
            device_system: None,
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
    /// prepared) instances of any third-party plugin it newly needs. Call on the UI thread.
    pub fn update_session(&self, s: Arc<Session>) {
        self.publish_session(s, Default::default(), Default::default());
    }

    fn publish_session(&self, s: Arc<Session>, clock_document: std::sync::Weak<Session>, bounds: soundcraft_mix::MidiClipBeatBounds) {
        self.cancel_clock_resume();
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        let generation = self.beat_clock.lock().unwrap_or_else(PoisonError::into_inner).configure(&s, &self.tx, None);
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        let generation = 0;
        let (instances, gone) = {
            let mut side = self.side();
            side.set_follow_base(s.clone(), bounds);
            side.clock_document = clock_document;
            (side.prepare(&s), side.gone_tracks(&s))
        };
        let _ = self.tx.send(Cmd::Session(generation, s, instances));
        if !gone.is_empty() {
            let _ = self.tx.send(Cmd::Forget(gone));
        }
    }

    /// Prepare the project and transient grid for external-clock playback.
    pub fn prepare_clock_session(&self, score: Arc<Session>, tempo: &soundcraft_time::TempoMap) {
        self.prepare_clock_session_with(score, tempo, |_| {});
    }

    /// Project clock-recorded MIDI takes only when the editable document needs preparing.
    pub fn prepare_clock_session_with(&self, score: Arc<Session>, tempo: &soundcraft_time::TempoMap, project: impl FnOnce(&mut Session)) {
        self.prepare_projected_clock_session(score, tempo, |doc| {
            project(doc);
            soundcraft_mix::MidiClipBeatBounds::from_score(doc, |_| true)
        });
    }

    /// Prepare the score projection and retain its musical clip bounds for later grid updates.
    pub fn prepare_projected_clock_session(
        &self,
        mut score: Arc<Session>,
        tempo: &soundcraft_time::TempoMap,
        project: impl FnOnce(&mut Session) -> soundcraft_mix::MidiClipBeatBounds,
    ) {
        let source = Arc::downgrade(&score);
        {
            let mut side = self.side();
            if source.ptr_eq(&side.clock_document) && Arc::get_mut(&mut side.grid_return).is_some() {
                side.collect_garbage();
                if side.published_session().is_some_and(|s| &s.tempo == tempo) {
                    return;
                }
            }
        }
        let session = Arc::make_mut(&mut score);
        let bounds = project(session);
        bounds.apply(session, tempo);
        session.tempo.clone_from(tempo);
        self.publish_session(score, source, bounds);
    }

    /// Publish a tempo-only revision without rebuilding the mixer. Leave at most one grid
    /// update in the device queue; a busy host retries with the newest map.
    pub fn update_follow_grid(&self, tempo: &soundcraft_time::TempoMap) -> bool {
        self.update_compacted_follow_grid(tempo, None)
    }

    /// A compacted historical prefix can differ even though timing from its join onward
    /// is unchanged. Validate that tail here; the device only compares sample positions.
    pub fn update_compacted_follow_grid(&self, tempo: &soundcraft_time::TempoMap, join: Option<i64>) -> bool {
        let mut side = self.side();
        if Arc::get_mut(&mut side.grid_return).is_none() {
            return false;
        }
        side.collect_garbage();
        let Some(accepted) = side.published_session().cloned() else { return true };
        if side.retry_grid.is_some() {
            return false;
        }
        // Compute this on the host. The callback needs only an integer comparison.
        let (boundary, compacted) = follow_grid_window(&accepted.tempo, tempo, accepted.sample_rate, join);
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        let snapshot = side.follow_snapshot(tempo).or_else(|| {
            self.beat_clock.lock().unwrap_or_else(PoisonError::into_inner).reclaim_grid_snapshots(&accepted);
            side.follow_snapshot(tempo)
        });
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        let snapshot = side.follow_snapshot(tempo);
        let Some(s) = snapshot else { return false };
        self.cancel_clock_resume();
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        let generation = self.beat_clock.lock().unwrap_or_else(PoisonError::into_inner).configure(&s, &self.tx, Some(&accepted));
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        let generation = 0;
        let _ = self.tx.send(Cmd::FollowGrid(generation, boundary, compacted, s, side.grid_return.clone()));
        true
    }

    /// A tempo correction missed its render boundary. Continue from the accepted grid.
    pub fn take_rejected_follow_grid(&self) -> Option<soundcraft_time::TempoMap> {
        let mut side = self.side();
        side.collect_garbage();
        side.retry_grid.take()
    }

    /// Reads the state of every live third-party plugin, for saving the session.
    pub fn capture_states(&self) -> PluginStates {
        self.side().capture_states()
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

    /// Shows a parameter change made elsewhere in the plugin's open editor.
    pub fn editor_set_param(&self, track: TrackId, slot: usize, id: &str, value: f32) {
        if let Some(e) = self.side().editors.get_mut(&(track, slot)) {
            e.set_param(id, value);
        }
    }

    /// The plugin's own text for a parameter value when SoundCraft's format would be wrong for it
    /// (see `PluginEditor::value_text`). Main thread only.
    pub fn editor_value_text(&self, track: TrackId, slot: usize, id: &str, value: f32) -> Option<String> {
        self.side().editors.get_mut(&(track, slot))?.value_text(id, value)
    }

    pub fn restore_sync_output_ids(&self, ids: &BTreeMap<String, String>) {
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        self.beat_clock.lock().unwrap_or_else(PoisonError::into_inner).restore_port_ids(ids);
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        let _ = ids;
    }

    pub fn take_opened_sync_output_ids(&self) -> Option<BTreeMap<String, String>> {
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        return self.beat_clock.lock().unwrap_or_else(PoisonError::into_inner).opened_port_ids();
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        None
    }

    /// Active machine-configured destinations and their signed external latency offsets in samples.
    pub fn set_beat_clock_outputs(&self, ports: Vec<(String, i64)>, compensate: bool) {
        self.try_set_beat_clock_outputs(ports, compensate);
    }

    /// Whether the worker accepted these settings. A transient startup failure can be retried.
    pub fn try_set_beat_clock_outputs(&self, ports: Vec<(String, i64)>, compensate: bool) -> bool {
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        {
            self.beat_clock.lock().unwrap_or_else(PoisonError::into_inner).beats(ports, compensate)
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        {
            let _ = compensate;
            ports.is_empty()
        }
    }
    /// Add a second protocol to the same MIDI worker and port pool.
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    pub fn set_sync_encoder(&self, port: Option<(String, i64)>, compensate: bool, encoder: Box<dyn sync_clock::SyncEncoder>) {
        self.try_set_sync_encoder(port, compensate, encoder);
    }

    /// Returns whether the worker accepted the encoder update.
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    pub fn try_set_sync_encoder(&self, port: Option<(String, i64)>, compensate: bool, encoder: Box<dyn sync_clock::SyncEncoder>) -> bool {
        self.beat_clock.lock().unwrap_or_else(PoisonError::into_inner).encoder(port, compensate, encoder)
    }
    /// Notify the sync worker of external transport activity from a MIDI input
    /// thread. The handle does not retain the player and coalesces pending wakes.
    /// Reserved for single-read notifications from a future input backend. No current backend
    /// uses this hook. Transport commands use a bounded wait for the corresponding audio block.
    pub fn sync_waker(&self) -> Arc<dyn Fn() + Send + Sync> {
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        {
            self.beat_clock.lock().unwrap_or_else(PoisonError::into_inner).waker()
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        {
            Arc::new(|| {})
        }
    }
    pub fn midi_sync_status(&self) -> MidiSyncStatus {
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        {
            self.beat_clock.lock().unwrap_or_else(PoisonError::into_inner).status()
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        {
            MidiSyncStatus::default()
        }
    }
    /// Device compensation for a followed start. The silent transport has no device latency.
    pub fn clock_follow_output_lead_us(&self) -> Option<u64> {
        if self.silent {
            return Some(0);
        }
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        {
            self.beat_clock.lock().unwrap_or_else(PoisonError::into_inner).reported_lead_us()
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        {
            Some(0)
        }
    }

    /// Number of fresh hardware lead reports observed on this output stream.
    pub fn reported_output_timing_count(&self) -> u64 {
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        {
            self.beat_clock.lock().unwrap_or_else(PoisonError::into_inner).reported_timing_count()
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        {
            0
        }
    }

    /// An unusable output timestamp affecting a configured, latency-compensated MIDI destination.
    pub fn output_timing_issue(&self) -> Option<OutputTimingIssue> {
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        {
            self.beat_clock.lock().unwrap_or_else(PoisonError::into_inner).timing_issue()
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        {
            None
        }
    }
    pub fn presented_position(&self) -> Samples {
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        if self.is_playing()
            && let Some(sample) = self.beat_clock.lock().unwrap_or_else(PoisonError::into_inner).presented()
        {
            return sample;
        }
        self.position()
    }
    /// Last timed normal-speed render block as (transport pass, presentation time, session sample).
    pub fn clock_follow_sample(&self) -> Option<(u64, std::time::Instant, f64)> {
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        {
            self.beat_clock.lock().unwrap_or_else(PoisonError::into_inner).clock_follow_sample()
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        None
    }
    /// Current sync output errors for the setup dialog: every failing destination
    /// joined with `"; "`, or a worker startup error.
    pub fn midi_clock_error(&self) -> Option<String> {
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        {
            self.beat_clock.lock().unwrap_or_else(PoisonError::into_inner).trouble()
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        {
            None
        }
    }

    fn send_transport(&self, command: Cmd) {
        self.cancel_clock_resume();
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        self.beat_clock.lock().unwrap_or_else(PoisonError::into_inner).send_transport(&self.tx, command);
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        let _ = self.tx.send(command);
    }

    /// Start playback at `from`, stopping at `end`, or looping `looped`.
    pub fn play(&self, from: Samples, end: Option<Samples>, looped: Option<Range>) {
        self.begin_play(from, Cmd::Play { from, end, looped });
    }
    /// Preserve the musical onset even when the first audible buffer is already due.
    pub fn play_from_clock(&self, origin: Samples, render_from: Samples) {
        self.play_from_clock_at(origin, render_from, None);
    }
    /// As [`Player::play_from_clock`], with the starting pulse's arrival (MIDI feed microseconds)
    /// and the manual input offset, so the first callback can place the start from its own
    /// presentation time.
    pub fn play_from_clock_at(&self, origin: Samples, render_from: Samples, arrival: Option<(i64, Samples)>) {
        self.begin_play(render_from, Cmd::PlayClock { origin, render_from, arrival });
    }
    /// Prepare one already located, stopped position. A later edit or transport command
    /// cancels it under the same input lock used to submit PlayClock.
    pub fn arm_clock_resume(&self, feed: &Arc<midi::MidiFeed>, port: u8, location: clock_follow::LocatedCue) {
        self.cancel_clock_resume();
        let cue = clock_follow::PreparedResume {
            pulse: location.pulse,
            origin: location.origin,
            offset: location.offset,
            sr: location.rate,
            revision: location.revision,
            shared: Arc::downgrade(&self.shared),
            tx: Arc::downgrade(&self.tx),
            #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
            output: Arc::downgrade(&self.beat_clock),
            #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
            silent: self.silent,
        };
        if feed.arm_clock_resume(port, cue) {
            *self.prepared_clock_feed.lock().unwrap_or_else(PoisonError::into_inner) = Arc::downgrade(feed);
        }
    }

    pub fn cancel_clock_resume(&self) {
        if let Some(feed) = std::mem::take(&mut *self.prepared_clock_feed.lock().unwrap_or_else(PoisonError::into_inner)).upgrade() {
            feed.cancel_clock_resume();
        }
    }

    pub fn play_chasing_mtc(&self, from: Samples) {
        self.begin_play(from, Cmd::PlayMtc(from));
    }
    pub fn end_mtc_chase(&self) {
        let _ = self.tx.send(Cmd::EndChase(None));
    }
    /// End only the incoming roll that the event the UI consumed belongs to: a stop, a
    /// locate, or timecode before the session start.
    pub fn end_observed_mtc_chase(&self, lock: u64) {
        let _ = self.tx.send(Cmd::EndChase(Some(lock)));
    }
    fn begin_play(&self, from: Samples, cmd: Cmd) {
        self.shared.position.store(from, Ordering::Relaxed);
        self.shared.playing.store(true, Ordering::Release);
        self.send_transport(cmd);
    }

    /// Feed live input (from a `record::Recorder`) into the mix for input monitoring.
    pub fn set_input(&self, ring: Arc<record::InputRing>) {
        let _ = self.tx.send(Cmd::Input(ring));
    }

    /// Play MIDI devices through record-enabled and input-monitored MIDI and instrument tracks.
    pub fn set_midi(&self, feed: Arc<midi::MidiFeed>) {
        self.cancel_clock_resume();
        #[cfg(any(target_os = "windows", target_os = "linux", target_os = "macos"))]
        feed.set_sync_waker(self.beat_clock.lock().unwrap_or_else(PoisonError::into_inner).attach_mtc_feed(&feed));
        let _ = self.tx.send(Cmd::Midi(feed));
    }

    pub fn set_recording(&self, on: bool) {
        self.cancel_clock_resume();
        let _ = self.tx.send(Cmd::Recording(on, 0));
    }

    /// Switch recording off at the end of record pass `pass` ([`midi::MidiFeed::end_pass`]). The
    /// audio thread answers on the feed once the MIDI played up to here is written down
    /// ([`midi::MidiFeed::captured`]).
    pub fn end_recording(&self, pass: u64) {
        let _ = self.tx.send(Cmd::Recording(false, pass));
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
