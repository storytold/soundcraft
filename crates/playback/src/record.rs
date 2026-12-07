//! Audio input capture for recording.
//!
//! A [`Recorder`] opens the default input device. While armed, the input callback copies each
//! block into a preallocated lock-free ring (it never locks or allocates), and a writer thread
//! streams the ring into one WAV file per take, rewriting the header every second so a crash leaves
//! a playable file. A take that fills its file goes on in a new one ([`TakeFiles`]).

use std::fs::File;
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use soundcraft_model::TrackId;

/// What [`Recorder::finish`] returns: the files of the takes that hold audio, a take's files in
/// order, and the first problem met.
pub type Takes = (Vec<(TrackId, PathBuf)>, Option<String>);

/// How big a take's files get: each holds at most `samples` samples (frames × channels), so it can
/// be read back whole, and a take that fills one goes on in the file `part(first, n)` names, its
/// `n`-th (2, 3, …) after `first`.
#[derive(Debug, Clone, Copy)]
pub struct TakeFiles {
    /// The most samples (frames × channels, whole frames) a file holds; at least one frame is
    /// written to each file, whatever this says.
    pub samples: u64,
    /// The path of the take's `n`-th file (`n` = 2, 3, …) after `first`. It has to name a file
    /// that doesn't exist yet: one that does stops the take there, as any file it can't make.
    pub part: fn(&Path, usize) -> PathBuf,
}

/// Frames each block of a [`LiveTake`] sums up.
pub const LIVE_BLOCK: usize = 128;
/// Blocks a live take keeps per channel at most (three hours at 48 kHz); its file records on.
const LIVE_BLOCKS: usize = 1 << 22;

/// A take while it records, summed up for drawing: per channel, the (min, max) of each
/// [`LIVE_BLOCK`] frames so far.
pub type LiveTake = Vec<Vec<(f32, f32)>>;

const RING_SECONDS: usize = 4;
/// How long a recording input may go without a callback before it counts as gone.
const STALL: Duration = Duration::from_secs(2);
const GONE: u8 = 1;
const BROKEN: u8 = 2;
/// The stream was invalidated on a device that is still present (see `devices::stream_reset`).
const RESET: u8 = 3;
/// How long an input may deliver nothing but exact zeros on every channel, from the moment its
/// stream opened, before it counts as delivering no signal (see [`Recorder::signal`]).
pub const SILENT_AFTER: Duration = Duration::from_secs(1);

/// Whether an open input delivers a signal: any sample on any channel that is not exactly zero
/// (+0.0 or −0.0) since its stream opened. A real input's analog channels carry a noise floor, so
/// exact zeros on every channel for [`SILENT_AFTER`] mean the device sends no audio at this
/// configuration: for example an interface whose clock runs at another rate than the driver was
/// opened at (ASIO4ALL on a TASCAM Model 12 opened at 44.1 kHz while the interface runs at
/// 48 kHz). An interface with only digital inputs and nothing playing into them can deliver exact
/// zeros too: callers say what was measured and never block on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputSignal {
    /// Only exact zeros so far, for less than [`SILENT_AFTER`].
    Waiting,
    /// A sample that is not exactly zero arrived since the stream opened.
    Heard,
    /// Only exact zeros on every channel for at least [`SILENT_AFTER`] since the stream opened.
    Silent,
}

impl InputSignal {
    /// The name `audio.health` reports.
    pub fn name(self) -> &'static str {
        match self {
            InputSignal::Waiting => "waiting",
            InputSignal::Heard => "heard",
            InputSignal::Silent => "silent",
        }
    }
}

/// Why the input can't go on.
#[derive(Debug, Clone, PartialEq)]
pub enum Trouble {
    /// The device went away or stopped sending audio, or its callback hit a bug.
    Device(String),
    /// The device is still present but asked for the stream to be rebuilt (cpal's
    /// `StreamInvalidated` on any audio system, such as an ASIO driver's reset request). Reopening
    /// the device restores input.
    Reset(String),
    /// Writing a take failed (a full disk, say).
    Disk(String),
}

/// Single-producer single-consumer FIFO of samples (input callback → writer thread). The slots
/// are atomics, so it needs no lock and no `unsafe`.
struct CaptureRing {
    slots: Box<[AtomicU32]>,
    mask: usize,
    head: AtomicUsize,
    tail: AtomicUsize,
}

impl CaptureRing {
    fn new(capacity: usize) -> CaptureRing {
        let n = capacity.max(2).next_power_of_two();
        CaptureRing { slots: (0..n).map(|_| AtomicU32::new(0)).collect(), mask: n - 1, head: AtomicUsize::new(0), tail: AtomicUsize::new(0) }
    }

    /// Queue up to `n` samples (`sample(i)` is the i-th); returns how many fit.
    fn push(&self, n: usize, sample: impl Fn(usize) -> f32) -> usize {
        let head = self.head.load(Ordering::Relaxed);
        let n = n.min(self.slots.len().saturating_sub(head.wrapping_sub(self.tail.load(Ordering::Acquire))));
        for i in 0..n {
            if let Some(slot) = self.slots.get(head.wrapping_add(i) & self.mask) {
                slot.store(sample(i).to_bits(), Ordering::Relaxed);
            }
        }
        self.head.store(head.wrapping_add(n), Ordering::Release);
        n
    }

    fn pop_all(&self, out: &mut Vec<f32>) {
        let (tail, head) = (self.tail.load(Ordering::Relaxed), self.head.load(Ordering::Acquire));
        out.extend(
            (0..head.wrapping_sub(tail))
                .map(|i| self.slots.get(tail.wrapping_add(i) & self.mask).map_or(0.0, |s| f32::from_bits(s.load(Ordering::Relaxed)))),
        );
        self.tail.store(head, Ordering::Release);
    }
}

/// Whether an input sample is a signal: anything but exact zero. Shifting out the sign bit makes
/// −0.0 zero too; NaN, infinities and denormals count as a signal.
fn not_zero(x: f32) -> bool {
    x.to_bits() << 1 != 0
}

/// An input sample, or silence for NaN and infinities, which would poison the take and the mix.
fn finite(x: f32) -> f32 {
    if x.is_finite() { x } else { 0.0 }
}

struct Shared {
    armed: AtomicBool,
    ring: CaptureRing,
    /// Samples lost while the ring was full.
    dropped: AtomicUsize,
    /// Input callbacks so far, to tell a device that stopped sending.
    beats: AtomicU64,
    /// Set from the input stream when it can't go on: `GONE` or `BROKEN`.
    fault: AtomicU8,
    /// The first failure writing a take, until it's reported.
    failed: Mutex<Option<String>>,
    /// What the input stream's callbacks report (see [`Recorder::input_latency`]).
    input_latency: crate::latency::ReportedLatency,
    /// When the first sample of the armed take was captured (see [`Recorder::first_capture`]).
    first_capture: crate::latency::InstantCell,
    /// The same on the stream clock.
    first_capture_clock: crate::latency::ClockCell,
    /// Whether the input had reported its latency when the take's first sample was latched.
    first_capture_timed: AtomicBool,
    /// Whether any sample that is not exactly zero arrived since the stream opened, and the
    /// frames delivered before one did (see [`Recorder::signal`]).
    heard: AtomicBool,
    silent_frames: AtomicU64,
    /// `frames` at the end of the last block that held a sample that is not exactly zero, on any
    /// channel (see [`Recorder::quiet_for`]).
    last_any: AtomicU64,
    /// Input frames delivered since the stream opened (see [`Recorder::input_frames`]).
    frames: AtomicU64,
    /// Per device channel: whether a take records it now (see [`Recorder::silent_inputs`]). Only
    /// watched channels are looked at, so a channel nothing records (a Model 12's unused input
    /// delivers exact zeros by design) is never reported.
    watched: Box<[AtomicBool]>,
    /// Per device channel: `frames` at the end of the last block in which the channel, watched,
    /// delivered a sample that is not exactly zero (set to `frames` when the watch starts).
    last_heard: Box<[AtomicU64]>,
}

impl Shared {
    fn new(ring: CaptureRing, channels: usize) -> Shared {
        let (beats, fault, failed) = (AtomicU64::new(0), AtomicU8::new(0), Mutex::new(None));
        Shared {
            armed: AtomicBool::new(false),
            ring,
            dropped: AtomicUsize::new(0),
            beats,
            fault,
            failed,
            input_latency: Default::default(),
            first_capture: crate::latency::InstantCell::new(),
            first_capture_clock: Default::default(),
            first_capture_timed: AtomicBool::new(false),
            heard: AtomicBool::new(false),
            silent_frames: AtomicU64::new(0),
            last_any: AtomicU64::new(0),
            frames: AtomicU64::new(0),
            watched: (0..channels.max(1)).map(|_| AtomicBool::new(false)).collect(),
            last_heard: (0..channels.max(1)).map(|_| AtomicU64::new(0)).collect(),
        }
    }

    /// Note whether the input callback's `block` (interleaved, `frame` channels) carries a signal:
    /// on any channel since the stream opened (sticky, see [`InputSignal`]), and on each watched
    /// channel now (not sticky, see [`Recorder::silent_inputs`]). Real-time safe: relaxed atomics
    /// only, no allocation, no lock. Each watched channel is scanned until its first sample that is
    /// not exactly zero, so a channel with a signal or a noise floor costs a sample or two; only a
    /// watched channel of exact zeros is scanned whole (12 such channels of 256 frames measured
    /// at under 1 µs a callback). Every block is also scanned over all channels until its first
    /// sample that is not exactly zero, so an input that goes on delivering a signal costs a sample
    /// or two, and one that went to exact zeros (an interface unplugged under ASIO4ALL) is told
    /// apart ([`Recorder::quiet_for`]) at the cost the scan had before the first signal.
    fn listen(&self, block: &[f32], frame: usize) {
        let frame = frame.max(1);
        let n = (block.len() / frame) as u64;
        let end = self.frames.fetch_add(n, Ordering::Relaxed).wrapping_add(n);
        for (channel, (watched, heard)) in self.watched.iter().zip(self.last_heard.iter()).enumerate() {
            if watched.load(Ordering::Relaxed) && block.iter().skip(channel).step_by(frame).any(|x| not_zero(*x)) {
                heard.store(end, Ordering::Relaxed);
            }
        }
        if block.iter().any(|x| not_zero(*x)) {
            self.last_any.store(end, Ordering::Relaxed);
            self.heard.store(true, Ordering::Relaxed);
        } else if !self.heard.load(Ordering::Relaxed) {
            self.silent_frames.fetch_add(n, Ordering::Relaxed);
        }
    }

    /// See [`Recorder::quiet_for`]: frames since the last block with a signal, if one came.
    fn quiet_frames(&self) -> Option<u64> {
        self.heard.load(Ordering::Relaxed).then(|| self.frames.load(Ordering::Relaxed).saturating_sub(self.last_any.load(Ordering::Relaxed)))
    }

    /// Watch the device `channels` (and no others) from now on: each one's silence counts from
    /// here. Channels past the device's (a track with no input records `NO_INPUT_CHANNEL`) are
    /// left out: they record silence by design.
    fn watch(&self, channels: &[usize]) {
        let now = self.frames.load(Ordering::Relaxed);
        for (channel, (watched, heard)) in self.watched.iter().zip(self.last_heard.iter()).enumerate() {
            let on = channels.contains(&channel);
            if on {
                heard.store(now, Ordering::Relaxed);
            }
            watched.store(on, Ordering::Relaxed);
        }
    }

    /// The watched channels, each with the frames since it last delivered a sample that is not
    /// exactly zero.
    fn silence(&self) -> Vec<(usize, u64)> {
        let now = self.frames.load(Ordering::Relaxed);
        self.watched
            .iter()
            .zip(self.last_heard.iter())
            .enumerate()
            .filter(|(_, (watched, _))| watched.load(Ordering::Relaxed))
            .map(|(channel, (_, heard))| (channel, now.saturating_sub(heard.load(Ordering::Relaxed))))
            .collect()
    }

    /// See [`Recorder::signal`].
    fn signal(&self, rate: u32) -> InputSignal {
        if self.heard.load(Ordering::Relaxed) {
            InputSignal::Heard
        } else if self.silent_frames.load(Ordering::Relaxed) as f64 >= f64::from(rate) * SILENT_AFTER.as_secs_f64() {
            InputSignal::Silent
        } else {
            InputSignal::Waiting
        }
    }

    /// Latch the take's first sample, captured `at` and at `clock` on the stream clock (`None` where
    /// the input does not share the output's clock), the first time only: `timed` says whether the
    /// input had reported its latency, which `at` is moved back by. Only the input callback latches.
    #[cfg_attr(target_os = "freebsd", allow(dead_code))]
    fn latch_first_capture(&self, at: std::time::Instant, clock: Option<f64>, timed: bool) {
        if self.first_capture.get().is_none() {
            self.first_capture_timed.store(timed, Ordering::Relaxed);
            if let Some(clock) = clock {
                self.first_capture_clock.set_if_empty(clock);
            }
            self.first_capture.set_if_empty(at);
        }
    }

    fn clear_first_capture(&self) {
        self.first_capture.clear();
        self.first_capture_clock.clear();
        self.first_capture_timed.store(false, Ordering::Relaxed);
    }

    /// The latched first sample, when it was latched with the input latency known.
    fn first_capture(&self) -> Option<crate::latency::Moment> {
        let at = self.first_capture.get()?;
        self.first_capture_timed.load(Ordering::Relaxed).then_some(crate::latency::Moment { at, clock: self.first_capture_clock.get() })
    }

    /// Run the input callback's `work`. After a panic in it, the input is broken and does
    /// nothing more.
    fn guarded(&self, work: impl FnOnce()) {
        self.beats.fetch_add(1, Ordering::Relaxed);
        if self.fault.load(Ordering::Relaxed) != BROKEN && std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).is_err() {
            self.fault.store(BROKEN, Ordering::Relaxed);
        }
    }

    /// The input callback's work while armed. Samples that don't fit are owed (`owed`) and queued
    /// as silence before the next block, so the take keeps its timing.
    fn capture(&self, data: &[f32], owed: &mut usize) {
        *owed -= self.ring.push(*owed, |_| 0.0);
        let kept = if *owed == 0 { self.ring.push(data.len(), |i| data.get(i).copied().map_or(0.0, finite)) } else { 0 };
        *owed = owed.saturating_add(data.len() - kept);
        self.dropped.fetch_add(data.len() - kept, Ordering::Relaxed);
    }
}

/// Why capture could not be opened on the player's audio device.
#[derive(Debug)]
pub struct InputOpenError {
    pub message: String,
    /// CPAL may have discarded the active ASIO output buffers while opening capture.
    pub rebuild_output: bool,
}

impl From<String> for InputOpenError {
    fn from(message: String) -> Self {
        Self { message, rebuild_output: false }
    }
}

pub struct Recorder {
    shared: Arc<Shared>,
    /// Live input for monitoring (always fed while the input stream runs).
    pub monitor: Arc<InputRing>,
    #[cfg(not(target_os = "freebsd"))]
    _stream: Option<cpal::Stream>,
    pub device_name: String,
    pub sample_rate: u32,
    pub channels: usize,
    /// The take writer, and what each track's take holds so far.
    writer: Option<(std::thread::JoinHandle<(Takes, Vec<usize>)>, Vec<(TrackId, Arc<Mutex<LiveTake>>)>)>,
    /// The callback count last seen, and since when.
    seen: (u64, Instant),
    /// The device channels the last take recorded only exact zeros from (see
    /// [`Recorder::silent_in_take`]).
    silent_in_take: Vec<usize>,
    /// The device channels each track's take records, as armed (see [`Recorder::take_inputs`]).
    take_inputs: Vec<(TrackId, Vec<usize>)>,
}

/// The input stream: device samples are converted to f32 in a scratch buffer allocated here (so
/// the callback never allocates), then feed the monitor ring and, while armed, the capture.
#[cfg(not(target_os = "freebsd"))]
fn build_input<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    shared: &Arc<Shared>,
    monitor: &Arc<InputRing>,
) -> Result<cpal::Stream, cpal::Error>
where
    T: cpal::SizedSample,
    f32: cpal::FromSample<T>,
{
    use cpal::Sample;
    use cpal::traits::DeviceTrait;
    let (sh, errors) = (Arc::clone(shared), Arc::clone(shared));
    let mon = Arc::clone(monitor);
    let mut scratch = vec![0.0f32; 8192 * usize::from(config.channels).max(1)];
    let chunk = scratch.len();
    let frame = usize::from(config.channels).max(1);
    let rate = f64::from(config.sample_rate).max(1.0);
    let mut owed = 0;
    let device_latency = crate::latency::coreaudio_device_latency(device, true, config.sample_rate);
    let shared_clock = crate::latency::clock_usable(crate::latency::device_shares_stream_clock(device), device_latency);
    // Set by the error callback when cpal moves the stream to another default device.
    let moved = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let moved_by = Arc::clone(&moved);
    device.build_input_stream(
        config,
        move |data: &[T], info: &cpal::InputCallbackInfo| {
            crate::mark_audio_thread();
            sh.input_latency.observe(crate::latency::input_report(info));
            let called = std::time::Instant::now();
            let clock = crate::latency::clock_still_usable(shared_clock, device_latency, moved.load(Ordering::Relaxed));
            let captured = crate::latency::capture_clock(info, device_latency, clock);
            sh.guarded(|| {
                for (index, part) in data.chunks(chunk).enumerate() {
                    let Some(s) = scratch.get_mut(..part.len()) else { return };
                    for (o, x) in s.iter_mut().zip(part) {
                        *o = f32::from_sample(*x);
                    }
                    sh.listen(s, frame);
                    mon.push(s);
                    if sh.armed.load(Ordering::Acquire) {
                        // The take's first sample: this part's first frame, captured the reported
                        // input latency before the callback, and so on the stream clock.
                        let latency = sh.input_latency.get();
                        let into = (index * chunk / frame) as f64 / rate;
                        let back = latency.unwrap_or_default().as_secs_f64();
                        if let Some(at) = crate::latency::shift(called, into - back) {
                            sh.latch_first_capture(at, captured.map(|c| c + into), latency.is_some());
                        }
                        sh.capture(s, &mut owed);
                    } else {
                        owed = 0;
                    }
                }
            });
        },
        move |e: cpal::Error| {
            // Possibly the audio thread (see `crate::mark_audio_thread`).
            crate::mark_audio_thread();
            // cpal 0.18 reports every operation through one error type; a device that went away
            // or a stream that must be rebuilt (`StreamInvalidated`) stops capture.
            // `DeviceChanged` (a rerouted default device) and an xrun are not faults.
            if crate::devices::stream_lost(&e) {
                let code = if crate::devices::stream_reset(&e) { RESET } else { GONE };
                let _ = errors.fault.compare_exchange(0, code, Ordering::Relaxed, Ordering::Relaxed);
                errors.input_latency.lose();
            }
            if crate::latency::rerouted(&e) {
                moved_by.store(true, Ordering::Relaxed);
            }
            log::warn!("input stream error: {e}");
        },
        None,
    )
}

/// The input configuration at `rate` when the device offers one: the best sample format first,
/// then the most channels (so a stereo interface is preferred over a mono one). `None` lets the
/// caller use the device's default input configuration (the mix resamples when the rates differ).
fn pick_input_config(configs: &[cpal::SupportedStreamConfigRange], rate: u32) -> Option<cpal::SupportedStreamConfig> {
    configs
        .iter()
        .filter_map(|c| {
            let rank = crate::devices::format_rank(c.sample_format())?;
            if !c.contains_rate(rate) {
                return None;
            }
            c.try_with_sample_rate(rate).map(|config| (rank, std::cmp::Reverse(c.channels()), config))
        })
        .min_by_key(|(rank, channels, _)| (*rank, *channels))
        .map(|(_, _, config)| config)
}

#[cfg(any(test, not(target_os = "freebsd")))]
fn input_config_at_rate(
    configs: &[cpal::SupportedStreamConfigRange],
    preferred_rate: Option<u32>,
    required_rate: Option<u32>,
) -> Result<Option<cpal::SupportedStreamConfig>, String> {
    if let Some(rate) = required_rate {
        if configs.is_empty() {
            return Err("the active ASIO device reports no input configurations".into());
        }
        // An active ASIO input and output share the same driver clock.
        return pick_input_config(configs, rate).map(Some).ok_or_else(|| format!("ASIO input does not support the active output rate ({rate} Hz)"));
    }
    Ok(preferred_rate.and_then(|rate| pick_input_config(configs, rate)))
}

#[cfg(any(test, not(target_os = "freebsd")))]
fn start_capture<S, E: std::fmt::Display>(
    mut config: cpal::StreamConfig,
    shared_asio: bool,
    mut build: impl FnMut(cpal::StreamConfig) -> Result<S, E>,
    play: impl FnOnce(&S) -> Result<(), E>,
) -> Result<S, InputOpenError> {
    let stream = match build(config) {
        Err(e) if !shared_asio && config.buffer_size != cpal::BufferSize::Default => {
            log::warn!("cannot open the input with buffer {:?}: {e}; using the device default", config.buffer_size);
            config.buffer_size = cpal::BufferSize::Default;
            build(config)
        }
        result => result,
    };
    // CPAL 0.18 may remove the output buffers before a duplex build fails. Retrying here
    // could succeed with capture only. Let the player restore output before another attempt.
    stream
        .and_then(|stream| {
            play(&stream)?;
            Ok(stream)
        })
        .map_err(|error| InputOpenError { message: error.to_string(), rebuild_output: shared_asio })
}

impl Recorder {
    /// Open the default input device. Errors when there is none (the caller shows a message).
    pub fn open() -> Result<Recorder, String> {
        Recorder::open_with(&crate::AudioConfig::default())
    }

    /// Open the input device `audio` chooses (else the default) at its chosen rate and buffer
    /// size when the device offers them, else at the device's defaults. Integer devices (ASIO
    /// drivers usually are) are converted to f32.
    pub fn open_with(audio: &crate::AudioConfig) -> Result<Recorder, String> {
        Recorder::open_on(audio, None)
    }

    /// [`Recorder::open_with`] on the input device `found` when the caller already looked it up
    /// (see `devices::open_in_order`).
    #[cfg(not(target_os = "freebsd"))]
    pub(crate) fn open_on(audio: &crate::AudioConfig, found: Option<&cpal::Device>) -> Result<Recorder, String> {
        let device = match found {
            Some(d) => d.clone(),
            None => crate::devices::device(&crate::devices::host(audio), audio.input.as_deref(), false).ok_or("no audio input device")?,
        };
        Self::open_on_device(&device, audio, None).map_err(|error| error.message)
    }

    /// Open capture on `device`. `shared_output` is the rate and buffer of the ASIO output already
    /// running on the same driver, which the input must match (see `Player::open_input`); `None`
    /// opens it at `audio`'s choices as [`Recorder::open_with`] does.
    #[cfg(not(target_os = "freebsd"))]
    pub(crate) fn open_on_device(
        device: &cpal::Device,
        audio: &crate::AudioConfig,
        shared_output: Option<(u32, cpal::BufferSize)>,
    ) -> Result<Recorder, InputOpenError> {
        use cpal::traits::{DeviceTrait, StreamTrait};
        let required_rate = shared_output.map(|(rate, _)| rate);
        let name = crate::devices::device_name(device).unwrap_or_else(|| "Input".into());
        // At the chosen rate when the device offers it, so input and output run together: the
        // best format first, then the most channels.
        let configs: Vec<_> = match device.supported_input_configs() {
            Ok(configs) => configs.collect(),
            Err(err) if required_rate.is_some() => return Err(err.to_string().into()),
            Err(_) => Vec::new(),
        };
        let cfg = match input_config_at_rate(&configs, audio.sample_rate, required_rate)? {
            Some(c) => c,
            None => {
                let d = device.default_input_config().map_err(|e| e.to_string())?;
                // cpal 0.18's default can name a format these callbacks do not decode (e.g. F64);
                // open the same rate and channels in a format they do.
                if crate::devices::format_rank(d.sample_format()).is_some() {
                    d
                } else {
                    crate::devices::supported_format_config(&configs, d.sample_rate(), d.channels())
                        .ok_or_else(|| format!("unsupported input sample format {:?}", d.sample_format()))?
                }
            }
        };
        let format = cfg.sample_format();
        if crate::devices::format_rank(format).is_none() {
            return Err(format!("unsupported input sample format {format:?}").into());
        }
        let mut config = cfg.config();
        config.buffer_size = shared_output.map_or_else(|| crate::devices::buffer_size(audio.buffer_size, cfg.buffer_size()), |(_, buffer)| buffer);
        let channels = usize::from(config.channels).max(1);
        let ring = CaptureRing::new((config.sample_rate as usize).saturating_mul(channels * RING_SECONDS).min(1 << 25));
        let shared = Arc::new(Shared::new(ring, channels));
        let monitor = InputRing::new(usize::from(config.channels), config.sample_rate);
        let build = |config: cpal::StreamConfig| match format {
            cpal::SampleFormat::I32 => build_input::<i32>(device, config, &shared, &monitor),
            cpal::SampleFormat::I24 => build_input::<cpal::I24>(device, config, &shared, &monitor),
            cpal::SampleFormat::I16 => build_input::<i16>(device, config, &shared, &monitor),
            _ => build_input::<f32>(device, config, &shared, &monitor),
        };
        let stream = start_capture(config, shared_output.is_some(), build, StreamTrait::play)?;
        let seen = (0, Instant::now());
        Ok(Recorder {
            monitor,
            shared,
            _stream: Some(stream),
            device_name: name,
            sample_rate: config.sample_rate,
            channels,
            writer: None,
            seen,
            silent_in_take: Vec::new(),
            take_inputs: Vec::new(),
        })
    }

    #[cfg(target_os = "freebsd")]
    pub(crate) fn open_on(_audio: &crate::AudioConfig, _found: Option<&cpal::Device>) -> Result<Recorder, String> {
        Err("recording is not supported on this platform yet".into())
    }

    /// The input latency the audio backend reports: from when an input callback's first frame was
    /// captured to the callback. `None` before the stream reported one, or after it was lost.
    pub fn input_latency(&self) -> Option<std::time::Duration> {
        self.shared.input_latency.get()
    }

    /// When the first sample of the armed take was captured: its input callback's time less the
    /// reported input latency, and its capture time on the stream clock (none where the input does
    /// not share the output's clock, see [`crate::latency::shares_stream_clock`]). `None` until
    /// the first armed input callback, and for a take whose first callback came before the input
    /// reported its latency (a later report does not tell when that sample was captured).
    pub fn first_capture(&self) -> Option<crate::latency::Moment> {
        self.shared.first_capture()
    }

    /// Create each take's file and start recording into them: a track's take records the given
    /// input channels into a new file, and into further files as `files` says.
    pub fn arm(&mut self, takes: Vec<(TrackId, Vec<usize>, PathBuf)>, files: TakeFiles) -> Result<(), String> {
        if self.writer.is_some() {
            return Err("already recording".into());
        }
        let takes = takes
            .into_iter()
            .map(|(id, inputs, path)| TakeWriter::create(id, inputs, path, self.sample_rate, files))
            .collect::<Result<Vec<_>, _>>()?;
        let live = takes.iter().map(|t| (t.id, Arc::clone(&t.live))).collect();
        self.take_inputs = takes.iter().map(|t| (t.id, t.inputs.clone())).collect();
        let recorded: Vec<usize> = takes.iter().flat_map(|t| t.inputs.iter().copied()).collect();
        self.shared.watch(&recorded);
        self.silent_in_take.clear();
        let ring = &self.shared.ring;
        ring.tail.store(ring.head.load(Ordering::Acquire), Ordering::Release);
        *self.shared.failed.lock().unwrap_or_else(PoisonError::into_inner) = None;
        self.shared.clear_first_capture();
        self.shared.armed.store(true, Ordering::Release);
        let (shared, channels) = (Arc::clone(&self.shared), self.channels);
        match std::thread::Builder::new().name("take writer".into()).spawn(move || write_takes(&shared, takes, channels)) {
            Ok(w) => self.writer = Some((w, live)),
            Err(e) => {
                self.shared.armed.store(false, Ordering::Release);
                self.shared.watch(&[]);
                return Err(e.to_string());
            }
        }
        Ok(())
    }

    /// What the take recording onto `track` holds so far.
    pub fn live_take(&self, track: TrackId) -> Option<MutexGuard<'_, LiveTake>> {
        let (_, take) = self.writer.as_ref()?.1.iter().find(|(id, _)| *id == track)?;
        Some(take.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Why the input can't go on, if it can't: the device went away or, while recording, stopped
    /// sending audio; its callback hit a bug; or writing a take failed (reported once).
    pub fn trouble(&mut self) -> Option<Trouble> {
        if let Some(e) = self.shared.failed.lock().unwrap_or_else(PoisonError::into_inner).take() {
            return Some(Trouble::Disk(e));
        }
        let name = &self.device_name;
        match self.shared.fault.load(Ordering::Relaxed) {
            GONE => return Some(Trouble::Device(format!("“{name}” is unavailable"))),
            RESET => return Some(Trouble::Reset(format!("“{name}” asked to be reopened"))),
            BROKEN => return Some(Trouble::Device("the audio input hit an internal error (see the log)".into())),
            _ => {}
        }
        let beats = self.shared.beats.load(Ordering::Relaxed);
        if beats != self.seen.0 || !self.shared.armed.load(Ordering::Relaxed) {
            self.seen = (beats, Instant::now());
        }
        (self.seen.1.elapsed() >= STALL).then(|| Trouble::Device(format!("“{name}” stopped sending audio")))
    }

    /// Whether this input delivered a signal since its stream opened (see [`InputSignal`]).
    pub fn signal(&self) -> InputSignal {
        self.shared.signal(self.sample_rate)
    }

    /// How long the input has delivered only exact zeros on every channel since the last sample
    /// that was not exactly zero, by the frames it delivered: `None` while it has delivered no
    /// signal since the stream opened (see [`Recorder::signal`]). Not sticky, and over every
    /// channel: an input that delivered a signal and then only exact zeros, as one behind
    /// ASIO4ALL whose interface was unplugged, which goes on calling back.
    pub fn quiet_for(&self) -> Option<Duration> {
        let rate = u64::from(self.sample_rate.max(1));
        self.shared.quiet_frames().map(|frames| Duration::from_micros(frames.saturating_mul(1_000_000) / rate))
    }

    /// The input frames delivered (see [`Recorder::input_frames`]) up to the end of the last block
    /// that held a sample that is not exactly zero, on any channel: `None` while it has delivered no
    /// signal since the stream opened. Unlike [`Recorder::quiet_for`] it does not read as a recent
    /// signal when the stream stops calling back: whether a signal came after a moment is whether
    /// this passed the frames delivered at that moment.
    pub fn signal_frames(&self) -> Option<u64> {
        self.shared.heard.load(Ordering::Relaxed).then(|| self.shared.last_any.load(Ordering::Relaxed))
    }

    /// The device channels the take recording now records (0-based; "In 5" is 4), each with how
    /// long it has delivered only exact zeros: since its last sample that is not exactly zero, or
    /// since the recording started. Empty while not recording. Unlike [`Recorder::signal`] this is
    /// not sticky, and looks only at the channels a take records: a channel nothing records is
    /// never counted (a TASCAM Model 12 delivers exact zeros on an unused input by design).
    pub fn input_silence(&self) -> Vec<(usize, Duration)> {
        let rate = u64::from(self.sample_rate.max(1));
        self.shared.silence().into_iter().map(|(channel, frames)| (channel, Duration::from_micros(frames.saturating_mul(1_000_000) / rate))).collect()
    }

    /// The recorded channels (see [`Recorder::input_silence`]) that have delivered only exact zeros
    /// for at least [`SILENT_AFTER`]: an input that went dead while the stream runs on (a cable
    /// pulled, an interface unplugged under ASIO4ALL, which goes on calling back with zeros).
    ///
    /// Only exact zeros count, never a quiet signal: an analog input carries its noise floor, so
    /// exact zeros on it mean nothing reaches the converter's output, while a level threshold
    /// would flag a quiet mic or a pause in a quiet source as trouble. A floor-only input (a
    /// preamp with nothing plugged in) is not reported: it is indistinguishable from a quiet room.
    pub fn silent_inputs(&self) -> Vec<usize> {
        self.input_silence().into_iter().filter(|(_, silent)| *silent >= SILENT_AFTER).map(|(channel, _)| channel).collect()
    }

    /// The device channels (0-based) the last finished take recorded only exact zeros from, from
    /// its first frame to its last. Channels past the device's (a track with no input) are left
    /// out: they record silence by design.
    pub fn silent_in_take(&self) -> &[usize] {
        &self.silent_in_take
    }

    /// The device channels (0-based) each track's take of the last recording records, in the
    /// order of the take file's channels: channel `k` of a track's take is its `k`-th input.
    pub fn take_inputs(&self) -> &[(TrackId, Vec<usize>)] {
        &self.take_inputs
    }

    /// Input callbacks since the stream opened.
    pub fn input_callbacks(&self) -> u64 {
        self.shared.beats.load(Ordering::Relaxed)
    }

    /// Input frames delivered since the stream opened.
    pub fn input_frames(&self) -> u64 {
        self.shared.frames.load(Ordering::Relaxed)
    }

    /// A recorder with no stream, for tests of the code that watches one (other crates' tests
    /// cannot open a device). [`Recorder::listen_for_test`] feeds it as its callback would.
    #[doc(hidden)]
    pub fn detached(device_name: &str, sample_rate: u32, channels: usize) -> Recorder {
        Recorder {
            shared: Arc::new(Shared::new(CaptureRing::new(1 << 16), channels)),
            monitor: InputRing::new(channels, sample_rate),
            #[cfg(not(target_os = "freebsd"))]
            _stream: None,
            device_name: device_name.into(),
            sample_rate,
            channels,
            writer: None,
            seen: (0, Instant::now()),
            silent_in_take: Vec::new(),
            take_inputs: Vec::new(),
        }
    }

    /// Feed a [`Recorder::detached`] interleaved input `block` as its input callback would: the
    /// signal checks, and the take while armed.
    #[doc(hidden)]
    pub fn listen_for_test(&self, block: &[f32]) {
        self.shared.beats.fetch_add(1, Ordering::Relaxed);
        self.shared.listen(block, self.channels);
        if self.shared.armed.load(Ordering::Acquire) {
            self.shared.capture(block, &mut 0);
        }
    }

    /// Whether the input stream asked to be rebuilt ([`Trouble::Reset`]); unlike
    /// [`Recorder::trouble`] it reports nothing else and takes nothing it reports once.
    pub fn reset_requested(&self) -> bool {
        self.shared.fault.load(Ordering::Relaxed) == RESET
    }

    /// Input the current take has lost to a slow disk so far, in milliseconds.
    pub fn lost_ms(&self) -> u64 {
        let frames = self.shared.dropped.load(Ordering::Relaxed) / self.channels.max(1);
        (frames as u64).saturating_mul(1000) / u64::from(self.sample_rate.max(1))
    }

    pub fn finish(&mut self) -> Takes {
        self.shared.armed.store(false, Ordering::Release);
        self.shared.watch(&[]);
        let ((takes, problem), silent) = self.writer.take().and_then(|(w, _)| w.join().ok()).unwrap_or_default();
        self.silent_in_take = silent.into_iter().filter(|&channel| channel < self.channels).collect();
        let lost = self.shared.dropped.swap(0, Ordering::Relaxed) / self.channels.max(1);
        let slow =
            (lost > 0).then(|| format!("{} ms of input lost: the disk was too slow", lost.saturating_mul(1000) / self.sample_rate.max(1) as usize));
        (takes, problem.or(slow))
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.finish();
    }
}

/// Write the armed takes until the recording stops. Returns them, and the device channels that
/// recorded only exact zeros into a take that holds frames (sorted, each once).
fn write_takes(shared: &Shared, mut takes: Vec<TakeWriter>, channels: usize) -> (Takes, Vec<usize>) {
    let (mut block, mut header_written, mut reported) = (Vec::new(), Instant::now(), false);
    loop {
        let stopping = !shared.armed.load(Ordering::Acquire);
        // The ring holds interleaved samples and a pop can end mid-frame: write whole frames and
        // keep the remainder for the next pop, so channels never shift.
        shared.ring.pop_all(&mut block);
        let whole = block.len() - block.len() % channels.max(1);
        takes.iter_mut().for_each(|t| t.write(&block[..whole], channels));
        block.drain(..whole);
        if !reported && let Some(e) = takes.iter().find_map(|t| t.error.clone()) {
            *shared.failed.lock().unwrap_or_else(PoisonError::into_inner) = Some(e);
            reported = true;
        }
        if stopping {
            break;
        }
        if header_written.elapsed() >= Duration::from_secs(1) {
            header_written = Instant::now();
            takes.iter_mut().for_each(TakeWriter::write_header);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let (mut done, mut problem, mut silent) = (Vec::new(), None, Vec::new());
    for mut t in takes {
        t.write_header();
        if t.frames + t.before > 0 {
            silent.extend(t.inputs.iter().zip(&t.heard).filter(|(_, heard)| !**heard).map(|(&channel, _)| channel));
        }
        done.extend(t.full.drain(..).map(|path| (t.id, path)));
        if t.frames == 0 {
            let _ = std::fs::remove_file(&t.path);
        } else {
            done.push((t.id, t.path));
        }
        problem = problem.or(t.error);
    }
    silent.sort_unstable();
    silent.dedup();
    ((done, problem), silent)
}

/// One take's files. After an error it stops writing; the header of its file keeps covering what
/// was written.
struct TakeWriter {
    id: TrackId,
    inputs: Vec<usize>,
    /// The file it writes now.
    path: PathBuf,
    file: File,
    /// The take's files before `path`, full, in order.
    full: Vec<PathBuf>,
    rate: u32,
    /// Frames in `path`.
    frames: u64,
    /// Frames in the files in `full`.
    before: u64,
    /// Frames a file holds at most.
    limit: u64,
    /// Names the take's next file ([`TakeFiles::part`]).
    part: fn(&Path, usize) -> PathBuf,
    error: Option<String>,
    live: Arc<Mutex<LiveTake>>,
    /// Per input: whether it delivered a sample that is not exactly zero into this take.
    heard: Vec<bool>,
}

/// A new take file at `path`, its folder made if needed; never one that's there already.
fn create_take_file(path: &Path) -> Result<File, String> {
    let file = path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| File::create_new(path));
    file.map_err(|e| format!("{}: {e}", path.display()))
}

impl TakeWriter {
    fn create(id: TrackId, inputs: Vec<usize>, path: PathBuf, rate: u32, files: TakeFiles) -> Result<TakeWriter, String> {
        let file = create_take_file(&path)?;
        let live = Arc::new(Mutex::new(vec![Vec::new(); inputs.len()]));
        let limit = (files.samples / inputs.len().max(1) as u64).max(1);
        let (full, part) = (Vec::new(), files.part);
        let heard = vec![false; inputs.len()];
        let mut take = TakeWriter { id, inputs, path, file, full, rate, frames: 0, before: 0, limit, part, error: None, live, heard };
        take.write_header();
        take.error.take().map_or(Ok(take), Err)
    }

    /// Append this take's channels of `block` (interleaved, `channels` wide), going on in a new
    /// file whenever this one is full.
    fn write(&mut self, mut block: &[f32], channels: usize) {
        let channels = channels.max(1);
        while !block.is_empty() && self.error.is_none() {
            if self.frames >= self.limit {
                self.next_file();
                continue;
            }
            let room = usize::try_from(self.limit - self.frames).unwrap_or(usize::MAX).saturating_mul(channels);
            let (now, rest) = block.split_at(room.min(block.len()));
            let bytes: Vec<u8> = now
                .chunks_exact(channels)
                .flat_map(|f| self.inputs.iter().flat_map(move |&i| f.get(i).copied().unwrap_or(0.0).to_le_bytes()))
                .collect();
            match self.file.write_all(&bytes) {
                Ok(()) => {
                    self.summarize(now, channels);
                    for (heard, &i) in self.heard.iter_mut().zip(&self.inputs) {
                        *heard = *heard || now.chunks_exact(channels).any(|f| f.get(i).is_some_and(|x| not_zero(*x)));
                    }
                    self.frames += (now.len() / channels) as u64;
                }
                Err(e) => self.fail(e),
            }
            block = rest;
        }
    }

    /// Close the full file with its final header and go on in the take's next one.
    fn next_file(&mut self) {
        self.write_header();
        if self.error.is_some() {
            return;
        }
        let first = self.full.first().unwrap_or(&self.path);
        let next = (self.part)(first, self.full.len() + 2);
        match create_take_file(&next) {
            Ok(file) => {
                self.file = file;
                self.full.push(std::mem::replace(&mut self.path, next));
                self.before += std::mem::take(&mut self.frames);
                self.write_header();
            }
            Err(e) => {
                self.error.get_or_insert(e);
            }
        }
    }

    /// Add this take's channels of `block` to its live take.
    fn summarize(&self, block: &[f32], channels: usize) {
        let mut live = self.live.lock().unwrap_or_else(PoisonError::into_inner);
        for (f, n) in block.chunks_exact(channels).zip(self.before + self.frames..) {
            let at = (n / LIVE_BLOCK as u64) as usize;
            for (blocks, &i) in live.iter_mut().zip(&self.inputs) {
                let v = f.get(i).copied().unwrap_or(0.0);
                match blocks.get_mut(at) {
                    Some(b) => *b = (b.0.min(v), b.1.max(v)),
                    None if at < LIVE_BLOCKS => blocks.push((v, v)),
                    None => {}
                }
            }
        }
    }

    fn write_header(&mut self) {
        let header = match craft_audio::wav_float_header(self.rate, u16::try_from(self.inputs.len()).unwrap_or(u16::MAX), self.frames) {
            Ok(h) => h,
            Err(e) => return self.fail(e),
        };
        let f = &mut self.file;
        if let Err(e) = f.seek(SeekFrom::Start(0)).and_then(|_| f.write_all(&header)).and_then(|()| f.seek(SeekFrom::End(0))) {
            self.fail(e);
        }
    }

    fn fail(&mut self, e: impl std::fmt::Display) {
        self.error.get_or_insert_with(|| format!("{}: {e}", self.path.display()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(path: &PathBuf) -> Vec<Vec<f32>> {
        craft_audio::decode(&std::fs::read(path).unwrap(), None).unwrap().1.channels
    }

    /// The `n`-th file of the take whose first file is `first`, in these tests.
    fn part(first: &Path, n: usize) -> PathBuf {
        first.with_file_name(format!("{}-{n}.wav", first.file_stem().unwrap().to_string_lossy()))
    }

    /// Files no take in these tests fills.
    pub(super) const ONE_FILE: TakeFiles = TakeFiles { samples: u64::MAX, part };

    #[test]
    fn a_full_ring_owes_the_lost_samples_as_silence() {
        let shared = Shared::new(CaptureRing::new(8), 2);
        let (mut owed, mut out) = (0, Vec::new());
        shared.capture(&[1.0; 6], &mut owed);
        shared.capture(&[2.0; 4], &mut owed);
        shared.ring.pop_all(&mut out);
        shared.capture(&[3.0; 2], &mut owed);
        shared.ring.pop_all(&mut out);
        assert_eq!(out, [vec![1.0; 6], vec![2.0; 2], vec![0.0; 2], vec![3.0; 2]].concat());
        assert_eq!((owed, shared.dropped.load(Ordering::Relaxed)), (0, 2));
    }

    /// A take whose first sample was latched before the input reported its latency gets no
    /// capture moment, even once a later callback reports one: the latched moment lacks it.
    #[test]
    fn a_first_capture_latched_without_the_input_latency_is_not_a_capture_moment() {
        let shared = Shared::new(CaptureRing::new(8), 2);
        let t = std::time::Instant::now();
        shared.latch_first_capture(t, Some(10.0), false);
        shared.latch_first_capture(t + std::time::Duration::from_millis(5), Some(10.005), true);
        assert_eq!(shared.first_capture(), None);
        // The next take, latched with the latency known.
        shared.clear_first_capture();
        shared.latch_first_capture(t, Some(10.0), true);
        shared.latch_first_capture(t + std::time::Duration::from_millis(5), Some(10.005), false);
        let moment = shared.first_capture().unwrap();
        assert_eq!(moment.clock, Some(10.0));
        let d = moment.at.max(t) - moment.at.min(t);
        assert!(d < std::time::Duration::from_micros(1), "{d:?}");
    }

    #[test]
    fn nan_and_infinite_input_records_as_silence() {
        let shared = Shared::new(CaptureRing::new(8), 2);
        let (mut owed, mut out) = (0, Vec::new());
        shared.capture(&[0.5, f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -0.5], &mut owed);
        shared.ring.pop_all(&mut out);
        assert_eq!(out, [0.5, 0.0, 0.0, 0.0, -0.5]);
    }

    /// Build a cpal configuration range for tests with a 64..1024-frame buffer.
    fn range(channels: u16, min: u32, max: u32, format: cpal::SampleFormat) -> cpal::SupportedStreamConfigRange {
        cpal::SupportedStreamConfigRange::new(channels, min, max, cpal::SupportedBufferSize::Range { min: 64, max: 1024 }, format)
    }

    /// At the chosen rate, input selection prefers the best supported format, then more channels; a rate the device
    /// does not offer returns `None` so the caller can fall back.
    #[test]
    fn input_config_prefers_the_best_format_then_more_channels_at_the_chosen_rate() {
        let configs = [
            range(1, 44_100, 192_000, cpal::SampleFormat::I32),
            range(2, 44_100, 96_000, cpal::SampleFormat::I16),
            range(2, 48_000, 96_000, cpal::SampleFormat::F32),
            range(8, 44_100, 48_000, cpal::SampleFormat::F32),
        ];
        let c = pick_input_config(&configs, 96_000).unwrap();
        assert_eq!((c.sample_rate(), c.channels(), c.sample_format()), (96_000, 2, cpal::SampleFormat::F32));
        let c = pick_input_config(&configs, 48_000).unwrap();
        assert_eq!((c.sample_rate(), c.channels(), c.sample_format()), (48_000, 8, cpal::SampleFormat::F32), "more channels win in the same format");
        assert!(pick_input_config(&configs, 192_001).is_none(), "an unsupported rate falls back to the device default");
    }

    #[test]
    fn input_config_accepts_a_twelve_channel_packed_pcm_device() {
        let configs = [range(12, 44_100, 48_000, cpal::SampleFormat::I24)];
        let config = pick_input_config(&configs, 48_000).unwrap();
        assert_eq!(config.channels(), 12);
        assert_eq!(config.sample_format(), cpal::SampleFormat::I24);
    }

    #[test]
    fn shared_asio_input_cannot_fall_back_to_another_rate() {
        assert_eq!(input_config_at_rate(&[], None, Some(48_000)).unwrap_err(), "the active ASIO device reports no input configurations");
        let configs = [range(12, 44_100, 48_000, cpal::SampleFormat::I24)];
        let config = input_config_at_rate(&configs, None, Some(48_000)).unwrap().unwrap();
        assert_eq!(config.sample_rate(), 48_000);
        assert!(input_config_at_rate(&configs, None, Some(96_000)).is_err());
        assert!(input_config_at_rate(&configs, Some(96_000), None).unwrap().is_none());
    }

    #[test]
    fn shared_asio_build_failure_requires_output_restore_before_retry() {
        let config = cpal::StreamConfig { channels: 2, sample_rate: 48_000, buffer_size: cpal::BufferSize::Fixed(256) };
        let mut attempted = Vec::new();
        let build = |config: cpal::StreamConfig| {
            attempted.push(config.buffer_size);
            if config.buffer_size == cpal::BufferSize::Default { Ok(()) } else { Err("duplex build refused") }
        };
        let error = start_capture(config, true, build, |()| Ok(())).unwrap_err();
        assert!(error.rebuild_output);
        assert_eq!(error.message, "duplex build refused");
        assert_eq!(attempted, [cpal::BufferSize::Fixed(256)]);
    }

    #[test]
    fn standalone_capture_can_retry_and_shared_capture_can_succeed() {
        let config = cpal::StreamConfig { channels: 2, sample_rate: 48_000, buffer_size: cpal::BufferSize::Fixed(256) };
        let fallback = start_capture(
            config,
            false,
            |attempt| match attempt.buffer_size {
                cpal::BufferSize::Default => Ok(attempt.buffer_size),
                cpal::BufferSize::Fixed(_) => Err("fixed buffer refused"),
            },
            |_| Ok(()),
        );
        assert_eq!(fallback.unwrap(), cpal::BufferSize::Default);
        let duplex = start_capture(config, true, |attempt| Ok(attempt.buffer_size), |_| Ok::<(), &str>(()));
        assert_eq!(duplex.unwrap(), cpal::BufferSize::Fixed(256));
    }

    fn recorder(shared: &Arc<Shared>) -> Recorder {
        Recorder {
            shared: Arc::clone(shared),
            monitor: InputRing::new(1, 48_000),
            #[cfg(not(target_os = "freebsd"))]
            _stream: None,
            device_name: "Mic In".into(),
            sample_rate: 48_000,
            channels: 1,
            writer: None,
            seen: (0, Instant::now()),
            silent_in_take: Vec::new(),
            take_inputs: Vec::new(),
        }
    }

    /// An input is silent once it delivered only exact zeros (either sign) on every channel for
    /// `SILENT_AFTER`; one sample that is not exactly zero, on any channel and however small,
    /// makes it heard for the rest of the stream.
    #[test]
    fn an_input_of_exact_zeros_for_a_second_is_silent_and_any_signal_ends_it() {
        let shared = Shared::new(CaptureRing::new(64), 2);
        let block = [0.0f32, -0.0, 0.0, -0.0];
        assert_eq!(shared.signal(1_000), InputSignal::Waiting);
        for _ in 0..249 {
            shared.listen(&block, 2);
        }
        assert_eq!(shared.signal(1_000), InputSignal::Waiting, "498 of 1000 frames");
        for _ in 0..251 {
            shared.listen(&block, 2);
        }
        assert_eq!(shared.signal(1_000), InputSignal::Silent, "1000 frames of exact zeros at 1 kHz");
        // A noise floor far below anything audible (one LSB of 24 bits) on the second channel.
        shared.listen(&[0.0, 1.0 / 8_388_608.0, 0.0, 0.0], 2);
        assert_eq!(shared.signal(1_000), InputSignal::Heard);
        for _ in 0..10_000 {
            shared.listen(&block, 2);
        }
        assert_eq!(shared.signal(1_000), InputSignal::Heard, "real silence after a signal is not flagged");
        let noisy = Shared::new(CaptureRing::new(64), 2);
        noisy.listen(&[0.0, 0.0, 1e-30, 0.0], 2);
        assert_eq!(noisy.signal(1_000), InputSignal::Heard, "a denormal is a signal");
        let r = recorder(&Arc::new(noisy));
        assert_eq!(r.signal(), InputSignal::Heard);
    }

    /// Windows, ASIO4ALL with a TASCAM Model 12 unplugged while nothing records: the driver went
    /// on calling back with exact zeros, and the sticky signal said nothing of it. How long every
    /// channel has delivered exact zeros since the last signal tells it, armed or not.
    #[test]
    fn an_input_that_goes_to_exact_zeros_after_a_signal_is_told_how_long() {
        let r = Recorder::detached("ASIO4ALL v2", 1_000, 2);
        let zeros = [0.0f32; 200];
        r.listen_for_test(&zeros);
        assert_eq!(r.quiet_for(), None, "no signal yet: nothing to go quiet");
        r.listen_for_test(&[0.0, 1e-5].repeat(100));
        assert_eq!(r.quiet_for(), Some(Duration::ZERO));
        for _ in 0..12 {
            r.listen_for_test(&zeros);
        }
        assert_eq!(r.quiet_for(), Some(Duration::from_millis(1_200)), "1200 frames at 1 kHz");
        assert_eq!(r.signal(), InputSignal::Heard, "the sticky signal stays");
        assert_eq!(r.signal_frames(), Some(200), "the signal ended at frame 200, however long the stream runs");
        r.listen_for_test(&[1e-5, 0.0].repeat(100));
        assert_eq!(r.quiet_for(), Some(Duration::ZERO), "a signal again");
        assert_eq!(r.signal_frames(), Some(r.input_frames()));
    }

    /// 12 channels at 1 kHz, 100 frames a block: In 1 (channel 0) exact zeros as a Model 12's unused
    /// input delivers, In 3 (channel 2) a noise floor, and In 5 (channel 4) `in5`.
    fn model12_block(in5: f32) -> Vec<f32> {
        let mut block = vec![0.0f32; 100 * 12];
        for frame in block.as_chunks_mut::<12>().0 {
            frame[2] = 3e-5;
            frame[4] = in5;
        }
        block
    }

    fn arm_in3_in5(r: &mut Recorder, dir: &Path, n: usize) {
        let takes = vec![
            (TrackId(1), vec![4], dir.join(format!("In5_{n:02}.wav"))),
            (TrackId(2), vec![2], dir.join(format!("In3_{n:02}.wav"))),
            (TrackId(3), vec![NO_INPUT], dir.join(format!("None_{n:02}.wav"))),
        ];
        r.arm(takes, ONE_FILE).unwrap();
    }

    const NO_INPUT: usize = usize::MAX;

    /// An armed input that delivered a signal and then only exact zeros for a second is reported
    /// while the stream runs on (a cable pulled; an interface unplugged under ASIO4ALL, which goes
    /// on calling back with zeros), and no longer once its signal returns. A channel no take
    /// records is never looked at, however long it delivers exact zeros (In 1 on a Model 12), and
    /// a track with no input is not an input.
    #[test]
    fn an_armed_input_of_exact_zeros_after_a_signal_is_reported_until_it_returns() {
        let dir = std::env::temp_dir().join(format!("soundcraft-armed-silence-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut r = Recorder::detached("Model 12", 1_000, 12);
        assert!(r.input_silence().is_empty(), "nothing is watched before a recording");
        arm_in3_in5(&mut r, &dir, 1);
        assert_eq!(r.input_silence().iter().map(|(c, _)| *c).collect::<Vec<_>>(), [2, 4], "the recorded channels, not In 1");
        for _ in 0..5 {
            r.listen_for_test(&model12_block(0.5));
        }
        assert!(r.silent_inputs().is_empty());
        for _ in 0..9 {
            r.listen_for_test(&model12_block(0.0));
        }
        assert!(r.silent_inputs().is_empty(), "900 ms of zeros is not yet a second");
        r.listen_for_test(&model12_block(-0.0));
        assert_eq!(r.silent_inputs(), [4], "a second of exact zeros (either sign) on In 5; In 3 has its floor");
        assert_eq!(r.input_silence(), [(2, Duration::ZERO), (4, Duration::from_secs(1))]);
        assert_eq!(r.signal(), InputSignal::Heard, "the device-wide check stays heard: it is the per-input one that tells");
        r.listen_for_test(&model12_block(1e-30));
        assert!(r.silent_inputs().is_empty(), "the signal returned (a denormal counts)");
        assert_eq!((r.input_callbacks(), r.input_frames()), (16, 1_600));
        r.finish();
        assert!(r.silent_in_take().is_empty(), "In 5 delivered a signal into the take; no input is not an input");
        assert!(r.input_silence().is_empty(), "nothing is watched after the recording");
        // The interface unplugged mid-take: every channel exact zeros, the callbacks going on.
        arm_in3_in5(&mut r, &dir, 2);
        r.listen_for_test(&model12_block(0.5));
        for _ in 0..10 {
            r.listen_for_test(&vec![0.0; 100 * 12]);
        }
        assert_eq!(r.silent_inputs(), [2, 4], "within a second of the unplug");
        r.finish();
        assert!(r.silent_in_take().is_empty(), "both delivered a signal into the take before it");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A take is listed as silent only when its input delivered exact zeros from its first frame
    /// to its last; a channel that delivered exact zeros before the recording counts from there.
    #[test]
    fn a_take_of_only_exact_zeros_names_its_input() {
        let dir = std::env::temp_dir().join(format!("soundcraft-silent-input-take-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut r = Recorder::detached("Model 12", 1_000, 12);
        for _ in 0..30 {
            r.listen_for_test(&model12_block(0.0));
        }
        arm_in3_in5(&mut r, &dir, 1);
        assert!(r.silent_inputs().is_empty(), "the silence before the recording does not count");
        for _ in 0..12 {
            r.listen_for_test(&model12_block(0.0));
        }
        assert_eq!(r.silent_inputs(), [4]);
        r.finish();
        assert_eq!(r.silent_in_take(), [4]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Watching costs nothing on a channel nothing records, and the per-input check is not sticky.
    #[test]
    fn only_watched_channels_are_scanned_and_their_silence_counts_from_the_last_signal() {
        let shared = Shared::new(CaptureRing::new(8), 3);
        shared.listen(&[0.0, 1.0, 0.0, 0.0, 1.0, 0.0], 3);
        shared.watch(&[0, 2, NO_INPUT]);
        assert_eq!(shared.silence(), [(0, 0), (2, 0)]);
        shared.listen(&[0.0, 1.0, 0.0, 0.0, 1.0, 0.0], 3);
        assert_eq!(shared.silence(), [(0, 2), (2, 2)]);
        shared.listen(&[0.0, 0.0, 0.5, 0.0, 0.0, 0.0], 3);
        assert_eq!(shared.silence(), [(0, 4), (2, 0)], "silence counts from the end of the block that had a signal");
        shared.watch(&[]);
        assert!(shared.silence().is_empty());
    }

    /// A stalled armed input, a panicking callback and a lost device all surface as `Trouble`; a quiet input that is
    /// not recording does not.
    #[test]
    fn a_bug_a_stall_or_a_lost_device_is_trouble() {
        let shared = Arc::new(Shared::new(CaptureRing::new(64), 2));
        let mut r = recorder(&shared);
        shared.armed.store(true, Ordering::Release);
        assert_eq!(r.trouble(), None);
        r.seen.1 = Instant::now().checked_sub(STALL).unwrap();
        assert_eq!(r.trouble(), Some(Trouble::Device("“Mic In” stopped sending audio".into())));
        shared.guarded(|| {});
        assert_eq!(r.trouble(), None, "it sent again");
        shared.armed.store(false, Ordering::Release);
        r.seen.1 = Instant::now().checked_sub(STALL).unwrap();
        assert_eq!(r.trouble(), None, "a quiet input that isn't recording is fine");
        shared.guarded(|| std::panic::panic_any("a bug in the input"));
        let mut ran = false;
        shared.guarded(|| ran = true);
        assert!(!ran);
        assert_eq!(r.trouble(), Some(Trouble::Device("the audio input hit an internal error (see the log)".into())));
        let gone = Arc::new(Shared::new(CaptureRing::new(64), 2));
        gone.fault.store(GONE, Ordering::Relaxed);
        assert_eq!(recorder(&gone).trouble(), Some(Trouble::Device("“Mic In” is unavailable".into())));
        let reset = Arc::new(Shared::new(CaptureRing::new(64), 2));
        assert!(!recorder(&reset).reset_requested());
        reset.fault.store(RESET, Ordering::Relaxed);
        assert!(recorder(&reset).reset_requested());
        assert_eq!(recorder(&reset).trouble(), Some(Trouble::Reset("“Mic In” asked to be reopened".into())));
        assert!(!recorder(&gone).reset_requested(), "a lost device is not a reset");
    }

    #[test]
    fn a_failed_write_is_trouble_while_still_recording() {
        let dir = std::env::temp_dir().join(format!("soundcraft-failed-take-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut take = TakeWriter::create(TrackId(1), vec![0], dir.join("Vox_01.wav"), 48_000, ONE_FILE).unwrap();
        take.file = File::open(&take.path).unwrap();
        let shared = Arc::new(Shared::new(CaptureRing::new(1 << 12), 2));
        shared.armed.store(true, Ordering::Release);
        let mut r = recorder(&shared);
        let sh = Arc::clone(&shared);
        let writer = std::thread::spawn(move || write_takes(&sh, vec![take], 1));
        shared.capture(&[0.5; 480], &mut 0);
        let trouble = (0..300).find_map(|_| {
            std::thread::sleep(Duration::from_millis(10));
            r.trouble()
        });
        assert!(matches!(&trouble, Some(Trouble::Disk(e)) if e.contains("Vox_01.wav")), "{trouble:?}");
        assert_eq!(r.trouble(), None, "reported once");
        shared.armed.store(false, Ordering::Release);
        assert!(writer.join().unwrap().0.1.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn takes_stream_into_their_files() {
        let dir = std::env::temp_dir().join(format!("soundcraft-takes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let gtr = TakeWriter::create(TrackId(1), vec![1, 2], dir.join("Gtr_01.wav"), 48_000, ONE_FILE).unwrap();
        let mut vox = TakeWriter::create(TrackId(2), vec![0], dir.join("Vox_01.wav"), 48_000, ONE_FILE).unwrap();
        assert!(TakeWriter::create(TrackId(3), vec![0], dir.join("Vox_01.wav"), 48_000, ONE_FILE).is_err(), "never overwrites a file");
        vox.write(&[0.5; 300], 3);
        vox.write_header();
        vox.write(&[0.25; 150], 3);
        assert_eq!(decode(&dir.join("Vox_01.wav"))[0].len(), 100, "the header covers what it has seen");

        let shared = Arc::new(Shared::new(CaptureRing::new(1 << 16), 2));
        shared.armed.store(true, Ordering::Release);
        let sh = Arc::clone(&shared);
        let writer = std::thread::spawn(move || write_takes(&sh, vec![gtr, vox], 3));
        let input: Vec<f32> = (0..3 * 4_800).map(|i| i as f32 / 20_000.0).collect();
        let mut owed = 0;
        input.chunks(3 * 480).for_each(|block| shared.capture(block, &mut owed));
        shared.armed.store(false, Ordering::Release);
        let ((done, problem), _) = writer.join().unwrap();
        let channel = |c: usize| input.iter().skip(c).step_by(3).copied().collect::<Vec<f32>>();
        assert_eq!((done.len(), problem), (2, None));
        assert_eq!(decode(&done[0].1), vec![channel(1), channel(2)]);
        assert_eq!(decode(&done[1].1), vec![[vec![0.5; 100], vec![0.25; 50], channel(0)].concat()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_channel_the_device_does_not_have_is_recorded_as_digital_silence() {
        // A track with no input records `usize::MAX`, a channel no device has.
        let dir = std::env::temp_dir().join(format!("soundcraft-silent-take-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut take = TakeWriter::create(TrackId(1), vec![usize::MAX, 0], dir.join("Vox_01.wav"), 48_000, ONE_FILE).unwrap();
        take.write(&[0.25; 200], 2);
        take.write_header();
        assert_eq!(decode(&dir.join("Vox_01.wav")), vec![vec![0.0; 100], vec![0.25; 100]]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Files of 100 stereo or 200 mono frames: blocks that straddle a file's end are split there.
    #[test]
    fn a_take_that_fills_its_file_goes_on_in_the_next() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-parts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let files = TakeFiles { samples: 200, part };
        let gtr = TakeWriter::create(TrackId(1), vec![1, 2], dir.join("Gtr_01.wav"), 48_000, files).unwrap();
        let vox = TakeWriter::create(TrackId(2), vec![0], dir.join("Vox_01.wav"), 48_000, files).unwrap();
        let live = Arc::clone(&gtr.live);
        let shared = Arc::new(Shared::new(CaptureRing::new(1 << 12), 2));
        shared.armed.store(true, Ordering::Release);
        let sh = Arc::clone(&shared);
        let writer = std::thread::spawn(move || write_takes(&sh, vec![gtr, vox], 3));
        let input: Vec<f32> = (0..3 * 250).map(|i| i as f32).collect();
        input.chunks(3 * 45).for_each(|block| shared.capture(block, &mut 0));
        shared.armed.store(false, Ordering::Release);
        let ((done, problem), _) = writer.join().unwrap();
        assert_eq!(problem, None);
        let names: Vec<_> = done.iter().map(|(id, p)| (id.0, p.file_name().unwrap().to_string_lossy().into_owned())).collect();
        assert_eq!(
            names,
            [(1, "Gtr_01.wav"), (1, "Gtr_01-2.wav"), (1, "Gtr_01-3.wav"), (2, "Vox_01.wav"), (2, "Vox_01-2.wav")].map(|(i, n)| (i, n.into()))
        );
        let decoded: Vec<_> = done.iter().map(|(_, p)| decode(p)).collect();
        assert_eq!(decoded.iter().map(|d| d[0].len()).collect::<Vec<_>>(), [100, 100, 50, 200, 50]);
        let channel = |c: usize| input.iter().skip(c).step_by(3).copied().collect::<Vec<f32>>();
        let joined = |files: &[Vec<Vec<f32>>], c: usize| files.iter().flat_map(|d| d[c].clone()).collect::<Vec<f32>>();
        assert_eq!((joined(&decoded[..3], 0), joined(&decoded[..3], 1)), (channel(1), channel(2)), "every frame, in order");
        assert_eq!(joined(&decoded[3..], 0), channel(0));
        let live = live.lock().unwrap().clone();
        assert_eq!(live[0], [(1.0, 382.0), (385.0, 748.0)], "the live take runs on across the files");

        // A take that ends just as its file fills makes no empty file after it.
        let mut bass = TakeWriter::create(TrackId(3), vec![0], dir.join("Bass_01.wav"), 48_000, TakeFiles { samples: 100, part }).unwrap();
        bass.write(&[0.5; 300], 3);
        assert!(bass.full.is_empty() && !part(&bass.path, 2).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A take whose next file can't be made (one is there by that name) stops with the error and
    /// keeps the full file as it was, header included; the file in the way is left alone.
    #[test]
    fn a_take_whose_next_file_cannot_be_made_stops_there() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-part-taken-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let vox = TakeWriter::create(TrackId(1), vec![0], dir.join("Vox_01.wav"), 48_000, TakeFiles { samples: 100, part }).unwrap();
        std::fs::write(dir.join("Vox_01-2.wav"), b"someone else's").unwrap();
        let shared = Arc::new(Shared::new(CaptureRing::new(1 << 12), 2));
        shared.armed.store(true, Ordering::Release);
        let sh = Arc::clone(&shared);
        let writer = std::thread::spawn(move || write_takes(&sh, vec![vox], 1));
        [[0.25; 150].as_slice(), &[0.5; 10]].into_iter().for_each(|block| shared.capture(block, &mut 0));
        shared.armed.store(false, Ordering::Release);
        let ((done, problem), _) = writer.join().unwrap();
        // the full first file is placed, the problem names the file that couldn't be made
        assert_eq!(done, [(TrackId(1), dir.join("Vox_01.wav"))]);
        assert!(problem.as_deref().is_some_and(|e| e.contains("Vox_01-2.wav")), "{problem:?}");
        assert!(shared.failed.lock().unwrap().as_deref().is_some_and(|e| e.contains("Vox_01-2.wav")), "reported while recording");
        assert_eq!(decode(&dir.join("Vox_01.wav")), [vec![0.25; 100]]);
        assert_eq!(std::fs::read(dir.join("Vox_01-2.wav")).unwrap(), b"someone else's");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_take_sums_itself_up_for_drawing_while_it_records() {
        let dir = std::env::temp_dir().join(format!("soundcraft-live-take-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut take = TakeWriter::create(TrackId(4), vec![2, 0], dir.join("Gtr_01.wav"), 48_000, ONE_FILE).unwrap();
        let input: Vec<f32> = (0..300).flat_map(|f| [f as f32, -1.0, -(f as f32)]).collect();
        take.write(&input[..3 * 100], 3);
        take.write(&input[3 * 100..], 3);
        let live = take.live.lock().unwrap().clone();
        assert_eq!(live, [[(-127.0, 0.0), (-255.0, -128.0), (-299.0, -256.0)], [(0.0, 127.0), (128.0, 255.0), (256.0, 299.0)]]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Ring state behind the lock: interleaved input frames at the input device's rate, plus the
/// fractional read position (in input frames) of the next output sample.
struct RingState {
    data: std::collections::VecDeque<f32>,
    phase: f64,
    /// The output has read since the ring was made or last cleared: what is buffered now is no
    /// longer a backlog from before the output started (see [`InputRing::settle`]).
    settled: bool,
    /// The fewest input frames buffered at the start of an output callback in this window, the
    /// input frames the output needed in it, its callbacks, and the most one of them needed.
    low: usize,
    window_frames: usize,
    window_calls: u32,
    window_need: usize,
    /// The most input frames one push brought since the ring was made or last cleared: the
    /// input's period, which the output may have to wait through for the next.
    period: usize,
}

/// Input frames the reader keeps beyond what it outputs: it interpolates between the frame at its
/// read position and the next one, so the next is buffered already.
const LOOKAHEAD: usize = 1;

/// The window over which a backlog has to last before it is trimmed, in seconds, and in output
/// callbacks at the least. A backlog lasts; jitter between the input and output threads does not.
const TRIM_WINDOW: f64 = 0.1;
const TRIM_WINDOW_CALLS: u32 = 4;

/// A trim of the monitor ring to report (see [`InputRing::take_trim`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MonitorTrim {
    /// Input frames dropped.
    pub frames: usize,
    /// Input frames kept: the target depth (see [`InputRing::target`]).
    pub target: usize,
    /// The input's rate in Hz (0 when unknown).
    pub rate: u32,
    /// Dropped while monitoring ran, not when the output started reading.
    pub running: bool,
}

/// A small interleaved FIFO from the input callback to the output callback, for input
/// monitoring. Both sides only `try_lock`; it holds at most ~0.5 s and drops the oldest frames.
/// The input device may run at a different rate than the session, so the reader converts
/// rates with linear interpolation (cheap, allocation-free, fine for monitoring).
///
/// Every frame buffered here is heard that much later, so the output keeps it at a target depth
/// as a jitter buffer does ([`InputRing::settle`]). Takes do not come from here: the input
/// callback queues them separately, whole (`Shared::capture`).
pub struct InputRing {
    state: Mutex<RingState>,
    pub channels: std::sync::atomic::AtomicUsize,
    /// Input device sample rate in Hz (0 when unknown, which reads as "same as the session").
    rate: u32,
    /// Most samples kept: half a second of input, or 24 000 frames when the rate is unknown.
    cap: usize,
    /// Input frames buffered at the start of the last output callback that read, and the target
    /// depth then (see [`InputRing::settle`]).
    depth: AtomicUsize,
    target: AtomicUsize,
    /// Input frames dropped to keep the target since the ring was made or the count was taken.
    trimmed: AtomicU64,
    /// A trim of more than two output buffers not reported yet, when the output started reading
    /// and while monitoring ran, each in a slot of its own so neither replaces the other: the
    /// frames dropped << 32 | the target depth then (see [`pack_trim`]); 0 for none.
    started_notice: AtomicU64,
    running_notice: AtomicU64,
    /// A trim while monitoring ran was reported already: later ones are only counted.
    warned: AtomicBool,
}

impl InputRing {
    pub fn new(channels: usize, rate: u32) -> Arc<InputRing> {
        let ch = channels.max(1);
        let frames = if rate == 0 { 24_000 } else { rate as usize / 2 };
        Arc::new(InputRing {
            state: Mutex::new(RingState {
                data: std::collections::VecDeque::with_capacity(rate.max(48_000) as usize * ch),
                phase: 0.0,
                settled: false,
                low: usize::MAX,
                window_frames: 0,
                window_calls: 0,
                window_need: 0,
                period: 0,
            }),
            channels: std::sync::atomic::AtomicUsize::new(ch),
            rate,
            cap: frames * ch,
            depth: AtomicUsize::new(0),
            target: AtomicUsize::new(0),
            trimmed: AtomicU64::new(0),
            started_notice: AtomicU64::new(0),
            running_notice: AtomicU64::new(0),
            warned: AtomicBool::new(false),
        })
    }

    pub fn push(&self, samples: &[f32]) {
        if let Ok(mut s) = self.state.try_lock() {
            let frames = samples.len() / self.channels.load(Ordering::Relaxed).max(1);
            s.period = s.period.max(frames);
            s.data.extend(samples.iter().copied().map(finite));
            while s.data.len() > self.cap {
                s.data.pop_front();
            }
        }
    }

    /// Fill `out` (planar, at `session_rate`) with up to `frames` frames, converting from the
    /// input rate. Missing frames are silence.
    pub fn pop_into(&self, out: &mut [Vec<f32>], frames: usize, session_rate: u32) {
        let ch = self.channels.load(Ordering::Relaxed).max(1);
        for c in out.iter_mut() {
            c.iter_mut().take(frames).for_each(|x| *x = 0.0);
        }
        let Ok(mut s) = self.state.try_lock() else { return };
        // Input frames consumed per output frame.
        let step = if self.rate == 0 || session_rate == 0 { 1.0 } else { f64::from(self.rate) / f64::from(session_rate) };
        for f in 0..frames {
            // Drop input frames we have moved past; keep the one at `phase` and the next one.
            while s.phase >= 1.0 && s.data.len() >= 2 * ch {
                s.data.drain(..ch);
                s.phase -= 1.0;
            }
            if s.phase >= 1.0 || s.data.len() < 2 * ch {
                break;
            }
            let fr = s.phase as f32;
            for c in 0..ch {
                let a = s.data.get(c).copied().unwrap_or(0.0);
                let b = s.data.get(ch + c).copied().unwrap_or(a);
                if let Some(x) = out.get_mut(c).and_then(|o| o.get_mut(f)) {
                    *x = a + (b - a) * fr;
                }
            }
            s.phase += step;
        }
    }

    /// Drop everything buffered: nothing reads the input now (no track monitors it), and what
    /// piles up meanwhile would delay the monitor when one does.
    pub fn clear(&self) {
        if let Ok(mut s) = self.state.try_lock() {
            s.data.clear();
            s.phase = 0.0;
            s.settled = false;
            s.low = usize::MAX;
            s.window_frames = 0;
            s.window_calls = 0;
            s.window_need = 0;
            s.period = 0;
            self.depth.store(0, Ordering::Relaxed);
        }
    }

    /// Keep the ring at its target depth: called by the output callback before it reads, with
    /// `frames` the session frames it renders in this callback at `session_rate`.
    ///
    /// The target is what this callback reads (one output buffer, in input frames) plus
    /// [`LOOKAHEAD`]. Where the input runs first in each device cycle (see
    /// `devices::open_in_order`) that is exactly what the ring holds then: this cycle's input and
    /// the frame the reader interpolates toward. Anything more is input from earlier cycles
    /// waiting in line, and every frame of it is heard that much later. It builds up while the
    /// output is still opening (the input runs first, so on a Playback Engine Apply about half a
    /// second arrives before the output reads) and when the input runs faster than the output.
    ///
    /// So, as a jitter buffer does: the first time the output reads, the oldest frames beyond the
    /// target are dropped, keeping at least one period of the input (the most one push brought):
    /// input on a thread of its own may bring nothing for that long. After that, the fewest frames buffered at the start of a callback are
    /// watched over a short window ([`TRIM_WINDOW`]); input and output on threads of their own
    /// (WASAPI, two devices) make that number swing by up to a buffer, but a backlog keeps it up
    /// for the whole window. When it stayed more than half an output buffer above the target (the
    /// largest buffer the output asked for in that window, plus [`LOOKAHEAD`]), or more than the
    /// input's period beyond that buffer where the period is longer, what was never needed in
    /// that window is dropped; with what a drifting input adds during a
    /// window, the monitor then stays within a buffer of the target. Real-time safe: the same `try_lock` as the
    /// reader, and no allocation.
    pub fn settle(&self, frames: f64, session_rate: u32) {
        let ch = self.channels.load(Ordering::Relaxed).max(1);
        let Ok(mut s) = self.state.try_lock() else { return };
        let step = if self.rate == 0 || session_rate == 0 { 1.0 } else { f64::from(self.rate) / f64::from(session_rate) };
        let need = (frames.max(0.0) * step).ceil() as usize;
        let target = need + LOOKAHEAD;
        self.target.store(target, Ordering::Relaxed);
        // Frames the reader has moved past go first, as it would drop them itself.
        while s.phase >= 1.0 && s.data.len() >= 2 * ch {
            s.data.drain(..ch);
            s.phase -= 1.0;
        }
        let held = s.data.len() / ch;
        let running = s.settled;
        let excess = if running {
            s.low = s.low.min(held);
            s.window_frames += need;
            s.window_calls += 1;
            s.window_need = s.window_need.max(need);
            let rate = if self.rate == 0 { 48_000.0 } else { f64::from(self.rate) };
            if s.window_calls < TRIM_WINDOW_CALLS || (s.window_frames as f64) < rate * TRIM_WINDOW {
                0
            } else {
                let low = std::mem::replace(&mut s.low, usize::MAX);
                // Trimmed to the largest request of the window, so a request that grew within it
                // is not left short.
                let most = std::mem::take(&mut s.window_need);
                (s.window_frames, s.window_calls) = (0, 0);
                let keep = most + LOOKAHEAD;
                // An input on a thread of its own swings by up to its period (the start keeps
                // one): that much above the target is its phase, not a backlog.
                let slack = (most / 2).max(s.period.saturating_sub(most));
                if low > keep + slack { low - keep } else { 0 }
            }
        } else {
            s.settled = true;
            // An input that arrives in periods longer than the output's buffer (on a thread of
            // its own: WASAPI, two devices) may bring nothing for several output callbacks: a
            // whole period is kept, or those callbacks would read silence the backlog covered.
            // Where the input runs first in each device cycle, its period is the output's buffer.
            held.saturating_sub(target.max(s.period + LOOKAHEAD))
        };
        if excess > 0 {
            s.data.drain(..excess * ch);
            self.trimmed.fetch_add(excess as u64, Ordering::Relaxed);
            // More than two buffers is worth a line in the log: the first time the output reads,
            // and the first time while monitoring runs (later ones are only counted).
            if excess > 2 * need && !(running && self.warned.swap(true, Ordering::Relaxed)) {
                let slot = if running { &self.running_notice } else { &self.started_notice };
                slot.store(pack_trim(excess, target), Ordering::Relaxed);
            }
        }
        self.depth.store(held - excess, Ordering::Relaxed);
    }

    /// Input frames buffered at the start of the last output callback that read, after
    /// [`InputRing::settle`] dropped what the reader had moved past and any backlog it trimmed.
    pub fn depth(&self) -> usize {
        self.depth.load(Ordering::Relaxed)
    }

    /// The target depth then, in input frames (see [`InputRing::settle`]).
    pub fn target(&self) -> usize {
        self.target.load(Ordering::Relaxed)
    }

    /// Input frames dropped to keep the target depth, since the ring was made or, with `reset`,
    /// since the count was last taken.
    pub fn trimmed(&self, reset: bool) -> u64 {
        if reset { self.trimmed.swap(0, Ordering::Relaxed) } else { self.trimmed.load(Ordering::Relaxed) }
    }

    /// A trim of more than two output buffers not reported yet, with the target of the callback
    /// that made it: the first one when the output started reading, and the first one while
    /// monitoring ran. One per call, the one when the output started first.
    pub fn take_trim(&self) -> Option<MonitorTrim> {
        [(&self.started_notice, false), (&self.running_notice, true)].into_iter().find_map(|(slot, running)| {
            let n = slot.swap(0, Ordering::Relaxed);
            (n != 0).then(|| MonitorTrim {
                frames: usize::try_from(n >> 32).unwrap_or(usize::MAX),
                target: usize::try_from(n & u64::from(u32::MAX)).unwrap_or(usize::MAX),
                rate: self.rate,
                running,
            })
        })
    }
}

/// A trim notice: `frames` dropped << 32 | `target`, each saturated to 32 bits. Never 0: only
/// trims of more than two output buffers are noted.
fn pack_trim(frames: usize, target: usize) -> u64 {
    let part = |n: usize| u64::from(u32::try_from(n).unwrap_or(u32::MAX));
    (part(frames) << 32) | part(target)
}

#[cfg(test)]
mod ring_tests {
    use super::{InputRing, LOOKAHEAD};

    /// A 1 kHz sine recorded at 16 kHz must come out as a 1 kHz sine at 48 kHz, across calls.
    #[test]
    fn monitor_converts_input_rate_to_session_rate() {
        let ring = InputRing::new(1, 16_000);
        let input: Vec<f32> = (0..4_000).map(|i| (2.0 * std::f64::consts::PI * 1_000.0 * f64::from(i) / 16_000.0).sin() as f32).collect();
        ring.push(&input);
        let mut out = vec![vec![0.0f32; 48]];
        let mut k = 0usize;
        for _ in 0..10 {
            ring.pop_into(&mut out, 48, 48_000);
            for v in &out[0] {
                let want = (2.0 * std::f64::consts::PI * 1_000.0 * k as f64 / 48_000.0).sin() as f32;
                assert!((v - want).abs() < 0.05, "sample {k}: got {v}, want {want}");
                k += 1;
            }
        }
    }

    /// Input faster than the session (96 kHz into 48 kHz): every other frame is read, in order.
    #[test]
    fn monitor_decimates_when_input_is_faster() {
        let ring = InputRing::new(1, 96_000);
        let input: Vec<f32> = (0..1_000).map(|i| i as f32).collect();
        ring.push(&input);
        let mut out = vec![vec![0.0f32; 100]];
        ring.pop_into(&mut out, 100, 48_000);
        for (k, v) in out[0].iter().enumerate() {
            assert_eq!(*v, (2 * k) as f32, "output {k}");
        }
    }

    /// Same rate: samples pass through unchanged.
    #[test]
    fn monitor_passes_through_at_equal_rates() {
        let ring = InputRing::new(2, 48_000);
        let input: Vec<f32> = (0..200).map(|i| i as f32).collect();
        ring.push(&input);
        let mut out = vec![vec![0.0f32; 50], vec![0.0f32; 50]];
        ring.pop_into(&mut out, 50, 48_000);
        assert_eq!(out[0][0], 0.0);
        assert_eq!(out[1][0], 1.0);
        assert_eq!(out[0][49], 98.0);
    }

    /// Device cycles of `n` frames: the input pushes `pushes[k % len]` frames (numbered from where
    /// it left off), then the output reads `n`. Returns, per cycle, the newest frame pushed less
    /// the last frame read: the monitor's latency in frames.
    fn run_cycles(ring: &InputRing, next: &mut u32, n: usize, pushes: &[usize], cycles: usize) -> Vec<i64> {
        let mut out = vec![vec![0.0f32; n]];
        (0..cycles)
            .map(|k| {
                let m = pushes[k % pushes.len()];
                let input: Vec<f32> = (*next..*next + m as u32).map(|i| i as f32).collect();
                *next += m as u32;
                ring.push(&input);
                ring.pop_into(&mut out, n, 48_000);
                i64::from(*next) - 1 - out[0][n - 1] as i64
            })
            .collect()
    }

    /// When the input runs first in each cycle the ring holds only what the output needs: nothing
    /// is dropped, the input reads through without a gap, at one frame of latency.
    #[test]
    fn input_first_monitoring_keeps_every_frame() {
        let ring = InputRing::new(1, 48_000);
        let mut next = 0u32;
        let mut out = vec![vec![0.0f32; 256]];
        let mut read = Vec::new();
        for _ in 0..400 {
            let input: Vec<f32> = (next..next + 256).map(|i| i as f32).collect();
            next += 256;
            ring.push(&input);
            ring.pop_into(&mut out, 256, 48_000);
            read.extend_from_slice(&out[0]);
        }
        let tail = &read[256..];
        assert!(tail.windows(2).all(|w| w[1] == w[0] + 1.0), "a frame was dropped or repeated");
        assert_eq!(f64::from(next - 1) - f64::from(*read.last().unwrap()), 1.0);
    }

    /// What arrives while nothing monitors is dropped, so it delays no monitor later.
    #[test]
    fn clearing_the_ring_drops_what_piled_up() {
        let ring = InputRing::new(1, 48_000);
        ring.push(&[1.0; 24_000]);
        ring.clear();
        let mut next = 0u32;
        let late = run_cycles(&ring, &mut next, 256, &[256], 2);
        assert!(late[1] <= 1, "latency after clearing: {late:?}");
    }

    /// Output callbacks of `n` frames, each read in blocks of at most `block` (the player renders
    /// 512 at a time), with the input pushing `pushes[k % len]` frames (numbered from where it left
    /// off) before callback `k`, as where the input runs first in each device cycle. The output
    /// settles the ring before it reads, as `AudioState::fill` does. Returns everything read and,
    /// per callback, the newest frame pushed less the last frame read: the monitor's latency.
    fn run_settled(ring: &InputRing, next: &mut u32, n: usize, block: usize, pushes: &[usize], cycles: usize) -> (Vec<f32>, Vec<i64>) {
        let mut out = vec![vec![0.0f32; block]];
        let mut read = Vec::new();
        let late = (0..cycles)
            .map(|k| {
                let m = pushes[k % pushes.len()];
                let input: Vec<f32> = (*next..*next + m as u32).map(|i| i as f32).collect();
                *next += m as u32;
                ring.push(&input);
                ring.settle(n as f64, 48_000);
                let mut left = n;
                while left > 0 {
                    let b = left.min(block);
                    ring.pop_into(&mut out, b, 48_000);
                    read.extend_from_slice(&out[0][..b]);
                    left -= b;
                }
                i64::from(*next) - 1 - *read.last().unwrap() as i64
            })
            .collect();
        (read, late)
    }

    /// Whether `read` counts up by one from its first frame: nothing dropped, repeated or silent.
    fn contiguous(read: &[f32]) -> bool {
        read.windows(2).all(|w| w[1] == w[0] + 1.0)
    }

    /// Input that piled up before the output's first callback (the input opens first, and the
    /// output takes about half a second to open on a Playback Engine Apply) is dropped down to the
    /// target when the output starts reading: the monitor is as late as it is without a backlog.
    #[test]
    fn a_backlog_from_before_the_output_started_is_trimmed_to_the_target() {
        for (n, block) in [(64, 64), (256, 256), (1024, 512)] {
            let ring = InputRing::new(1, 48_000);
            let backlog: Vec<f32> = (0..20_000).map(|i| i as f32).collect();
            // In the input's periods: here the output's buffer (the input runs first in each
            // device cycle).
            for period in backlog.chunks(n) {
                ring.push(period);
            }
            let mut next = 20_000u32;
            let (read, late) = run_settled(&ring, &mut next, n, block, &[n], 200);
            assert!(late.iter().all(|l| *l == LOOKAHEAD as i64), "{n}: latency {:?}", &late[..4]);
            assert!(contiguous(&read), "{n}: a frame was dropped or repeated after the trim");
            assert_eq!(read[0], (20_000 - 1) as f32, "{n}: the oldest frames went");
            assert_eq!((ring.depth(), ring.target()), (n + LOOKAHEAD, n + LOOKAHEAD), "{n}");
            assert_eq!(ring.trimmed(false), (20_000 - LOOKAHEAD) as u64, "{n}");
            let trim = ring.take_trim().unwrap();
            assert_eq!((trim.frames, trim.target, trim.running), (20_000 - LOOKAHEAD, n + LOOKAHEAD, false), "{n}");
            assert_eq!(ring.take_trim(), None, "{n}: reported once");
            assert_eq!(ring.trimmed(true), (20_000 - LOOKAHEAD) as u64);
            assert_eq!(ring.trimmed(false), 0, "{n}: the count was taken");
        }
    }

    /// A trim when the output started that the UI has not read yet is not replaced by one while
    /// monitoring runs: each is reported, with the target of the callback that made it.
    #[test]
    fn a_trim_when_the_output_started_and_one_while_monitoring_are_both_reported() {
        let ring = InputRing::new(1, 48_000);
        // In the input's periods, here the output's buffer.
        for _ in 0..20_000 / 64 {
            ring.push(&[0.0; 64]);
        }
        ring.push(&[0.0; 20_000 % 64]);
        ring.settle(64.0, 48_000);
        // A backlog while monitoring runs, at 256 frames now: trimmed once it stayed for a window
        // (20 callbacks of 256 frames are 0.107 s).
        ring.push(&[0.0; 20_000]);
        for _ in 0..20 {
            ring.settle(256.0, 48_000);
        }
        let started = ring.take_trim().unwrap();
        assert_eq!((started.frames, started.target, started.running), (20_000 - 64 - LOOKAHEAD, 64 + LOOKAHEAD, false));
        let running = ring.take_trim().unwrap();
        assert_eq!((running.target, running.running), (256 + LOOKAHEAD, true), "the target when it was trimmed");
        assert!(running.frames > 2 * 256, "{}", running.frames);
        assert_eq!(ring.take_trim(), None);
    }

    /// The same backlog without the trim stays in line for good: what #1737's Apply measured.
    #[test]
    fn without_settling_a_backlog_stays() {
        let ring = InputRing::new(1, 48_000);
        ring.push(&(0..20_000).map(|i| i as f32).collect::<Vec<_>>());
        let mut next = 20_000u32;
        let late = run_cycles(&ring, &mut next, 64, &[64], 200);
        assert!(late.iter().all(|l| *l > 19_000), "{:?}", &late[..4]);
    }

    /// An input slightly faster than the output (two clocks): the backlog it builds is trimmed
    /// whenever it stays more than half a buffer above the target, so the monitor stays within a
    /// buffer of the target, and the small trims are only counted.
    #[test]
    fn a_drifting_input_stays_within_a_buffer_of_the_target() {
        // One frame more every sixteenth 64-frame cycle: about 1 000 ppm fast, ten times what two
        // free-running interface clocks usually differ by. 45 000 cycles is a minute at 48 kHz.
        let mut pushes = [64; 16];
        pushes[0] = 65;
        let ring = InputRing::new(1, 48_000);
        let mut next = 0u32;
        let (read, late) = run_settled(&ring, &mut next, 64, 64, &pushes, 45_000);
        let worst = late.iter().max().unwrap();
        assert!(*worst <= (LOOKAHEAD + 64) as i64, "worst latency {worst}");
        assert!(late.iter().all(|l| *l >= LOOKAHEAD as i64), "never earlier than the input allows");
        assert!(ring.trimmed(false) > 2_000, "trimmed {}", ring.trimmed(false));
        assert_eq!(ring.take_trim(), None, "trims within a buffer are not reported");
        assert!(read.windows(2).all(|w| w[1] > w[0]), "no silence or repeat: the trims never empty the ring");
    }

    /// Input and output on threads of their own (WASAPI, two devices): the input arrives in
    /// periods of its own, so the depth swings by a period. That is jitter, not a backlog: after
    /// the output started, nothing is dropped and nothing goes silent.
    #[test]
    fn jitter_between_input_and_output_threads_is_not_trimmed() {
        // (output buffer, input frames arriving before each output callback)
        let cases: [(usize, &[usize]); 4] =
            [(64, &[128, 0]), (64, &[0, 128]), (32, &[480, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]), (64, &[64, 64, 0, 128])];
        for (n, pushes) in cases {
            let ring = InputRing::new(1, 48_000);
            let mut next = 0u32;
            // A first period before the output reads, as when the input opens on the first monitor.
            let period = pushes.iter().copied().max().unwrap_or(0);
            ring.push(&(0..period as u32).map(|i| i as f32).collect::<Vec<_>>());
            next += period as u32;
            // From the first callback on: the start trims none of what the next ones need.
            let (first, _) = run_settled(&ring, &mut next, n, n, pushes, 30);
            assert!(contiguous(&first), "{pushes:?}: a frame was dropped, repeated or silent at the start");
            let at_start = ring.trimmed(true);
            let (read, late) = run_settled(&ring, &mut next, n, n, pushes, 30_000);
            assert_eq!(ring.trimmed(false), 0, "{pushes:?}: jitter was trimmed (at the start: {at_start})");
            assert!(contiguous(&read), "{pushes:?}: a frame was dropped, repeated or silent");
            assert!(late.iter().all(|l| *l <= (480 + n) as i64), "{pushes:?}");
        }
    }

    /// 481 input frames buffered when 32-frame output callbacks start, and the next 480-frame
    /// period arrives 15 callbacks later: the start keeps the whole period, so none of those
    /// callbacks reads silence (trimmed to 33 frames, the second to the fifteenth did).
    #[test]
    fn the_start_keeps_a_period_of_an_input_on_its_own_thread() {
        let ring = InputRing::new(1, 48_000);
        ring.push(&[0.0]);
        ring.push(&(1..481).map(|i| i as f32).collect::<Vec<_>>());
        let mut next = 481u32;
        let mut pushes = vec![0; 15];
        pushes[14] = 480;
        let (read, _) = run_settled(&ring, &mut next, 32, 32, &pushes, 15);
        assert!(contiguous(&read), "silence or a jump in the first callbacks: {:?}", &read[..64]);
    }

    /// An output whose requests grow within a trim window (64, then 512 frames) keeps enough for
    /// the largest of them: a trim to the last request's target would leave the next 512-frame
    /// read short.
    #[test]
    fn a_trim_keeps_the_largest_request_of_its_window() {
        let ring = InputRing::new(1, 48_000);
        ring.push(&[0.0; 20_000]);
        ring.settle(512.0, 48_000);
        ring.push(&[0.0; 1_000]);
        for frames in [512.0; 9].into_iter().chain([64.0; 4]) {
            ring.settle(frames, 48_000);
        }
        assert!(ring.trimmed(false) > 0, "the backlog was trimmed");
        assert!(ring.depth() > 512, "depth {} after the trim: a 512-frame read would come up short", ring.depth());
    }

    /// Takes do not come from the monitor ring: the input callback queues each block for the take
    /// too, and a take keeps every frame however much the monitor drops.
    #[test]
    fn a_take_keeps_every_frame_while_the_monitor_is_trimmed() {
        use super::tests::ONE_FILE;
        use super::{CaptureRing, Shared, TakeWriter, write_takes};
        use soundcraft_model::TrackId;
        use std::sync::Arc;
        use std::sync::atomic::Ordering;
        let dir = std::env::temp_dir().join(format!("soundcraft-trim-take-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let take = TakeWriter::create(TrackId(1), vec![0], dir.join("Vox_01.wav"), 48_000, ONE_FILE).unwrap();
        let shared = Arc::new(Shared::new(CaptureRing::new(1 << 16), 2));
        shared.armed.store(true, Ordering::Release);
        let sh = Arc::clone(&shared);
        let writer = std::thread::spawn(move || write_takes(&sh, vec![take], 1));
        let ring = InputRing::new(1, 48_000);
        let input: Vec<f32> = (0..48_000).map(|i| i as f32 / 48_000.0).collect();
        let mut owed = 0;
        let mut out = vec![vec![0.0f32; 64]];
        for (k, block) in input.chunks(64).enumerate() {
            // The input callback's two queues, as `build_input` feeds them.
            ring.push(block);
            shared.capture(block, &mut owed);
            // The output opens 0.4 s late, then falls behind for a while (a slow output thread).
            if k >= 300 && !(400..440).contains(&k) {
                ring.settle(64.0, 48_000);
                ring.pop_into(&mut out, 64, 48_000);
            }
        }
        shared.armed.store(false, Ordering::Release);
        let ((done, problem), _) = writer.join().unwrap();
        assert!(ring.trimmed(false) > 64 * 300, "the monitor was trimmed: {}", ring.trimmed(false));
        assert_eq!(problem, None);
        let got = craft_audio::decode(&std::fs::read(&done[0].1).unwrap(), None).unwrap().1.channels;
        assert_eq!(got, vec![input], "the take lost or changed frames");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Nothing buffered: silence, not stale data.
    #[test]
    fn monitor_underrun_is_silence() {
        let ring = InputRing::new(1, 16_000);
        let mut out = vec![vec![1.0f32; 16]];
        ring.pop_into(&mut out, 16, 48_000);
        assert!(out[0].iter().all(|v| *v == 0.0));
    }

    /// NaN and infinities from the device monitor as silence.
    #[test]
    fn monitor_silences_nan_and_infinite_input() {
        let ring = InputRing::new(1, 48_000);
        ring.push(&[0.5, f32::NAN, f32::INFINITY, -0.5, 0.0, 0.0, 0.0, 0.0]);
        let mut out = vec![vec![1.0f32; 4]];
        ring.pop_into(&mut out, 4, 48_000);
        assert_eq!(out[0], [0.5, 0.0, 0.0, -0.5]);
    }
}
