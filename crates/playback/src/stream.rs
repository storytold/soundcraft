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
    #[cfg(target_os = "windows")]
    pub(crate) wasapi_recovery: Option<crate::stream_recovery::Recovery>,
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
    graph: impl RenderGraph + Send + 'static,
    out: &Output,
    begin: impl FnMut(usize) + Send + 'static,
) -> Result<cpal::Stream, cpal::Error> {
    match format {
        cpal::SampleFormat::I32 => build_output::<i32>(device, config, graph, out, begin),
        cpal::SampleFormat::I24 => build_output::<cpal::I24>(device, config, graph, out, begin),
        cpal::SampleFormat::I16 => build_output::<i16>(device, config, graph, out, begin),
        _ => build_output::<f32>(device, config, graph, out, begin),
    }
}

/// What an output stream's callback renders from.
pub(crate) trait RenderGraph {
    /// Draw with the audio state. `false` when this stream has none to draw with: it plays silence.
    fn render(&mut self, draw: impl FnOnce(&mut AudioState)) -> bool;
    /// A callback at `_now` reported a usable presentation time (`_valid`), or none.
    #[cfg(target_os = "windows")]
    fn report(&self, _now: std::time::Instant, _valid: bool) {}
}

impl RenderGraph for ReturnedOnDrop {
    fn render(&mut self, draw: impl FnOnce(&mut AudioState)) -> bool {
        let Some(state) = self.state() else { return false };
        draw(state);
        true
    }
}

impl RenderGraph for Source {
    fn render(&mut self, draw: impl FnOnce(&mut AudioState)) -> bool {
        let Some(mut access) = self.access() else { return false };
        let Some(state) = access.state() else { return false };
        draw(state);
        true
    }
}

/// The output stream: the mix renders f32 into a scratch buffer allocated here (so the callback
/// never allocates), converted to the device's sample type. Each callback is timed for the load
/// meter. `begin` is told each callback's frame count first.
pub(crate) fn build_output<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mut graph: impl RenderGraph + Send + 'static,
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
    // A stream that only probes a device doesn't have the state: it opens as the one before it did, with as many channels.
    graph.render(|state| state.set_outputs(width, frame));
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
    device.build_output_stream(
        config,
        move |data: &mut [T], info: &cpal::OutputCallbackInfo| {
            mark_audio_thread();
            #[cfg(all(windows, feature = "asio"))]
            if asio {
                failed.asio_frames.fetch_add((data.len() / frame) as u64, Ordering::Relaxed);
            }
            begin(data.len() / frame);
            #[cfg(not(target_arch = "wasm32"))]
            priority.ask(data.len() / frame, hz);
            let report = crate::latency::output_report(info);
            #[cfg(not(target_arch = "wasm32"))]
            let started = std::time::Instant::now();
            // When this buffer is heard, for the external MIDI outputs' presentation timeline.
            // It keeps every host's report, WASAPI's too: without one, compensated MIDI output
            // would go out uncompensated (`compensation` in the UI's `midi_sync`).
            #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
            let now = std::time::Instant::now();
            #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
            let mut timing = stream_lead.observe(now, report);
            let frames = data.len() / frame;
            #[cfg(target_os = "windows")]
            graph.report(now, !timing.clamped);
            let rendered = graph.render(|state| {
                guard.output_latency.observe(crate::latency::report_of(host, report), frames, hz);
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
                    share(s, width, out, frame, &feeds);
                }
            });
            if !rendered {
                // Not the stream that plays (or one opened in place of a slow one, which never waits on the
                // retiring callback, see [`Source::access`]): it plays silence for that block and counts
                // for no meter either.
                data.fill(T::EQUILIBRIUM);
                return;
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
            note_reroute(&lost, &e);
            if crate::latency::rerouted(&e) {
                moved_by.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            log::warn!("audio stream error: {e}");
        },
        None,
    )
}

fn output_sample<T: cpal::SizedSample + cpal::FromSample<f32>>(sample: f32) -> T {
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

/// The output went on with another device: it is no longer known to be the one the input is on.
pub(crate) fn note_reroute(shared: &Shared, e: &cpal::Error) {
    if e.kind() == cpal::ErrorKind::DeviceChanged {
        shared.one_device.store(false, std::sync::atomic::Ordering::Relaxed);
    }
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
/// (Core Audio, where an interface's outputs are one device), every channel it offers stays
/// open, so I/O Setup paths reach their hardware outputs and edits reroute live. Elsewhere a
/// device is often one pair of an interface (WASAPI lists "Analog (3+4)" apart) or a desktop
/// output that may upmix, and only the main mix's width opens.
pub(crate) fn output_width(host: &str, main_width: u16) -> u16 {
    if host == "CoreAudio" { soundcraft_mix::MAX_HARDWARE_CHANNELS as u16 } else { main_width }
}

/// Configure `device` for output at the chosen rate (else the session rate) if possible, in the
/// best sample format it offers (f32, else 32-, 24-, or 16-bit integers), with as many channels as it
/// offers up to [`output_width`] (`want_ch`, the main mix's width, except every channel up to the
/// hardware path limit on Core Audio; at least stereo when available), and the chosen buffer size
/// when the device allows it. On Core Audio the wider output keeps the rate the main mix's width
/// would have opened at, so an interface that offers only its full width opens at the rate it runs
/// at (see [`pick_device_output_config`]).
pub(crate) fn output_config(
    device: &cpal::Device,
    want_rate: u32,
    want_ch: u16,
    cfg: &AudioConfig,
) -> Result<(cpal::StreamConfig, cpal::SampleFormat, String, Option<(u32, u32)>), String> {
    use cpal::traits::DeviceTrait;
    let name = devices::device_name(device).unwrap_or_else(|| "Audio device".into());
    // Prefer a config at the chosen (else session) rate, all channels on Core Audio at the rate
    // the main mix's width would use; else the device default (we resample).
    let host = devices::host(cfg).id().name();
    let rates: Vec<u32> = cfg.sample_rate.into_iter().chain(Some(want_rate)).collect();
    let configs: Vec<cpal::SupportedStreamConfigRange> = device.supported_output_configs().map(|configs| configs.collect()).unwrap_or_default();
    let current = || device.default_output_config().ok().map(|c| c.sample_rate());
    let picked = pick_device_output_config(host, &configs, &rates, want_ch.max(2), current);
    let want_ch = output_width(host, want_ch.max(2));
    let (config, format, range) = match picked {
        Some((mut c, buffers, format)) => {
            c.buffer_size = devices::buffer_size(devices::runnable_buffer(device, cfg.buffer_size, c.sample_rate), &buffers);
            (c, format, devices::buffer_range(&buffers))
        }
        None => {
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
                devices::supported_format_config(&configs, d.sample_rate(), d.channels())
                    .or_else(|| devices::supported_format_config(&configs, want_rate, want_ch))
                    .ok_or_else(|| format!("unsupported device sample format {format:?}"))?
            };
            let mut stream_config = c.config();
            let want = devices::runnable_buffer(device, cfg.buffer_size, c.sample_rate());
            stream_config.buffer_size = devices::buffer_size(want, c.buffer_size());
            (stream_config, c.sample_format(), devices::buffer_range(c.buffer_size()))
        }
    };
    Ok((config, format, name, range))
}

/// The output configuration to open on audio system `host` (a `cpal::HostId::name()`), or `None`
/// for the device's default configuration. Where only the main mix's width opens (WASAPI, ALSA,
/// JACK, ASIO and the others), this is [`pick_output_config`] at the requested `rates`. Where
/// [`output_width`] opens every channel (Core Audio), the rate stays the one a configuration
/// within `main_width` would have used: such a configuration's rate if the device offers one at
/// a requested rate, else the rate the device runs at (`current`, read only then), which the mix
/// resamples to the session rate. So widening the output never switches the hardware rate where
/// the main mix alone would not have: an interface that lists only its full width (an RME
/// Fireface UFX on Core Audio) stays at its rate, because cpal switches the rate while it builds
/// a Core Audio stream and the device's late report of that switch then ends the new stream.
pub(crate) fn pick_device_output_config(
    host: &str,
    configs: &[cpal::SupportedStreamConfigRange],
    rates: &[u32],
    main_width: u16,
    current: impl FnOnce() -> Option<u32>,
) -> Option<(cpal::StreamConfig, cpal::SupportedBufferSize, cpal::SampleFormat)> {
    let main = pick_output_config(configs, rates, main_width);
    let width = output_width(host, main_width);
    if width == main_width {
        return main;
    }
    let rate = match main {
        Some((config, _, _)) => config.sample_rate,
        None => current()?,
    };
    pick_output_config(configs, &[rate], width)
}

/// The rate the output device `cfg` chooses runs at now (its default output configuration), or
/// `None` when the device or its configuration cannot be read. After a reset another application
/// may have set this rate: a reopen at it leaves the device alone, where opening at the session
/// rate would set it back on a system that changes the hardware rate with the stream (Core Audio).
pub(crate) fn present_output_rate(cfg: &AudioConfig) -> Option<u32> {
    use cpal::traits::DeviceTrait;
    let (mut candidates, ..) = devices::candidates(cfg, true, None);
    let device = candidates.next()?;
    device.default_output_config().ok().map(|c| c.sample_rate())
}

/// Pick the output configuration for the first requested rate the device offers (the configured
/// rate first, then the session rate), preferring the best sample format and then the most
/// channels from stereo up to `want_ch`. `None` when the device offers none of the requested
/// rates in a usable format; the caller then uses the device's default output configuration,
/// which the mix resamples to the session rate.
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
