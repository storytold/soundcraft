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
use std::time::{Duration, Instant, SystemTime};

use soundcraft_mix::RecordedOverview;
use soundcraft_model::TrackId;

/// What [`Recorder::finish`] returns: the files of the takes that hold audio, a take's files in
/// order, and the first problem met.
pub type Takes = (Vec<(TrackId, PathBuf)>, Option<String>);

/// How big a take's files get: each holds at most `samples` samples (frames × channels), so it can
/// be read back whole, and a take that fills one goes on in the file `part(first, n)` names, its
/// `n`-th (2, 3, …) after `first`.
#[derive(Debug, Clone, Copy)]
pub struct TakeFiles {
    /// Only ordinary session takes can create their destination. A missing
    /// Media Folder may mean a drive was disconnected after arming.
    pub create_parent: bool,
    /// The most samples (frames × channels, whole frames) a file holds; at least one frame is
    /// written to each file, whatever this says.
    pub samples: u64,
    /// The path of the take's `n`-th file (`n` = 2, 3, …) after `first`. It has to name a file
    /// that doesn't exist yet: one that does stops the take there, as any file it can't make.
    pub part: fn(&Path, usize) -> PathBuf,
    /// The header of the file at a path, for its rate, channels and frames so far. Its length is the same
    /// whatever the frames: it is rewritten in place as the file grows.
    pub header: fn(&Path, u32, u16, u64) -> std::io::Result<Vec<u8>>,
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
    /// Writing a take failed (a full disk, say).
    Disk(String),
    /// Writing a take hit a bug.
    Bug(String),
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

/// How often the input is armed again when the audio engine's playhead keeps moving as it is.
const ARM_TRIES: usize = 8;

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
    failed: Mutex<Option<Trouble>>,
    /// What the input stream's callbacks report (see [`Recorder::input_latency`]).
    input_latency: crate::latency::ReportedLatency,
    /// Whether any sample that is not exactly zero arrived since the stream opened, and the
    /// frames delivered before one did (see [`Recorder::signal`]).
    heard: AtomicBool,
    silent_frames: AtomicU64,
    /// Input frames delivered since the stream opened (see [`Recorder::input_frames`]).
    frames: AtomicU64,
    /// Per device channel: whether a take records it now (see [`Recorder::silent_inputs`]). Only
    /// watched channels are looked at, so a channel nothing records (a Model 12's unused input
    /// delivers exact zeros by design) is never reported.
    watched: Box<[AtomicBool]>,
    /// Per device channel: `frames` at the end of the last block in which the channel, watched,
    /// delivered a sample that is not exactly zero (set to `frames` when the watch starts).
    last_heard: Box<[AtomicU64]>,
    /// When the first sample of the armed take was captured (see [`Recorder::first_capture`]).
    first_capture: crate::latency::InstantCell,
    /// The same on the stream clock.
    first_capture_clock: crate::latency::ClockCell,
    /// The input latency the take's first sample was latched with, in nanoseconds + 1; 0 when
    /// the input had reported none (see [`Recorder::first_capture_latency`]).
    first_capture_latency: AtomicU64,
    /// Frames the input has delivered into the armed take (see [`Recorder::taken`]).
    taken: AtomicU64,
    /// Frames in the input's latest callback (see [`Recorder::input_period`]).
    period: AtomicU64,
    /// Counts up as the input callback starts and as it ends: odd while it runs.
    inside: AtomicU64,
    /// Times a disarming looked for an input callback still running ([`Self::await_callback`]).
    #[cfg(test)]
    awaited: AtomicUsize,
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
            first_capture_latency: AtomicU64::new(0),
            taken: AtomicU64::new(0),
            period: AtomicU64::new(0),
            heard: AtomicBool::new(false),
            silent_frames: AtomicU64::new(0),
            frames: AtomicU64::new(0),
            watched: (0..channels.max(1)).map(|_| AtomicBool::new(false)).collect(),
            last_heard: (0..channels.max(1)).map(|_| AtomicU64::new(0)).collect(),
            inside: AtomicU64::new(0),
            #[cfg(test)]
            awaited: AtomicUsize::new(0),
        }
    }

    /// The input latency the input callback times captured audio by: the last report, even after
    /// the input was marked lost (see [`crate::latency::ReportedLatency::last_report`]).
    fn capture_latency(&self) -> Option<std::time::Duration> {
        self.input_latency.last_report()
    }

    /// Latch the take's first sample, captured `at` and at `clock` on the stream clock (`None` where
    /// the input does not share the output's clock), the first time only, with the input latency
    /// `at` is moved back by (`None`: the input had reported none). Only the input callback latches.
    fn latch_first_capture(&self, at: std::time::Instant, clock: Option<f64>, latency: Option<std::time::Duration>) {
        if self.first_capture.get().is_none() {
            let nanos = latency.map_or(0, |l| u64::try_from(l.as_nanos()).unwrap_or(u64::MAX - 1).saturating_add(1));
            self.first_capture_latency.store(nanos, Ordering::Relaxed);
            if let Some(clock) = clock {
                self.first_capture_clock.set_if_empty(clock);
            }
            self.first_capture.set_if_empty(at);
        }
    }

    fn clear_first_capture(&self) {
        self.first_capture.clear();
        self.first_capture_clock.clear();
        self.first_capture_latency.store(0, Ordering::Relaxed);
    }

    /// The latched first sample, when it was latched with the input latency known.
    fn first_capture(&self) -> Option<crate::latency::Moment> {
        let at = self.first_capture.get()?;
        self.first_capture_latency().map(|_| crate::latency::Moment { at, clock: self.first_capture_clock.get() })
    }

    /// The input latency the latched first sample was moved back by.
    fn first_capture_latency(&self) -> Option<std::time::Duration> {
        self.first_capture.get()?;
        match self.first_capture_latency.load(Ordering::Relaxed) {
            0 => None,
            n => Some(std::time::Duration::from_nanos(n - 1)),
        }
    }

    /// Note whether the input callback's `block` (interleaved, `frame` channels) carries a signal:
    /// on any channel since the stream opened (sticky, see [`InputSignal`]), and on each watched
    /// channel now (not sticky, see [`Recorder::silent_inputs`]). Real-time safe: relaxed atomics
    /// only, no allocation, no lock. Each watched channel is scanned until its first sample that is
    /// not exactly zero, so a channel with a signal or a noise floor costs a sample or two; only a
    /// watched channel of exact zeros is scanned whole (12 such channels of 256 frames measured
    /// at under 1 µs a callback). The scan over every channel until the first
    /// signal stops for good once one came.
    fn listen(&self, block: &[f32], frame: usize) {
        let frame = frame.max(1);
        let n = (block.len() / frame) as u64;
        let end = self.frames.fetch_add(n, Ordering::Relaxed).wrapping_add(n);
        for (channel, (watched, heard)) in self.watched.iter().zip(self.last_heard.iter()).enumerate() {
            if watched.load(Ordering::Relaxed) && block.iter().skip(channel).step_by(frame).any(|x| not_zero(*x)) {
                heard.store(end, Ordering::Relaxed);
            }
        }
        if self.heard.load(Ordering::Relaxed) {
            return;
        }
        if block.iter().any(|x| not_zero(*x)) {
            self.heard.store(true, Ordering::Relaxed);
        } else {
            self.silent_frames.fetch_add(n, Ordering::Relaxed);
        }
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

    /// Run the input callback's `work`. After a panic in it, the input is broken and does
    /// nothing more.
    fn guarded(&self, work: impl FnOnce()) {
        self.beats.fetch_add(1, Ordering::Relaxed);
        // In one order with the arming's `armed` and `inside` (see `Self::await_callback`).
        self.inside.fetch_add(1, Ordering::SeqCst);
        if self.fault.load(Ordering::Relaxed) != BROKEN && std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).is_err() {
            self.fault.store(BROKEN, Ordering::Relaxed);
        }
        self.inside.fetch_add(1, Ordering::SeqCst);
    }

    /// After the input was disarmed: wait (a little while at most) for an input callback that
    /// may have taken it as armed to end, so that what it took in is in the ring. The count of
    /// that callback (`inside`) when it is still running. A callback that starts after the
    /// disarming takes the input as unarmed: `armed`, and `inside` as the callback counts itself
    /// in, are in one order (`SeqCst`) with the disarming and this read.
    fn await_callback(&self) -> Option<u64> {
        #[cfg(test)]
        self.awaited.fetch_add(1, Ordering::Relaxed);
        let running = self.inside.load(Ordering::SeqCst);
        let start = Instant::now();
        while running % 2 == 1 && self.inside.load(Ordering::SeqCst) == running {
            if start.elapsed() >= Duration::from_millis(20) {
                return Some(running);
            }
            std::hint::spin_loop();
        }
        None
    }

    /// Whether the input callback counted `stalled` by [`Self::await_callback`] has ended.
    fn callback_ended(&self, stalled: u64) -> bool {
        self.inside.load(Ordering::SeqCst) != stalled
    }

    /// Arm the input while the audio engine's playhead (`playhead`) stands still, and return
    /// where it stood: the take's first sample is from there. When a callback of the audio
    /// engine moved it meanwhile, the arming may have come before that callback or after it, and
    /// the take would be placed a buffer late or early: disarm, let go of what the input took in
    /// meanwhile, and arm again. An input callback that took the input as armed and does not end
    /// would hand its block on into the next arming's take: the input stays unarmed, and the
    /// count of that callback is returned instead, to arm again once it has ended.
    fn arm_still(&self, playhead: &dyn Fn() -> i64) -> Result<i64, u64> {
        for _ in 0..ARM_TRIES {
            let before = playhead();
            self.start_capture();
            let at = playhead();
            if at == before {
                return Ok(at);
            }
            self.armed.store(false, Ordering::SeqCst);
            if let Some(stalled) = self.await_callback() {
                return Err(stalled);
            }
            log::info!("recording: the playhead moved from {before} to {at} as the input was armed; armed again");
        }
        self.start_capture();
        Ok(playhead())
    }

    /// Arm the input for a take that starts now: without what the ring holds, and with no first
    /// capture or frame taken in yet (an earlier try's are not this take's).
    fn start_capture(&self) {
        self.ring.tail.store(self.ring.head.load(Ordering::Acquire), Ordering::Release);
        self.clear_first_capture();
        self.taken.store(0, Ordering::Release);
        self.armed.store(true, Ordering::SeqCst);
    }

    /// The input callback's work while armed for one block of `frame`-sample frames: capture it
    /// and count its frames into the take.
    fn take_in(&self, data: &[f32], frame: usize, owed: &mut usize) {
        self.capture(data, owed);
        self.taken.fetch_add((data.len() / frame.max(1)) as u64, Ordering::Release);
    }

    /// The input callback for one interleaved `block` of a recorder with no device (see [`Recorder::feed`]).
    fn deliver(&self, block: &[f32], channels: usize) {
        let frame = channels.max(1);
        self.period.store((block.len() / frame) as u64, Ordering::Relaxed);
        self.guarded(|| {
            self.listen(block, frame);
            if self.armed.load(Ordering::SeqCst) {
                self.take_in(block, frame, &mut 0);
            }
        });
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

pub struct Recorder {
    shared: Arc<Shared>,
    /// Live input for monitoring (always fed while the input stream runs).
    pub monitor: Arc<InputRing>,
    _stream: Option<cpal::Stream>,
    pub device_name: String,
    /// The open device's id, as in [`crate::devices::DeviceInfo::id`].
    pub device_id: String,
    /// True when the chosen input isn't there, or the system default would not open or the host
    /// has none, and this is another one (another device than the user expects, which the app
    /// says, since a take from the wrong microphone is only noticed afterwards).
    pub fell_back: bool,
    pub sample_rate: u32,
    pub channels: usize,
    /// The buffer it was opened with (`None`: the device default), the range its driver reports
    /// and the size the stream reports it runs at ([`Recorder::buffer_note`]).
    buffer: Option<u32>,
    buffer_range: Option<(u32, u32)>,
    buffer_running: Option<u32>,
    /// The take writer, and each track's take: the files made for it and what it holds so far.
    writer: Option<(std::thread::JoinHandle<(Takes, Vec<usize>)>, Vec<(TrackId, MadeFiles, Arc<Mutex<LiveTake>>)>)>,
    /// The callback count last seen, and since when.
    seen: (u64, Instant),
    /// The device channels the last take recorded only exact zeros from (see
    /// [`Recorder::silent_in_take`]).
    silent_in_take: Vec<usize>,
    /// The device channels each track's take records, as armed (see [`Recorder::take_inputs`]).
    take_inputs: Vec<(TrackId, Vec<usize>)>,
    /// Takes waiting to be armed ([`Recorder::arm`] said [`Armed::Waiting`]).
    arming: Option<Arming>,
    /// The count of an input callback that took the input as armed and had not ended when it was
    /// disarmed (as an arming tried again, or as a take ended): no arming arms the input before it
    /// has ended, also after the takes that waited for it were given up.
    stalled: Option<u64>,
}

/// What [`Recorder::arm`] and [`Recorder::retry_arm`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Armed {
    /// Recording: the takes start where the audio engine's playhead stood.
    At(i64),
    /// An input callback of an earlier arming still runs: the input stays unarmed, the take files
    /// stay open, and [`Recorder::retry_arm`] arms it once that callback has ended.
    Waiting,
}

/// How long arming waits at most for an input callback of an earlier arming to end, before
/// recording fails. A callback found ended on a later try arms the input then.
pub const ARM_WAIT: Duration = Duration::from_millis(500);

/// Takes whose arming waits, since `since`, for an input callback to end (`Recorder::stalled`).
struct Arming {
    takes: Vec<TakeWriter>,
    since: Instant,
}

/// The input stream: device samples are converted to f32 in a scratch buffer allocated here (so
/// the callback never allocates), then feed the monitor ring and, while armed, the capture.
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
    let hz = config.sample_rate;
    #[cfg(not(target_arch = "wasm32"))]
    let (mut priority, give_back) = crate::priority::AskOnce::new();
    device.build_input_stream(
        config,
        move |data: &[T], info: &cpal::InputCallbackInfo| {
            crate::mark_audio_thread();
            #[cfg(not(target_arch = "wasm32"))]
            priority.ask(data.len() / frame, hz);
            sh.input_latency.observe(crate::latency::input_report(info), data.len() / frame, hz);
            sh.period.store((data.len() / frame) as u64, Ordering::Relaxed);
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
                    if sh.armed.load(Ordering::SeqCst) {
                        // The take's first sample: this part's first frame, captured the reported
                        // input latency before the callback, and so on the stream clock.
                        let latency = sh.capture_latency();
                        let into = (index * chunk / frame) as f64 / rate;
                        let back = latency.unwrap_or_default().as_secs_f64();
                        if let Some(at) = crate::latency::shift(called, into - back) {
                            sh.latch_first_capture(at, captured.map(|c| c + into), latency);
                        }
                        sh.take_in(s, frame, &mut owed);
                    } else {
                        owed = 0;
                    }
                }
            });
        },
        move |e: cpal::Error| {
            // Possibly the audio thread (see `crate::mark_audio_thread`).
            crate::mark_audio_thread();
            #[cfg(not(target_arch = "wasm32"))]
            give_back.on_error(&e);
            // cpal 0.18 reports every operation through one error type; a device that went away
            // or a stream that must be rebuilt (`StreamInvalidated`) stops capture.
            // `DeviceChanged` (a rerouted default device) and an xrun are not faults.
            if crate::devices::stream_lost(&e) {
                let _ = errors.fault.compare_exchange(0, GONE, Ordering::Relaxed, Ordering::Relaxed);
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

/// Feeds a [`Recorder::without_device`] while something else holds it, as an input device would.
#[doc(hidden)]
pub struct TestInput {
    shared: Arc<Shared>,
    channels: usize,
}

impl TestInput {
    /// One input callback with this interleaved block, as [`Recorder::feed`].
    pub fn send(&self, block: &[f32]) {
        self.shared.deliver(block, self.channels);
    }
}

/// The input configuration the recorder opens, which the routing menu also uses for its width:
/// at the chosen rate when the device offers it, so input and output run together (the best
/// format first, then the most channels); else the device default in a format these callbacks
/// decode.
pub(crate) fn input_config(device: &cpal::Device, audio: &crate::AudioConfig) -> Result<cpal::SupportedStreamConfig, String> {
    use cpal::traits::DeviceTrait;
    let configs: Vec<cpal::SupportedStreamConfigRange> = device.supported_input_configs().map(|configs| configs.collect()).unwrap_or_default();
    if let Some(config) = audio.sample_rate.and_then(|rate| pick_input_config(&configs, rate)) {
        return Ok(config);
    }
    let default = device.default_input_config().map_err(|e| e.to_string())?;
    if crate::devices::format_rank(default.sample_format()).is_some() {
        return Ok(default);
    }
    // cpal 0.18's default can name a format these callbacks do not decode (I24, F64); open the
    // same rate and channels in a format they do.
    crate::devices::supported_format_config(&configs, default.sample_rate(), default.channels())
        .ok_or_else(|| format!("unsupported input sample format {:?}", default.sample_format()))
}

/// An input stream (not yet started) on `device` with its capture ring and monitor, at the chosen
/// buffer size first and, if the device refuses it, its default.
fn open_input(
    device: &cpal::Device,
    audio: &crate::AudioConfig,
    cfg: &cpal::SupportedStreamConfig,
) -> Result<(cpal::Stream, Arc<Shared>, Arc<InputRing>, cpal::StreamConfig), String> {
    let format = cfg.sample_format();
    let mut config = cfg.config();
    let want = crate::devices::runnable_buffer(device, audio.buffer_size, config.sample_rate);
    config.buffer_size = crate::devices::buffer_size(want, cfg.buffer_size());
    let channels = usize::from(config.channels).max(1);
    let ring = CaptureRing::new((config.sample_rate as usize).saturating_mul(channels * RING_SECONDS).min(1 << 25));
    let shared = Arc::new(Shared::new(ring, channels));
    let monitor = InputRing::new(usize::from(config.channels), config.sample_rate);
    let build = |config: cpal::StreamConfig| match format {
        cpal::SampleFormat::I32 => build_input::<i32>(device, config, &shared, &monitor),
        cpal::SampleFormat::I16 => build_input::<i16>(device, config, &shared, &monitor),
        _ => build_input::<f32>(device, config, &shared, &monitor),
    };
    let stream = match build(config) {
        Ok(s) => s,
        Err(e) if config.buffer_size != cpal::BufferSize::Default => {
            log::warn!("cannot open the input with buffer {:?}: {e}; using the device default", config.buffer_size);
            config.buffer_size = cpal::BufferSize::Default;
            build(config).map_err(|e| e.to_string())?
        }
        Err(e) => return Err(e.to_string()),
    };
    Ok((stream, shared, monitor, config))
}

/// Whether the input that opened, candidate `i` of a list that starts with `expected` candidates
/// that are not fallbacks ([`crate::devices::candidates`]), is not the one the user expects.
/// `is_default`: no input of the choice is there, so the default (then its fallbacks) was tried.
/// `chosen`: the settings name an input, so the default is only tried when the host doesn't have
/// that input, and it is another input then too. A host with no default has `expected` 0: the
/// first candidate is a fallback, though it is at place 0.
fn fell_back(is_default: bool, chosen: bool, i: usize, expected: usize) -> bool {
    is_default && (chosen || i >= expected)
}

impl Recorder {
    /// Open the default input device. Errors when there is none (the caller shows a message).
    pub fn open() -> Result<Recorder, String> {
        Recorder::open_with(&crate::AudioConfig::default())
    }

    /// Open the input device `audio` chooses (else the default) at its chosen rate and buffer
    /// size when the device offers them, else at the device's defaults. Integer devices (ASIO
    /// drivers usually are) are converted to f32. When the system default will not open, the
    /// fallback inputs are tried as for playback (see [`crate::devices::fallback_devices`]) and
    /// [`Recorder::fell_back`] is set, also when the host has no default and a fallback opens, and
    /// as it is when the chosen device isn't there and the default opens instead; a chosen device
    /// that is there has no fallback. The error is the first device's.
    pub fn open_with(audio: &crate::AudioConfig) -> Result<Recorder, String> {
        use cpal::traits::StreamTrait;
        let (candidates, is_default, expected) = crate::devices::candidates(audio, false);
        let (i, device, ((stream, shared, monitor, config), buffer_range)) = crate::stream::first_open(
            candidates,
            |device| {
                input_config(device, audio).inspect_err(|e| {
                    log::warn!("cannot open audio input {}: {e}", crate::devices::device_name(device).unwrap_or_default());
                })
            },
            |device, cfg| {
                let opened = open_input(device, audio, cfg).and_then(|opened| opened.0.play().map(|()| opened).map_err(|e| e.to_string()));
                opened.map(|opened| (opened, crate::devices::buffer_range(cfg.buffer_size()))).inspect_err(|e| {
                    log::warn!("cannot start audio input {}: {e}", crate::devices::device_name(device).unwrap_or_default());
                })
            },
            "no audio input device",
        )?;
        let name = crate::devices::device_name(&device).unwrap_or_else(|| "Input".into());
        let fell_back = fell_back(is_default, audio.input.is_some(), i, expected);
        if fell_back {
            let expected = audio.input.as_deref().unwrap_or("the default audio input");
            log::warn!("{expected} did not open; recording from {name} instead");
        }
        let channels = usize::from(config.channels).max(1);
        let buffer = match config.buffer_size {
            cpal::BufferSize::Fixed(n) => Some(n),
            cpal::BufferSize::Default => None,
        };
        let (device_id, seen) = (crate::devices::device_id(&device), (0, Instant::now()));
        Ok(Recorder {
            monitor,
            shared,
            buffer,
            buffer_range,
            buffer_running: crate::stream::running_buffer(&stream),
            _stream: Some(stream),
            device_name: name,
            device_id,
            fell_back,
            sample_rate: config.sample_rate,
            channels,
            writer: None,
            seen,
            silent_in_take: Vec::new(),
            take_inputs: Vec::new(),
            arming: None,
            stalled: None,
        })
    }

    /// Why the input does not run at the chosen buffer (`want`), when it does not.
    pub fn buffer_note(&self, want: Option<u32>) -> Option<crate::devices::BufferNote> {
        crate::devices::buffer_note(want, self.buffer, self.buffer_range, self.buffer_running)
    }

    /// The input latency the audio backend reports: from when an input callback's first frame was
    /// captured to the callback. `None` before the stream reported one. The last callback's
    /// report, for timing: kept after the input was marked lost, as its capture moments keep it
    /// (see [`crate::latency::ReportedLatency::last_report`]); the window shows
    /// [`Recorder::recent_input_latency`].
    pub fn input_latency(&self) -> Option<std::time::Duration> {
        self.shared.capture_latency()
    }

    /// When the first sample of the armed take was captured: its input callback's time less the
    /// reported input latency, and its capture time on the stream clock (none where the input does
    /// not share the output's clock, see [`crate::latency::shares_stream_clock`]). `None` until
    /// the first armed input callback, and for a take whose first callback came before the input
    /// reported its latency (a later report does not tell when that sample was captured).
    pub fn first_capture(&self) -> Option<crate::latency::Moment> {
        self.shared.first_capture()
    }

    /// The input latency [`Recorder::first_capture`] was moved back by: what the input reported
    /// when the take's first sample was latched, which a later report, or an input lost since,
    /// does not change. `None` with no capture moment.
    pub fn first_capture_latency(&self) -> Option<std::time::Duration> {
        self.shared.first_capture_latency()
    }

    /// The typical full-period input latency reported over the last half to one second of audio,
    /// for display: WASAPI's report varies from one callback to the next (see [`crate::latency`]).
    pub fn recent_input_latency(&self) -> Option<std::time::Duration> {
        self.shared.input_latency.recent()
    }

    /// Create each take's file and start recording into them: a track's take records the given
    /// input channels into a new file, and into further files as `files` says. Returns where the
    /// audio engine's playhead (`playhead`) stood as the input was armed: the takes start there.
    /// When an input callback of an earlier try still runs, the takes wait for it
    /// ([`Armed::Waiting`]): call [`Self::retry_arm`] again later (the next UI frame).
    pub fn arm(&mut self, takes: Vec<(TrackId, Vec<usize>, PathBuf)>, files: TakeFiles, playhead: &dyn Fn() -> i64) -> Result<Armed, String> {
        if self.writer.is_some() || self.arming.is_some() {
            return Err("already recording".into());
        }
        let takes = takes
            .into_iter()
            .map(|(id, inputs, path)| TakeWriter::create(id, inputs, path, self.sample_rate, files))
            .collect::<Result<Vec<_>, _>>()?;
        self.silent_in_take.clear();
        *self.shared.failed.lock().unwrap_or_else(PoisonError::into_inner) = None;
        self.try_arm(takes, Instant::now(), playhead)
    }

    /// Arm the takes waiting since [`Self::arm`] said [`Armed::Waiting`], once the input callback
    /// they wait for has ended. When it still runs [`ARM_WAIT`] after [`Self::arm`], they are
    /// given up: their files are removed and recording fails.
    pub fn retry_arm(&mut self, playhead: &dyn Fn() -> i64) -> Result<Armed, String> {
        let Some(a) = self.arming.take() else { return Err("no recording is waiting to start".into()) };
        self.try_arm(a.takes, a.since, playhead)
    }

    /// Give up the takes waiting to be armed, and remove their files. The input callback they
    /// waited for, if it still runs, holds off the next arming as well.
    pub fn cancel_arm(&mut self) {
        if let Some(a) = self.arming.take() {
            give_up(a.takes);
        }
    }

    fn try_arm(&mut self, takes: Vec<TakeWriter>, since: Instant, playhead: &dyn Fn() -> i64) -> Result<Armed, String> {
        if self.stalled.is_some_and(|s| self.shared.callback_ended(s)) {
            self.stalled = None;
        }
        let armed = match self.stalled {
            Some(_) => None,
            None => match self.shared.arm_still(playhead) {
                Ok(at) => Some(at),
                Err(stalled) => {
                    log::info!("recording: an input callback of an earlier arming still runs; arming waits for it");
                    self.stalled = Some(stalled);
                    None
                }
            },
        };
        let Some(at) = armed else {
            if since.elapsed() >= ARM_WAIT {
                return Err(give_up(takes));
            }
            self.arming = Some(Arming { takes, since });
            return Ok(Armed::Waiting);
        };
        // The takes record from here: their channels' silence counts from now, not from the Record
        // press a wait may have followed.
        self.take_inputs = takes.iter().map(|t| (t.id, t.inputs.clone())).collect();
        let recorded: Vec<usize> = takes.iter().flat_map(|t| t.inputs.iter().copied()).collect();
        self.shared.watch(&recorded);
        let live = takes.iter().map(|t| (t.id, Arc::clone(&t.made), Arc::clone(&t.live))).collect();
        let (shared, channels) = (Arc::clone(&self.shared), self.channels);
        match std::thread::Builder::new().name("take writer".into()).spawn(move || write_takes(&shared, takes, channels)) {
            Ok(w) => self.writer = Some((w, live)),
            Err(e) => {
                self.disarm();
                self.shared.watch(&[]);
                return Err(e.to_string());
            }
        }
        Ok(Armed::At(at))
    }

    /// What the take recording onto `track` holds so far.
    pub fn live_take(&self, track: TrackId) -> Option<MutexGuard<'_, LiveTake>> {
        let (_, _, take) = self.writer.as_ref()?.1.iter().find(|(id, ..)| *id == track)?;
        Some(take.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Why the input can't go on, if it can't: the device went away or, while recording, stopped
    /// sending audio; its callback hit a bug; or writing a take failed or hit one (reported once).
    pub fn trouble(&mut self) -> Option<Trouble> {
        if let Some(trouble) = self.shared.failed.lock().unwrap_or_else(PoisonError::into_inner).take() {
            return Some(trouble);
        }
        let name = &self.device_name;
        match self.shared.fault.load(Ordering::Relaxed) {
            GONE => return Some(Trouble::Device(format!("“{name}” is unavailable."))),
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
            _stream: None,
            device_name: device_name.into(),
            device_id: String::new(),
            fell_back: false,
            buffer: None,
            buffer_range: None,
            buffer_running: None,
            sample_rate,
            channels,
            writer: None,
            seen: (0, Instant::now()),
            silent_in_take: Vec::new(),
            take_inputs: Vec::new(),
            arming: None,
            stalled: None,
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

    /// Frames the input has delivered into the take since [`Recorder::arm`]: what the take holds
    /// once [`Recorder::finish`] has written it out. Input still on its way from the device (a
    /// callback not yet run) is not counted.
    pub fn taken(&self) -> u64 {
        self.shared.taken.load(Ordering::Acquire)
    }

    /// How long the input's callbacks are, from its latest one; `None` before the first.
    pub fn input_period(&self) -> Option<std::time::Duration> {
        let frames = self.shared.period.load(Ordering::Relaxed);
        (frames > 0).then(|| std::time::Duration::from_secs_f64(frames as f64 / f64::from(self.sample_rate.max(1))))
    }

    /// A recorder with no input device, at `sample_rate` with `channels`: [`Recorder::feed`] plays
    /// the part of its input callback. For tests of what records through it.
    #[doc(hidden)]
    pub fn without_device(sample_rate: u32, channels: usize) -> Recorder {
        let channels = channels.max(1);
        let ring = CaptureRing::new((sample_rate as usize).saturating_mul(channels * RING_SECONDS).min(1 << 25));
        Recorder {
            shared: Arc::new(Shared::new(ring, channels)),
            monitor: InputRing::new(channels, sample_rate),
            _stream: None,
            device_name: "No input device".into(),
            device_id: String::new(),
            fell_back: false,
            buffer: None,
            buffer_range: None,
            buffer_running: None,
            sample_rate,
            channels,
            writer: None,
            silent_in_take: Vec::new(),
            take_inputs: Vec::new(),
            seen: (0, Instant::now()),
            arming: None,
            stalled: None,
        }
    }

    /// One input callback's interleaved `block`, as the input stream delivers it (see
    /// [`Recorder::without_device`]). Not for a recorder with a device.
    #[doc(hidden)]
    pub fn feed(&self, block: &[f32]) {
        self.shared.deliver(block, self.channels);
    }

    /// For tests driving the app with a [`Recorder::without_device`]: an input callback starts, or
    /// ends, as the input stream counts it. One started and not ended yet is held up: an arming
    /// that would take its block waits for it.
    #[doc(hidden)]
    pub fn input_callback_for_test(&self) {
        self.shared.inside.fetch_add(1, Ordering::SeqCst);
    }

    /// [`Recorder::feed`] for another thread, or a closure, while this recorder is held elsewhere.
    #[doc(hidden)]
    pub fn test_input(&self) -> TestInput {
        TestInput { shared: Arc::clone(&self.shared), channels: self.channels }
    }

    /// Input the current take has lost to a slow disk so far, in milliseconds.
    pub fn lost_ms(&self) -> u64 {
        let frames = self.shared.dropped.load(Ordering::Relaxed) / self.channels.max(1);
        (frames as u64).saturating_mul(1000) / u64::from(self.sample_rate.max(1))
    }

    /// Stops taking in input from now on, without ending the take: the writer finishes what was
    /// already captured and [`Self::finish`] returns the files. Harmless when not recording. An
    /// input callback still running that took the input as armed holds off the next arming
    /// ([`Self::disarm`]).
    pub fn stop_capture(&mut self) {
        self.disarm();
    }

    /// Disarm the input. An input callback that took it as armed and does not end within a little
    /// while ([`Shared::await_callback`]) still holds its block: it is kept in `stalled`, so the
    /// next arming waits for it. Nothing is waited for when the input was not armed.
    fn disarm(&mut self) {
        if self.shared.armed.swap(false, Ordering::SeqCst)
            && let Some(stalled) = self.shared.await_callback()
        {
            log::info!("recording: an input callback still runs as the take ends; the next arming waits for it");
            self.stalled = Some(stalled);
        }
    }

    pub fn finish(&mut self) -> Takes {
        self.cancel_arm();
        self.disarm();
        self.shared.watch(&[]);
        let ((takes, problem), silent) = self.writer.take().map_or_else(Default::default, |(writer, takes)| {
            // Without the writer's answer, hand over every file it made for each take: their headers
            // are a second old at most. A take handed over in part would be placed, and its unused
            // file removed, as if it were whole; a file somebody else put there is no part of it.
            writer.join().unwrap_or_else(|_| {
                let mut files = Vec::new();
                for (id, made, _) in takes {
                    files.extend(std::mem::take(&mut *made.lock().unwrap_or_else(PoisonError::into_inner)).into_iter().map(|path| (id, path)));
                }
                // It can't tell which inputs were silent either: none is called so.
                ((files, Some("the take writer hit an internal error (see the log)".into())), Vec::new())
            })
        });
        // `problem` says it: a failure in the last moment isn't reported a second time.
        *self.shared.failed.lock().unwrap_or_else(PoisonError::into_inner) = None;
        self.silent_in_take = silent.into_iter().filter(|&channel| channel < self.channels).collect();
        let lost = self.shared.dropped.swap(0, Ordering::Relaxed) / self.channels.max(1);
        let slow =
            (lost > 0).then(|| format!("{} ms of input lost: the disk was too slow", lost.saturating_mul(1000) / self.sample_rate.max(1) as usize));
        (takes, problem.or(slow))
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        // Nobody places the takes of a recorder dropped while armed: their kept overviews go too.
        let (takes, _) = self.finish();
        let paths: Vec<PathBuf> = takes.into_iter().map(|(_, path)| path).collect();
        soundcraft_mix::forget_recorded(&paths);
    }
}

/// Remove the files of takes that never recorded; what to tell the user.
fn give_up(takes: Vec<TakeWriter>) -> String {
    // Each file is closed first (Windows removes no open file).
    for path in takes.into_iter().map(|t| t.path) {
        let _ = std::fs::remove_file(path);
    }
    "the audio input did not finish a callback in time to start recording".into()
}

/// Write the armed takes until the recording stops. Returns them, and the device channels that
/// recorded only exact zeros into every take that records them and holds frames (sorted, each
/// once).
fn write_takes(shared: &Shared, mut takes: Vec<TakeWriter>, channels: usize) -> (Takes, Vec<usize>) {
    let (mut block, mut header_written, mut reported) = (Vec::new(), Instant::now(), false);
    loop {
        let stopping = !shared.armed.load(Ordering::Acquire);
        // The ring holds interleaved samples and a pop can end mid-frame: write whole frames and
        // keep the remainder for the next pop, so channels never shift.
        shared.ring.pop_all(&mut block);
        let whole = block.len() - block.len() % channels.max(1);
        takes.iter_mut().for_each(|t| t.guarded(|t| t.write(&block[..whole], channels)));
        block.drain(..whole);
        if !reported && let Some(trouble) = takes.iter().find_map(TakeWriter::trouble) {
            *shared.failed.lock().unwrap_or_else(PoisonError::into_inner) = Some(trouble);
            reported = true;
        }
        if stopping {
            break;
        }
        if header_written.elapsed() >= Duration::from_secs(1) {
            header_written = Instant::now();
            takes.iter_mut().for_each(|t| t.guarded(TakeWriter::write_header));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let (mut done, mut problem, mut silent, mut heard) = (Vec::new(), None, Vec::new(), Vec::new());
    // The files whose overviews are kept, until `done` is returned: a writer that panics before
    // that hands nobody their paths, so they are let go of here.
    let mut unplaced = Unplaced::default();
    for mut t in takes {
        unplaced.0.append(&mut t.unplaced.0);
        t.guarded(TakeWriter::write_header);
        if t.frames > 0 || t.before > 0 {
            for (&channel, &was_heard) in t.inputs.iter().zip(&t.heard) {
                if was_heard { heard.push(channel) } else { silent.push(channel) }
            }
        }
        done.extend(t.full.drain(..).map(|path| (t.id, path)));
        if t.frames == 0 {
            // Only remove the file this take created: if the pathname now names something else
            // (a folder above it was swapped for a link, the file was replaced), leave it alone.
            if still_the_created_file(&t.file, &t.path) {
                let _ = std::fs::remove_file(&t.path);
            }
        } else {
            done.push((t.id, t.path.clone()));
        }
        // Closed first: on Windows only that settles when the file was last changed.
        drop(t.file);
        if t.frames > 0
            && let Some(overview) = t.overview
        {
            unplaced.0.push(t.path.clone());
            keep(overview, &t.path, t.rate, t.left);
        }
        problem = problem.or(t.error);
    }
    // Handed over: the caller places them, or lets go of them ([`Recorder::finish`]).
    unplaced.0.clear();
    // A channel that any take kept a signal from is not silent, whatever another take of it holds.
    silent.retain(|channel| !heard.contains(channel));
    silent.sort_unstable();
    silent.dedup();
    ((done, problem), silent)
}

/// A file's size and last change.
type Stamp = (u64, SystemTime);

fn stamp(metadata: std::io::Result<std::fs::Metadata>) -> Option<Stamp> {
    let m = metadata.ok()?;
    Some((m.len(), m.modified().ok()?))
}

/// Keeps `overview` for the take file at `path`, now closed, unless the file isn't as the writer
/// left it (`left`): the file is then read when it is placed.
fn keep(overview: RecordedOverview, path: &Path, rate: u32, left: Option<Stamp>) {
    overview.keep(path, rate);
    // Looked at after `keep`, which notes what the file holds now to know it again when placed.
    if left.is_none() || stamp(std::fs::metadata(path)) != left {
        soundcraft_mix::forget_recorded(&[path.to_path_buf()]);
    }
}

/// The files of a take writer whose overviews are kept ([`RecordedOverview::keep`]) and not handed
/// over yet. Dropped with paths in it, as when the writer panics, it lets go of those overviews.
#[derive(Default)]
struct Unplaced(Vec<PathBuf>);

impl Drop for Unplaced {
    fn drop(&mut self) {
        if !self.0.is_empty() {
            soundcraft_mix::forget_recorded(&self.0);
        }
    }
}

/// Whether `path` still names the regular file `file` is open on. On Unix that compares device
/// and inode, which also catches a folder above `path` replaced by a link; elsewhere it checks
/// that the pathname is a regular file that is not a link and that its length and creation time
/// equal those of the open file. That is a best effort, not a file identity. It catches a link, a
/// file of another length and a replacement in another folder (a swapped parent folder), but not
/// a header-sized file put at the same path in the same folder shortly after the take's file was
/// moved or deleted: Windows can give it the old creation time (file-system tunneling).
fn still_the_created_file(file: &File, path: &Path) -> bool {
    let Ok(opened) = file.metadata() else { return false };
    let Ok(named) = std::fs::symlink_metadata(path) else { return false };
    if !named.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        opened.dev() == named.dev() && opened.ino() == named.ino()
    }
    #[cfg(not(unix))]
    {
        // Best effort, not a file identity: an unreadable creation time keeps the file.
        opened.len() == named.len() && matches!((opened.created(), named.created()), (Ok(a), Ok(b)) if a == b)
    }
}

/// The files a take writer made for a take, in order, for [`Recorder::finish`] should the writer be gone.
type MadeFiles = Arc<Mutex<Vec<PathBuf>>>;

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
    /// The files in `full` and `path`, for the recorder.
    made: MadeFiles,
    rate: u32,
    /// Frames in `path`.
    frames: u64,
    /// Frames in the files in `full`.
    before: u64,
    /// Frames a file holds at most.
    limit: u64,
    files: TakeFiles,
    error: Option<String>,
    /// `error` is a bug, not a failed write.
    bug: bool,
    live: Arc<Mutex<LiveTake>>,
    /// The waveform overview of `path`, while it can be built and nothing else has written to the
    /// file. Those of the files in `full` are kept as each is closed.
    overview: Option<RecordedOverview>,
    /// The size and last change of `path` as the writer's last write left it.
    left: Option<Stamp>,
    /// The files in `full` whose overviews are kept.
    unplaced: Unplaced,
    /// Per input: whether it delivered a sample that is not exactly zero into this take.
    heard: Vec<bool>,
}

/// A new take file at `path`; never one that's there already. Its folder is made if missing only
/// when the take may do so ([`TakeFiles::create_parent`]), for each of its files.
fn create_take_file(path: &Path, files: &TakeFiles) -> Result<File, String> {
    let made = if files.create_parent { path.parent().map_or(Ok(()), std::fs::create_dir_all) } else { Ok(()) };
    made.and_then(|()| File::create_new(path)).map_err(|e| format!("{}: {e}", path.display()))
}

impl TakeWriter {
    fn create(id: TrackId, inputs: Vec<usize>, path: PathBuf, rate: u32, files: TakeFiles) -> Result<TakeWriter, String> {
        let file = create_take_file(&path, &files)?;
        let live = Arc::new(Mutex::new(vec![Vec::new(); inputs.len()]));
        let made = Arc::new(Mutex::new(vec![path.clone()]));
        let limit = (files.samples / inputs.len().max(1) as u64).max(1);
        let overview = RecordedOverview::new(inputs.len());
        let left = stamp(file.metadata());
        let heard = vec![false; inputs.len()];
        let mut take = TakeWriter {
            id,
            inputs,
            path,
            file,
            full: Vec::new(),
            made,
            rate,
            frames: 0,
            before: 0,
            limit,
            files,
            error: None,
            bug: false,
            live,
            heard,
            overview,
            left,
            unplaced: Unplaced::default(),
        };
        take.write_header();
        take.error.take().map_or(Ok(take), Err)
    }

    /// Run one step of the writing. A panic in it ends the take there, as any other error does,
    /// and leaves the other takes alone.
    fn guarded(&mut self, step: impl FnOnce(&mut TakeWriter)) {
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| step(self))).is_err() && self.error.is_none() {
            self.bug = true;
            self.fail("internal error (see the log)");
        }
    }

    /// Why the take ended early, if it did.
    fn trouble(&self) -> Option<Trouble> {
        self.error.clone().map(if self.bug { Trouble::Bug } else { Trouble::Disk })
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
            let samples: Vec<f32> =
                now.chunks_exact(channels).flat_map(|f| self.inputs.iter().map(move |&i| f.get(i).copied().unwrap_or(0.0))).collect();
            let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
            match self.write_file(|f| f.write_all(&bytes)) {
                Ok(()) => {
                    self.overview = self.overview.take().and_then(|o| o.push(&samples));
                    // Counted before anything else can go wrong: a file of no frames is removed.
                    let from = self.frames;
                    self.frames += (now.len() / channels) as u64;
                    for (heard, &i) in self.heard.iter_mut().zip(&self.inputs) {
                        *heard = *heard || now.chunks_exact(channels).any(|f| f.get(i).is_some_and(|x| not_zero(*x)));
                    }
                    self.summarize(now, channels, from);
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
        let next = (self.files.part)(first, self.full.len() + 2);
        match create_take_file(&next, &self.files) {
            Ok(file) => {
                self.made.lock().unwrap_or_else(PoisonError::into_inner).push(next.clone());
                // The full file is closed here, after its final header: the overview is bound to the
                // file as it is now, so a change before Stop makes it be read again.
                self.file = file;
                let left = std::mem::replace(&mut self.left, stamp(self.file.metadata()));
                let full = std::mem::replace(&mut self.path, next);
                let overview = std::mem::replace(&mut self.overview, RecordedOverview::new(self.inputs.len()));
                if let Some(overview) = overview {
                    self.unplaced.0.push(full.clone());
                    keep(overview, &full, self.rate, left);
                }
                self.full.push(full);
                self.before += std::mem::take(&mut self.frames);
                self.write_header();
            }
            Err(e) => {
                self.error.get_or_insert(e);
            }
        }
    }

    /// Add this take's channels of `block`, which starts at frame `from` of its file, to its live take.
    fn summarize(&self, block: &[f32], channels: usize, from: u64) {
        // Tests: a bug here, which panics in a release build too.
        #[cfg(test)]
        assert!(self.before < u64::MAX, "a bug in the take writer");
        let mut live = self.live.lock().unwrap_or_else(PoisonError::into_inner);
        for (f, n) in block.chunks_exact(channels).zip(self.before + from..) {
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
        let header = match (self.files.header)(&self.path, self.rate, u16::try_from(self.inputs.len()).unwrap_or(u16::MAX), self.frames) {
            Ok(h) => h,
            Err(e) => return self.fail(e),
        };
        let written = self.write_file(|f| {
            f.seek(SeekFrom::Start(0))?;
            f.write_all(&header)?;
            f.seek(SeekFrom::End(0))?;
            // Set by hand, Windows settles the last change now rather than as the file is closed,
            // and later writes leave it until the next header. If it can't be set and then moves,
            // the file is only read again when it is placed.
            let _ = f.set_modified(SystemTime::now());
            Ok(())
        });
        if let Err(e) = written {
            self.fail(e);
        }
    }

    /// Writes to the file with `write`. The overview is summed up from the samples the writer
    /// wrote, so it is given up once the file isn't as the last write left it: another program
    /// wrote to it, which this write's own change of the file would hide.
    fn write_file(&mut self, write: impl FnOnce(&mut File) -> std::io::Result<()>) -> std::io::Result<()> {
        if self.overview.is_some() && stamp(self.file.metadata()) != self.left {
            self.overview = None;
        }
        let written = write(&mut self.file);
        self.left = stamp(self.file.metadata());
        written
    }

    fn fail(&mut self, e: impl std::fmt::Display) {
        self.error.get_or_insert_with(|| format!("{}: {e}", self.path.display()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn decode(path: &PathBuf) -> Vec<Vec<f32>> {
        craft_audio::decode(&std::fs::read(path).unwrap(), None).unwrap().1.channels
    }

    /// The `n`-th file of the take whose first file is `first`, in these tests.
    fn part(first: &Path, n: usize) -> PathBuf {
        first.with_file_name(format!("{}-{n}.wav", first.file_stem().unwrap().to_string_lossy()))
    }

    fn header(_: &Path, rate: u32, channels: u16, frames: u64) -> std::io::Result<Vec<u8>> {
        craft_audio::wav_float_header(rate, channels, frames).map_err(std::io::Error::other)
    }

    /// Files no take in these tests fills.
    const ONE_FILE: TakeFiles = TakeFiles { create_parent: true, samples: u64::MAX, part, header };

    #[test]
    fn empty_take_cleanup_only_removes_the_file_the_take_created() {
        let dir = std::env::temp_dir().join(format!("soundcraft-empty-take-{}", std::process::id()));
        let path = dir.join("take.wav");
        let take = TakeWriter::create(TrackId(1), vec![0], path.clone(), 48_000, ONE_FILE).unwrap();
        assert!(still_the_created_file(&take.file, &path));
        // The pathname is now a different file with the same name: it is not ours to remove.
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, b"someone else's").unwrap();
        assert!(!still_the_created_file(&take.file, &path));
        #[cfg(unix)]
        {
            std::fs::remove_file(&path).unwrap();
            std::os::unix::fs::symlink(dir.join("elsewhere"), &path).unwrap();
            assert!(!still_the_created_file(&take.file, &path));
            // A take's file moved away and a file of the same length put at its path: only the
            // identity tells them apart. Not armed, the writer stops at once with an empty take.
            let path = dir.join("moved-take.wav");
            let moved = TakeWriter::create(TrackId(2), vec![0], path.clone(), 48_000, ONE_FILE).unwrap();
            let replacement = vec![0x55; std::fs::read(&path).unwrap().len()];
            std::fs::rename(&path, dir.join("aside.wav")).unwrap();
            std::fs::write(&path, &replacement).unwrap();
            let ((done, problem), _) = write_takes(&Shared::new(CaptureRing::new(64), 1), vec![moved], 1);
            assert_eq!((done, problem), (Vec::new(), None));
            assert_eq!(std::fs::read(&path).unwrap(), replacement);
        }
        drop(take);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_managed_take_cannot_recreate_a_disconnected_folder() {
        let dir = std::env::temp_dir().join(format!("soundcraft-missing-media-{}", std::process::id()));
        let path = dir.join("take.wav");
        let managed = TakeFiles { create_parent: false, ..ONE_FILE };
        assert!(TakeWriter::create(TrackId(1), vec![0], path.clone(), 48_000, managed).is_err());
        assert!(!dir.exists());
        drop(TakeWriter::create(TrackId(1), vec![0], path.clone(), 48_000, ONE_FILE).unwrap());
        std::fs::remove_file(path).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }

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
        let shared = Shared::new(CaptureRing::new(8), 1);
        let t = std::time::Instant::now();
        let ms = std::time::Duration::from_millis;
        shared.latch_first_capture(t, Some(10.0), None);
        shared.latch_first_capture(t + ms(5), Some(10.005), Some(ms(6)));
        assert_eq!(shared.first_capture(), None);
        assert_eq!(shared.first_capture_latency(), None);
        // The next take, latched with the latency known.
        shared.clear_first_capture();
        shared.latch_first_capture(t, Some(10.0), Some(ms(6)));
        shared.latch_first_capture(t + ms(5), Some(10.005), None);
        let moment = shared.first_capture().unwrap();
        assert_eq!(moment.clock, Some(10.0));
        let d = moment.at.max(t) - moment.at.min(t);
        assert!(d < std::time::Duration::from_micros(1), "{d:?}");
        assert_eq!(shared.first_capture_latency(), Some(ms(6)));
    }

    /// The input latency a take's first sample was latched with stays with it: an input lost
    /// since (its report cleared) or a later report does not change what timed that sample.
    #[test]
    fn a_first_capture_keeps_the_input_latency_it_was_latched_with() {
        let shared = Shared::new(CaptureRing::new(8), 1);
        let ms = std::time::Duration::from_millis;
        shared.input_latency.observe(Some(ms(6)), 480, 48_000);
        shared.latch_first_capture(std::time::Instant::now(), None, shared.input_latency.get());
        shared.input_latency.lose();
        assert_eq!(shared.input_latency.get(), None);
        assert_eq!(shared.first_capture_latency(), Some(ms(6)));
        assert!(shared.first_capture().is_some());
        shared.clear_first_capture();
        assert_eq!(shared.first_capture_latency(), None);
    }

    /// An input marked lost keeps timing its capture by its last report (an ASIO driver can report
    /// an error and record on): the take's first sample is still latched with that latency, so
    /// the take keeps its device timing; only the shown figure goes.
    #[test]
    fn an_input_marked_lost_still_times_its_first_capture() {
        let shared = Shared::new(CaptureRing::new(8), 1);
        let ms = std::time::Duration::from_millis;
        shared.input_latency.observe(Some(ms(6)), 480, 48_000);
        shared.input_latency.lose();
        assert_eq!(shared.input_latency.get(), None, "not shown");
        assert_eq!(shared.capture_latency(), Some(ms(6)));
    }

    #[test]
    fn take_files_keep_float_headroom_signed_zero_subnormals_and_silence() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-float-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Headroom.wav");
        // Inputs 2 and 0 of a three-channel device, so the take reorders what it keeps.
        let mut take = TakeWriter::create(TrackId(1), vec![2, 0], path.clone(), 48_000, ONE_FILE).unwrap();
        take.write(&[1.25, -2.5, -0.0, f32::from_bits(1), -0.25, 4.0, 0.0, 9.0, 0.0], 3);
        take.write_header();
        assert!(take.error.is_none());
        let expected = [vec![-0.0, 4.0, 0.0], vec![1.25, f32::from_bits(1), 0.0]];
        let payload: Vec<u8> = (0..3).flat_map(|frame| expected.iter().flat_map(move |channel| channel[frame].to_le_bytes())).collect();
        assert!(std::fs::read(&path).unwrap().ends_with(&payload), "the stored samples changed");
        let bits = |channels: &[Vec<f32>]| channels.iter().map(|c| c.iter().map(|s| s.to_bits()).collect::<Vec<_>>()).collect::<Vec<_>>();
        assert_eq!(bits(&decode(&path)), bits(&expected));
        let _ = std::fs::remove_dir_all(&dir);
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

    /// The input that opens is "another one" unless it is the chosen device or the default itself,
    /// also when the host has no default and a fallback is the first candidate.
    #[test]
    fn an_input_is_a_fallback_unless_it_is_the_one_expected() {
        // The default opens first: nothing to say. A fallback opened after it: say it.
        assert!(!fell_back(true, false, 0, 1));
        assert!(fell_back(true, false, 1, 1));
        // No default on the host: the first fallback is at place 0 and still not the default.
        assert!(fell_back(true, false, 0, 0));
        // A chosen input that is there is the only candidate; one that isn't means the default opens.
        assert!(!fell_back(false, true, 0, 1));
        assert!(fell_back(true, true, 0, 1));
        assert!(fell_back(true, true, 0, 0));
    }

    fn recorder(shared: &Arc<Shared>) -> Recorder {
        Recorder {
            shared: Arc::clone(shared),
            monitor: InputRing::new(1, 48_000),
            _stream: None,
            device_name: "Mic In".into(),
            device_id: "mic".into(),
            fell_back: false,
            sample_rate: 48_000,
            channels: 1,
            buffer: None,
            buffer_range: None,
            buffer_running: None,
            writer: None,
            seen: (0, Instant::now()),
            silent_in_take: Vec::new(),
            take_inputs: Vec::new(),
            arming: None,
            stalled: None,
        }
    }

    /// The take counts the frames the input delivered while armed, and the callback length is
    /// the latest one's.
    #[test]
    fn the_take_counts_the_frames_the_input_delivered() {
        let shared = Arc::new(Shared::new(CaptureRing::new(1 << 12), 1));
        let r = recorder(&shared);
        assert_eq!(r.input_period(), None);
        r.feed(&[0.0; 480]);
        assert_eq!(r.taken(), 0, "not armed");
        assert_eq!(r.input_period(), Some(std::time::Duration::from_millis(10)));
        shared.armed.store(true, Ordering::Release);
        r.feed(&[0.0; 480]);
        r.feed(&[0.0; 240]);
        assert_eq!(r.taken(), 720);
        assert_eq!(r.input_period(), Some(std::time::Duration::from_millis(5)));
    }

    /// Stopping the capture disarms the input at once; the take is still finished afterwards.
    #[test]
    fn stop_capture_disarms_the_input_before_the_take_is_finished() {
        let shared = Arc::new(Shared::new(CaptureRing::new(64), 1));
        let mut r = recorder(&shared);
        shared.armed.store(true, Ordering::Release);
        r.stop_capture();
        assert!(!shared.armed.load(Ordering::Acquire));
        r.stop_capture();
        assert_eq!(r.finish().0.len(), 0);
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
        r.arm(takes, ONE_FILE, &|| 0).unwrap();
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
        assert_eq!(recorder(&gone).trouble(), Some(Trouble::Device("“Mic In” is unavailable.".into())));
    }

    /// A callback of the audio engine that moves the playhead while the input is armed leaves it
    /// unknown whether the take starts before that callback or after it: the input is armed
    /// again, without what it took in meanwhile, and the take starts at the playhead it was armed
    /// at.
    #[test]
    fn the_input_is_armed_again_when_the_playhead_moves_as_it_is_armed() {
        let shared = Arc::new(Shared::new(CaptureRing::new(1 << 12), 1));
        let mut r = recorder(&shared);
        let reads = std::cell::Cell::new(0);
        let sh = Arc::clone(&shared);
        let playhead = || {
            reads.set(reads.get() + 1);
            if reads.get() == 2 {
                // A callback of the audio engine, and an input callback beside it, as the input is armed.
                sh.guarded(|| sh.capture(&[0.5; 256], &mut 0));
            }
            if reads.get() == 1 { 102_048 } else { 102_304 }
        };
        assert_eq!(r.arm(Vec::new(), ONE_FILE, &playhead), Ok(Armed::At(102_304)), "the playhead it was armed at");
        assert_eq!(reads.get(), 4, "armed twice");
        assert!(shared.armed.load(Ordering::Acquire));
        assert_eq!(shared.ring.tail.load(Ordering::Acquire), shared.ring.head.load(Ordering::Acquire), "nothing from the first arming");
        // A playhead that stands still is armed at once.
        r.finish();
        reads.set(10);
        assert_eq!(r.arm(Vec::new(), ONE_FILE, &|| 5_000), Ok(Armed::At(5_000)));
        r.finish();
    }

    /// An input callback that took the input as armed and does not end while it is armed again
    /// would hand its block on later, into the new take, which would start that block early. The
    /// input stays unarmed and the take waits, its file open; once that callback has ended, the
    /// input is armed, and the take starts clean, without that block, where the playhead stood
    /// then.
    #[test]
    fn a_take_waits_for_a_callback_of_the_first_arming_that_still_runs() {
        let shared = Arc::new(Shared::new(CaptureRing::new(1 << 12), 1));
        let mut r = recorder(&shared);
        let path = std::env::temp_dir().join(format!("soundcraft-held-callback-{}.wav", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let armed = r.arm(vec![(TrackId(1), vec![0], path.clone())], ONE_FILE, &held_up(&shared));
        assert_eq!(armed, Ok(Armed::Waiting), "the take waits");
        assert!(!shared.armed.load(Ordering::SeqCst), "the input stays unarmed");
        assert!(r.writer.is_none());
        assert!(path.exists(), "the take file stays");
        // Still running: the take waits on.
        assert_eq!(r.retry_arm(&|| 5_000), Ok(Armed::Waiting));
        assert!(!shared.armed.load(Ordering::SeqCst));
        // The held callback hands its block on and ends.
        shared.capture(&[0.5; 256], &mut 0);
        shared.inside.fetch_add(1, Ordering::SeqCst);
        assert_eq!(r.retry_arm(&|| 5_000), Ok(Armed::At(5_000)), "armed where the playhead stands now");
        assert!(shared.armed.load(Ordering::SeqCst));
        let (takes, problem) = r.finish();
        assert_eq!((takes, problem), (Vec::new(), None), "nothing from the held callback is in the take");
        assert!(!path.exists());
    }

    /// A callback of the first arming that runs on past [`ARM_WAIT`]: recording fails, and the take
    /// file is gone. A Stop while the take waits gives it up too.
    #[test]
    fn a_take_that_waits_too_long_for_a_callback_is_given_up() {
        let shared = Arc::new(Shared::new(CaptureRing::new(1 << 12), 1));
        let mut r = recorder(&shared);
        let path = std::env::temp_dir().join(format!("soundcraft-held-too-long-{}.wav", std::process::id()));
        let _ = std::fs::remove_file(&path);
        assert_eq!(r.arm(vec![(TrackId(1), vec![0], path.clone())], ONE_FILE, &held_up(&shared)), Ok(Armed::Waiting));
        if let Some(a) = &mut r.arming {
            a.since = Instant::now().checked_sub(ARM_WAIT).unwrap_or(a.since);
        }
        assert!(r.retry_arm(&|| 5_000).is_err(), "recording fails");
        assert!(!shared.armed.load(Ordering::SeqCst));
        assert!(r.arming.is_none() && r.writer.is_none());
        assert!(!path.exists(), "no take file is left");
        // The held callback ends; another is held up as the input is armed again, and then a Stop.
        shared.inside.fetch_add(1, Ordering::SeqCst);
        assert_eq!(r.arm(vec![(TrackId(1), vec![0], path.clone())], ONE_FILE, &held_up(&shared)), Ok(Armed::Waiting));
        assert!(path.exists());
        assert_eq!(r.finish(), (Vec::new(), None));
        assert!(!path.exists() && r.arming.is_none(), "a Stop gives the waiting take up");
        shared.inside.fetch_add(1, Ordering::SeqCst);
        assert_eq!(r.arm(Vec::new(), ONE_FILE, &|| 7_000), Ok(Armed::At(7_000)), "arms again after");
        r.finish();
    }

    /// A callback held up past a take that was given up (Record or Stop pressed again, or the
    /// wait ran out) still holds its block: the next arming waits for it too, so that block never
    /// starts the next take early.
    #[test]
    fn a_callback_still_held_up_after_a_take_was_given_up_holds_off_the_next_arming() {
        for way in ["cancel", "finish", "timeout"] {
            let shared = Arc::new(Shared::new(CaptureRing::new(1 << 12), 1));
            let mut r = recorder(&shared);
            assert_eq!(r.arm(Vec::new(), ONE_FILE, &held_up(&shared)), Ok(Armed::Waiting), "{way}");
            match way {
                "cancel" => r.cancel_arm(),
                "finish" => assert_eq!(r.finish(), (Vec::new(), None)),
                _ => {
                    if let Some(a) = &mut r.arming {
                        a.since = Instant::now().checked_sub(ARM_WAIT).unwrap_or(a.since);
                    }
                    assert!(r.retry_arm(&|| 5_000).is_err(), "{way}");
                }
            }
            assert!(r.arming.is_none(), "{way}");
            // Armed again with the playhead standing still, while the held callback still runs.
            assert_eq!(r.arm(Vec::new(), ONE_FILE, &|| 7_000), Ok(Armed::Waiting), "{way}: the next take waits");
            assert!(!shared.armed.load(Ordering::SeqCst), "{way}: the input stays unarmed");
            assert_eq!(r.retry_arm(&|| 7_000), Ok(Armed::Waiting), "{way}");
            // The held callback hands its block on and ends; then the input is armed, clean.
            shared.capture(&[0.5; 256], &mut 0);
            shared.inside.fetch_add(1, Ordering::SeqCst);
            assert_eq!(r.retry_arm(&|| 7_000), Ok(Armed::At(7_000)), "{way}");
            assert_eq!(shared.ring.tail.load(Ordering::Acquire), shared.ring.head.load(Ordering::Acquire), "{way}: nothing held is kept");
            r.finish();
        }
    }

    /// An input callback that starts while a take records, takes the input as armed and is still
    /// held up when the take ends (punched out) holds its block: the next arming (punched in
    /// again at once, the playhead standing still) waits for it, so that block never starts the
    /// next take early. A second finish, with nothing armed, waits for nothing.
    #[test]
    fn a_callback_held_up_across_the_end_of_a_take_holds_off_the_next_arming() {
        let shared = Arc::new(Shared::new(CaptureRing::new(1 << 12), 1));
        let mut r = recorder(&shared);
        let path = std::env::temp_dir().join(format!("soundcraft-held-across-finish-{}.wav", std::process::id()));
        let next = path.with_extension("next.wav");
        let _ = (std::fs::remove_file(&path), std::fs::remove_file(&next));
        assert_eq!(r.arm(vec![(TrackId(1), vec![0], path.clone())], ONE_FILE, &|| 5_000), Ok(Armed::At(5_000)));
        // A callback starts, takes the input as armed and is held up.
        shared.inside.fetch_add(1, Ordering::SeqCst);
        assert!(shared.armed.load(Ordering::SeqCst));
        assert_eq!(r.finish(), (Vec::new(), None));
        assert!(!shared.armed.load(Ordering::SeqCst));
        let waits = shared.awaited.load(Ordering::Relaxed);
        assert_eq!(r.finish(), (Vec::new(), None), "a second finish");
        assert_eq!(shared.awaited.load(Ordering::Relaxed), waits, "a second finish waits for nothing");
        assert_eq!(r.arm(vec![(TrackId(1), vec![0], next.clone())], ONE_FILE, &|| 7_000), Ok(Armed::Waiting), "the next take waits");
        assert!(!shared.armed.load(Ordering::SeqCst), "the input stays unarmed");
        assert_eq!(r.retry_arm(&|| 7_000), Ok(Armed::Waiting));
        // The held callback hands its block on and ends; then the input is armed, clean.
        shared.capture(&[0.5; 256], &mut 0);
        shared.inside.fetch_add(1, Ordering::SeqCst);
        assert_eq!(r.retry_arm(&|| 7_000), Ok(Armed::At(7_000)));
        assert_eq!(shared.ring.tail.load(Ordering::Acquire), shared.ring.head.load(Ordering::Acquire), "nothing held is kept");
        assert_eq!(r.finish(), (Vec::new(), None), "nothing from the held callback is in the next take");
        assert!(!next.exists());
    }

    /// The app ends a take by stopping the capture first, then finishing it. An input callback
    /// held up across that stop still holds its block: the next arming waits for it, as when the
    /// take is finished at once, so that block (and its capture time) never starts the next take.
    #[test]
    fn a_callback_held_up_across_a_stopped_capture_holds_off_the_next_arming() {
        let shared = Arc::new(Shared::new(CaptureRing::new(1 << 12), 1));
        let mut r = recorder(&shared);
        assert_eq!(r.arm(Vec::new(), ONE_FILE, &|| 5_000), Ok(Armed::At(5_000)));
        // A callback starts, takes the input as armed and is held up.
        shared.inside.fetch_add(1, Ordering::SeqCst);
        r.stop_capture();
        assert!(!shared.armed.load(Ordering::SeqCst));
        assert_eq!(r.finish(), (Vec::new(), None));
        assert_eq!(r.arm(Vec::new(), ONE_FILE, &|| 7_000), Ok(Armed::Waiting), "the next take waits");
        assert!(!shared.armed.load(Ordering::SeqCst), "the input stays unarmed");
        shared.inside.fetch_add(1, Ordering::SeqCst);
        assert_eq!(r.retry_arm(&|| 7_000), Ok(Armed::At(7_000)));
        r.finish();
    }

    /// Takes that wait to be armed record nothing yet: their channels are not watched for silence
    /// (nor listed as recorded) until the input is armed, and not at all when they are given up.
    #[test]
    fn a_take_waiting_to_be_armed_watches_no_input_for_silence() {
        let shared = Arc::new(Shared::new(CaptureRing::new(1 << 12), 1));
        let mut r = recorder(&shared);
        let path = std::env::temp_dir().join(format!("soundcraft-waiting-watch-{}.wav", std::process::id()));
        let _ = std::fs::remove_file(&path);
        assert_eq!(r.arm(vec![(TrackId(1), vec![0], path.clone())], ONE_FILE, &held_up(&shared)), Ok(Armed::Waiting));
        assert!(r.input_silence().is_empty() && r.take_inputs().is_empty(), "nothing records while it waits");
        r.cancel_arm();
        assert!(r.input_silence().is_empty() && r.take_inputs().is_empty(), "nor once it is given up");
        shared.inside.fetch_add(1, Ordering::SeqCst);
        assert_eq!(r.arm(vec![(TrackId(1), vec![0], path.clone())], ONE_FILE, &|| 7_000), Ok(Armed::At(7_000)));
        assert_eq!(r.input_silence().iter().map(|(c, _)| *c).collect::<Vec<_>>(), [0], "armed: its channel is watched");
        r.finish();
        let _ = std::fs::remove_file(&path);
    }

    /// A held-up callback found ended only on a try after [`ARM_WAIT`] (a late UI frame): there is
    /// nothing left to wait for, and the take is armed then, where the playhead stands.
    #[test]
    fn a_callback_found_ended_after_the_wait_arms_the_take_then() {
        let shared = Arc::new(Shared::new(CaptureRing::new(1 << 12), 1));
        let mut r = recorder(&shared);
        assert_eq!(r.arm(Vec::new(), ONE_FILE, &held_up(&shared)), Ok(Armed::Waiting));
        if let Some(a) = &mut r.arming {
            a.since = Instant::now().checked_sub(ARM_WAIT).unwrap_or(a.since);
        }
        shared.inside.fetch_add(1, Ordering::SeqCst);
        assert_eq!(r.retry_arm(&|| 8_000), Ok(Armed::At(8_000)));
        r.finish();
    }

    /// Two held-up callbacks in a row: the take waits for the second as well, within one wait.
    #[test]
    fn a_take_waits_for_a_second_held_up_callback_within_the_same_wait() {
        let shared = Arc::new(Shared::new(CaptureRing::new(1 << 12), 1));
        let mut r = recorder(&shared);
        assert_eq!(r.arm(Vec::new(), ONE_FILE, &held_up(&shared)), Ok(Armed::Waiting));
        let since = r.arming.as_ref().map(|a| a.since);
        shared.inside.fetch_add(1, Ordering::SeqCst);
        assert_eq!(r.retry_arm(&held_up(&shared)), Ok(Armed::Waiting), "held up again");
        assert_eq!(r.arming.as_ref().map(|a| a.since), since, "the wait is not started over");
        assert!(!shared.armed.load(Ordering::SeqCst));
        shared.inside.fetch_add(1, Ordering::SeqCst);
        assert_eq!(r.retry_arm(&|| 9_000), Ok(Armed::At(9_000)));
        r.finish();
    }

    /// A playhead that moves as the input is armed, while an input callback starts, takes the
    /// input as armed and is held up (it does not end).
    fn held_up(shared: &Arc<Shared>) -> impl Fn() -> i64 {
        let reads = std::cell::Cell::new(0);
        let sh = Arc::clone(shared);
        move || {
            reads.set(reads.get() + 1);
            if reads.get() == 2 {
                sh.inside.fetch_add(1, Ordering::SeqCst);
            }
            if reads.get() == 1 { 102_048 } else { 102_304 }
        }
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

    /// Every input of a big interface at once, with a sound of its own in each, onto mono and stereo tracks that don't
    /// follow the order of the inputs: each clip in the session holds exactly what came into the inputs of its track.
    #[test]
    fn every_input_lands_on_its_own_track() {
        use soundcraft_engine::{Engine, io};
        const FRAMES: usize = 4_800;
        // The input and the place in time of a sample, both to be read back from it.
        let sound = |input: usize, frame: usize| (input * FRAMES + frame + 1) as f32 / (1 << 20) as f32;
        for inputs in [8, 18, 32] {
            let dir = std::env::temp_dir().join(format!("soundcraft-inputs-{inputs}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let mut e = Engine::default();
            e.execute("session.save_as", &json!({"path": dir.join("Song.scraft")})).unwrap();
            // From the last input down: a mono track, a stereo one that starts on an even input, and so on.
            let (mut tracks, mut left) = (Vec::new(), inputs);
            while left > 0 {
                let width = if tracks.len() % 2 == 1 && left > 1 { 2 } else { 1 };
                left -= width;
                let (format, input) =
                    if width == 2 { ("stereo", format!("In {}-{}", left + 1, left + 2)) } else { ("mono", format!("In {}", left + 1)) };
                let track = e.execute("track.new", &json!({"format": format})).unwrap()["tracks"][0].as_u64().unwrap();
                e.execute("track.input", &json!({"tracks": [track], "input": input})).unwrap();
                e.execute("mix.record_arm", &json!({"tracks": [track], "value": true})).unwrap();
                tracks.push((TrackId(track), left..left + width));
            }

            let shared = Arc::new(Shared::new(CaptureRing::new(1 << 18), inputs));
            let mut recorder = recorder(&shared);
            recorder.channels = inputs;
            let plan = io::plan_takes(&e, &dir, inputs).unwrap();
            let takes = plan.iter().map(|(track, from, path)| io::Take { track: *track, path: path.clone(), channels: from.len() }).collect();
            let files = TakeFiles { samples: u64::MAX, create_parent: true, part: io::take_part, header: io::take_header };
            recorder.arm(plan, files, &|| 0).unwrap();
            let input: Vec<f32> = (0..FRAMES).flat_map(|frame| (0..inputs).map(move |i| sound(i, frame))).collect();
            let mut owed = 0;
            // Blocks that end inside a frame, as when the ring is full: each comes once the writer took the one before,
            // and the last is still waiting at Stop.
            let ring = &shared.ring;
            for block in input.chunks(inputs * 441 - 1) {
                let taken = || ring.tail.load(Ordering::Acquire) == ring.head.load(Ordering::Acquire);
                assert!(
                    (0..5_000).any(|_| taken() || {
                        std::thread::sleep(Duration::from_millis(1));
                        false
                    }),
                    "the writer takes every block"
                );
                shared.capture(block, &mut owed);
            }
            let (done, problem) = recorder.finish();
            assert_eq!(problem, None);
            let recording = io::Recording { start: 0, pass: None, punch: None, placement_offset: 0, record_offset: 0, rate: 48_000, takes };
            io::place_recording(&mut e, &recording, done);

            let s = e.session();
            for (track, from) in tracks {
                let [clip] = s.track(track).unwrap().clips() else { panic!("one clip on the track of inputs {from:?} of {inputs}") };
                let audio = soundcraft_mix::whole(s.pool.get(clip.source().unwrap()).unwrap()).unwrap();
                let expected: Vec<Vec<f32>> = from.clone().map(|i| (0..FRAMES).map(|frame| sound(i, frame)).collect()).collect();
                assert!(audio.buffer.channels == expected, "the track of inputs {from:?} of {inputs} holds what came into them");
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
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

    /// What a take's waveform is drawn from, as bits, so two that differ in anything differ, and
    /// whether opening it read all its audio for that.
    fn waveform(path: &Path) -> (Vec<Vec<u32>>, bool) {
        let audio = soundcraft_mix::open_streamed(path, 48_000, 1).unwrap().expect("a take plays from disk");
        let take = soundcraft_mix::streamed(&audio).unwrap();
        let peaks = take.overview().iter().map(|c| c.iter().flat_map(|p| [p.0.to_bits(), p.1.to_bits()]).collect());
        (peaks.chain(take.power().iter().map(|c| c.iter().map(|m| m.to_bits()).collect())).collect(), !take.overview_loaded())
    }

    /// The waveform is summed up while the take is recorded: placing it doesn't read the take's
    /// files again, and draws just what reading them would. A file changed since is read.
    #[test]
    fn a_recorded_take_opens_without_reading_its_audio_again() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-overview-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // Longer than is summed up at once. Gtr's first file is full, which ends it with a whole run, as a
        // file of the most an import takes does; the others end with a run of an odd length.
        let files = TakeFiles { samples: 2 * 131_072, ..ONE_FILE };
        let gtr = TakeWriter::create(TrackId(1), vec![2, 0], dir.join("Gtr_01.wav"), 48_000, files).unwrap();
        let vox = TakeWriter::create(TrackId(2), vec![1], dir.join("Vox_01.wav"), 48_000, files).unwrap();
        let shared = Arc::new(Shared::new(CaptureRing::new(1 << 20), 3));
        shared.armed.store(true, Ordering::Release);
        let sh = Arc::clone(&shared);
        let writer = std::thread::spawn(move || write_takes(&sh, vec![gtr, vox], 3));
        let input: Vec<f32> = (0..3 * 140_777).map(|i| ((i * 7 + i / 700) % 2_001) as f32 / 700.0 - 1.4).collect();
        for block in input.chunks(3 * 4_801) {
            shared.capture(block, &mut 0);
            std::thread::sleep(Duration::from_millis(3));
        }
        shared.armed.store(false, Ordering::Release);
        let ((done, problem), _) = writer.join().unwrap();
        assert_eq!((done.len(), problem), (3, None));
        assert_eq!(shared.dropped.load(Ordering::Relaxed), 0);
        let copies: Vec<PathBuf> = done.iter().map(|(_, path)| path.with_extension("copy.wav")).collect();
        for ((_, path), copy) in done.iter().zip(&copies) {
            std::fs::copy(path, copy).unwrap();
        }
        // The last file changes in place, as long as it was.
        let mut changed = File::options().write(true).open(&done[2].1).unwrap();
        changed.seek(SeekFrom::End(-4)).unwrap();
        changed.write_all(&9.0f32.to_le_bytes()).unwrap();
        drop(changed);
        for ((_, path), copy) in done.iter().zip(&copies).take(2) {
            let (recorded, read) = waveform(path);
            assert!(!read, "{} was read again", path.display());
            assert_eq!((recorded, true), waveform(copy), "{}", path.display());
        }
        assert!(waveform(&done[2].1).1, "a changed file is read");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A full file's waveform belongs to the file as it was closed: one changed while the take
    /// goes on, to the same length, is read at Stop, though its header and size still match.
    #[test]
    fn a_file_changed_before_stop_is_read_though_it_was_full() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-changed-early-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let files = TakeFiles { samples: 131_072, ..ONE_FILE };
        let mut take = TakeWriter::create(TrackId(1), vec![0], dir.join("Vox_01.wav"), 48_000, files).unwrap();
        let input: Vec<f32> = (0..140_777).map(|i| ((i * 7) % 2_001) as f32 / 700.0 - 1.4).collect();
        take.write(&input, 1);
        assert_eq!(take.full.len(), 1);
        let mut changed = File::options().write(true).open(&take.full[0]).unwrap();
        changed.seek(SeekFrom::End(-4)).unwrap();
        changed.write_all(&9.0f32.to_le_bytes()).unwrap();
        drop(changed);
        let shared = Arc::new(Shared::new(CaptureRing::new(1 << 12), 1));
        let ((done, problem), _) = write_takes(&shared, vec![take], 1);
        assert_eq!((done.len(), problem), (2, None));
        assert!(waveform(&done[0].1).1, "the file changed before Stop is read");
        assert!(!waveform(&done[1].1).1, "the one after it is not");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Another program that overwrites samples of a file the writer still writes to, keeping its
    /// length, is not hidden by the writer's next write: the file is read when it is placed.
    #[test]
    fn a_file_overwritten_while_it_records_is_read() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-overwritten-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let files = TakeFiles { samples: 131_072, ..ONE_FILE };
        let mut take = TakeWriter::create(TrackId(1), vec![0], dir.join("Vox_01.wav"), 48_000, files).unwrap();
        let overwrite = |path: &Path| {
            let mut file = File::options().write(true).open(path).unwrap();
            let old = file.metadata().unwrap().modified().unwrap();
            file.seek(SeekFrom::End(-4)).unwrap();
            file.write_all(&9.0f32.to_le_bytes()).unwrap();
            // A second later whatever the file system's clock resolves.
            file.set_modified(old + Duration::from_secs(1)).unwrap();
        };
        let input: Vec<f32> = (0..140_777).map(|i| ((i * 7) % 2_001) as f32 / 700.0 - 1.4).collect();
        // The first file is written to again after the change, the second only gets its last header.
        take.write(&input[..1_000], 1);
        overwrite(&take.path);
        take.write(&input[1_000..], 1);
        overwrite(&take.path);
        let shared = Arc::new(Shared::new(CaptureRing::new(1 << 12), 1));
        let ((done, problem), _) = write_takes(&shared, vec![take], 1);
        assert_eq!((done.len(), problem), (2, None));
        for (_, path) in &done {
            assert!(waveform(path).1, "{} was changed, so it is read", path.display());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A recorder dropped while armed finishes its takes, and nobody places them: the waveforms
    /// kept for them go too.
    #[test]
    fn a_recorder_dropped_while_armed_keeps_no_waveforms() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-dropped-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let files = TakeFiles { samples: 131_072, ..ONE_FILE };
        let take = TakeWriter::create(TrackId(1), vec![0], dir.join("Vox_01.wav"), 48_000, files).unwrap();
        let shared = Arc::new(Shared::new(CaptureRing::new(1 << 20), 1));
        shared.armed.store(true, Ordering::Release);
        let sh = Arc::clone(&shared);
        let writer = std::thread::spawn(move || write_takes(&sh, vec![take], 1));
        let mut owed = 0;
        for block in (0..140_777).map(|i| ((i * 7) % 2_001) as f32 / 700.0 - 1.4).collect::<Vec<f32>>().chunks(4_801) {
            shared.capture(block, &mut owed);
            std::thread::sleep(Duration::from_millis(3));
        }
        let mut r = recorder(&shared);
        r.writer = Some((writer, Vec::new()));
        drop(r);
        assert!(waveform(&dir.join("Vox_01.wav")).1, "no waveform is kept for a take nobody places");
        assert!(waveform(&dir.join("Vox_01-2.wav")).1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A take writer that panics outside the steps that are guarded, after a file was kept, hands
    /// over no paths: the waveform kept for that file goes with it.
    #[test]
    fn a_writer_that_panics_keeps_no_waveforms() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-panicked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let files = TakeFiles { samples: 131_072, ..ONE_FILE };
        let mut take = TakeWriter::create(TrackId(1), vec![0], dir.join("Vox_01.wav"), 48_000, files).unwrap();
        let input: Vec<f32> = (0..140_777).map(|i| ((i * 7) % 2_001) as f32 / 700.0 - 1.4).collect();
        take.write(&input, 1);
        assert_eq!(take.full.len(), 1);
        let writer = std::thread::spawn(move || {
            let _take = take;
            panic!("a bug in the take writer");
        });
        assert!(writer.join().is_err(), "the writer panicked");
        assert!(waveform(&dir.join("Vox_01.wav")).1, "no waveform is kept for a file nobody is told of");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Files of 100 stereo or 200 mono frames: blocks that straddle a file's end are split there.
    #[test]
    fn a_take_that_fills_its_file_goes_on_in_the_next() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-parts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let files = TakeFiles { samples: 200, ..ONE_FILE };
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
        let mut bass = TakeWriter::create(TrackId(3), vec![0], dir.join("Bass_01.wav"), 48_000, TakeFiles { samples: 100, ..ONE_FILE }).unwrap();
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
        let vox = TakeWriter::create(TrackId(1), vec![0], dir.join("Vox_01.wav"), 48_000, TakeFiles { samples: 100, ..ONE_FILE }).unwrap();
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
        assert!(matches!(&*shared.failed.lock().unwrap(), Some(Trouble::Disk(e)) if e.contains("Vox_01-2.wav")), "reported while recording");
        assert_eq!(decode(&dir.join("Vox_01.wav")), [vec![0.25; 100]]);
        assert_eq!(std::fs::read(dir.join("Vox_01-2.wav")).unwrap(), b"someone else's");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The `n`-th file of a take, in a `parts` folder beside the first file's, so that folder can
    /// go away while the first file stays open (which some systems don't allow for its own).
    fn part_beside(first: &Path, n: usize) -> PathBuf {
        let parts = first.parent().unwrap().with_file_name("parts");
        parts.join(part(first, n).file_name().unwrap())
    }

    /// A folder that goes away between a take's files: an ordinary session take makes it again
    /// for its next file, a Media Folder take never does and stops with the error instead.
    #[test]
    fn only_a_session_take_makes_its_folder_again_for_its_next_file() {
        let root = std::env::temp_dir().join(format!("soundcraft-take-folder-gone-{}", std::process::id()));
        for create_parent in [true, false] {
            let _ = std::fs::remove_dir_all(&root);
            let (first, parts) = (root.join("take").join("Vox_01.wav"), root.join("parts"));
            std::fs::create_dir_all(first.parent().unwrap()).unwrap();
            std::fs::create_dir_all(&parts).unwrap();
            let files = TakeFiles { create_parent, samples: 100, part: part_beside, header };
            let mut take = TakeWriter::create(TrackId(1), vec![0], first.clone(), 48_000, files).unwrap();
            take.write(&[0.25; 100], 1);
            std::fs::remove_dir(&parts).unwrap();
            take.write(&[0.5; 50], 1);
            take.write_header();
            let next = part_beside(&first, 2);
            assert_eq!(decode(&first), [vec![0.25; 100]], "the full first file is kept either way");
            if create_parent {
                assert!(take.error.is_none(), "{:?}", take.error);
                assert_eq!((take.full.as_slice(), &take.path), ([first.clone()].as_slice(), &next));
                assert_eq!(decode(&next), [vec![0.5; 50]]);
            } else {
                assert!(take.error.as_deref().is_some_and(|e| e.contains("Vox_01-2.wav")), "{:?}", take.error);
                assert!(!parts.exists(), "a missing Media Folder is never made again");
            }
            drop(take);
        }
        let _ = std::fs::remove_dir_all(&root);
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

    /// [`part`] and [`header`] with a bug that only the take in `Gtr_01.wav` meets: when it goes on
    /// in its next file, and when its header is written again.
    fn part_with_a_bug(first: &Path, n: usize) -> PathBuf {
        assert!(!first.ends_with("Gtr_01.wav"), "a bug in the take writer");
        part(first, n)
    }

    fn header_with_a_bug(path: &Path, rate: u32, channels: u16, frames: u64) -> std::io::Result<Vec<u8>> {
        assert!(frames == 0 || !path.ends_with("Gtr_01.wav"), "a bug in the take writer");
        header(path, rate, channels, frames)
    }

    /// A panic while one take is written ends that take there and keeps it, the take beside it
    /// records on, and both the running recording and Stop say what happened.
    #[test]
    fn a_panic_in_the_take_writer_keeps_the_takes_and_says_so() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-panic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let shared = Arc::new(Shared::new(CaptureRing::new(1 << 12), 1));
        let mut r = recorder(&shared);
        let (gtr, vox) = (dir.join("Gtr_01.wav"), dir.join("Vox_01.wav"));
        let files = TakeFiles { samples: 100, part: part_with_a_bug, ..ONE_FILE };
        r.arm(vec![(TrackId(1), vec![0], gtr.clone()), (TrackId(2), vec![0], vox.clone())], files, &|| 0).unwrap();
        shared.capture(&[0.25; 150], &mut 0);
        let trouble = (0..300).find_map(|_| {
            std::thread::sleep(Duration::from_millis(10));
            r.trouble()
        });
        assert!(matches!(&trouble, Some(Trouble::Bug(e)) if e.contains("Gtr_01.wav")), "{trouble:?}");
        shared.capture(&[0.5; 50], &mut 0);
        let (done, problem) = r.finish();
        assert_eq!(done, [(TrackId(1), gtr.clone()), (TrackId(2), vox.clone()), (TrackId(2), part(&vox, 2))]);
        assert!(problem.as_deref().is_some_and(|e| e.contains("Gtr_01.wav")), "{problem:?}");
        assert_eq!(decode(&gtr), [vec![0.25; 100]], "kept up to the panic");
        assert_eq!(decode(&part(&vox, 2)), [[vec![0.25; 50], vec![0.5; 50]].concat()], "recorded on after it");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A panic in a take's last header, at Stop, loses neither that take nor the ones after it.
    #[test]
    fn a_panic_at_stop_keeps_every_take() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-stop-panic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let shared = Arc::new(Shared::new(CaptureRing::new(1 << 12), 1));
        let mut r = recorder(&shared);
        let takes = [(TrackId(1), dir.join("Gtr_01.wav")), (TrackId(2), dir.join("Vox_01.wav"))];
        let files = TakeFiles { header: header_with_a_bug, ..ONE_FILE };
        r.arm(takes.iter().map(|(id, path)| (*id, vec![0], path.clone())).collect(), files, &|| 0).unwrap();
        shared.capture(&[0.25; 480], &mut 0);
        let (done, problem) = r.finish();
        assert_eq!(done, takes);
        assert!(problem.as_deref().is_some_and(|e| e.contains("Gtr_01.wav")), "{problem:?}");
        assert!(r.trouble().is_none(), "Stop has said it");
        done.iter().for_each(|(_, path)| assert_eq!(decode(path), [vec![0.25; 480]], "{}", path.display()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A panic just after a block reached the file, while the live take is brought up to date, loses nothing of it: the
    /// file is kept, and its header covers the block.
    #[test]
    fn a_panic_after_a_block_is_written_keeps_the_block() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-block-panic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("Gtr_01.wav");
        let mut take = TakeWriter::create(TrackId(1), vec![0], path.clone(), 48_000, ONE_FILE).unwrap();
        // What `summarize` panics at in tests.
        take.before = u64::MAX;
        let shared = Shared::new(CaptureRing::new(1 << 12), 1);
        shared.armed.store(true, Ordering::Release);
        shared.capture(&[0.25; 480], &mut 0);
        shared.armed.store(false, Ordering::Release);
        let ((done, problem), _) = write_takes(&shared, vec![take], 1);
        assert!(problem.as_deref().is_some_and(|e| e.contains("internal error")), "{problem:?}");
        assert_eq!(done, [(TrackId(1), path.clone())]);
        assert!(std::fs::read(&path).unwrap().starts_with(&header(&path, 48_000, 1, 480).unwrap()));
        assert_eq!(decode(&path), [vec![0.25; 480]]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Should the writer thread itself be gone, Stop still hands over every file it made for each
    /// take and says so. A file in the place of the next one that it didn't make is left out.
    #[test]
    fn a_writer_that_is_gone_is_reported_with_its_files() {
        let dir = std::env::temp_dir().join(format!("soundcraft-writer-gone-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (vox, gtr) = (dir.join("Vox_01.wav"), dir.join("Gtr_01.wav"));
        let mut long = TakeWriter::create(TrackId(1), vec![0], vox.clone(), 48_000, TakeFiles { samples: 100, ..ONE_FILE }).unwrap();
        let short = TakeWriter::create(TrackId(2), vec![0], gtr.clone(), 48_000, ONE_FILE).unwrap();
        long.write(&[0.25; 250], 1);
        for (first, n) in [(&vox, 4), (&gtr, 2)] {
            std::fs::write(part(first, n), b"somebody else's").unwrap();
        }
        let mut r = recorder(&Arc::new(Shared::new(CaptureRing::new(64), 1)));
        let takes = [&long, &short].map(|t| (t.id, Arc::clone(&t.made), Arc::clone(&t.live))).to_vec();
        r.writer = Some((std::thread::spawn(|| std::panic::panic_any("a bug in the take writer")), takes));
        let (done, problem) = r.finish();
        assert_eq!(done, [(TrackId(1), vox.clone()), (TrackId(1), part(&vox, 2)), (TrackId(1), part(&vox, 3)), (TrackId(2), gtr)]);
        assert!(problem.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Ring state behind the lock: interleaved input frames at the input device's rate, plus the
/// fractional read position (in input frames) of the next output sample.
struct RingState {
    data: std::collections::VecDeque<f32>,
    phase: f64,
}

/// A small interleaved FIFO from the input callback to the output callback, for input
/// monitoring. Both sides only `try_lock`; it holds at most ~0.5 s and drops the oldest frames.
/// The input device may run at a different rate than the session, so the reader converts
/// rates with linear interpolation (cheap, allocation-free, fine for monitoring).
pub struct InputRing {
    state: Mutex<RingState>,
    pub channels: std::sync::atomic::AtomicUsize,
    /// Input device sample rate in Hz (0 when unknown, which reads as "same as the session").
    rate: u32,
    /// Most samples kept: half a second of input, or 24 000 frames when the rate is unknown.
    cap: usize,
    /// The mix's buffers for this input, made ahead, or what they replaced ([`InputRing::swap_block`]).
    pub(crate) block: Mutex<Vec<Vec<f32>>>,
    /// Tests: `keep_latest` acts as if the input callback held the lock.
    #[cfg(test)]
    pub(crate) busy: std::sync::atomic::AtomicBool,
}

/// A block of silence in `channels` channels.
fn new_block(channels: usize) -> Vec<Vec<f32>> {
    vec![vec![0.0; crate::BLOCK]; channels]
}

impl InputRing {
    pub fn new(channels: usize, rate: u32) -> Arc<InputRing> {
        let ch = channels.max(1);
        let frames = if rate == 0 { 24_000 } else { rate as usize / 2 };
        Arc::new(InputRing {
            state: Mutex::new(RingState { data: std::collections::VecDeque::with_capacity(rate.max(48_000) as usize * ch), phase: 0.0 }),
            channels: std::sync::atomic::AtomicUsize::new(ch),
            rate,
            cap: frames * ch,
            block: Mutex::new(new_block(ch)),
            #[cfg(test)]
            busy: std::sync::atomic::AtomicBool::new(false),
        })
    }

    /// Control thread, before a callback gets this ring: makes the buffers again when an earlier callback took them.
    pub(crate) fn prepare_block(&self) {
        let mut block = self.block.lock().unwrap_or_else(PoisonError::into_inner);
        let ch = self.channels.load(Ordering::Relaxed).max(1);
        if block.len() != ch {
            *block = new_block(ch);
        }
    }

    /// Audio thread: gives `input` the buffers made for this ring and keeps the ones it had, which the control thread
    /// frees with the ring. Nothing happens when they are gone already.
    pub(crate) fn swap_block(&self, input: &mut Vec<Vec<f32>>) {
        if let Ok(mut block) = self.block.try_lock()
            && block.len() == self.channels.load(Ordering::Relaxed).max(1)
        {
            std::mem::swap(&mut *block, input);
        }
    }

    pub fn push(&self, samples: &[f32]) {
        if let Ok(mut s) = self.state.try_lock() {
            s.data.extend(samples.iter().copied().map(finite));
            while s.data.len() > self.cap {
                s.data.pop_front();
            }
        }
    }

    /// Drop everything buffered, so monitoring that starts later begins with fresh input instead
    /// of up to half a second of stale frames. Skipped if the input callback holds the lock.
    pub fn clear(&self) {
        if let Ok(mut s) = self.state.try_lock() {
            s.data.clear();
            s.phase = 0.0;
        }
    }

    /// Drop all but the newest input for `frames` session frames at `session_rate` (rounded up to
    /// whole input frames), so monitoring that starts again begins with fresh input. Works in place, no
    /// allocation. False, changing nothing, if the input callback holds the lock.
    pub fn keep_latest(&self, frames: usize, session_rate: u32) -> bool {
        #[cfg(test)]
        if self.busy.load(Ordering::Relaxed) {
            return false;
        }
        let Ok(mut s) = self.state.try_lock() else { return false };
        let ch = self.channels.load(Ordering::Relaxed).max(1);
        let step = if self.rate == 0 || session_rate == 0 { 1.0 } else { f64::from(self.rate) / f64::from(session_rate) };
        let keep = ((frames as f64 * step).ceil() as usize).saturating_mul(ch);
        let excess = s.data.len().saturating_sub(keep);
        // Whole frames only, so the channels stay in step.
        s.data.drain(..excess - excess % ch);
        s.phase = 0.0;
        true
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
}

#[cfg(test)]
mod ring_tests {
    use super::InputRing;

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
