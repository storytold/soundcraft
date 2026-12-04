//! SoundCraft's WASAPI exclusive-mode streams (Windows).
//!
//! cpal opens every WASAPI stream in shared mode, where Windows' audio engine converts between the
//! endpoint's device format and its own mix format. When the two differ (a 12-channel interface,
//! an endpoint at 44.1 kHz while the engine stays at 48 kHz), the engine can deliver exact digital
//! silence (#1942). Exclusive mode bypasses the engine: this crate opens a capture or render
//! endpoint with `IAudioClient` in `AUDCLNT_SHAREMODE_EXCLUSIVE`, as wide as the caller asks
//! ([`Width`]), at the session's rate where the device takes it, event-driven at the period the
//! caller's buffer asks for.
//!
//! Formats are tried in the order [`WaveFormat::exclusive_candidates`] gives: as the request's
//! [`Width`] says, the most channels the driver takes (capture: every input) or the fewest that
//! hold what the caller plays (render), whatever Windows' default format for the endpoint has.
//! The period is the
//! caller's buffer, never below the device's minimum period; a period the driver refuses is
//! followed by the next larger one up to the default ([`period::DevicePeriod::candidates`]), and
//! the stream reports the buffer it runs at. `Initialize`'s `AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED`
//! is answered by asking again with the aligned period, on a new client. Mono and stereo integer
//! PCM is offered as a `WAVEFORMATEXTENSIBLE` and then as a stand-alone `WAVEFORMATEX`, as
//! Microsoft's "Device Formats" asks; `Initialize` gets the form the driver took. A `GetBuffer`
//! with no packet (`AUDCLNT_E_BUFFER_ERROR`) skips that pass and is counted; any other failure
//! stops the stream. An exclusive render stream first plays silence until [`pace::PaceCheck`]
//! says whether it keeps up with the rate; one whose driver signals only at its
//! own, larger buffer is reopened at a period that covers it ([`PaceNote`], #1963). A refused
//! open ([`OpenError`]) says why and how to fix it; it never falls back to shared mode.
//! Capture blocks carry `GetBuffer`'s QPC position (100 ns units, the clock cpal's
//! `InputCallbackInfo` timestamps use) and its `SILENT` and `DATA_DISCONTINUITY` flags.
//!
//! Like `soundcraft-clap-host`, this is an isolated `unsafe` crate: `unsafe` is denied crate-wide
//! and allowed only in the private `ffi` module (the COM calls, Windows only). Every COM call runs
//! on a thread this crate starts and initialises for the multithreaded apartment, so a caller's
//! own COM apartment never matters. Off Windows only the pure [`format`] module exists.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod format;
pub mod pace;
pub mod period;

#[cfg(windows)]
#[allow(unsafe_code)]
mod ffi;

#[cfg(windows)]
pub use ffi::{Stream, endpoint_formats, endpoints, now_100ns, open_capture, open_render, supports_exclusive};
pub use format::{Sample, WaveFormat, Width};

/// Capture or render.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    Capture,
    Render,
}

/// How a stream opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// `AUDCLNT_SHAREMODE_EXCLUSIVE` at the device format.
    Exclusive,
    /// Shared mode at the mix format, through Windows' audio engine. A diagnostic (the latency
    /// probe's comparison); SoundCraft opens shared mode through cpal.
    Shared,
    /// Shared mode at the mix format with `AUDCLNT_STREAMOPTIONS_RAW` (no effects processing).
    /// A diagnostic for drivers that refuse exclusive mode; SoundCraft itself never opens it.
    SharedRaw,
}

impl Mode {
    /// The mode as the probes print it.
    pub fn name(self) -> &'static str {
        match self {
            Mode::Exclusive => "exclusive",
            Mode::Shared => "shared",
            Mode::SharedRaw => "shared RAW",
        }
    }
}

/// What a stream asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Request {
    /// The session's rate, tried first in exclusive mode (`None`: the device format's).
    pub rate: Option<u32>,
    /// The buffer (the Playback Engine's buffer size) in frames; `None` for the device's default
    /// period. In exclusive mode it is the period asked for, raised to the device's minimum; in
    /// shared mode it is the buffer duration asked for (the engine keeps its own period).
    pub buffer_frames: Option<u32>,
    pub mode: Mode,
    /// In exclusive mode, how many channels to open ([`Width`]); shared mode opens the mix
    /// format's.
    pub width: Width,
}

impl Request {
    /// An exclusive stream at `rate` with a buffer of `buffer_frames`, with every channel the
    /// driver takes ([`Width::Most`]: what an input opens with).
    pub fn exclusive(rate: Option<u32>, buffer_frames: Option<u32>) -> Request {
        Request { rate, buffer_frames, mode: Mode::Exclusive, width: Width::Most }
    }

    /// The same request with `width`.
    pub fn with_width(self, width: Width) -> Request {
        Request { width, ..self }
    }
}

/// An active endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    /// The endpoint ID (`IMMDevice::GetId`, what cpal's `DeviceTrait::id` holds on WASAPI).
    pub id: String,
    /// Its friendly name ("Microphone (Model 12)").
    pub name: String,
}

/// What an endpoint says about its formats.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EndpointFormats {
    /// `PKEY_AudioEngine_DeviceFormat`: the format chosen in Windows sound settings. `None` when
    /// the endpoint doesn't store one or it is a format the streams don't convert.
    pub device: Option<WaveFormat>,
    /// `GetMixFormat`: the shared-mode engine's format, what every shared-mode client gets.
    pub mix: Option<WaveFormat>,
    /// `GetDevicePeriod`: the default and the minimum period, in 100 ns units.
    pub period_hns: (i64, i64),
}

impl EndpointFormats {
    /// The device format and the engine's mix format differ in channels or rate: the state in
    /// which shared mode delivered only digital silence (#1942).
    pub fn mismatched(&self) -> bool {
        match (&self.device, &self.mix) {
            (Some(d), Some(m)) => d.channels != m.channels || d.rate != m.rate,
            _ => false,
        }
    }
}

/// Why an exclusive stream did not open. Each message says how to fix it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenError {
    /// The endpoint is set not to allow exclusive control (`AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED`).
    NotAllowed { device: String },
    /// Another application holds the endpoint (`AUDCLNT_E_DEVICE_IN_USE`).
    InUse { device: String },
    /// No candidate format was accepted; `tried` lists each with the driver's answer.
    NoFormat { device: String, tried: Vec<String> },
    /// No active endpoint has this ID (unplugged, or disabled).
    NotFound { id: String },
    /// Any other failure, with the call and the error.
    Failed(String),
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OpenError::NotAllowed { device } => write!(
                f,
                "“{device}” does not allow exclusive mode. Turn on “Allow applications to take exclusive control of this device” in its Advanced properties in Windows sound settings, or choose Shared mode."
            ),
            OpenError::InUse { device } => {
                write!(f, "“{device}” is in use by another application. Close the application that holds it, or choose Shared mode.")
            }
            OpenError::NoFormat { device, tried } => {
                write!(f, "“{device}” accepted none of the formats tried in exclusive mode ({}). Choose Shared mode.", tried.join("; "))
            }
            OpenError::NotFound { id } => write!(f, "no active audio endpoint has the ID {id}"),
            OpenError::Failed(e) => f.write_str(e),
        }
    }
}

impl std::error::Error for OpenError {}

/// Why a running stream stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamError {
    /// The device went away ([`is_device_gone`]): only a new stream can restore it.
    pub gone: bool,
    pub message: String,
}

/// `AUDCLNT_E_DEVICE_INVALIDATED`: the endpoint was unplugged, disabled or removed.
pub const AUDCLNT_E_DEVICE_INVALIDATED: u32 = 0x8889_0004;
/// `AUDCLNT_E_RESOURCES_INVALIDATED`: the stream's resources went away with the device; what a
/// running exclusive stream returns when its USB interface is unplugged.
pub const AUDCLNT_E_RESOURCES_INVALIDATED: u32 = 0x8889_0026;

/// Whether a running stream's HRESULT means its device is gone, so only a new stream (after the
/// device is back) can restore it.
pub fn is_device_gone(hresult: u32) -> bool {
    matches!(hresult, AUDCLNT_E_DEVICE_INVALIDATED | AUDCLNT_E_RESOURCES_INVALIDATED)
}

/// `AUDCLNT_E_BUFFER_ERROR`: in exclusive mode, `GetBuffer` had no packet to hand out this pass.
pub const AUDCLNT_E_BUFFER_ERROR: u32 = 0x8889_0018;

/// What a stream does after `IAudioCaptureClient::GetBuffer` or `IAudioRenderClient::GetBuffer`
/// fails with `hresult`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GetBufferFailure {
    /// Skip this pass and wait for the next event; the stream keeps running. Microsoft's
    /// `GetBuffer` pages: on `AUDCLNT_E_BUFFER_ERROR` in exclusive mode "the thread consuming the
    /// audio samples must wait for the next processing pass". The skip is counted
    /// (`Stream::buffer_errors`, Windows).
    NextPass,
    /// The stream stops and says why (a device gone, a reset, a call out of order, …).
    Stop,
}

/// How a stream treats a failed `GetBuffer`: only `AUDCLNT_E_BUFFER_ERROR` waits for the next
/// pass; every other failure, the invalidations among them, stops the stream.
pub fn get_buffer_failure(hresult: u32) -> GetBufferFailure {
    if hresult == AUDCLNT_E_BUFFER_ERROR { GetBufferFailure::NextPass } else { GetBufferFailure::Stop }
}

/// An exclusive render stream that did not keep up at the period it first opened at, and what it
/// runs at instead (#1963, [`pace`]): the driver signalled only every `event_interval_hns`, so the
/// frames (and the device position) went out at `ratio` × the rate and the output did not play. The stream was
/// reopened at the next period at or above the driver's own (`running`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PaceNote {
    /// The buffer (frames) that did not keep up.
    pub slow_frames: u32,
    /// The mean time between the driver's events at that buffer, in 100 ns units (0: no event).
    pub event_interval_hns: u64,
    /// How fast the frames went out at that buffer, as a share of the rate.
    pub ratio: f64,
    /// The buffer (frames) the stream runs at now.
    pub running: u32,
    /// Whether it keeps up at `running`; false when no larger period was left to try (the
    /// default period did not keep up either).
    pub keeps_up: bool,
}

/// One captured packet, decoded.
#[derive(Debug)]
pub struct CaptureBlock<'a> {
    /// Interleaved f32 samples, `channels` wide.
    pub data: &'a [f32],
    pub channels: usize,
    /// `AUDCLNT_BUFFERFLAGS_SILENT`: the engine marked the packet silent (`data` is zeros).
    pub silent: bool,
    /// `AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY`: frames were lost before this packet.
    pub discontinuity: bool,
    /// `GetBuffer`'s QPC position of the packet's first frame, in 100 ns units.
    pub qpc_100ns: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An unplugged interface stops a running exclusive stream with RESOURCES_INVALIDATED (seen
    /// on a TASCAM Model 12) or DEVICE_INVALIDATED: both are a device gone; a format refusal is not.
    #[test]
    fn an_unplug_is_a_device_gone() {
        assert!(is_device_gone(0x8889_0026), "AUDCLNT_E_RESOURCES_INVALIDATED");
        assert!(is_device_gone(0x8889_0004), "AUDCLNT_E_DEVICE_INVALIDATED");
        assert!(!is_device_gone(0x8889_0008), "AUDCLNT_E_UNSUPPORTED_FORMAT");
        assert!(!is_device_gone(0x8889_000E), "AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED");
    }

    /// A `GetBuffer` that had no packet this pass (`AUDCLNT_E_BUFFER_ERROR`) waits for the next
    /// one; a device gone, invalidated resources, a pending reset, a call out of order or a
    /// stopped audio service stop the stream.
    #[test]
    fn only_a_buffer_error_waits_for_the_next_pass() {
        assert_eq!(get_buffer_failure(0x8889_0018), GetBufferFailure::NextPass, "AUDCLNT_E_BUFFER_ERROR");
        for stop in [
            0x8889_0004u32, // AUDCLNT_E_DEVICE_INVALIDATED
            0x8889_0026,    // AUDCLNT_E_RESOURCES_INVALIDATED
            0x8889_000B,    // AUDCLNT_E_BUFFER_OPERATION_PENDING
            0x8889_0007,    // AUDCLNT_E_OUT_OF_ORDER
            0x8889_0006,    // AUDCLNT_E_BUFFER_TOO_LARGE
            0x8889_0016,    // AUDCLNT_E_BUFFER_SIZE_ERROR
            0x8889_0010,    // AUDCLNT_E_SERVICE_NOT_RUNNING
            0x8000_4003,    // E_POINTER
        ] {
            assert_eq!(get_buffer_failure(stop), GetBufferFailure::Stop, "{stop:#010X}");
        }
    }

    /// Only a channel or rate difference between the device and mix formats is the #1942 state;
    /// a different sample type is what the engine converts every day.
    #[test]
    fn only_a_channel_or_rate_difference_is_a_mismatch() {
        let f = |channels, rate, sample| Some(WaveFormat { channels, rate, sample, channel_mask: 0 });
        let formats = |device, mix| EndpointFormats { device, mix, period_hns: (100_000, 30_000) };
        assert!(formats(f(12, 48_000, Sample::I24), f(2, 48_000, Sample::F32)).mismatched());
        assert!(formats(f(2, 44_100, Sample::I24), f(2, 48_000, Sample::F32)).mismatched());
        assert!(!formats(f(2, 48_000, Sample::I24), f(2, 48_000, Sample::F32)).mismatched());
        assert!(!formats(None, f(2, 48_000, Sample::F32)).mismatched(), "unknown is not a mismatch");
    }
}
