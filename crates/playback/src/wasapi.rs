//! WASAPI exclusive mode (Windows), through `soundcraft-wasapi-host`: the endpoint behind a cpal
//! device, what Windows says about its formats, and the exclusive output stream.

use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};

use soundcraft_dsp::Plugin;
use soundcraft_model::Session;
use soundcraft_wasapi_host::{StreamError, WaveFormat, Width};

use crate::callback::{AudioState, Fault, Side};
use crate::devices::{self, WasapiMode};
use crate::record::InputInfo;
use crate::{AudioConfig, Cmd, OutputStream, Player, Shared};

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

/// The player on the output endpoint `cfg` chooses, opened in WASAPI exclusive mode as wide as the
/// main output plays (the fewest channels the driver takes that hold it; `cfg`'s rate, else the
/// session's, first) at `cfg`'s buffer size (the period; see `soundcraft_wasapi_host::period`). The player reports the buffer the stream really
/// runs at, so a buffer the driver raised gets the Playback Engine's note. When the device
/// refuses, or the chosen device is missing, the player runs the silent clock and `open_error`
/// says why; it never falls back to shared mode or to the default device.
pub(crate) fn open_player(
    host: &cpal::Host,
    shared: Arc<Shared>,
    session: &Arc<Session>,
    cfg: &AudioConfig,
    new_side: impl Fn(Receiver<Vec<Box<dyn Plugin>>>) -> Mutex<Side>,
) -> Player {
    let rate = cfg.sample_rate.unwrap_or_else(|| session.sample_rate.hz());
    let (tx, rx) = channel();
    let (gtx, grx) = channel();
    let fault = Arc::new(Fault::default());
    // Only the chosen device: a missing one is not replaced by the default (see `devices::choose`).
    let opened = match devices::chosen_device(host, cfg.output.as_deref(), true, true) {
        Ok(Some(device)) => open_stream(&device, (rate, cfg.buffer_size), (rx, gtx), &shared, session, &fault),
        Ok(None) => Err("no output device".to_string()),
        Err(e) => Err(e),
    };
    match opened {
        Ok((stream, name)) => {
            let (f, frames, pace) = (stream.format(), stream.buffer_frames(), stream.pace_note());
            let chosen = cfg.buffer_size.map_or("default".to_string(), |n| n.to_string());
            log::info!(
                "audio device: {name} @ {} Hz, {} ch, {}, WASAPI exclusive, buffer {chosen} (runs at {frames})",
                f.rate,
                f.channels,
                f.sample.describe()
            );
            Player {
                shared,
                fault,
                watch: Mutex::new(None),
                tx,
                side: new_side(grx),
                _stream: Some(OutputStream::Exclusive { _stream: stream }),
                device_name: name,
                device_rate: f.rate,
                device_channels: f.channels,
                // The buffer asked for and the one the stream runs at: when the driver raised it
                // (the minimum period, a refused period), the Playback Engine says so.
                device_buffer: cfg.buffer_size,
                // Exclusive mode has no upper limit to report: the minimum and default periods
                // are logged at the open.
                device_buffer_range: None,
                device_buffer_running: Some(frames),
                silent: false,
                wasapi_mode: Some(WasapiMode::Exclusive),
                open_error: None,
                // The output did not keep up at the period it first opened at (#1963).
                exclusive_pace: pace.map(|n| crate::PaceNote {
                    slow_frames: n.slow_frames,
                    event_interval_hns: n.event_interval_hns,
                    ratio: n.ratio,
                    running: n.running,
                    keeps_up: n.keeps_up,
                }),
            }
        }
        Err(e) => {
            log::warn!("WASAPI exclusive output: {e}; using a silent clock");
            let (tx, rx) = channel();
            let (gtx, grx) = channel();
            let mut p = Player::silent_clock_with(shared, tx, rx, Arc::clone(session), new_side(grx), gtx);
            p.wasapi_mode = Some(WasapiMode::Exclusive);
            p.open_error = Some(e);
            p
        }
    }
}

/// Open `device` exclusively at `rate` and `buffer` frames; the stream thread builds the callback
/// state for the format it opened at.
fn open_stream(
    device: &cpal::Device,
    (rate, buffer): (u32, Option<u32>),
    (rx, gtx): (Receiver<Cmd>, std::sync::mpsc::Sender<Vec<Box<dyn Plugin>>>),
    shared: &Arc<Shared>,
    session: &Arc<Session>,
    fault: &Arc<Fault>,
) -> Result<(soundcraft_wasapi_host::Stream, String), String> {
    let name = devices::device_name(device).unwrap_or_else(|| "Audio device".into());
    let id = endpoint_id(device)?;
    let (sh, sess, failed, gone) = (Arc::clone(shared), Arc::clone(session), Arc::clone(fault), Arc::clone(fault));
    // As wide as the mix plays (the main output's channels, at least stereo), as the shared-mode
    // output opens: the callback writes only those, so wider would only take more of the driver.
    let width = Width::Fewest(u16::try_from(soundcraft_mix::main_channels(session)).unwrap_or(2).max(2));
    let make = move |f: &WaveFormat| {
        let state = AudioState::new(rx, Arc::clone(&sh), sess, f64::from(f.rate), gtx);
        crate::callback::render_callback(state, failed, f64::from(f.rate))
    };
    let on_error = move |e: StreamError| {
        // The stream thread has ended: only a reconnect brings the output back.
        gone.gone.store(true, Ordering::Relaxed);
        log::warn!("audio stream error: {} (device gone: {})", e.message, e.gone);
    };
    let req = soundcraft_wasapi_host::Request::exclusive(Some(rate), buffer).with_width(width);
    let stream = soundcraft_wasapi_host::open_render(&id, req, make, on_error).map_err(|e| e.to_string())?;
    Ok((stream, name))
}
