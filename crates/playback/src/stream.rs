#[cfg(all(windows, feature = "asio"))]
use super::Ordering;
use super::callback::{Cycle, Fault, guarded_block};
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
    #[cfg(all(windows, feature = "asio"))]
    pub(crate) recovery: Option<crate::asio_recovery::native::Recovery>,
    pub(crate) stream: cpal::Stream,
    pub(crate) tx: Sender<Cmd>,
    pub(crate) grx: Receiver<Vec<Box<dyn Plugin>>>,
    pub(crate) fault: Arc<Fault>,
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

/// [`build_output`] in the device's sample `format`.
pub(crate) fn build_format(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    format: cpal::SampleFormat,
    fault: &Arc<Fault>,
    shared: &Arc<Shared>,
    begin: impl FnMut(usize) + Send + 'static,
    render: impl FnMut(&mut [f32], usize, Cycle) + Send + 'static,
) -> Result<cpal::Stream, cpal::Error> {
    match format {
        cpal::SampleFormat::I32 => build_output::<i32>(device, config, fault, shared, begin, render),
        cpal::SampleFormat::I24 => build_output::<cpal::I24>(device, config, fault, shared, begin, render),
        cpal::SampleFormat::I16 => build_output::<i16>(device, config, fault, shared, begin, render),
        _ => build_output::<f32>(device, config, fault, shared, begin, render),
    }
}

/// The output stream: `render` fills f32 into a scratch buffer allocated here (so the callback
/// never allocates), converted to the device's sample type, told which device cycle (and which
/// part of it) it fills. `begin` is told each callback's frame count first.
pub(crate) fn build_output<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    fault: &Arc<Fault>,
    shared: &Arc<Shared>,
    mut begin: impl FnMut(usize) + Send + 'static,
    mut render: impl FnMut(&mut [f32], usize, Cycle) + Send + 'static,
) -> Result<cpal::Stream, cpal::Error>
where
    T: cpal::SizedSample + cpal::FromSample<f32>,
{
    use cpal::traits::DeviceTrait;
    let channels = usize::from(config.channels);
    let frame = channels.max(1);
    let mut scratch = vec![0.0f32; 8192 * frame];
    let chunk = scratch.len();
    let (failed, guard, gone, lost) = (Arc::clone(fault), Arc::clone(shared), Arc::clone(fault), Arc::clone(shared));
    let device_latency = crate::latency::coreaudio_device_latency(device, false, config.sample_rate);
    let shared_clock = crate::latency::clock_usable(crate::latency::device_shares_stream_clock(device), device_latency);
    // Set by the error callback when cpal moves the stream to another default device.
    let moved = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let moved_by = Arc::clone(&moved);
    // A late error from a stream built before this one on the same player (an attempt at another
    // buffer size, or the stream the idle ASIO recovery replaced) must not mark this one's latency
    // lost, nor this one's a later stream's: each stream has a generation of its own.
    let generation = shared.output_latency.next_stream();
    #[cfg(not(target_arch = "wasm32"))]
    let rate = f64::from(config.sample_rate);
    #[cfg(all(windows, feature = "asio"))]
    let asio = device.id().is_ok_and(|id| id.host() == cpal::HostId::Asio);
    device.build_output_stream(
        config,
        move |data: &mut [T], info: &cpal::OutputCallbackInfo| {
            mark_audio_thread();
            #[cfg(not(target_arch = "wasm32"))]
            let started = std::time::Instant::now();
            #[cfg(all(windows, feature = "asio"))]
            if asio {
                failed.asio_frames.fetch_add((data.len() / frame) as u64, Ordering::Relaxed);
            }
            begin(data.len() / frame);
            guard.output_latency.observe(crate::latency::output_report(info));
            // `std::time::Instant::now` panics on wasm32-unknown-unknown (WebAudio): there the
            // callback is not timed, so no heard moment is stamped and takes are placed by the
            // record offset alone.
            #[cfg(not(target_arch = "wasm32"))]
            let at = Some(std::time::Instant::now());
            #[cfg(target_arch = "wasm32")]
            let at = None;
            let clock = crate::latency::clock_still_usable(shared_clock, device_latency, moved.load(std::sync::atomic::Ordering::Relaxed));
            let cycle = Cycle { at, playback_clock: crate::latency::playback_clock(info, device_latency, clock), chunk_offset: 0 };
            for (index, out) in data.chunks_mut(chunk).enumerate() {
                let cycle = Cycle { chunk_offset: index * (chunk / frame), ..cycle };
                let Some(s) = scratch.get_mut(..out.len()) else { return };
                guarded_block(&failed, &guard, s, |d| render(d, channels, cycle));
                for (o, x) in out.iter_mut().zip(s.iter()) {
                    *o = output_sample(*x);
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            failed.note_callback(started.elapsed(), data.len() / frame, rate);
        },
        // cpal may call this on the audio thread (on ALSA in a loop while the device stays
        // broken): marked, so the logger hands the record off instead of writing it.
        move |e: cpal::Error| {
            mark_audio_thread();
            // cpal 0.18 uses one error type for every operation. A device that went away, or a
            // stream that must be rebuilt (`StreamInvalidated`), stops playback: a reset on a
            // device still present is reopened automatically, a lost device waits for Reconnect;
            // a rerouted default device (`DeviceChanged`) keeps playing on the new route (with no
            // stream-clock time where that used the former device's latency, see
            // `latency::clock_still_usable`), and an xrun is transient, so neither counts as
            // losing the stream.
            gone.note_stream_error(&e);
            if devices::stream_lost(&e) {
                lost.output_latency.lose_from(generation);
            }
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

/// Open the output device `cfg` chooses (else the default) at the chosen rate (else the session
/// rate) if possible, in the best sample format it offers (f32, else 32-, 24-, or 16-bit integers),
/// with as many channels as it offers up to `want_ch` (at least stereo when available), and the
/// chosen buffer size when the device allows it. `found` is the output device when the caller
/// already looked it up (see [`devices::open_in_order`]).
pub(crate) fn open_device(
    want_rate: u32,
    want_ch: u16,
    cfg: &AudioConfig,
    found: Option<&cpal::Device>,
) -> Result<(cpal::Device, cpal::StreamConfig, cpal::SampleFormat, String, Option<(u32, u32)>), String> {
    use cpal::traits::DeviceTrait;
    let device = match found {
        Some(d) => d.clone(),
        None => devices::device(&devices::host(cfg), cfg.output.as_deref(), true).ok_or_else(|| "no output device".to_string())?,
    };
    let name = devices::device_name(&device).unwrap_or_else(|| "Audio device".into());
    // Prefer a config at the chosen (else session) rate; else the device default (we resample).
    let want_ch = want_ch.max(2);
    let rates: Vec<u32> = cfg.sample_rate.into_iter().chain(Some(want_rate)).collect();
    let configs: Vec<cpal::SupportedStreamConfigRange> = device.supported_output_configs().map(|configs| configs.collect()).unwrap_or_default();
    let (config, format, range) = match pick_output_config(&configs, &rates, want_ch) {
        Some((mut c, buffers, format)) => {
            c.buffer_size = devices::buffer_size(cfg.buffer_size, &buffers);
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
            stream_config.buffer_size = devices::buffer_size(cfg.buffer_size, c.buffer_size());
            (stream_config, c.sample_format(), devices::buffer_range(c.buffer_size()))
        }
    };
    Ok((device, config, format, name, range))
}

/// Bring the driver of `device` to the first of `rates` it offers when the device was listed at
/// another rate, and say whether it tried (the caller then lists the devices again). Used on ASIO
/// only: cpal's ASIO host keeps the channel counts and buffer range a driver reported when it was
/// listed, and sets a new rate only when a stream is built. An output of up to two channels at the
/// driver's default buffer is built for that and dropped at once, never started; the driver keeps
/// the rate. An RME Fireface UFX on its own driver on Windows 11, listed again at 96 kHz after a
/// rate set this way, reports 22 inputs and outputs and 512..=512 frames, against 30 and 256..=256
/// at 48 kHz.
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
