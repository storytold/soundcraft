//! WASAPI exclusive mode (Windows), through `soundcraft-wasapi-host`: the endpoint behind a cpal
//! device, what Windows says about its formats, and the exclusive output stream.

use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver, channel};
use std::sync::{Arc, Mutex};

use soundcraft_dsp::Plugin;
use soundcraft_model::Session;
use soundcraft_wasapi_host::{StreamError, WaveFormat, Width};

use crate::callback::{AudioState, Fault};
use crate::devices::{self, WasapiMode};
use crate::record::InputInfo;
use crate::{AudioConfig, Cmd, Held, OpenOutput, ReturnedOnDrop, Shared, Tried, load};

/// The WASAPI endpoint ID of a cpal device (`IMMDevice::GetId`).
pub(crate) fn endpoint_id(device: &cpal::Device) -> Result<String, String> {
    use cpal::traits::DeviceTrait;
    device.id().map(|d| d.id().to_owned()).map_err(|e| format!("cannot read the device's endpoint ID: {e}"))
}

/// Fill in the endpoint's device format and the shared-mode mix format, and whether they differ.
pub(crate) fn read_formats(device: &cpal::Device, input: &mut InputInfo) {
    let formats = endpoint_id(device).and_then(|id| soundcraft_wasapi_host::endpoint_formats(&id).map_err(|e| e.to_string()));
    match formats {
        Ok(f) => {
            input.device_format = f.device.map(|d| d.describe());
            input.mix_format = f.mix.map(|m| m.describe());
            input.formats_differ = f.mismatched();
        }
        Err(e) => log::warn!("cannot read the WASAPI formats of the input: {e}"),
    }
}

/// Open the output endpoint `cfg` chooses in WASAPI exclusive mode as wide as the main output
/// plays (the fewest channels the driver takes that hold it; `cfg`'s rate, else the session's,
/// first) at `cfg`'s buffer size (the period; see `soundcraft_wasapi_host::period`). The player
/// reports the buffer the stream really runs at, so a buffer the driver raised gets the Playback
/// Engine's note. When the device refuses, or the chosen device is missing, returns
/// `Tried::ExclusiveFailed` so the player runs the silent clock and `open_error` says why; it never
/// falls back to shared mode or to the default device.
pub(crate) fn try_output(host: &cpal::Host, shared: Arc<Shared>, session: &Arc<Session>, cfg: &AudioConfig) -> Tried {
    let rate = cfg.sample_rate.unwrap_or_else(|| session.sample_rate.hz());
    let (tx, rx) = channel();
    let (gtx, grx) = channel();
    let (back, returned) = mpsc::channel();
    let fault = Arc::new(Fault::default());
    let load = Arc::new(load::LoadMeter::new(Some("WASAPI")));
    // Only the chosen device: a missing one is not replaced by the default (see `devices::choose`).
    let opened = match devices::exclusive_device(host, cfg.output.as_deref(), true) {
        Ok(Some(device)) => open_stream(&device, (rate, cfg.buffer_size), (rx, gtx, back), &shared, session, &fault),
        Ok(None) => Err("no output device".to_string()),
        Err(e) => Err(e),
    };
    match opened {
        Ok((stream, name, id)) => {
            let (f, frames, pace) = (stream.format(), stream.buffer_frames(), stream.pace_note());
            let chosen = cfg.buffer_size.map_or("default".to_string(), |n| n.to_string());
            log::info!(
                "audio device: {name} @ {} Hz, {} ch, {}, WASAPI exclusive, buffer {chosen} (runs at {frames})",
                f.rate,
                f.channels,
                f.sample.describe()
            );
            let stream = Arc::new(stream);
            let counter = Arc::clone(&stream);
            let skipped_passes = Some(Arc::new(move |take: bool| if take { counter.take_buffer_errors() } else { counter.buffer_errors() })
                as Arc<dyn Fn(bool) -> u64 + Send + Sync>);
            let stream: Held = Box::new(stream);
            let config = cpal::StreamConfig {
                channels: f.channels,
                sample_rate: f.rate,
                buffer_size: cfg.buffer_size.map_or(cpal::BufferSize::Default, cpal::BufferSize::Fixed),
            };
            Tried::Opened(Box::new(OpenOutput {
                shared,
                stream,
                returned,
                tx,
                grx,
                fault,
                load,
                name,
                audio_system: Some("WASAPI".to_string()),
                id,
                config,
                channel_names: Vec::new(),
                extras: crate::extra::Extras::default(),
                // Exclusive mode has no upper limit to report: the minimum and default periods
                // are logged at the open.
                buffer_range: None,
                running: Some(frames),
                wasapi_mode: Some(WasapiMode::Exclusive),
                exclusive_pace: pace.map(|n| crate::PaceNote {
                    slow_frames: n.slow_frames,
                    event_interval_hns: n.event_interval_hns,
                    ratio: n.ratio,
                    running: n.running,
                    keeps_up: n.keeps_up,
                }),
                skipped_passes,
                input: None,
                #[cfg(all(windows, feature = "asio"))]
                asio_device: None,
                #[cfg(all(windows, feature = "asio"))]
                recovery: None,
            }))
        }
        Err(e) => {
            log::warn!("WASAPI exclusive output: {e}; using a silent clock");
            Tried::ExclusiveFailed(e)
        }
    }
}

/// Open `device` exclusively at `rate` and `buffer` frames; the stream thread builds the callback
/// state for the format it opened at.
fn open_stream(
    device: &cpal::Device,
    (rate, buffer): (u32, Option<u32>),
    (rx, gtx, back): (Receiver<Cmd>, std::sync::mpsc::Sender<Vec<Box<dyn Plugin>>>, std::sync::mpsc::Sender<AudioState>),
    shared: &Arc<Shared>,
    session: &Arc<Session>,
    fault: &Arc<Fault>,
) -> Result<(soundcraft_wasapi_host::Stream, String, String), String> {
    let name = devices::device_name(device).unwrap_or_else(|| "Audio device".into());
    let id = devices::device_id(device);
    let endpoint = endpoint_id(device)?;
    let (sh, sess, failed, gone) = (Arc::clone(shared), Arc::clone(session), Arc::clone(fault), Arc::clone(fault));
    // As wide as the mix plays (the main output's channels, at least stereo), as the shared-mode
    // output opens: the callback writes only those, so wider would only take more of the driver.
    let width = Width::Fewest(u16::try_from(soundcraft_mix::main_channels(session)).unwrap_or(2).max(2));
    let make = move |f: &WaveFormat| {
        let state = ReturnedOnDrop::new(AudioState::new(rx, Arc::clone(&sh), sess, f64::from(f.rate), gtx), back);
        let shared = Arc::clone(&sh);
        let state = Mutex::new(state);
        move |out: &mut [f32], channels: usize| {
            crate::mark_audio_thread();
            let started = std::time::Instant::now();
            let channels = channels.max(1);
            let mut guard = state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(st) = guard.state() {
                crate::callback::guarded_block(&failed, &shared, out, |d| st.fill(d, channels));
            }
            failed.note_callback(started.elapsed(), out.len() / channels, f64::from(f.rate));
        }
    };
    let on_error = move |e: StreamError| {
        // The stream thread has ended: only a reconnect brings the output back.
        gone.gone.store(true, Ordering::Relaxed);
        log::warn!("audio stream error: {} (device gone: {})", e.message, e.gone);
    };
    let req = soundcraft_wasapi_host::Request::exclusive(Some(rate), buffer).with_width(width);
    let stream = soundcraft_wasapi_host::open_render(&endpoint, req, make, on_error).map_err(|e| e.to_string())?;
    Ok((stream, name, id))
}
