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

/// The configurations to try opening the output with, in order: the chosen buffer size first
/// and, if the device refuses it, its default. On JACK each one twice: cpal connects a new
/// stream to the server's system ports while it builds it, and fails the build when one of them
/// went away since it listed them. A second try lists them afresh, so that passing moment does
/// not cost the output (an interface chosen in the dialog is wired after the build, and never
/// reached if the build fails).
pub(crate) fn output_attempts(config: cpal::StreamConfig, jack: bool) -> Vec<cpal::StreamConfig> {
    let mut sizes = vec![config];
    if config.buffer_size != cpal::BufferSize::Default {
        sizes.push(cpal::StreamConfig { buffer_size: cpal::BufferSize::Default, ..config });
    }
    let times = if jack { 2 } else { 1 };
    sizes.into_iter().flat_map(|config| std::iter::repeat_n(config, times)).collect()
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

/// The output device [`open_device`] picked, and how to open its stream.
pub(crate) struct Picked {
    pub(crate) host: cpal::Host,
    pub(crate) device: cpal::Device,
    pub(crate) config: cpal::StreamConfig,
    pub(crate) format: cpal::SampleFormat,
    pub(crate) name: String,
    /// The buffer range the driver reports, if it reports one.
    pub(crate) buffer_range: Option<(u32, u32)>,
    /// The JACK interface to wire the stream to once it is open (see [`wire_target`]).
    pub(crate) wired: Option<String>,
}

/// Open the output device `cfg` chooses, on the audio system it chooses (else the defaults, see
/// [`crate::host`]), at the chosen rate (else the session
/// rate) if possible, in the best sample format it offers (f32, else 32- or 16-bit integers),
/// with as many channels as it offers up to `want_ch` (at least stereo when available; on JACK
/// one per port of the chosen interface), and the chosen buffer size when the device allows it.
pub(crate) fn open_device(want_rate: u32, want_ch: u16, cfg: &AudioConfig) -> Result<Picked, String> {
    use cpal::traits::DeviceTrait;
    let host = devices::host(cfg, true);
    let output = crate::host::interface_id(crate::host::Direction::Output, &host, cfg.output.as_deref());
    let device = devices::device(&host, output.as_deref(), true).ok_or_else(|| "no output device".to_string())?;
    let name = devices::device_name(&device).unwrap_or_else(|| "Audio device".into());
    // Prefer a config at the chosen (else session) rate; else the device default (we resample).
    let want_ch = want_ch.max(2);
    let rates: Vec<u32> = cfg.sample_rate.into_iter().chain(Some(want_rate)).collect();
    let configs: Vec<cpal::SupportedStreamConfigRange> = device.supported_output_configs().map(|configs| configs.collect()).unwrap_or_default();
    // On JACK with an interface chosen: as many channels as the interface has ports (up to what
    // the session plays), so a one-port interface gets a mono stream the mix folds into.
    let ports = crate::host::group_ports(crate::host::Direction::Output, &host, output.as_deref());
    let wired = wire_target(output.as_deref(), ports).map(str::to_string);
    // On JACK's default output, one port gets a mono stream too: a stereo one would lose its
    // right side.
    let default_ports = if wired.is_none() { crate::host::default_ports(crate::host::Direction::Output, &host) } else { None };
    let name = crate::host::stream_name(name, wired.as_deref(), default_ports);
    let grouped = ports.or(default_ports.filter(|n| *n == 1)).and_then(|ports| {
        let rates: Vec<u32> = rates.iter().copied().chain(device.default_output_config().ok().map(|d| d.sample_rate())).collect();
        devices::port_group_config(&configs, &rates, ports.min(want_ch))
    });
    let picked = grouped.map(|c| (c.config(), *c.buffer_size(), c.sample_format())).or_else(|| pick_output_config(&configs, &rates, want_ch));
    let (config, format, buffer_range) = match picked {
        Some((mut c, buffers, format)) => {
            c.buffer_size = devices::buffer_size(devices::runnable_buffer(&device, cfg.buffer_size, c.sample_rate), &buffers);
            (c, format, devices::buffer_range(&buffers))
        }
        None => {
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
                devices::supported_format_config(&configs, d.sample_rate(), d.channels())
                    .or_else(|| devices::supported_format_config(&configs, want_rate, want_ch))
                    .ok_or_else(|| format!("unsupported device sample format {format:?}"))?
            };
            let mut stream_config = c.config();
            let want = devices::runnable_buffer(&device, cfg.buffer_size, c.sample_rate());
            stream_config.buffer_size = devices::buffer_size(want, c.buffer_size());
            (stream_config, c.sample_format(), devices::buffer_range(c.buffer_size()))
        }
    };
    Ok(Picked { host, device, config, format, name, buffer_range, wired })
}

/// The output a stream is wired to once it is open (see [`crate::host::wire_stream`]): the chosen
/// one while it has `ports`. One that was already gone when the device was picked is not wired:
/// the stream opened on the default output instead (see [`devices::device`]), and wiring it to
/// ports that are not there would fail and cost that output too. An interface that goes away
/// after this still fails the wiring.
pub(crate) fn wire_target(chosen: Option<&str>, ports: Option<u16>) -> Option<&str> {
    chosen.filter(|_| ports.is_some())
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
