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

pub mod devices;
pub mod endpoints;
pub mod latency;
pub mod midi;
pub mod record;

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

pub use callback::AudioHealth;
/// The realtime audio thread marker lives in the mix engine, which renders every strip on the
/// marked thread itself; the cpal callbacks here set it.
pub use soundcraft_mix::{mark_audio_thread, on_audio_thread};

#[cfg(any(test, all(windows, feature = "asio")))]
mod asio_recovery;
mod callback;
mod stream;

use callback::{AudioState, Fault, Side, take_meter_snapshot};
#[cfg(not(target_arch = "wasm32"))]
use callback::{IDLE_STALL, Look, guarded_block, no_callbacks_for, stalled};
#[cfg(test)]
use callback::{STALL, copy_meter_snapshot};
#[cfg(test)]
use stream::pick_output_config;
use stream::{Opened, first_started, open_device, running_buffer, start_stream};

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

enum Cmd {
    /// A new snapshot plus the third-party instances it needs (created on the UI thread).
    Session(Arc<Session>, Vec<PreparedInstance>),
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
    /// What the output stream's callbacks report (see [`Player::output_latency`]).
    output_latency: latency::ReportedLatency,
    /// When session samples are heard, from the output callbacks (see [`Player::heard_at`]).
    heard: latency::HeardStamps,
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
    /// The stream was rebuilt; audio flows again.
    Reopened,
    /// The device is not back yet; another attempt follows in a few seconds.
    Waiting,
}

/// The transport and audio device.
pub struct Player {
    shared: Arc<Shared>,
    fault: Arc<Fault>,
    /// The block count last seen while playing, and since when.
    #[cfg(not(target_arch = "wasm32"))]
    watch: Mutex<Option<(u64, std::time::Instant)>>,
    /// The last look at the output's callbacks whatever the transport does (see
    /// [`Player::no_callbacks_for`]).
    #[cfg(not(target_arch = "wasm32"))]
    heartbeat: Mutex<Option<Look>>,
    tx: Sender<Cmd>,
    side: Mutex<Side>,
    #[cfg(not(target_arch = "wasm32"))]
    _stream: Option<cpal::Stream>,
    #[cfg(target_arch = "wasm32")]
    _stream: Option<cpal::Stream>,
    #[cfg(all(windows, feature = "asio"))]
    asio_recovery: Option<asio_recovery::native::Recovery>,
    pub device_name: String,
    #[cfg(all(windows, feature = "asio"))]
    asio_device: Option<cpal::Device>,
    /// Frames the ASIO output had asked for at the start of the window, when it started, and the
    /// last look (`asio_clock_slow`).
    #[cfg(all(windows, feature = "asio"))]
    asio_watch: Mutex<Option<(u64, std::time::Instant, std::time::Instant)>>,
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
    /// The output stream that runs is not the first one tried, or none runs: a build or start
    /// failed first. On ASIO that failed build took the buffers of an input opened first (see
    /// [`Player::with_input`]).
    output_retried: bool,
}

/// Whether an input opened first under audio system `host` still captures once the output opened,
/// `output_retried` saying whether an output build or start failed first. cpal 0.18's ASIO host
/// runs both on one set of driver buffers: the output build takes the input's buffers to make
/// them (`get_or_create_output_stream`), and when that build fails they are gone, so the input
/// stream stays open but is never called again. Elsewhere each stream has its own.
fn input_survives_output_open(host: &str, output_retried: bool) -> bool {
    !(host == "ASIO" && output_retried)
}

#[test]
fn an_asio_input_whose_buffers_a_failed_output_build_took_is_not_kept() {
    assert!(input_survives_output_open("ASIO", false));
    assert!(!input_survives_output_open("ASIO", true), "the failed build took the input's buffers");
    assert!(input_survives_output_open("CoreAudio", true), "Core Audio streams have buffers of their own");
}

#[cfg(any(test, all(windows, feature = "asio")))]
fn reuses_output_device(selected_input: Option<&str>, opened_output: &str) -> bool {
    selected_input.is_none_or(|name| name == opened_output)
}

#[test]
fn shared_asio_capture_requires_the_opened_output_or_default_input() {
    assert!(reuses_output_device(None, "USB Mixer"));
    assert!(reuses_output_device(Some("USB Mixer"), "USB Mixer"));
    assert!(!reuses_output_device(Some("Other Input"), "USB Mixer"));
}

/// The configuration an input opened first (see [`Player::with_input`]) asks for: `cfg` at the
/// rate the output opens at first (`rates`: the chosen one, then the session's). With Device
/// default chosen the input would open at the device's own rate, and on Core Audio an output
/// opened next at the session's rate changes the device's rate under it, which invalidates the
/// input stream as soon as it opened. Where the device offers no such input rate, the input still
/// opens at its own (see `Recorder::open_on_device`).
fn input_first_config(cfg: &AudioConfig, rates: &[u32]) -> AudioConfig {
    AudioConfig { sample_rate: rates.first().copied().or(cfg.sample_rate), ..cfg.clone() }
}

impl Player {
    /// Open the default output device. Never fails: without a device it runs a silent clock.
    pub fn new(session: Arc<Session>) -> Player {
        Player::with_config(session, &AudioConfig::default())
    }

    /// Open the output device `cfg` chooses (system, device, rate, buffer size), falling back to the
    /// defaults for whatever is unavailable. Never fails: without a device it runs a silent clock.
    pub fn with_config(session: Arc<Session>, cfg: &AudioConfig) -> Player {
        Player::with_device(session, cfg, None)
    }

    /// Open the output `cfg` chooses as [`Player::with_config`] does and, where the audio system
    /// calls a device's callbacks in the order its streams opened (ASIO, Core Audio) and the input
    /// is the output's device, its input first, feeding the player: the output callback then
    /// mixes the input of the same device cycle. Both devices are looked up before either opens,
    /// because cpal's ASIO host lists no other driver while one is loaded (see
    /// `devices::open_in_order`). Elsewhere, on two devices, or when the input does not open, the
    /// player opens alone. On ASIO an input whose buffers a failed output build took is closed
    /// again (see `input_survives_output_open`); it opens on the next record or monitor.
    ///
    /// On ASIO the driver is brought to the rate about to open before the input opens first, and
    /// the devices are listed again: cpal's ASIO host keeps what a driver offered when it was
    /// listed, and a driver can offer other channels and buffer sizes at another rate (see
    /// `devices::open_in_order` and `stream::set_driver_rate`).
    pub fn with_input(session: Arc<Session>, cfg: &AudioConfig) -> (Player, Option<record::Recorder>) {
        let host = devices::host(cfg);
        let find = |output| devices::device(&host, if output { cfg.output.as_deref() } else { cfg.input.as_deref() }, output);
        // The rates `stream::open_device` tries: the chosen one, then the session's.
        let rates: Vec<u32> = cfg.sample_rate.into_iter().chain(Some(session.sample_rate.hz())).collect();
        let set_rate = |d: &cpal::Device| host.id().name() == "ASIO" && stream::set_driver_rate(d, &rates);
        let first = input_first_config(cfg, &rates);
        let open_input = |d: &cpal::Device| {
            record::Recorder::open_on(&first, Some(d)).inspect_err(|e| log::info!("audio input not opened with the output: {e}")).ok()
        };
        let (player, input) =
            devices::open_in_order(host.id().name(), find, devices::device_name, set_rate, open_input, |d| Player::with_device(session, cfg, d));
        let input = input.filter(|_| {
            let kept = input_survives_output_open(host.id().name(), player.output_retried);
            if !kept {
                log::info!("audio input opened first lost its driver buffers to a failed output build; it opens again on the next record or monitor");
            }
            kept
        });
        if let Some(r) = &input {
            player.set_input(Arc::clone(&r.monitor));
        }
        (player, input)
    }

    /// [`Player::with_config`] on the output device `found` when the caller already looked it up.
    fn with_device(session: Arc<Session>, cfg: &AudioConfig, found: Option<&cpal::Device>) -> Player {
        let p = Player::open(Arc::clone(&session), cfg, found);
        p.side().return_old_sessions(&p.tx);
        // Hand the initial session's third-party plugins over.
        p.update_session(session);
        p
    }

    /// Open recording and monitoring on the configured input. Reuse the active ASIO device
    /// when it is the selected input. Enumerating other drivers can fail with an active stream.
    pub fn open_input(&self, cfg: &AudioConfig) -> Result<record::Recorder, record::InputOpenError> {
        #[cfg(all(windows, feature = "asio"))]
        if let Some(device) = &self.asio_device
            && reuses_output_device(cfg.input.as_deref(), &self.device_name)
        {
            let buffer = self.device_buffer.map_or(cpal::BufferSize::Default, cpal::BufferSize::Fixed);
            return record::Recorder::open_on_device(device, cfg, Some((self.device_rate, buffer)));
        }
        record::Recorder::open_with(cfg).map_err(Into::into)
    }

    /// What stopped the audio output, once: a bug in the engine, the device went away or asked
    /// for a reset, stopped asking for audio while playing, or (ASIO) fell behind its clock. A
    /// reset is told once more after any other trouble, so it is still reopened automatically.
    pub fn trouble(&self) -> Option<OutputTrouble> {
        #[cfg(not(target_arch = "wasm32"))]
        let clock = {
            let playing = self.shared.playing.load(Ordering::Relaxed) && !self.silent;
            let stopped = stalled(&mut self.watch.lock().unwrap_or_else(PoisonError::into_inner), self.fault.beats.load(Ordering::Relaxed), playing);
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
            // While stopped too: an output that stopped calling back is a device that stopped,
            // whatever the transport does.
            let idle = !playing && self.no_callbacks_for(std::time::Instant::now()).is_some_and(|quiet| quiet >= IDLE_STALL);
            if stopped || idle { Some(OutputTrouble::Stalled) } else { slow.then_some(OutputTrouble::ClockTooSlow) }
        };
        #[cfg(target_arch = "wasm32")]
        let clock = None;
        self.fault.trouble(clock)
    }

    /// How long the open output has gone without a callback, as the looks at it saw (the app
    /// looks every frame through [`Player::trouble`]; this is one more look, `now`): `None` for the
    /// silent clock, or for an ASIO output being rebuilt. Looks further apart than
    /// 2.5 s (`LOOK_GAP`) start the count afresh, so a machine that slept or a window that ran
    /// no frames is not taken for a device that stopped.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn no_callbacks_for(&self, now: std::time::Instant) -> Option<std::time::Duration> {
        if self.silent || self.awaiting_asio_output() {
            return None;
        }
        let beats = self.fault.beats.load(Ordering::Relaxed);
        Some(no_callbacks_for(&mut self.heartbeat.lock().unwrap_or_else(PoisonError::into_inner), beats, now))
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

    /// How the realtime path has kept up since the output opened or the last
    /// [`Player::take_health`]: callbacks, device-reported underruns, late callbacks and the
    /// worst callback load.
    pub fn health(&self) -> AudioHealth {
        self.fault.health()
    }

    /// Count `n` output callbacks as a device stream's callback does, for tests of the code that
    /// watches them (other crates' tests cannot open a device; the silent clock counts none).
    #[doc(hidden)]
    #[cfg(not(target_arch = "wasm32"))]
    pub fn callbacks_for_test(&self, n: u64) {
        for _ in 0..n {
            self.fault.beats.fetch_add(1, Ordering::Relaxed);
            self.fault.note_callback(std::time::Duration::ZERO, 0, 0.0);
        }
    }

    /// Output callbacks since the output opened (blocks of up to 8192 frames: one per callback at
    /// usual buffer sizes), never started afresh (unlike
    /// [`Player::health`]'s count, which [`Player::take_health`] restarts): for a watch that
    /// compares counts over time.
    pub fn callback_count(&self) -> u64 {
        self.fault.beats.load(Ordering::Relaxed)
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
    fn open(session: Arc<Session>, cfg: &AudioConfig, found: Option<&cpal::Device>) -> Player {
        let shared = Arc::new(Shared {
            position: AtomicI64::new(0),
            playing: AtomicBool::new(false),
            speed: AtomicU32::new(1000),
            meters: Mutex::new(MeterSnapshot::default()),
            output_latency: latency::ReportedLatency::default(),
            heard: latency::HeardStamps::default(),
        });
        let want = session.sample_rate.hz();
        let want_ch = u16::try_from(main_channels(&session)).unwrap_or(2);
        let side_rate = session.sample_rate.as_f64() as f32;
        let new_side = |garbage: Receiver<Vec<Box<dyn Plugin>>>| {
            let mut side = Side::new(side_rate, garbage);
            side.gone_tracks(&session);
            Mutex::new(side)
        };
        match open_device(want, want_ch, cfg, found) {
            Ok((device, config, format, name, buffer_range)) => {
                // The chosen buffer size first; if the device refuses it, its default.
                let mut attempts = vec![config];
                if config.buffer_size != cpal::BufferSize::Default {
                    attempts.push(cpal::StreamConfig { buffer_size: cpal::BufferSize::Default, ..config });
                }
                let first = config;
                let opened = first_started(
                    attempts,
                    |config: &cpal::StreamConfig| -> Result<Opened, cpal::Error> {
                        let rate = config.sample_rate;
                        let (tx, rx) = channel();
                        let (gtx, grx) = channel();
                        let state = AudioState::new(rx, Arc::clone(&shared), Arc::clone(&session), f64::from(rate), gtx);
                        let fault = Arc::new(Fault::default());
                        let standard = |mut state: AudioState| {
                            stream::build_format(
                                &device,
                                *config,
                                format,
                                &fault,
                                &shared,
                                |_| {},
                                move |data, ch, cycle| state.fill_cycle(data, ch, cycle),
                            )
                        };
                        #[cfg(all(windows, feature = "asio"))]
                        let (stream, recovery) = if let Some(id) = asio_recovery::native::asio_id(&device) {
                            let recovery = asio_recovery::native::Recovery::new(id, *config, format, state);
                            (recovery.build(&device, &fault, &shared)?, Some(recovery))
                        } else {
                            (standard(state)?, None)
                        };
                        #[cfg(not(all(windows, feature = "asio")))]
                        let stream = standard(state)?;
                        Ok(Opened {
                            stream,
                            tx,
                            grx,
                            fault,
                            #[cfg(all(windows, feature = "asio"))]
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
                            #[cfg(all(windows, feature = "asio"))]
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
                            #[cfg(not(target_arch = "wasm32"))]
                            heartbeat: Mutex::new(None),
                            tx,
                            side: new_side(grx),
                            _stream: Some(stream),
                            #[cfg(all(windows, feature = "asio"))]
                            asio_device: {
                                use cpal::traits::DeviceTrait;
                                device.id().ok().filter(|id| id.host() == cpal::HostId::Asio).map(|_| device)
                            },
                            #[cfg(all(windows, feature = "asio"))]
                            asio_watch: Mutex::new(None),
                            #[cfg(all(windows, feature = "asio"))]
                            asio_recovery: recovery,
                            device_name: name,
                            device_rate: rate,
                            device_channels: config.channels,
                            device_buffer: buffer,
                            device_buffer_range: buffer_range,
                            device_buffer_running: running,
                            silent: false,
                            output_retried: config != first,
                        }
                    }
                    None => {
                        log::warn!("no usable audio stream; using a silent clock");
                        let (tx, rx) = channel();
                        let (gtx, grx) = channel();
                        let mut p = Player::silent_clock(shared, tx, rx, want, new_side(grx), gtx);
                        p.output_retried = true;
                        p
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

    /// A player on the silent clock, opening no device: the transport, meters and automation run
    /// while the device the user chose is away (see [`devices::missing_choice`]), and nothing else
    /// takes its place.
    pub fn without_device(session: Arc<Session>) -> Player {
        let shared = Arc::new(Shared {
            position: AtomicI64::new(0),
            playing: AtomicBool::new(false),
            speed: AtomicU32::new(1000),
            meters: Mutex::new(MeterSnapshot::default()),
            output_latency: latency::ReportedLatency::default(),
            heard: latency::HeardStamps::default(),
        });
        let (tx, rx) = channel();
        let (gtx, grx) = channel();
        let mut side = Side::new(session.sample_rate.as_f64() as f32, grx);
        side.gone_tracks(&session);
        let p = Player::silent_clock_with(shared, tx, rx, Arc::clone(&session), Mutex::new(side), gtx);
        p.side().return_old_sessions(&p.tx);
        p.update_session(session);
        p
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
            heartbeat: Mutex::new(None),
            tx,
            side,
            _stream: None,
            #[cfg(all(windows, feature = "asio"))]
            asio_device: None,
            #[cfg(all(windows, feature = "asio"))]
            asio_watch: Mutex::new(None),
            #[cfg(all(windows, feature = "asio"))]
            asio_recovery: None,
            device_name: "No audio device (silent)".into(),
            device_rate: rate,
            device_channels: 0,
            device_buffer: None,
            device_buffer_range: None,
            device_buffer_running: None,
            silent: true,
            output_retried: false,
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
            output_retried: false,
        }
    }

    /// Sends a new session snapshot to the audio thread, with freshly created (state-restored,
    /// prepared) instances of any third-party plugin it newly needs. Call on the UI thread.
    pub fn update_session(&self, s: Arc<Session>) {
        let (instances, gone) = {
            let mut side = self.side();
            (side.prepare(&s), side.gone_tracks(&s))
        };
        let _ = self.tx.send(Cmd::Session(s, instances));
        if !gone.is_empty() {
            let _ = self.tx.send(Cmd::Forget(gone));
        }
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

    /// Start playback at `from`, stopping at `end`, or looping `looped`.
    pub fn play(&self, from: Samples, end: Option<Samples>, looped: Option<Range>) {
        self.shared.position.store(from, Ordering::Relaxed);
        self.shared.playing.store(true, Ordering::Relaxed);
        let _ = self.tx.send(Cmd::Play { from, end, looped });
    }

    /// Feed live input (from a `record::Recorder`) into the mix for input monitoring.
    pub fn set_input(&self, ring: Arc<record::InputRing>) {
        let _ = self.tx.send(Cmd::Input(ring));
    }

    /// Play MIDI devices through record-enabled and input-monitored MIDI and instrument tracks.
    pub fn set_midi(&self, feed: Arc<midi::MidiFeed>) {
        let _ = self.tx.send(Cmd::Midi(feed));
    }

    /// Switch recording on or off. A record pass begun here gets its record stamp from the first
    /// output callback that plays after it (see [`Player::record_start_heard`]).
    pub fn set_recording(&self, on: bool) {
        if on {
            self.shared.heard.begin_record();
        }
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
        let _ = self.tx.send(Cmd::Stop);
    }

    pub fn locate(&self, at: Samples) {
        self.shared.position.store(at, Ordering::Relaxed);
        let _ = self.tx.send(Cmd::Locate(at));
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

    pub fn position(&self) -> Samples {
        self.shared.position.load(Ordering::Relaxed)
    }

    pub fn is_playing(&self) -> bool {
        self.shared.playing.load(Ordering::Relaxed)
    }

    /// The output latency the audio backend reports: from an output callback to when its first
    /// frame is heard. `None` for the silent clock, before the stream reported one, or after the
    /// stream was lost.
    pub fn output_latency(&self) -> Option<std::time::Duration> {
        self.shared.output_latency.get()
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
    ) -> Option<(latency::Moment, Option<std::time::Duration>)> {
        self.shared.heard.take_start_heard(sample as f64, rate, looped.map(|l| l.len() as f64), captured)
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
