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

/// Why the input can't go on.
#[derive(Debug, Clone, PartialEq)]
pub enum Trouble {
    /// The device went away or stopped sending audio, or its callback hit a bug.
    Device(String),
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
    /// Frames the input has delivered so far.
    frames: AtomicU64,
    /// Packets the system marked silent so far (WASAPI exclusive mode reads the flag; cpal drops it).
    silent_packets: AtomicU64,
    /// Packets the system marked as following lost input so far (WASAPI exclusive mode reads
    /// the flag; the first packet after the stream starts is not counted).
    discontinuities: AtomicU64,
    /// The takes of the last pass whose every sample was exactly zero.
    silent_takes: Mutex<Vec<SilentTake>>,
    /// Set from the input stream when it can't go on: `GONE` or `BROKEN`.
    fault: AtomicU8,
    /// The first failure writing a take, until it's reported.
    failed: Mutex<Option<String>>,
}

impl Shared {
    fn new(ring: CaptureRing) -> Shared {
        let (beats, fault, failed) = (AtomicU64::new(0), AtomicU8::new(0), Mutex::new(None));
        let (frames, silent_packets, silent_takes) = (AtomicU64::new(0), AtomicU64::new(0), Mutex::new(Vec::new()));
        let discontinuities = AtomicU64::new(0);
        Shared {
            armed: AtomicBool::new(false),
            ring,
            dropped: AtomicUsize::new(0),
            beats,
            frames,
            silent_packets,
            discontinuities,
            silent_takes,
            fault,
            failed,
        }
    }

    /// A packet of a stream that reports gaps: `flagged` says it follows lost input. The first
    /// packet after the stream starts (`first`) is not counted: the flag means nothing there.
    #[cfg(any(windows, test))]
    fn note_packet(&self, flagged: bool, first: &mut bool) {
        if flagged && !*first {
            self.discontinuities.fetch_add(1, Ordering::Relaxed);
        }
        *first = false;
    }

    /// One block of input (interleaved f32, `channels` wide) from either kind of stream: it feeds
    /// the monitor ring and, while armed, the capture.
    fn take_block(&self, monitor: &InputRing, block: &[f32], channels: usize, owed: &mut usize) {
        self.frames.fetch_add((block.len() / channels.max(1)) as u64, Ordering::Relaxed);
        monitor.push(block);
        if self.armed.load(Ordering::Acquire) {
            self.capture(block, owed);
        } else {
            *owed = 0;
        }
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

/// A take whose every sample was exactly zero, and the input channels it recorded.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SilentTake {
    pub track: TrackId,
    pub inputs: Vec<usize>,
}

/// How the input opened: what the log line and `audio.health` say about it.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct InputInfo {
    /// The audio system ("WASAPI", "CoreAudio", …).
    pub host: String,
    /// On WASAPI, the mode the input opened in; `None` on other systems.
    pub wasapi_mode: Option<crate::devices::WasapiMode>,
    /// The sample format of the stream ("F32", "24-in-32-bit integer", …).
    pub format: String,
    /// The buffer the stream runs at, in frames, when it says.
    pub buffer: Option<u32>,
    /// On WASAPI, the endpoint's device format (Windows sound settings) and the shared-mode
    /// engine's mix format, when they can be read.
    pub device_format: Option<String>,
    pub mix_format: Option<String>,
    /// The two differ in channels or rate: shared mode may deliver only digital silence (#1942).
    pub formats_differ: bool,
}

/// What the input delivered during the last armed pass.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct InputPass {
    /// The takes armed for the pass.
    pub takes: usize,
    pub callbacks: u64,
    pub frames: u64,
    /// Packets the system marked silent (counted in WASAPI exclusive mode only).
    pub silent_packets: u64,
    /// Packets that followed lost input (the capture thread missed a period), so the takes are
    /// shorter than the time they cover and what follows each gap sits too early (counted in
    /// WASAPI exclusive mode only).
    pub discontinuities: u64,
    pub silent_takes: Vec<SilentTake>,
}

/// Why a finished pass is not plain success: it delivered no frames (so no take holds audio,
/// and no file or clip is left), or its takes, saved, hold only exact zeros.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PassWarning {
    /// The input delivered no frames while armed.
    NoFrames,
    /// These input channels (0-based) recorded only exact zeros while the endpoint's device
    /// format and the shared-mode mix format differ (#1942).
    DigitalSilence { inputs: Vec<usize> },
}

/// The warning for a WASAPI pass that armed takes: one that delivered no frames,
/// or, in shared mode, whose takes are exact zeros while the device and mix formats differ. Real
/// converters always carry noise, so that is a reliable sign. Elsewhere, with matching formats, or
/// in exclusive mode (which opens the device format, so exact zeros are inputs with nothing
/// connected or a source switched off), a silent take is not flagged.
pub fn pass_warning(input: &InputInfo, pass: &InputPass) -> Option<PassWarning> {
    if input.wasapi_mode.is_none() || pass.takes == 0 {
        return None;
    }
    if pass.frames == 0 {
        return Some(PassWarning::NoFrames);
    }
    if input.wasapi_mode != Some(crate::devices::WasapiMode::Shared) || !input.formats_differ || pass.silent_takes.is_empty() {
        return None;
    }
    Some(PassWarning::DigitalSilence { inputs: silent_inputs(pass) })
}

/// The input channels (0-based, sorted, once each) whose takes in `pass` were exact zeros.
pub fn silent_inputs(pass: &InputPass) -> Vec<usize> {
    let mut inputs: Vec<usize> = pass.silent_takes.iter().flat_map(|t| t.inputs.iter().copied()).collect();
    inputs.sort_unstable();
    inputs.dedup();
    inputs
}

/// The open input stream.
/// The open input stream; dropping it closes the stream.
enum InputStream {
    #[cfg(not(target_os = "freebsd"))]
    Cpal { _stream: cpal::Stream },
    #[cfg(windows)]
    Exclusive { _stream: soundcraft_wasapi_host::Stream },
}

pub struct Recorder {
    shared: Arc<Shared>,
    /// Live input for monitoring (always fed while the input stream runs).
    pub monitor: Arc<InputRing>,
    _stream: Option<InputStream>,
    pub device_name: String,
    pub sample_rate: u32,
    pub channels: usize,
    /// How the input opened.
    pub input: InputInfo,
    /// The take writer, and what each track's take holds so far.
    writer: Option<(std::thread::JoinHandle<Takes>, Vec<(TrackId, Arc<Mutex<LiveTake>>)>)>,
    /// The callback count last seen, and since when.
    seen: (u64, Instant),
    /// The callback, frame and silent-packet counts and the lost-input count when the pass was
    /// armed, and its takes.
    pass_start: ((u64, u64, u64), u64, usize),
    /// What the last finished pass delivered.
    last_pass: Option<InputPass>,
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
    let (mut owed, channels) = (0, usize::from(config.channels).max(1));
    device.build_input_stream(
        config,
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            crate::mark_audio_thread();
            sh.guarded(|| {
                for part in data.chunks(chunk) {
                    let Some(s) = scratch.get_mut(..part.len()) else { return };
                    for (o, x) in s.iter_mut().zip(part) {
                        *o = f32::from_sample(*x);
                    }
                    sh.take_block(&mon, s, channels, &mut owed);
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
                let _ = errors.fault.compare_exchange(0, GONE, Ordering::Relaxed, Ordering::Relaxed);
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

impl Recorder {
    /// Open the default input device. Errors when there is none (the caller shows a message).
    pub fn open() -> Result<Recorder, String> {
        Recorder::open_with(&crate::AudioConfig::default())
    }

    /// Open the input device `audio` chooses (else the default) at its chosen rate and buffer
    /// size when the device offers them, else at the device's defaults. Integer devices (ASIO
    /// drivers usually are) are converted to f32.
    ///
    /// On WASAPI with Exclusive mode chosen, the input opens exclusively instead, with every
    /// channel the driver takes (whatever Windows' default format has), at the chosen rate where
    /// the device takes it and at the chosen buffer size (raised to the device's minimum period, or
    /// to the next period the driver takes; `input.buffer` is the one it runs at); when the
    /// device refuses, or the chosen device is missing (the default never opens in its place), the
    /// error says why and nothing opens.
    #[cfg(not(target_os = "freebsd"))]
    pub fn open_with(audio: &crate::AudioConfig) -> Result<Recorder, String> {
        use cpal::traits::{DeviceTrait, StreamTrait};
        let host = crate::devices::host(audio);
        let host_name = host.id().name().to_string();
        // Exclusive mode opens only the chosen device, never the default in its place.
        let exclusive = crate::devices::exclusive_applies(audio.wasapi_mode, &host_name);
        let device = crate::devices::chosen_device(&host, audio.input.as_deref(), false, exclusive)?.ok_or("no audio input device")?;
        let name = crate::devices::device_name(&device).unwrap_or_else(|| "Input".into());
        #[cfg(windows)]
        if exclusive {
            return Recorder::open_exclusive(&device, name, (audio.sample_rate, audio.buffer_size));
        }
        // At the chosen rate when the device offers it, so input and output run together: the
        // best format first, then the most channels.
        let configs: Vec<cpal::SupportedStreamConfigRange> = device.supported_input_configs().map(|configs| configs.collect()).unwrap_or_default();
        let at_rate = audio.sample_rate.and_then(|r| pick_input_config(&configs, r));
        let cfg = match at_rate {
            Some(c) => c,
            None => {
                let d = device.default_input_config().map_err(|e| e.to_string())?;
                // cpal 0.18's default can name a format these callbacks do not decode (I24, F64);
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
            return Err(format!("unsupported input sample format {format:?}"));
        }
        let mut config = cfg.config();
        config.buffer_size = crate::devices::buffer_size(audio.buffer_size, cfg.buffer_size());
        let channels = usize::from(config.channels).max(1);
        let ring = CaptureRing::new((config.sample_rate as usize).saturating_mul(channels * RING_SECONDS).min(1 << 25));
        let shared = Arc::new(Shared::new(ring));
        let monitor = InputRing::new(usize::from(config.channels), config.sample_rate);
        let build = |config: cpal::StreamConfig| match format {
            cpal::SampleFormat::I32 => build_input::<i32>(&device, config, &shared, &monitor),
            cpal::SampleFormat::I16 => build_input::<i16>(&device, config, &shared, &monitor),
            _ => build_input::<f32>(&device, config, &shared, &monitor),
        };
        // The chosen buffer size first; if the device refuses it, its default.
        let stream = match build(config) {
            Ok(s) => s,
            Err(e) if config.buffer_size != cpal::BufferSize::Default => {
                log::warn!("cannot open the input with buffer {:?}: {e}; using the device default", config.buffer_size);
                config.buffer_size = cpal::BufferSize::Default;
                build(config).map_err(|e| e.to_string())?
            }
            Err(e) => return Err(e.to_string()),
        };
        stream.play().map_err(|e| e.to_string())?;
        let wasapi = host_name.eq_ignore_ascii_case("WASAPI");
        let input = InputInfo {
            host: host_name,
            wasapi_mode: wasapi.then_some(crate::devices::WasapiMode::Shared),
            format: format!("{format:?}"),
            buffer: crate::stream::running_buffer(&stream),
            ..InputInfo::default()
        };
        // What Windows says the endpoint's device and mix formats are.
        #[cfg(windows)]
        let input = {
            let mut input = input;
            if wasapi {
                crate::wasapi::read_formats(&device, &mut input);
            }
            input
        };
        log_input(&name, config.sample_rate, channels, &input);
        let stream = Some(InputStream::Cpal { _stream: stream });
        Ok(Recorder::with_stream(shared, monitor, stream, (name, config.sample_rate, channels), input))
    }

    fn with_stream(
        shared: Arc<Shared>,
        monitor: Arc<InputRing>,
        stream: Option<InputStream>,
        (device_name, sample_rate, channels): (String, u32, usize),
        input: InputInfo,
    ) -> Recorder {
        let seen = (0, Instant::now());
        Recorder {
            shared,
            monitor,
            _stream: stream,
            device_name,
            sample_rate,
            channels,
            input,
            writer: None,
            seen,
            pass_start: ((0, 0, 0), 0, 0),
            last_pass: None,
        }
    }

    /// Open the WASAPI endpoint of `device` in exclusive mode with every channel the driver takes,
    /// `rate` first, at `buffer` frames (the period; the input reports the one it runs at).
    #[cfg(windows)]
    fn open_exclusive(device: &cpal::Device, name: String, (rate, buffer): (Option<u32>, Option<u32>)) -> Result<Recorder, String> {
        use soundcraft_wasapi_host::{CaptureBlock, Request, StreamError, WaveFormat};
        let id = crate::wasapi::endpoint_id(device)?;
        // The rings are sized for the format the stream opens at; the stream thread makes them.
        let parts: Arc<Mutex<Option<(Arc<Shared>, Arc<InputRing>)>>> = Arc::default();
        let (slot, errors) = (Arc::clone(&parts), Arc::clone(&parts));
        let make = move |f: &WaveFormat| {
            let channels = usize::from(f.channels).max(1);
            let ring = CaptureRing::new((f.rate as usize).saturating_mul(channels * RING_SECONDS).min(1 << 25));
            let (shared, monitor) = (Arc::new(Shared::new(ring)), InputRing::new(channels, f.rate));
            *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some((Arc::clone(&shared), Arc::clone(&monitor)));
            let (mut owed, mut first) = (0, true);
            move |b: &CaptureBlock<'_>| {
                crate::mark_audio_thread();
                shared.guarded(|| {
                    if b.silent {
                        shared.silent_packets.fetch_add(1, Ordering::Relaxed);
                    }
                    shared.note_packet(b.discontinuity, &mut first);
                    shared.take_block(&monitor, b.data, b.channels, &mut owed);
                });
            }
        };
        let on_error = move |e: StreamError| {
            // The stream thread has ended: no more input comes, whatever the cause.
            if let Some((sh, _)) = errors.lock().unwrap_or_else(PoisonError::into_inner).as_ref() {
                let _ = sh.fault.compare_exchange(0, GONE, Ordering::Relaxed, Ordering::Relaxed);
            }
            log::warn!("input stream error: {} (device gone: {})", e.message, e.gone);
        };
        let stream = soundcraft_wasapi_host::open_capture(&id, Request::exclusive(rate, buffer), make, on_error).map_err(|e| e.to_string())?;
        let (shared, monitor) =
            parts.lock().unwrap_or_else(PoisonError::into_inner).clone().ok_or("the exclusive input opened without its buffers")?;
        let f = stream.format();
        let mut input = InputInfo {
            host: "WASAPI".into(),
            wasapi_mode: Some(crate::devices::WasapiMode::Exclusive),
            format: f.sample.describe().into(),
            buffer: Some(stream.buffer_frames()),
            ..InputInfo::default()
        };
        crate::wasapi::read_formats(device, &mut input);
        let channels = usize::from(f.channels).max(1);
        log_input(&name, f.rate, channels, &input);
        let stream = Some(InputStream::Exclusive { _stream: stream });
        Ok(Recorder::with_stream(shared, monitor, stream, (name, f.rate, channels), input))
    }

    #[cfg(target_os = "freebsd")]
    pub fn open_with(_audio: &crate::AudioConfig) -> Result<Recorder, String> {
        Err("recording is not supported on this platform yet".into())
    }

    /// What the last finished pass delivered (`None` before the first).
    pub fn last_pass(&self) -> Option<&InputPass> {
        self.last_pass.as_ref()
    }

    /// Callbacks, frames and silent-marked packets since the input opened.
    pub fn counts(&self) -> (u64, u64, u64) {
        let sh = &self.shared;
        (sh.beats.load(Ordering::Relaxed), sh.frames.load(Ordering::Relaxed), sh.silent_packets.load(Ordering::Relaxed))
    }

    /// Packets that followed lost input since the input opened (the capture thread missed a
    /// period; WASAPI Exclusive only, 0 for other inputs).
    pub fn discontinuities(&self) -> u64 {
        self.shared.discontinuities.load(Ordering::Relaxed)
    }

    /// Capture passes the WASAPI Exclusive input skipped since it opened because `GetBuffer`
    /// had no packet (`AUDCLNT_E_BUFFER_ERROR`; the packets come with the next pass); 0 for other
    /// inputs.
    pub fn skipped_passes(&self) -> u64 {
        match &self._stream {
            #[cfg(windows)]
            Some(InputStream::Exclusive { _stream: s }) => s.buffer_errors(),
            _ => 0,
        }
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
        let live: Vec<_> = takes.iter().map(|t| (t.id, Arc::clone(&t.live))).collect();
        let ring = &self.shared.ring;
        ring.tail.store(ring.head.load(Ordering::Acquire), Ordering::Release);
        self.pass_start = (self.counts(), self.discontinuities(), live.len());
        self.last_pass = None;
        self.shared.silent_takes.lock().unwrap_or_else(PoisonError::into_inner).clear();
        *self.shared.failed.lock().unwrap_or_else(PoisonError::into_inner) = None;
        self.shared.armed.store(true, Ordering::Release);
        let (shared, channels) = (Arc::clone(&self.shared), self.channels);
        match std::thread::Builder::new().name("take writer".into()).spawn(move || write_takes(&shared, takes, channels)) {
            Ok(w) => self.writer = Some((w, live)),
            Err(e) => {
                self.shared.armed.store(false, Ordering::Release);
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
            BROKEN => return Some(Trouble::Device("the audio input hit an internal error (see the log)".into())),
            _ => {}
        }
        let beats = self.shared.beats.load(Ordering::Relaxed);
        if beats != self.seen.0 || !self.shared.armed.load(Ordering::Relaxed) {
            self.seen = (beats, Instant::now());
        }
        (self.seen.1.elapsed() >= STALL).then(|| Trouble::Device(format!("“{name}” stopped sending audio")))
    }

    /// Input the current take has lost to a slow disk so far, in milliseconds.
    pub fn lost_ms(&self) -> u64 {
        let frames = self.shared.dropped.load(Ordering::Relaxed) / self.channels.max(1);
        (frames as u64).saturating_mul(1000) / u64::from(self.sample_rate.max(1))
    }

    pub fn finish(&mut self) -> Takes {
        self.shared.armed.store(false, Ordering::Release);
        let writer = self.writer.take();
        let pass = writer.is_some();
        let (takes, problem) = writer.and_then(|(w, _)| w.join().ok()).unwrap_or_default();
        if pass {
            let ((callbacks, frames, silent), (start, gaps_start, takes)) = (self.counts(), self.pass_start);
            let silent_takes = std::mem::take(&mut *self.shared.silent_takes.lock().unwrap_or_else(PoisonError::into_inner));
            self.last_pass = Some(InputPass {
                takes,
                callbacks: callbacks.saturating_sub(start.0),
                frames: frames.saturating_sub(start.1),
                silent_packets: silent.saturating_sub(start.2),
                discontinuities: self.discontinuities().saturating_sub(gaps_start),
                silent_takes,
            });
        }
        let lost = self.shared.dropped.swap(0, Ordering::Relaxed) / self.channels.max(1);
        let slow =
            (lost > 0).then(|| format!("{} ms of input lost: the disk was too slow", lost.saturating_mul(1000) / self.sample_rate.max(1) as usize));
        // Input the capture thread missed: the take is shorter than the time it covers.
        let gaps = self.last_pass.as_ref().filter(|_| pass).map_or(0, |p| p.discontinuities);
        let gaps = (gaps > 0).then(|| {
            log::warn!("recording: the input lost audio {gaps} time(s) during the pass on “{}”", self.device_name);
            format!("the input lost audio {gaps} time(s): the take is shorter than the time it covers")
        });
        let problems: Vec<String> = [problem, slow, gaps].into_iter().flatten().collect();
        (takes, (!problems.is_empty()).then(|| problems.join("; ")))
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.finish();
    }
}

/// Log how the input opened; on WASAPI shared mode, warn when the device format and the mix
/// format differ, the state in which shared mode delivered only digital silence (#1942).
#[cfg(not(target_os = "freebsd"))]
fn log_input(name: &str, rate: u32, channels: usize, input: &InputInfo) {
    let mode = input.wasapi_mode.map_or(String::new(), |m| format!(", WASAPI {}", m.name()));
    let buffer = input.buffer.map_or("default".to_string(), |n| n.to_string());
    let formats = match (&input.device_format, &input.mix_format) {
        (None, None) => String::new(),
        (d, m) => format!("; device format {}, mix format {}", d.as_deref().unwrap_or("unknown"), m.as_deref().unwrap_or("unknown")),
    };
    log::info!("audio input: {name} @ {rate} Hz, {channels} ch, {}{mode}, buffer {buffer}{formats}", input.format);
    if input.formats_differ && input.wasapi_mode == Some(crate::devices::WasapiMode::Shared) {
        log::warn!(
            "audio input: the device format of “{name}” differs from Windows' shared mix format; shared mode may deliver only digital silence. Exclusive mode opens the device format."
        );
    }
}

fn write_takes(shared: &Shared, mut takes: Vec<TakeWriter>, channels: usize) -> Takes {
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
    let (mut done, mut problem) = (Vec::new(), None);
    for mut t in takes {
        // A take that recorded device channels and holds only exact zeros (a track with no input
        // records silence on purpose and is left out).
        let real: Vec<usize> = t.inputs.iter().copied().filter(|&i| i < channels).collect();
        if t.frames + t.before > 0 && !t.heard && !real.is_empty() {
            shared.silent_takes.lock().unwrap_or_else(PoisonError::into_inner).push(SilentTake { track: t.id, inputs: real });
        }
        t.write_header();
        done.extend(t.full.drain(..).map(|path| (t.id, path)));
        // A file that got no frames holds no audio: it is removed and no clip is made of it. A
        // pass with no frames at all is reported as such ([`PassWarning::NoFrames`]).
        if t.frames == 0 {
            let _ = std::fs::remove_file(&t.path);
        } else {
            done.push((t.id, t.path));
        }
        problem = problem.or(t.error);
    }
    (done, problem)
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
    /// A sample of the take was not exactly zero.
    heard: bool,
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
        let mut take = TakeWriter { id, inputs, path, file, full, rate, frames: 0, before: 0, limit, part, error: None, live, heard: false };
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
                    if !self.heard {
                        self.heard = now.chunks_exact(channels).any(|f| self.inputs.iter().any(|&i| f.get(i).is_some_and(|x| *x != 0.0)));
                    }
                    self.summarize(now, channels);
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
    const ONE_FILE: TakeFiles = TakeFiles { samples: u64::MAX, part };

    #[test]
    fn a_full_ring_owes_the_lost_samples_as_silence() {
        let shared = Shared::new(CaptureRing::new(8));
        let (mut owed, mut out) = (0, Vec::new());
        shared.capture(&[1.0; 6], &mut owed);
        shared.capture(&[2.0; 4], &mut owed);
        shared.ring.pop_all(&mut out);
        shared.capture(&[3.0; 2], &mut owed);
        shared.ring.pop_all(&mut out);
        assert_eq!(out, [vec![1.0; 6], vec![2.0; 2], vec![0.0; 2], vec![3.0; 2]].concat());
        assert_eq!((owed, shared.dropped.load(Ordering::Relaxed)), (0, 2));
    }

    #[test]
    fn nan_and_infinite_input_records_as_silence() {
        let shared = Shared::new(CaptureRing::new(8));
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

    fn recorder(shared: &Arc<Shared>) -> Recorder {
        Recorder::with_stream(Arc::clone(shared), InputRing::new(1, 48_000), None, ("Mic In".into(), 48_000, 1), InputInfo::default())
    }

    /// A stalled armed input, a panicking callback and a lost device all surface as `Trouble`; a quiet input that is
    /// not recording does not.
    #[test]
    fn a_bug_a_stall_or_a_lost_device_is_trouble() {
        let shared = Arc::new(Shared::new(CaptureRing::new(64)));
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
        let gone = Arc::new(Shared::new(CaptureRing::new(64)));
        gone.fault.store(GONE, Ordering::Relaxed);
        assert_eq!(recorder(&gone).trouble(), Some(Trouble::Device("“Mic In” is unavailable".into())));
    }

    #[test]
    fn a_failed_write_is_trouble_while_still_recording() {
        let dir = std::env::temp_dir().join(format!("soundcraft-failed-take-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut take = TakeWriter::create(TrackId(1), vec![0], dir.join("Vox_01.wav"), 48_000, ONE_FILE).unwrap();
        take.file = File::open(&take.path).unwrap();
        let shared = Arc::new(Shared::new(CaptureRing::new(1 << 12)));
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
        assert!(writer.join().unwrap().1.is_some());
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

        let shared = Arc::new(Shared::new(CaptureRing::new(1 << 16)));
        shared.armed.store(true, Ordering::Release);
        let sh = Arc::clone(&shared);
        let writer = std::thread::spawn(move || write_takes(&sh, vec![gtr, vox], 3));
        let input: Vec<f32> = (0..3 * 4_800).map(|i| i as f32 / 20_000.0).collect();
        let mut owed = 0;
        input.chunks(3 * 480).for_each(|block| shared.capture(block, &mut owed));
        shared.armed.store(false, Ordering::Release);
        let (done, problem) = writer.join().unwrap();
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
        let shared = Arc::new(Shared::new(CaptureRing::new(1 << 12)));
        shared.armed.store(true, Ordering::Release);
        let sh = Arc::clone(&shared);
        let writer = std::thread::spawn(move || write_takes(&sh, vec![gtr, vox], 3));
        let input: Vec<f32> = (0..3 * 250).map(|i| i as f32).collect();
        input.chunks(3 * 45).for_each(|block| shared.capture(block, &mut 0));
        shared.armed.store(false, Ordering::Release);
        let (done, problem) = writer.join().unwrap();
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
        let shared = Arc::new(Shared::new(CaptureRing::new(1 << 12)));
        shared.armed.store(true, Ordering::Release);
        let sh = Arc::clone(&shared);
        let writer = std::thread::spawn(move || write_takes(&sh, vec![vox], 1));
        [[0.25; 150].as_slice(), &[0.5; 10]].into_iter().for_each(|block| shared.capture(block, &mut 0));
        shared.armed.store(false, Ordering::Release);
        let (done, problem) = writer.join().unwrap();
        // the full first file is placed, the problem names the file that couldn't be made
        assert_eq!(done, [(TrackId(1), dir.join("Vox_01.wav"))]);
        assert!(problem.as_deref().is_some_and(|e| e.contains("Vox_01-2.wav")), "{problem:?}");
        assert!(shared.failed.lock().unwrap().as_deref().is_some_and(|e| e.contains("Vox_01-2.wav")), "reported while recording");
        assert_eq!(decode(&dir.join("Vox_01.wav")), [vec![0.25; 100]]);
        assert_eq!(std::fs::read(dir.join("Vox_01-2.wav")).unwrap(), b"someone else's");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Run one pass of `input` (interleaved, `channels` wide) through the take writer and return
    /// the takes it found exactly silent.
    fn silent_takes_of(input: &[f32], channels: usize, takes: Vec<(u64, Vec<usize>)>, tag: &str) -> Vec<SilentTake> {
        let dir = std::env::temp_dir().join(format!("soundcraft-silent-pass-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let writers = takes
            .into_iter()
            .map(|(id, inputs)| TakeWriter::create(TrackId(id), inputs, dir.join(format!("T{id}_01.wav")), 48_000, ONE_FILE).unwrap())
            .collect();
        let shared = Arc::new(Shared::new(CaptureRing::new(1 << 14)));
        shared.armed.store(true, Ordering::Release);
        let sh = Arc::clone(&shared);
        let writer = std::thread::spawn(move || write_takes(&sh, writers, channels));
        input.chunks(channels * 100).for_each(|block| shared.capture(block, &mut 0));
        shared.armed.store(false, Ordering::Release);
        writer.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        std::mem::take(&mut *shared.silent_takes.lock().unwrap())
    }

    /// A take of exact zeros is found; one with converter noise (-94 dBFS, the Model 12's) is not,
    /// nor a track with no input, which records silence on purpose.
    #[test]
    fn a_take_of_exact_zeros_is_found_and_noise_is_not() {
        let noise = 10f32.powf(-94.0 / 20.0);
        // In 1 carries noise, In 2 exact zeros.
        let input: Vec<f32> = (0..2_000).map(|i| if i % 2 == 0 { if i % 4 == 0 { noise } else { -noise } } else { 0.0 }).collect();
        let silent = silent_takes_of(&input, 2, vec![(1, vec![0]), (2, vec![1]), (3, vec![usize::MAX]), (4, vec![0, 1])], "mixed");
        assert_eq!(silent, [SilentTake { track: TrackId(2), inputs: vec![1] }], "only the take of In 2 alone");
        assert!(silent_takes_of(&[0.0; 400], 2, vec![(5, vec![0, 1])], "zero").iter().any(|t| t.track == TrackId(5)));
    }

    fn wasapi(mode: crate::devices::WasapiMode, formats_differ: bool) -> InputInfo {
        InputInfo { host: "WASAPI".into(), wasapi_mode: Some(mode), formats_differ, ..InputInfo::default() }
    }

    /// The pass is flagged on WASAPI when it delivered no frames, or exact zeros while the device
    /// and mix formats differ; not with matching formats, not off WASAPI, and not when nothing was
    /// recorded (there is no success to correct).
    #[test]
    fn a_wasapi_pass_of_digital_silence_or_no_frames_is_not_plain_success() {
        use crate::devices::WasapiMode::{Exclusive, Shared};
        let silent = |inputs: Vec<usize>| SilentTake { track: TrackId(1), inputs };
        let pass = InputPass {
            takes: 2,
            callbacks: 300,
            frames: 144_000,
            silent_packets: 0,
            discontinuities: 0,
            silent_takes: vec![silent(vec![2, 0]), silent(vec![1, 2])],
        };
        assert_eq!(pass_warning(&wasapi(Shared, true), &pass), Some(PassWarning::DigitalSilence { inputs: vec![0, 1, 2] }));
        assert_eq!(pass_warning(&wasapi(Shared, false), &pass), None, "matching formats: a quiet source");
        // Exclusive mode opens the device format: exact zeros there are inputs with nothing
        // connected (or a source switched off), not the shared-mode conversion (#1942 hands-on).
        assert_eq!(pass_warning(&wasapi(Exclusive, true), &pass), None, "exclusive: silent inputs are normal");
        assert_eq!(silent_inputs(&pass), vec![0, 1, 2], "named for the log");
        let core_audio = InputInfo { host: "CoreAudio".into(), formats_differ: true, ..InputInfo::default() };
        assert_eq!(pass_warning(&core_audio, &pass), None);
        let heard = InputPass { silent_takes: Vec::new(), ..pass.clone() };
        assert_eq!(pass_warning(&wasapi(Shared, true), &heard), None);
        let nothing = InputPass { takes: 1, frames: 0, ..InputPass::default() };
        assert_eq!(pass_warning(&wasapi(Exclusive, false), &nothing), Some(PassWarning::NoFrames));
        assert_eq!(pass_warning(&core_audio, &nothing), None);
        assert_eq!(pass_warning(&wasapi(Shared, true), &InputPass { takes: 0, ..pass }), None, "nothing armed");
    }

    /// A pass's counts start from zero at each arm; the next pass does not inherit the last one's
    /// silent takes.
    #[test]
    fn each_pass_is_counted_on_its_own() {
        let dir = std::env::temp_dir().join(format!("soundcraft-pass-counts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let shared = Arc::new(Shared::new(CaptureRing::new(1 << 12)));
        let mut r = recorder(&shared);
        let mon = InputRing::new(1, 48_000);
        shared.take_block(&mon, &[0.5; 480], 1, &mut 0);
        r.arm(vec![(TrackId(1), vec![0], dir.join("A_01.wav"))], ONE_FILE).unwrap();
        shared.guarded(|| shared.take_block(&mon, &[0.0; 480], 1, &mut 0));
        r.finish();
        let first = r.last_pass().cloned().unwrap();
        assert_eq!((first.takes, first.callbacks, first.frames), (1, 1, 480), "the frames before the arm are not the pass's");
        assert_eq!(first.silent_takes.len(), 1);
        r.arm(vec![(TrackId(1), vec![0], dir.join("A_02.wav"))], ONE_FILE).unwrap();
        shared.guarded(|| shared.take_block(&mon, &[0.25; 480], 1, &mut 0));
        r.finish();
        assert!(r.last_pass().unwrap().silent_takes.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Packets flagged as following lost input are counted per pass, not the first packet after
    /// the stream starts, and the pass says so when it finishes.
    #[test]
    fn a_pass_counts_the_gaps_the_input_reported() {
        let dir = std::env::temp_dir().join(format!("soundcraft-pass-gaps-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let shared = Arc::new(Shared::new(CaptureRing::new(1 << 12)));
        let mut r = recorder(&shared);
        let mon = InputRing::new(1, 48_000);
        let mut first = true;
        shared.note_packet(true, &mut first);
        assert_eq!(r.discontinuities(), 0, "the flag on the first packet means nothing");
        shared.note_packet(true, &mut first);
        r.arm(vec![(TrackId(1), vec![0], dir.join("A_01.wav"))], ONE_FILE).unwrap();
        shared.note_packet(true, &mut first);
        shared.note_packet(false, &mut first);
        shared.guarded(|| shared.take_block(&mon, &[0.25; 480], 1, &mut 0));
        let (_, problem) = r.finish();
        assert_eq!(r.last_pass().unwrap().discontinuities, 1, "only the gap during the pass");
        assert!(problem.is_some_and(|p| p.contains("lost audio 1 time(s)")));
        r.arm(vec![(TrackId(1), vec![0], dir.join("A_02.wav"))], ONE_FILE).unwrap();
        shared.guarded(|| shared.take_block(&mon, &[0.25; 480], 1, &mut 0));
        let (_, problem) = r.finish();
        assert_eq!((r.last_pass().unwrap().discontinuities, problem), (0, None), "the next pass starts afresh");
        assert_eq!(r.discontinuities(), 2, "since the input opened");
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
        })
    }

    pub fn push(&self, samples: &[f32]) {
        if let Ok(mut s) = self.state.try_lock() {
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
