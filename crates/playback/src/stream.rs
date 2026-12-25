use super::callback::{AudioState, Fault, guarded_block};
use super::load::{LoadMeter, LoadWindow};
use super::{Arc, AudioConfig, Cmd, Plugin, Receiver, Sender, Shared, devices, mark_audio_thread};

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
    back: Sender<AudioState>,
}

impl ReturnedOnDrop {
    pub(crate) fn new(state: AudioState, back: Sender<AudioState>) -> ReturnedOnDrop {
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
/// built, on Core Audio only (`os` is a `std::env::consts::OS` value; see the #1749 review). cpal
/// switches the rate while it builds a Core Audio stream, and the device can report the switch only
/// once that stream listens for rate changes; the stream then ends ("Device sample rate changed")
/// right after it opened. So `build` opens a throwaway stream at `target` whose error callback
/// signals on the sender it is given, and this waits for that late report (or `wait`) before
/// dropping it. WASAPI shared mode and ALSA send no such report, so on any `os` but `"macos"` this
/// returns at once without reading the device's rate (`current`) or building anything: a settle
/// there would only wait out `wait` on the UI thread. `build(device_buffer, report)` builds the
/// throwaway with the chosen buffer size, or the device's own when `device_buffer`: cpal sets the
/// rate before the buffer size, so a throwaway refused for the chosen buffer can still have
/// switched the device, and one at the device's buffer then takes the report (#1749 review).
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
    let Some(stream) = build(false, report.clone()).or_else(|| build(true, report)) else { return false };
    let _ = reported.recv_timeout(wait);
    drop(stream);
    true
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

/// What an output stream's callback shares with the player.
pub(crate) struct Output<'a> {
    pub(crate) channels: usize,
    /// Device frames per second.
    pub(crate) rate: f64,
    pub(crate) fault: &'a Arc<Fault>,
    pub(crate) shared: &'a Arc<Shared>,
    pub(crate) load: &'a Arc<LoadMeter>,
}

/// The output stream: the mix renders f32 into a scratch buffer allocated here (so the callback
/// never allocates), converted to the device's sample type. Each callback is timed for the load
/// meter.
pub(crate) fn build_output<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mut state: ReturnedOnDrop,
    out: &Output,
) -> Result<cpal::Stream, cpal::Error>
where
    T: cpal::SizedSample + cpal::FromSample<f32>,
{
    use cpal::traits::DeviceTrait;
    let (channels, rate) = (out.channels, out.rate);
    let frame = channels.max(1);
    if let Some(state) = state.state() {
        state.set_hardware_channels(frame);
    }
    let mut scratch = vec![0.0f32; 8192 * frame];
    let chunk = scratch.len();
    let (failed, guard, gone, lost) = (Arc::clone(out.fault), Arc::clone(out.shared), Arc::clone(out.fault), Arc::clone(out.shared));
    let meter = Arc::clone(out.load);
    let xruns = Arc::clone(out.load);
    let mut window = LoadWindow::default();
    let host = device.id().ok().map(|id| id.host().name());
    let hz = config.sample_rate;
    device.build_output_stream(
        config,
        move |data: &mut [T], info: &cpal::OutputCallbackInfo| {
            mark_audio_thread();
            guard.output_latency.observe(crate::latency::report_of(host, crate::latency::output_report(info)), data.len() / frame, hz);
            let Some(state) = state.state() else { return };
            #[cfg(not(target_arch = "wasm32"))]
            let started = std::time::Instant::now();
            for out in data.chunks_mut(chunk) {
                let Some(s) = scratch.get_mut(..out.len()) else { return };
                guarded_block(&failed, &guard, s, |d| state.fill(d, channels));
                for (o, x) in out.iter_mut().zip(s.iter()) {
                    *o = T::from_sample(*x);
                }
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
            // cpal 0.18 uses one error type for every operation. A device that went away, or a
            // stream that must be rebuilt (`StreamInvalidated`), stops playback until the user
            // reconnects; a rerouted default device (`DeviceChanged`) keeps playing on the new
            // route, and an xrun is transient, so neither counts as losing the stream.
            if gone.note_stream_error(&e) {
                xruns.note_xrun();
            }
            if devices::stream_lost(&e) {
                lost.output_latency.lose();
            }
            log::warn!("audio stream error: {e}");
        },
        None,
    )
}

/// One way to open the output: a stream configuration, the sample format it carries, whether it
/// is the device's default configuration rather than one picked for the chosen rate, and the
/// buffer range the driver reports for that configuration, when it reports one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct OutputAttempt {
    pub(crate) config: cpal::StreamConfig,
    pub(crate) format: cpal::SampleFormat,
    pub(crate) default: bool,
    pub(crate) buffer_range: Option<(u32, u32)>,
}

/// A stream configuration, its sample format and the driver's buffer range for it.
pub(crate) type OutputConfig = (cpal::StreamConfig, cpal::SampleFormat, Option<(u32, u32)>);

/// The configurations to try, in order: the one picked for the chosen rate, with the chosen
/// buffer size and then the device's buffer size; then the device's default configuration the
/// same two ways. The default comes last so a device that refuses the picked rate (or does not
/// settle at it in time) still plays, resampled, instead of leaving the player on its silent
/// clock. A configuration already in the list is not tried twice.
pub(crate) fn output_attempts(picked: Option<OutputConfig>, default: Option<OutputConfig>) -> Vec<OutputAttempt> {
    let mut attempts: Vec<OutputAttempt> = Vec::new();
    let candidates = picked.map(|p| (p, false)).into_iter().chain(default.map(|d| (d, true)));
    for ((config, format, buffer_range), default) in candidates {
        for config in [config, cpal::StreamConfig { buffer_size: cpal::BufferSize::Default, ..config }] {
            if !attempts.iter().any(|a| a.config == config && a.format == format) {
                attempts.push(OutputAttempt { config, format, default, buffer_range });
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
/// (Core Audio, where an interface's outputs are one device), every channel it offers stays
/// open, so I/O Setup paths reach their hardware outputs and edits reroute live. Elsewhere a
/// device is often one pair of an interface (WASAPI lists "Analog (3+4)" apart) or a desktop
/// output that may upmix, and only the main mix's width opens.
pub(crate) fn output_width(host: &str, main_width: u16) -> u16 {
    if host == "CoreAudio" { soundcraft_mix::MAX_HARDWARE_CHANNELS as u16 } else { main_width }
}

/// Configure `device` for output: its name and the configurations to try ([`output_attempts`]).
/// The first is at the chosen rate (else the session rate) if the device offers it, in the best
/// sample format it offers (f32, else 32- or 16-bit integers), with as many channels as it offers
/// up to [`output_width`] (at least stereo), or else the fewest channels above it (the extra channels
/// stay silent), and the chosen buffer size when the device allows it. The device's default
/// configuration (the mix resamples to it) follows, and is the only one when the device offers
/// none of the requested rates. Each carries the buffer range the driver reports for it.
pub(crate) fn output_config(device: &cpal::Device, want_rate: u32, want_ch: u16, cfg: &AudioConfig) -> Result<(Vec<OutputAttempt>, String), String> {
    use cpal::traits::DeviceTrait;
    let name = devices::device_name(device).unwrap_or_else(|| "Audio device".into());
    // Prefer a config at the chosen (else session) rate: up to the width to open, else wider; then
    // the device default (we resample).
    let want_ch = output_width(devices::host(cfg).id().name(), want_ch.max(2));
    let rates: Vec<u32> = cfg.sample_rate.into_iter().chain(Some(want_rate)).collect();
    let configs: Vec<cpal::SupportedStreamConfigRange> = device.supported_output_configs().map(|configs| configs.collect()).unwrap_or_default();
    let picked =
        pick_output_config(&configs, &rates, want_ch).or_else(|| pick_wider_output_config(&configs, &rates)).map(|(mut c, buffers, format)| {
            c.buffer_size = devices::buffer_size(devices::runnable_buffer(device, cfg.buffer_size, c.sample_rate), &buffers);
            (c, format, devices::buffer_range(&buffers))
        });
    let default = match default_output_config(device, &configs, want_rate, want_ch, cfg) {
        Ok(d) => Some(d),
        // Without a picked config the default is all there is, so its error is the device's.
        Err(e) if picked.is_none() => return Err(e),
        Err(e) => {
            log::debug!("no default output configuration to fall back to: {e}");
            None
        }
    };
    Ok((output_attempts(picked, default), name))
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
    // cpal 0.18's default can name a format these callbacks do not decode (I24, F64);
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
