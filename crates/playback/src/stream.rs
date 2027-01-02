#[cfg(all(windows, feature = "asio"))]
use super::Ordering;
use super::callback::{AudioState, Fault, guarded_block};
use super::extra::Feed;
use super::load::{LoadMeter, LoadWindow};
use super::{Arc, AudioConfig, Cmd, Plugin, Receiver, Sender, Shared, devices, mark_audio_thread, mpsc};

/// Start a freshly built output stream. `false` when the device refuses to start it, so the caller
/// treats it like a stream that failed to build and tries the next configuration.
pub(crate) fn start_stream(stream: &impl cpal::traits::StreamTrait) -> bool {
    match stream.play() {
        Ok(()) => true,
        Err(e) => {
            log::warn!("audio stream failed to start: {e}");
            false
        }
    }
}

/// The buffer a started stream reports it runs at: Core Audio's device buffer, WASAPI's period.
/// `None` when the backend cannot say (or says 0).
pub(crate) fn running_buffer(stream: &impl cpal::traits::StreamTrait) -> Option<u32> {
    stream.buffer_size().ok().filter(|n| *n > 0)
}

/// A built output stream and the channels and fault flag its callback shares with the player.
pub(crate) struct Opened {
    #[cfg(all(windows, feature = "asio"))]
    pub(crate) recovery: Option<crate::asio_recovery::native::Recovery>,
    pub(crate) stream: cpal::Stream,
    pub(crate) tx: Sender<Cmd>,
    pub(crate) grx: Receiver<Vec<Box<dyn Plugin>>>,
    pub(crate) fault: Arc<Fault>,
    pub(crate) load: Arc<LoadMeter>,
    pub(crate) returned: Receiver<AudioState>,
}

/// The audio state as the stream callback owns it. cpal drops the callback on its own thread:
/// when the stream is dropped, and on some backends when the device goes away (ALSA's worker
/// returns on `DeviceNotAvailable` while the player lives on). Dropping the state there would
/// destroy the plugin instances, and any editor still open, off the main thread; instead it is
/// sent back to the player, which drops it after closing the editors.
pub(crate) struct ReturnedOnDrop {
    state: Option<AudioState>,
    back: mpsc::Sender<AudioState>,
}

impl ReturnedOnDrop {
    pub(crate) fn new(state: AudioState, back: mpsc::Sender<AudioState>) -> ReturnedOnDrop {
        ReturnedOnDrop { state: Some(state), back }
    }

    pub(crate) fn state(&mut self) -> Option<&mut AudioState> {
        self.state.as_mut()
    }
}

impl Drop for ReturnedOnDrop {
    fn drop(&mut self) {
        if let Some(state) = self.state.take() {
            // With the player already gone (nothing can be open any more) it drops here.
            let _ = self.back.send(state);
        }
    }
}

/// How long [`settle_rate_switch`] waits, at most, for the device to report its own rate switch.
/// The reports seen came 0.2–0.8 s after the stream opened (Fireface UFX, BlackHole, built-in
/// speakers on macOS 26).
pub(crate) const RATE_SETTLE: std::time::Duration = std::time::Duration::from_millis(1500);

/// Let a device that runs at another rate switch to `target` before the stream that plays is
/// built, on Core Audio only (`os` is a `std::env::consts::OS` value). cpal switches the rate while
/// it builds a Core Audio stream, and the device can report the switch only once that stream
/// listens for rate changes; the stream then ends ("Device sample rate changed") right after it
/// opened. So `build` opens a throwaway stream at `target` whose error callback signals on the
/// sender it is given, and this waits for that late report (or `wait`) before dropping it. WASAPI
/// shared mode and ALSA send no such report, so on any `os` but `"macos"` this returns at once
/// without reading the device's rate (`current`) or building anything: a settle there would only
/// wait out `wait` for nothing. `build(device_buffer, report)` builds the throwaway at the
/// device's own buffer size first (`device_buffer` true): such a stream sets no buffer size on the
/// device, so the size the device runs at can be read from it (`devices::default_buffer`). Only
/// if that is refused is one with the chosen buffer size built; cpal sets the rate before the
/// buffer size, so either can have switched the device, and the one that built takes the report.
/// Returns whether a throwaway switched the device. Nothing is built when the device already runs
/// at `target` or its rate cannot be read.
pub(crate) fn settle_rate_switch<S>(
    os: &str,
    current: impl FnOnce() -> Option<u32>,
    target: u32,
    mut build: impl FnMut(bool, std::sync::mpsc::Sender<()>) -> Option<S>,
    wait: std::time::Duration,
) -> bool {
    if os != "macos" || current().is_none_or(|rate| rate == target) {
        return false;
    }
    let (report, reported) = std::sync::mpsc::channel();
    let Some(stream) = build(true, report.clone()).or_else(|| build(false, report)) else { return false };
    let _ = reported.recv_timeout(wait);
    drop(stream);
    true
}

/// A throwaway stream of [`settle_rate_switch`] that, as it is dropped after the wait, leaves in
/// `read` the buffer size the device runs at ([`throwaway_read`]): read then, not as it is
/// built, because the device may still be finishing the switch until it has reported it.
pub(crate) struct Throwaway<'a> {
    pub(crate) stream: cpal::Stream,
    /// Built at cpal's default buffer, which sets no size on the device.
    pub(crate) sets_no_size: bool,
    pub(crate) read: &'a std::cell::Cell<Option<Option<u32>>>,
}

impl Drop for Throwaway<'_> {
    fn drop(&mut self) {
        use cpal::traits::StreamTrait;
        self.read.set(Some(throwaway_read(self.sets_no_size, || self.stream.buffer_size().ok())));
    }
}

/// The device's own buffer size as a throwaway stream leaves it: `size` read from a stream that
/// set no buffer size; else `None`, since one built at a fixed size has set that size on the
/// device, and it must not be remembered as the device's own.
pub(crate) fn throwaway_read(sets_no_size: bool, size: impl FnOnce() -> Option<u32>) -> Option<u32> {
    if sets_no_size { size() } else { None }
}

/// An output stream that is built and never started: it only switches the device to `config`'s
/// rate, and signals `report` on any stream error (the device's report of that switch).
pub(crate) fn throwaway_output(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    format: cpal::SampleFormat,
    report: std::sync::mpsc::Sender<()>,
) -> Option<cpal::Stream> {
    use cpal::traits::DeviceTrait;
    device
        .build_output_stream_raw(
            config,
            format,
            |_: &mut cpal::Data, _: &cpal::OutputCallbackInfo| {},
            move |_| {
                let _ = report.send(());
            },
            None,
        )
        .ok()
}

/// Where an output callback finds the audio state it renders.
pub(crate) enum Source {
    /// The stream owns it.
    Own(ReturnedOnDrop),
    /// Shared with the idle ASIO recovery, which opens a new stream on the same state in place of
    /// a slow or lost one. Only the live stream renders it: a callback that finds it in use (a
    /// retiring one) plays silence for that block.
    #[cfg(all(windows, feature = "asio"))]
    Shared(Arc<super::Mutex<ReturnedOnDrop>>),
}

/// The audio state a callback has in hand for one block.
pub(crate) enum Access<'a> {
    Own(&'a mut ReturnedOnDrop),
    #[cfg(all(windows, feature = "asio"))]
    Shared(std::sync::MutexGuard<'a, ReturnedOnDrop>),
}

impl Source {
    /// The state to render a block with, or `None` when it cannot be had without waiting.
    pub(crate) fn access(&mut self) -> Option<Access<'_>> {
        match self {
            Source::Own(own) => Some(Access::Own(own)),
            #[cfg(all(windows, feature = "asio"))]
            Source::Shared(shared) => shared.try_lock().ok().map(Access::Shared),
        }
    }
}

impl Access<'_> {
    pub(crate) fn state(&mut self) -> Option<&mut AudioState> {
        match self {
            Access::Own(own) => own.state(),
            #[cfg(all(windows, feature = "asio"))]
            Access::Shared(guard) => guard.state(),
        }
    }
}

/// Build and start the attempts in order; the first that builds and starts wins. A build error or
/// a stream that will not start is logged, and the next attempt is tried. `None` when none works.
pub(crate) fn first_started<A: std::fmt::Debug, S, E: std::fmt::Display>(
    attempts: impl IntoIterator<Item = A>,
    mut build: impl FnMut(&A) -> Result<S, E>,
    start: impl Fn(&S) -> bool,
) -> Option<(A, S)> {
    for attempt in attempts {
        match build(&attempt) {
            Ok(built) if start(&built) => return Some((attempt, built)),
            // `start` has already logged why the stream would not start.
            Ok(_) => {}
            Err(e) => log::warn!("cannot open audio stream ({attempt:?}): {e}"),
        }
    }
    None
}

/// What [`first_output_started`] does after building an attempt fails.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Next {
    /// Try every remaining attempt.
    All,
    /// Skip attempts with a narrower picked width; still try the same width's other buffer sizes and the default.
    SkipNarrower,
    /// Stop trying this device.
    Stop,
}

/// How [`first_output_started`] responds when building an attempt fails with `error`. Only
/// [`cpal::ErrorKind::UnsupportedConfig`] falls back to narrower picked widths; a busy, missing,
/// denied or unavailable device stops at once instead of retrying through dozens of widths, and any
/// other error skips narrower picked widths while still allowing the device's default.
pub(crate) fn after_open_error(error: &cpal::Error) -> Next {
    match error.kind() {
        cpal::ErrorKind::UnsupportedConfig => Next::All,
        cpal::ErrorKind::DeviceBusy | cpal::ErrorKind::DeviceNotAvailable | cpal::ErrorKind::PermissionDenied | cpal::ErrorKind::HostUnavailable => {
            Next::Stop
        }
        _ => Next::SkipNarrower,
    }
}

/// Like [`first_started`], but consults `on_error` after each build failure so a direct device only
/// falls back to narrower picked widths on [`cpal::ErrorKind::UnsupportedConfig`] and stops at once
/// when the device is busy, missing, denied or unavailable (see [`after_open_error`]).
pub(crate) fn first_output_started<S, E: std::fmt::Display>(
    attempts: impl IntoIterator<Item = OutputAttempt>,
    mut build: impl FnMut(&OutputAttempt) -> Result<S, E>,
    start: impl Fn(&S) -> bool,
    on_error: impl Fn(&E) -> Next,
) -> Option<(OutputAttempt, S)> {
    let mut skip_narrower: Option<u16> = None;
    for attempt in attempts {
        if !attempt.default && skip_narrower.is_some_and(|width| attempt.config.channels < width) {
            continue;
        }
        match build(&attempt) {
            Ok(built) if start(&built) => return Some((attempt, built)),
            // `start` has already logged why the stream would not start.
            Ok(_) => {}
            Err(e) => {
                log::warn!("cannot open audio stream ({attempt:?}): {e}");
                match on_error(&e) {
                    Next::All => {}
                    Next::SkipNarrower if !attempt.default => {
                        skip_narrower = Some(skip_narrower.map_or(attempt.config.channels, |w| w.max(attempt.config.channels)));
                    }
                    Next::SkipNarrower => {}
                    Next::Stop => return None,
                }
            }
        }
    }
    None
}

/// The buffer size `device` runs its output at now, read from a stream that is built at cpal's
/// default buffer and dropped without starting. `None` when it cannot be read.
pub(crate) fn buffer_now(device: &cpal::Device, config: cpal::StreamConfig, format: cpal::SampleFormat) -> Option<u32> {
    use cpal::traits::{DeviceTrait, StreamTrait};
    let config = cpal::StreamConfig { buffer_size: cpal::BufferSize::Default, ..config };
    let stream = device.build_output_stream_raw(config, format, |_: &mut cpal::Data, _: &cpal::OutputCallbackInfo| {}, |_| {}, None).ok()?;
    stream.buffer_size().ok()
}

/// What an output stream's callback shares with the player.
pub(crate) struct Output<'a> {
    pub(crate) channels: usize,
    /// Device frames per second.
    pub(crate) rate: f64,
    pub(crate) fault: &'a Arc<Fault>,
    pub(crate) shared: &'a Arc<Shared>,
    pub(crate) load: &'a Arc<LoadMeter>,
    /// The mix's hardware outputs: the device's own, and those of the further devices.
    pub(crate) width: usize,
    pub(crate) feeds: Vec<Arc<Feed>>,
}

/// [`build_output`] in the device's sample `format`.
pub(crate) fn build_format(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    format: cpal::SampleFormat,
    state: Source,
    out: &Output,
    begin: impl FnMut(usize) + Send + 'static,
) -> Result<cpal::Stream, cpal::Error> {
    match format {
        cpal::SampleFormat::I32 => build_output::<i32>(device, config, state, out, begin),
        cpal::SampleFormat::I24 => build_output::<cpal::I24>(device, config, state, out, begin),
        cpal::SampleFormat::I16 => build_output::<i16>(device, config, state, out, begin),
        _ => build_output::<f32>(device, config, state, out, begin),
    }
}

/// The output stream: the mix renders f32 into a scratch buffer allocated here (so the callback
/// never allocates), converted to the device's sample type. Each callback is timed for the load
/// meter. `begin` is told each callback's frame count first.
pub(crate) fn build_output<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mut state: Source,
    out: &Output,
    mut begin: impl FnMut(usize) + Send + 'static,
) -> Result<cpal::Stream, cpal::Error>
where
    T: cpal::SizedSample + cpal::FromSample<f32>,
{
    use cpal::traits::DeviceTrait;
    let (channels, rate) = (out.channels, out.rate);
    let frame = channels.max(1);
    let (width, feeds) = (out.width.max(frame), out.feeds.clone());
    if let Some(mut access) = state.access()
        && let Some(state) = access.state()
    {
        state.set_outputs(width, frame);
    }
    let mut scratch = vec![0.0f32; 8192 * width];
    let chunk = 8192 * frame;
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    let mut stream_lead = super::sync_clock::StreamLead::default();
    let (failed, guard, gone, lost) = (Arc::clone(out.fault), Arc::clone(out.shared), Arc::clone(out.fault), Arc::clone(out.shared));
    let meter = Arc::clone(out.load);
    let xruns = Arc::clone(out.load);
    let mut window = LoadWindow::default();
    let host = device.id().ok().map(|id| id.host().name());
    let device_latency = crate::latency::coreaudio_device_latency(device, false, config.sample_rate);
    let shared_clock = crate::latency::clock_usable(crate::latency::device_shares_stream_clock(device), device_latency);
    // Set by the error callback when cpal moves the stream to another default device.
    let moved = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let moved_by = Arc::clone(&moved);
    let hz = config.sample_rate;
    #[cfg(not(target_arch = "wasm32"))]
    let (mut priority, give_back) = super::priority::AskOnce::new();
    #[cfg(all(windows, feature = "asio"))]
    let asio = device.id().is_ok_and(|id| id.host() == cpal::HostId::Asio);
    #[cfg(all(windows, feature = "asio"))]
    let record_clock = asio.then(|| Arc::clone(&out.fault.record_clock));
    #[cfg(not(all(windows, feature = "asio")))]
    let record_clock: Option<Arc<crate::record_clock::OutputClock>> = None;
    device.build_output_stream(
        config,
        move |data: &mut [T], info: &cpal::OutputCallbackInfo| {
            mark_audio_thread();
            #[cfg(all(windows, feature = "asio"))]
            if asio {
                failed.asio_frames.fetch_add((data.len() / frame) as u64, Ordering::Relaxed);
            }
            let cycle = record_clock.as_ref().map(|clock| clock.cycle.fetch_add(1, std::sync::atomic::Ordering::Relaxed).wrapping_add(1));
            begin(data.len() / frame);
            #[cfg(not(target_arch = "wasm32"))]
            priority.ask(data.len() / frame, hz);
            let report = crate::latency::output_report(info);
            guard.output_latency.observe(crate::latency::report_of(host, report), data.len() / frame, hz);
            // A stream opened in place of a slow one never waits on the retiring callback (see
            // [`Source::access`]): it plays silence for that block.
            let Some(mut access) = state.access() else {
                data.fill(T::EQUILIBRIUM);
                return;
            };
            let Some(state) = access.state() else { return };
            #[cfg(not(target_arch = "wasm32"))]
            let started = std::time::Instant::now();
            // When this buffer is heard, for the external MIDI outputs' presentation timeline.
            // It keeps every host's report, WASAPI's too: without one, compensated MIDI output
            // would go out uncompensated (`compensation` in the UI's `midi_sync`).
            #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
            let mut timing = stream_lead.observe(std::time::Instant::now(), report);
            let frames = data.len() / frame;
            // `std::time::Instant::now` panics on wasm32-unknown-unknown (WebAudio): there the
            // callback is not timed, so no heard moment is stamped and takes are placed by the
            // record offset alone.
            #[cfg(not(target_arch = "wasm32"))]
            {
                state.callback_at = Some(std::time::Instant::now());
            }
            let clock = crate::latency::clock_still_usable(shared_clock, device_latency, moved.load(std::sync::atomic::Ordering::Relaxed));
            state.playback_clock = crate::latency::playback_clock(info, device_latency, clock);
            for (index, out) in data.chunks_mut(chunk).enumerate() {
                #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
                {
                    timing.frame_offset = index * (chunk / frame);
                    state.device_timing = Some(timing);
                    state.device_buffer_frames = frames;
                }
                state.chunk_offset = index * (chunk / frame);
                let Some(s) = scratch.get_mut(..out.len() / frame * width) else { return };
                guarded_block(&failed, &guard, s, |d| state.fill_part(d, width, frames));
                if state.started_now
                    && let (Some(clock), Some(cycle)) = (&record_clock, cycle)
                    && clock.first_play.read().is_none()
                {
                    let time = info.timestamp();
                    clock.first_play.write(cycle, time.playback.duration_since(time.callback), frames);
                }
                share(s, width, out, frame, &feeds);
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                let took = started.elapsed();
                meter.record(&mut window, took.as_secs_f64(), (data.len() / frame) as f64 / rate);
                failed.note_callback(took, data.len() / frame, rate);
            }
            #[cfg(target_arch = "wasm32")]
            let _ = (&meter, &mut window, rate);
        },
        // cpal may call this on the audio thread (on ALSA in a loop while the device stays
        // broken): marked, so the logger hands the record off instead of writing it.
        move |e: cpal::Error| {
            mark_audio_thread();
            #[cfg(not(target_arch = "wasm32"))]
            give_back.on_error(&e);
            // cpal 0.18 uses one error type for every operation. A device that went away, or a
            // stream that must be rebuilt (`StreamInvalidated`), stops playback: a reset on a
            // device still present is reopened automatically, a lost device waits for Reconnect;
            // a rerouted default device (`DeviceChanged`) keeps playing on the new
            // route (with no stream-clock time where that used the former device's latency, see
            // `latency::clock_still_usable`), and an xrun is transient, so neither counts as
            // losing the stream.
            if gone.note_stream_error(&e) {
                xruns.note_xrun();
            }
            if devices::stream_lost(&e) {
                lost.output_latency.lose();
            }
            lost.probe.interrupt(devices::stream_lost(&e) || crate::latency::rerouted(&e));
            note_reroute(&lost, &e);
            if crate::latency::rerouted(&e) {
                moved_by.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            log::warn!("audio stream error: {e}");
        },
        None,
    )
}

pub(crate) fn output_sample<T: cpal::SizedSample + cpal::FromSample<f32>>(sample: f32) -> T {
    // The I24 conversion scales +1.0 to 0x800000, which is negative full scale
    // when ASIO packs it into three bytes.
    const I24_POSITIVE_FULL_SCALE: f32 = 8_388_607.0 / 8_388_608.0;
    let sample = if T::FORMAT == cpal::SampleFormat::I24 {
        if sample.is_finite() { sample.clamp(-1.0, I24_POSITIVE_FULL_SCALE) } else { 0.0 }
    } else {
        sample
    };
    T::from_sample(sample)
}

#[cfg(test)]
#[test]
fn output_sample_preserves_packed_i24_full_scale() {
    assert_eq!(output_sample::<cpal::I24>(1.0).inner(), 8_388_607);
    assert_eq!(output_sample::<cpal::I24>(-1.0).inner(), -8_388_608);
    assert_eq!(output_sample::<cpal::I24>(0.5).inner(), 4_194_304);
    assert_eq!(output_sample::<cpal::I24>(-1.5).inner(), -8_388_608);
    assert_eq!(output_sample::<cpal::I24>(1.5).inner(), 8_388_607);
    assert_eq!(output_sample::<cpal::I24>(f32::NAN).inner(), 0);
    assert_eq!(output_sample::<f32>(1.0), 1.0);
}

/// Hands out the rendered `mix`, frames of `width` hardware outputs: the first ones to the device's
/// own `out`, frames of `frame` channels, the others to the further devices.
pub(crate) fn share<T: cpal::SizedSample + cpal::FromSample<f32>>(mix: &[f32], width: usize, out: &mut [T], frame: usize, feeds: &[Arc<Feed>]) {
    for (out, mix) in out.chunks_exact_mut(frame).zip(mix.chunks_exact(width)) {
        for (o, x) in out.iter_mut().zip(mix) {
            *o = output_sample(*x);
        }
    }
    for feed in feeds {
        feed.write(mix, width);
    }
}

/// The output went on with another device: it is no longer known to be the one the input is on,
/// nor the one whose channel names were read. Only stores flags: this may run on the audio thread.
pub(crate) fn note_reroute(shared: &Shared, e: &cpal::Error) {
    if e.kind() == cpal::ErrorKind::DeviceChanged {
        shared.one_device.store(false, std::sync::atomic::Ordering::Relaxed);
        shared.moved.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// One way to open the output: a stream configuration, the sample format it carries, whether it
/// is the device's default configuration rather than one picked for the chosen rate, the buffer
/// size that configuration was picked with (`asked`; an attempt at another size is reported as
/// the device's default buffer), and the buffer range the driver reports for it, when it reports one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct OutputAttempt {
    pub(crate) config: cpal::StreamConfig,
    pub(crate) format: cpal::SampleFormat,
    pub(crate) default: bool,
    pub(crate) asked: cpal::BufferSize,
    pub(crate) buffer_range: Option<(u32, u32)>,
}

impl OutputAttempt {
    /// The configuration as reported: an attempt at another buffer size than the one asked for
    /// opened the device's default buffer (by size or by cpal's default), and says so.
    pub(crate) fn reported(&self) -> cpal::StreamConfig {
        if self.config.buffer_size == self.asked { self.config } else { cpal::StreamConfig { buffer_size: cpal::BufferSize::Default, ..self.config } }
    }
}

/// A stream configuration, its sample format and the driver's buffer range for it.
pub(crate) type OutputConfig = (cpal::StreamConfig, cpal::SampleFormat, Option<(u32, u32)>);

/// The configurations to try, in order: the ones picked for the chosen rate, then the device's
/// default configuration, each at the buffer sizes of [`devices::buffer_attempts`] (the chosen
/// fixed size, the device's own size by number when it is known, `device_buffer`, then cpal's
/// default). The default comes last so a device that refuses the picked rate (or does not settle
/// at it in time) still plays, resampled, instead of leaving the player on its silent clock. A
/// configuration already in the list is not tried twice.
pub(crate) fn output_attempts(
    picked: impl IntoIterator<Item = OutputConfig>,
    default: Option<OutputConfig>,
    device_buffer: Option<u32>,
) -> Vec<OutputAttempt> {
    let mut attempts: Vec<OutputAttempt> = Vec::new();
    let candidates = picked.into_iter().map(|p| (p, false)).chain(default.map(|d| (d, true)));
    for ((asked, format, buffer_range), default) in candidates {
        for buffer_size in devices::buffer_attempts(asked.buffer_size, device_buffer) {
            let config = cpal::StreamConfig { buffer_size, ..asked };
            if !attempts.iter().any(|a| a.config == config && a.format == format) {
                attempts.push(OutputAttempt { config, format, default, asked: asked.buffer_size, buffer_range });
            }
        }
    }
    attempts
}

/// Why no candidate worked: whether any could be configured (then only its streams failed to
/// start), and the first candidate's reason when it could not be configured.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct NoneWorked {
    pub(crate) configured: bool,
    pub(crate) first_error: Option<String>,
}

/// Configure and open the candidates in order; the first that does both wins, with its index.
/// Candidates after a winner are never produced, so a lazily listed fallback costs nothing when
/// the first works. Each failure is logged by the closures.
pub(crate) fn first_working<D, C, S>(
    candidates: impl IntoIterator<Item = D>,
    mut configure: impl FnMut(&D) -> Result<C, String>,
    mut open: impl FnMut(&D, &C) -> Option<S>,
) -> Result<(usize, D, C, S), NoneWorked> {
    let mut none = NoneWorked { configured: false, first_error: None };
    for (i, candidate) in candidates.into_iter().enumerate() {
        match configure(&candidate) {
            Ok(config) => {
                none.configured = true;
                if let Some(opened) = open(&candidate, &config) {
                    return Ok((i, candidate, config, opened));
                }
            }
            Err(e) if i == 0 => none.first_error = Some(e),
            Err(_) => {}
        }
    }
    Err(none)
}

/// [`first_working`] for a caller that reports one error: the first candidate that configures
/// and opens, with its index, else the first device's reason (it failed to configure, or it
/// configured and failed to open), else `none` when there was no candidate at all. The reason
/// is the first device's because that is the one the user expects (the chosen device, or the
/// system default); a fallback's failure would mislead.
pub(crate) fn first_open<D, C, S>(
    candidates: impl IntoIterator<Item = D>,
    configure: impl FnMut(&D) -> Result<C, String>,
    mut open: impl FnMut(&D, &C) -> Result<S, String>,
    none: &str,
) -> Result<(usize, D, S), String> {
    // The first device's open failure, when it configured; the count of candidates produced so
    // far tells whether the device being opened is the first.
    let mut first_open_error = None;
    let produced = std::cell::Cell::new(0usize);
    let found = first_working(candidates.into_iter().inspect(|_| produced.set(produced.get().saturating_add(1))), configure, |device, config| {
        match open(device, config) {
            Ok(opened) => Some(opened),
            Err(e) => {
                if produced.get() == 1 {
                    first_open_error = Some(e);
                }
                None
            }
        }
    });
    match found {
        Ok((i, device, _, opened)) => Ok((i, device, opened)),
        Err(NoneWorked { first_error: Some(e), .. }) => Err(e),
        Err(_) => Err(first_open_error.unwrap_or_else(|| none.to_string())),
    }
}

/// Channels to ask of the output device. Where one device is a whole multichannel interface
/// (Core Audio, where an interface's outputs are one device, or a direct ALSA device,
/// [`devices::is_direct`], which tries [`full_width_configs`]), every channel it offers stays open,
/// so I/O Setup paths reach their hardware outputs and edits reroute live. Elsewhere a device is
/// often one pair of an interface (WASAPI lists "Analog (3+4)" apart) or a desktop output that may
/// upmix, and only the main mix's width opens.
pub(crate) fn output_width(host: &str, main_width: u16) -> u16 {
    if host == "CoreAudio" { soundcraft_mix::MAX_HARDWARE_CHANNELS as u16 } else { main_width }
}

/// The rates to open the output at, in order: the chosen rate, then the session rate (`want`). A
/// reopen after a device reset asks with no chosen rate and the first device's present rate as
/// `want`, so only that rate is asked for, and a device already at it is not switched.
pub(crate) fn requested_rates(chosen: Option<u32>, want: u32) -> Vec<u32> {
    chosen.into_iter().chain(Some(want)).collect()
}

/// What to read the device's own buffer size with (`devices::default_buffer`): the picked
/// configuration, else the default one, and the buffer size asked for, the first fixed one of
/// either. The picked rate comes first because a Core Audio device was switched to it before the
/// open (`settle_rate_switch`), and a probe stream at another rate would switch it back. `None`
/// when there is neither.
pub(crate) fn probe_config(
    picked: Option<OutputConfig>,
    default: Option<OutputConfig>,
) -> Option<(cpal::StreamConfig, cpal::SampleFormat, cpal::BufferSize)> {
    let (config, format, _) = picked.or(default)?;
    let want = [picked, default]
        .into_iter()
        .flatten()
        .map(|(c, ..)| c.buffer_size)
        .find(|b| matches!(b, cpal::BufferSize::Fixed(_)))
        .unwrap_or(config.buffer_size);
    Some((config, format, want))
}

/// The audio system the output opens on, and on JACK what its stream is wired to once it is open
/// (see [`crate::host::wire_stream`]).
pub(crate) struct OutputRoute {
    pub(crate) host: cpal::Host,
    /// The chosen device, as streams open it ([`crate::host::interface_id`]).
    pub(crate) device: Option<String>,
    /// The JACK interface to wire the stream to ([`wire_target`]).
    pub(crate) wired: Option<String>,
    /// How many ports that interface has.
    group_ports: Option<u16>,
    /// How many ports JACK's default output has, when the stream stays there.
    default_ports: Option<u16>,
}

impl OutputRoute {
    /// The route `cfg` chooses, else the defaults (see [`crate::host`]).
    pub(crate) fn new(cfg: &AudioConfig) -> OutputRoute {
        use crate::host::{self, Direction::Output};
        let host = devices::host(cfg, true);
        let device = host::interface_id(Output, &host, cfg.output.as_deref());
        let group_ports = host::group_ports(Output, &host, device.as_deref());
        let wired = wire_target(device.as_deref(), group_ports).map(str::to_string);
        let default_ports = if wired.is_none() { host::default_ports(Output, &host) } else { None };
        OutputRoute { host, device, wired, group_ports, default_ports }
    }

    /// The channels the stream is to have where the ports decide: as many as the chosen interface
    /// has ports, so a one-port interface gets a mono stream the mix folds into. On JACK's default
    /// output, one port gets a mono stream too: a stereo one would lose its right side.
    fn ports(&self) -> Option<u16> {
        self.group_ports.or(self.default_ports.filter(|n| *n == 1))
    }

    /// What to call a stream opened on the device `name`.
    fn name(&self, name: String) -> String {
        crate::host::stream_name(name, self.wired.as_deref(), self.default_ports)
    }

    /// Builds an output stream, on JACK again when that fails: cpal connects a new stream to the
    /// server's system ports while it builds it, and fails the build when one of them went away
    /// since it listed them. A second try lists them afresh, so that passing moment does not cost
    /// the output (a chosen interface is wired after the build, and never reached if it fails).
    pub(crate) fn built<S, E: std::fmt::Display>(&self, build: impl FnMut() -> Result<S, E>) -> Result<S, E> {
        built(self.host.id().name() == "JACK", build)
    }
}

/// [`OutputRoute::built`] on JACK (`jack`) or elsewhere.
pub(crate) fn built<S, E: std::fmt::Display>(jack: bool, mut build: impl FnMut() -> Result<S, E>) -> Result<S, E> {
    build().or_else(|e| {
        if !jack {
            return Err(e);
        }
        log::debug!("JACK output: {e}; trying again");
        build()
    })
}

/// The output a stream is wired to once it is open (see [`crate::host::wire_stream`]): the chosen
/// one while it has `ports`. One that was already gone when the device was picked is not wired:
/// the stream opened on the default output instead (see [`devices::candidates`]), and wiring it to
/// ports that are not there would fail and cost that output too. An interface that goes away
/// after this still fails the wiring.
pub(crate) fn wire_target(chosen: Option<&str>, ports: Option<u16>) -> Option<&str> {
    chosen.filter(|_| ports.is_some())
}

/// Configure `device` for output: the configurations picked for the chosen rate, the device's
/// default configuration, and the device's name; [`output_attempts`] turns them into the list to
/// try. The picked list uses the chosen rate (else the session rate) if the device offers it, in
/// the best sample format it offers (f32, else 32-, 24- or 16-bit integers), with as many channels
/// as it offers up to [`output_width`] (at least stereo), or else the fewest channels above it (the
/// extra channels stay silent), and the chosen buffer size when the device allows it; it is empty
/// when the device offers none of the requested rates. The device's default configuration (the mix
/// resamples to it) is `None` only when there is a picked one to open. Each carries the buffer
/// range the driver reports for it.
///
/// A direct ALSA device ([`devices::is_direct`]) is the second exception to [`output_width`]: it
/// asks for up to `MAX_HARDWARE_CHANNELS` and returns narrower widths after it via
/// [`full_width_configs`].
///
/// A JACK stream has one channel per port of the interface `route` wires it to, whatever the rate
/// asked for: the server runs at one.
pub(crate) fn output_config(
    device: &cpal::Device,
    want_rate: u32,
    want_ch: u16,
    cfg: &AudioConfig,
    route: &OutputRoute,
) -> Result<(Vec<OutputConfig>, Option<OutputConfig>, String), String> {
    use cpal::traits::DeviceTrait;
    let name = devices::device_name(device).unwrap_or_else(|| "Audio device".into());
    // Prefer a config at the chosen (else session) rate: up to the width to open, else wider; then
    // the device default (we resample).
    let want_ch = output_width(route.host.id().name(), want_ch.max(2));
    let rates = requested_rates(cfg.sample_rate, want_rate);
    let configs: Vec<cpal::SupportedStreamConfigRange> = device.supported_output_configs().map(|configs| configs.collect()).unwrap_or_default();
    let buffered = |(mut c, buffers, format): (cpal::StreamConfig, cpal::SupportedBufferSize, cpal::SampleFormat)| {
        c.buffer_size = devices::buffer_size(devices::runnable_buffer(device, cfg.buffer_size, c.sample_rate), &buffers);
        (c, format, devices::buffer_range(&buffers))
    };
    // On JACK as wide as what it is wired to, and no wider one to fall back to.
    let grouped = route.ports().and_then(|ports| {
        let rates: Vec<u32> = rates.iter().copied().chain(device.default_output_config().ok().map(|d| d.sample_rate())).collect();
        devices::port_group_config(&configs, &rates, ports.min(want_ch))
    });
    if let Some(c) = grouped {
        return Ok((vec![buffered((c.config(), *c.buffer_size(), c.sample_format()))], None, route.name(name)));
    }
    let direct = device.id().is_ok_and(|id| devices::is_direct(id.host().name(), id.id(), &name));
    let mut picked = if direct { full_width_configs(&configs, &rates) } else { Vec::new() };
    if picked.is_empty() {
        picked.extend(pick_output_config(&configs, &rates, want_ch).or_else(|| pick_wider_output_config(&configs, &rates)));
    }
    let picked: Vec<OutputConfig> = picked.into_iter().map(buffered).collect();
    let default = match default_output_config(device, &configs, want_rate, want_ch, cfg) {
        Ok(d) => Some(d),
        // Without a picked config the default is all there is, so its error is the device's.
        Err(e) if picked.is_empty() => return Err(e),
        Err(e) => {
            log::debug!("no default output configuration to fall back to: {e}");
            None
        }
    };
    Ok((picked, default, route.name(name)))
}

/// The configurations to try on an interface whose outputs one device holds, the widest first, at the first of `rates`
/// it offers and in the best sample format there. ALSA lists widths, rates and formats apart from each other, so an
/// interface can list 18 outputs and 96 kHz and still refuse them together: the narrower widths follow (and then the
/// device's default, see [`output_attempts`]), so asking for more outputs never leaves it silent. Empty when it offers
/// none of `rates`.
pub(crate) fn full_width_configs(
    configs: &[cpal::SupportedStreamConfigRange],
    rates: &[u32],
) -> Vec<(cpal::StreamConfig, cpal::SupportedBufferSize, cpal::SampleFormat)> {
    let Some((widest, buffers, format)) = pick_output_config(configs, rates, soundcraft_mix::MAX_HARDWARE_CHANNELS as u16) else {
        return Vec::new();
    };
    let mut narrower: Vec<_> = configs
        .iter()
        .filter(|c| c.sample_format() == format && (2..widest.channels).contains(&c.channels()))
        .filter_map(|c| c.try_with_sample_rate(widest.sample_rate))
        .collect();
    narrower.sort_by_key(|c| std::cmp::Reverse(c.channels()));
    narrower.dedup_by_key(|c| c.channels());
    std::iter::once((widest, buffers, format)).chain(narrower.into_iter().map(|c| (c.config(), *c.buffer_size(), format))).collect()
}

/// The device's default output configuration with the chosen buffer size, in a sample format the
/// callbacks decode, and the driver's buffer range for it.
fn default_output_config(
    device: &cpal::Device,
    configs: &[cpal::SupportedStreamConfigRange],
    want_rate: u32,
    want_ch: u16,
    cfg: &AudioConfig,
) -> Result<OutputConfig, String> {
    use cpal::traits::DeviceTrait;
    let d = device.default_output_config().map_err(|e| e.to_string())?;
    let format = d.sample_format();
    // cpal 0.18's default can name a format these callbacks do not decode (e.g. F64);
    // open the same rate and channels in a format they do, rather than lose output.
    let c = if devices::format_rank(format).is_some() {
        d
    } else {
        // Same rate and channels first; else any usable channel count at the default
        // rate; else the session rate (the mix resamples and folds channels). A device
        // whose only decoded format is wider or at another rate would otherwise open no
        // stream at all.
        devices::supported_format_config(configs, d.sample_rate(), d.channels())
            .or_else(|| devices::supported_format_config(configs, want_rate, want_ch))
            .ok_or_else(|| format!("unsupported device sample format {format:?}"))?
    };
    let mut stream_config = c.config();
    let want = devices::runnable_buffer(device, cfg.buffer_size, c.sample_rate());
    stream_config.buffer_size = devices::buffer_size(want, c.buffer_size());
    Ok((stream_config, c.sample_format(), devices::buffer_range(c.buffer_size())))
}

/// The rate the output device of `route` runs at now (its default output configuration), or
/// `None` when the device or its configuration cannot be read. After a reset another application
/// may have set this rate: a reopen at it leaves the device alone, where opening at the session
/// rate would set it back on a system that changes the hardware rate with the stream (Core Audio).
pub(crate) fn present_output_rate(route: &OutputRoute) -> Option<u32> {
    use cpal::traits::DeviceTrait;
    let (mut candidates, ..) = devices::candidates(&route.host, route.device.as_deref(), true);
    let device = candidates.next()?;
    device.default_output_config().ok().map(|c| c.sample_rate())
}

/// Bring the driver of `device` to the first of `rates` it offers when the device was listed at
/// another rate, and say whether it tried (the caller then lists the devices again). Used on ASIO
/// only, before an input opens first (see [`devices::open_in_order`]): cpal's ASIO host keeps the
/// channel counts and buffer range a driver reported when it was listed, and sets a new rate only
/// when a stream is built. An output of up to two channels at the driver's default buffer is built
/// for that and dropped at once, never started; the driver keeps the rate.
pub(crate) fn set_driver_rate(device: &cpal::Device, rates: &[u32]) -> bool {
    use cpal::traits::DeviceTrait;
    let Ok(listed) = device.default_output_config() else { return false };
    let configs: Vec<cpal::SupportedStreamConfigRange> = device.supported_output_configs().map(|configs| configs.collect()).unwrap_or_default();
    let Some(rate) = rates.iter().copied().find(|r| configs.iter().any(|c| c.contains_rate(*r))) else { return false };
    if listed.sample_rate() == rate {
        return false;
    }
    let config = cpal::StreamConfig { channels: listed.channels().min(2), sample_rate: rate, buffer_size: cpal::BufferSize::Default };
    // Never started, so the callback never runs; dropped, it hands the driver back.
    let built = device.build_output_stream_raw(config, listed.sample_format(), |_: &mut cpal::Data, _: &cpal::OutputCallbackInfo| {}, |_| {}, None);
    match built {
        Ok(_) => log::info!("audio driver set from {} Hz to {rate} Hz before the input opens", listed.sample_rate()),
        // The rate is set before the buffers are made, so it may have taken even so.
        Err(e) => log::info!("audio driver: setting {rate} Hz before the input opens: {e}"),
    }
    true
}

/// Pick the output configuration for the first requested rate the device offers (the configured
/// rate first, then the session rate), preferring the best sample format and then the most
/// channels from stereo up to `want_ch`. `None` when the device offers none of the requested
/// rates in a usable format within that width; the caller then tries a wider configuration
/// ([`pick_wider_output_config`]), and else the device's default output configuration, which
/// the mix resamples to the session rate.
pub(crate) fn pick_output_config(
    configs: &[cpal::SupportedStreamConfigRange],
    rates: &[u32],
    want_ch: u16,
) -> Option<(cpal::StreamConfig, cpal::SupportedBufferSize, cpal::SampleFormat)> {
    for &rate in rates {
        let mut best: Option<(cpal::StreamConfig, cpal::SupportedBufferSize, cpal::SampleFormat, usize, u16)> = None;
        for c in configs {
            let Some(rank) = devices::format_rank(c.sample_format()) else { continue };
            if !c.contains_rate(rate) || c.channels() < 2 || c.channels() > want_ch {
                continue;
            }
            let Some(config) = c.try_with_sample_rate(rate) else { continue };
            // Better: a preferred format first, then more channels (ties keep the earlier range).
            let better = (rank, std::cmp::Reverse(c.channels()));
            if best.as_ref().is_none_or(|x| better < (x.3, std::cmp::Reverse(x.4))) {
                best = Some((config.config(), *c.buffer_size(), c.sample_format(), rank, c.channels()));
            }
        }
        if let Some((config, buffers, format, _, _)) = best {
            return Some((config, buffers, format));
        }
    }
    None
}

/// The output configuration for the first requested rate the device offers with more channels
/// than the mix, when [`pick_output_config`] finds none within the mix's width: the fewest such
/// channels, then the best sample format. Some multichannel interfaces offer only their full
/// width (an RME Fireface UFX on Core Audio lists one 30-channel configuration). Their default
/// configuration is the rate they happen to run at, so falling back to it ignores the chosen
/// rate, and an input opened at the chosen rate then switches the device and ends the output.
pub(crate) fn pick_wider_output_config(
    configs: &[cpal::SupportedStreamConfigRange],
    rates: &[u32],
) -> Option<(cpal::StreamConfig, cpal::SupportedBufferSize, cpal::SampleFormat)> {
    rates.iter().find_map(|&rate| {
        configs
            .iter()
            .filter(|c| c.channels() >= 2 && c.contains_rate(rate))
            .filter_map(|c| Some((devices::format_rank(c.sample_format())?, c)))
            .min_by_key(|(rank, c)| (c.channels(), *rank))
            .and_then(|(_, c)| c.try_with_sample_rate(rate).map(|config| (config.config(), *c.buffer_size(), c.sample_format())))
    })
}
