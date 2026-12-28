//! The COM and WASAPI calls: the only module where `unsafe` is allowed. Every call runs on a thread
//! this module starts and initialises for the multithreaded apartment ([`Com`]), so the interfaces
//! it holds never meet another apartment.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::sync_channel;
use std::thread::JoinHandle;
use std::time::Duration;

use windows::Win32::Devices::Properties::DEVPKEY_Device_FriendlyName;
use windows::Win32::Foundation::{CloseHandle, HANDLE, PROPERTYKEY, S_OK, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_E_BUFFER_ERROR, AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED,
    AUDCLNT_E_DEVICE_IN_USE, AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED, AUDCLNT_E_UNSUPPORTED_FORMAT,
    AUDCLNT_SHAREMODE_EXCLUSIVE, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMOPTIONS_RAW, AudioCategory_Other,
    AudioClientProperties, DEVICE_STATE_ACTIVE, EDataFlow, IAudioCaptureClient, IAudioClient, IAudioClient2, IAudioRenderClient, IMMDevice,
    IMMDeviceEnumerator, MMDeviceEnumerator, PKEY_AudioEngine_DeviceFormat, WAVEFORMATEX, eCapture, eRender,
};
use windows::Win32::System::Com::StructuredStorage::PropVariantClear;
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, STGM_READ};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Threading::{AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, CreateEventW, WaitForSingleObject};
use windows::Win32::System::Variant::{VT_BLOB, VT_LPWSTR};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::core::{HRESULT, Interface, PCWSTR, w};

use crate::format::{WaveFormat, Width, frames_to_hns, hns_to_frames};
use crate::pace::{Pace, PaceCheck, next_buffer};
use crate::period::{DevicePeriod, refuses_period};
use crate::{CaptureBlock, Endpoint, EndpointFormats, Flow, GetBufferFailure, Mode, OpenError, PaceNote, Request, StreamError, get_buffer_failure};

// The pure classification in lib.rs names the same HRESULT as the windows crate.
const _: () = assert!(AUDCLNT_E_BUFFER_ERROR.0 as u32 == crate::AUDCLNT_E_BUFFER_ERROR);

/// How long a stream thread waits for the device's event before it looks at its stop flag again.
const WAIT_MS: u32 = 200;
/// How long opening may take before the caller gives up on the stream thread.
const OPEN_TIMEOUT: Duration = Duration::from_secs(10);

/// COM initialised on this thread for the multithreaded apartment, until dropped. Declared before
/// any interface on the thread, so it is dropped after them.
struct Com(bool);

impl Com {
    fn init() -> Com {
        // SAFETY: no reserved pointer; a thread may initialise COM any number of times, and each
        // success is matched by one CoUninitialize in `drop`.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Com(hr.is_ok())
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: matches the successful CoInitializeEx in `init` on this same thread.
            unsafe { CoUninitialize() };
        }
    }
}

/// An auto-reset event the client signals each period.
struct Event(HANDLE);

impl Event {
    fn new() -> Result<Event, OpenError> {
        // SAFETY: default security, auto-reset, initially unset, unnamed.
        unsafe { CreateEventW(None, false, false, PCWSTR::null()) }.map(Event).map_err(|e| failed("CreateEventW", &e))
    }
}

impl Drop for Event {
    fn drop(&mut self) {
        // SAFETY: the handle came from CreateEventW and is closed once, here.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

fn failed(call: &str, e: &windows::core::Error) -> OpenError {
    OpenError::Failed(format!("{call}: {e}"))
}

/// An HRESULT as the probe and the messages print it: hex, and the name for the ones WASAPI
/// answers a format with.
pub(crate) fn hr_name(hr: HRESULT) -> String {
    let known = [
        (S_OK, "S_OK"),
        (AUDCLNT_E_UNSUPPORTED_FORMAT, "AUDCLNT_E_UNSUPPORTED_FORMAT"),
        (AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED, "AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED"),
        (AUDCLNT_E_DEVICE_IN_USE, "AUDCLNT_E_DEVICE_IN_USE"),
        (AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED, "AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED"),
        (AUDCLNT_E_DEVICE_INVALIDATED, "AUDCLNT_E_DEVICE_INVALIDATED"),
        (HRESULT(crate::period::AUDCLNT_E_INVALID_DEVICE_PERIOD as i32), "AUDCLNT_E_INVALID_DEVICE_PERIOD"),
        (HRESULT(crate::period::AUDCLNT_E_BUFFER_SIZE_ERROR as i32), "AUDCLNT_E_BUFFER_SIZE_ERROR"),
        (HRESULT(crate::period::AUDCLNT_E_ENDPOINT_CREATE_FAILED as i32), "AUDCLNT_E_ENDPOINT_CREATE_FAILED"),
        (HRESULT(crate::period::E_INVALIDARG as i32), "E_INVALIDARG"),
        (HRESULT(crate::AUDCLNT_E_RESOURCES_INVALIDATED as i32), "AUDCLNT_E_RESOURCES_INVALIDATED"),
        (HRESULT(1), "S_FALSE"),
    ];
    let name = known.iter().find(|(k, _)| *k == hr).map_or("", |(_, n)| n);
    format!("0x{:08X} {name}", hr.0 as u32).trim_end().to_owned()
}

/// Run `work` on a new thread with COM initialised, and wait for it.
fn on_com_thread<T: Send + 'static>(work: impl FnOnce() -> Result<T, OpenError> + Send + 'static) -> Result<T, OpenError> {
    let thread = std::thread::Builder::new()
        .name("wasapi query".into())
        .spawn(move || {
            let _com = Com::init();
            work()
        })
        .map_err(|e| OpenError::Failed(e.to_string()))?;
    thread.join().map_err(|_| OpenError::Failed("the WASAPI query thread panicked".into()))?
}

fn enumerator() -> Result<IMMDeviceEnumerator, OpenError> {
    // SAFETY: COM is initialised on this thread (every caller runs under a `Com`).
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.map_err(|e| failed("CoCreateInstance(MMDeviceEnumerator)", &e))
}

fn data_flow(flow: Flow) -> EDataFlow {
    match flow {
        Flow::Capture => eCapture,
        Flow::Render => eRender,
    }
}

/// The active endpoint with this ID.
fn device(en: &IMMDeviceEnumerator, id: &str) -> Result<IMMDevice, OpenError> {
    let wide: Vec<u16> = id.encode_utf16().chain([0]).collect();
    let not_found = || OpenError::NotFound { id: id.to_owned() };
    // SAFETY: `wide` is NUL-terminated and outlives the call.
    let d = unsafe { en.GetDevice(PCWSTR(wide.as_ptr())) }.map_err(|_| not_found())?;
    // SAFETY: `d` is a live IMMDevice.
    let state = unsafe { d.GetState() }.map_err(|e| failed("IMMDevice::GetState", &e))?;
    if state == DEVICE_STATE_ACTIVE { Ok(d) } else { Err(not_found()) }
}

fn device_id(d: &IMMDevice) -> Option<String> {
    // SAFETY: GetId returns a CoTaskMemAlloc'd NUL-terminated string, read once and freed once.
    unsafe {
        let p = d.GetId().ok()?;
        let id = p.to_string().ok();
        CoTaskMemFree(Some(p.0.cast_const().cast()));
        id
    }
}

fn friendly_name(d: &IMMDevice) -> Option<String> {
    let key = PROPERTYKEY { fmtid: DEVPKEY_Device_FriendlyName.fmtid, pid: DEVPKEY_Device_FriendlyName.pid };
    // SAFETY: the PROPVARIANT is read only as the type its `vt` names, and cleared once.
    unsafe {
        let store = d.OpenPropertyStore(STGM_READ).ok()?;
        let mut pv = store.GetValue(&key).ok()?;
        let name = if pv.Anonymous.Anonymous.vt == VT_LPWSTR { pv.Anonymous.Anonymous.Anonymous.pwszVal.to_string().ok() } else { None };
        let _ = PropVariantClear(&mut pv);
        name
    }
}

/// `PKEY_AudioEngine_DeviceFormat`, a `WAVEFORMATEX(TENSIBLE)` stored as a blob.
fn device_format(store: &IPropertyStore) -> Option<WaveFormat> {
    // SAFETY: the blob is read only when `vt` says it is one, within its stated size, before the
    // PROPVARIANT is cleared.
    unsafe {
        let mut pv = store.GetValue(&PKEY_AudioEngine_DeviceFormat).ok()?;
        let inner = &pv.Anonymous.Anonymous;
        let format = if inner.vt == VT_BLOB && !inner.Anonymous.blob.pBlobData.is_null() {
            let blob = inner.Anonymous.blob;
            WaveFormat::parse(std::slice::from_raw_parts(blob.pBlobData, blob.cbSize as usize))
        } else {
            None
        };
        let _ = PropVariantClear(&mut pv);
        format
    }
}

/// The client's mix format: its bytes (as Initialize takes them) and what they say.
fn mix_format(client: &IAudioClient) -> Option<(Vec<u8>, Option<WaveFormat>)> {
    // SAFETY: GetMixFormat returns a CoTaskMemAlloc'd WAVEFORMATEX followed by `cbSize` bytes; it
    // is read unaligned (the struct is packed), copied, and freed once.
    unsafe {
        let p = client.GetMixFormat().ok()?;
        if p.is_null() {
            return None;
        }
        let head = std::ptr::read_unaligned(p);
        let bytes = std::slice::from_raw_parts(p.cast::<u8>(), 18 + usize::from(head.cbSize)).to_vec();
        CoTaskMemFree(Some(p.cast_const().cast()));
        let parsed = WaveFormat::parse(&bytes);
        Some((bytes, parsed))
    }
}

fn activate_raw(d: &IMMDevice) -> windows::core::Result<IAudioClient> {
    // SAFETY: `d` is a live IMMDevice; COM is initialised on this thread.
    unsafe { d.Activate::<IAudioClient>(CLSCTX_ALL, None) }
}

fn activate(d: &IMMDevice) -> Result<IAudioClient, OpenError> {
    activate_raw(d).map_err(|e| failed("IMMDevice::Activate(IAudioClient)", &e))
}

fn device_period(client: &IAudioClient) -> Result<DevicePeriod, OpenError> {
    let (mut default_hns, mut min_hns) = (0i64, 0i64);
    // SAFETY: both pointers are to live locals.
    unsafe { client.GetDevicePeriod(Some(&mut default_hns), Some(&mut min_hns)) }.map_err(|e| failed("IAudioClient::GetDevicePeriod", &e))?;
    Ok(DevicePeriod { default_hns, min_hns })
}

/// The QPC clock now, in 100 ns units: the clock of a capture block's `qpc_100ns`. 0 when the
/// counter can't be read.
pub fn now_100ns() -> u64 {
    let (mut count, mut freq) = (0i64, 0i64);
    // SAFETY: both pointers are to live locals.
    let ok = unsafe { QueryPerformanceCounter(&mut count).is_ok() && QueryPerformanceFrequency(&mut freq).is_ok() };
    if !ok || freq <= 0 || count < 0 {
        return 0;
    }
    u64::try_from(i128::from(count) * 10_000_000 / i128::from(freq)).unwrap_or(0)
}

fn formats_of(d: &IMMDevice) -> Result<EndpointFormats, OpenError> {
    // SAFETY: `d` is a live IMMDevice.
    let store = unsafe { d.OpenPropertyStore(STGM_READ) }.ok();
    let device = store.as_ref().and_then(device_format);
    let client = activate(d)?;
    let mix = mix_format(&client).and_then(|(_, f)| f);
    let p = device_period(&client)?;
    Ok(EndpointFormats { device, mix, period_hns: (p.default_hns, p.min_hns) })
}

/// The active endpoints of `flow`, with their friendly names.
pub fn endpoints(flow: Flow) -> Result<Vec<Endpoint>, OpenError> {
    on_com_thread(move || {
        let en = enumerator()?;
        // SAFETY: `en` is a live enumerator; each item is a live IMMDevice.
        unsafe {
            let all = en.EnumAudioEndpoints(data_flow(flow), DEVICE_STATE_ACTIVE).map_err(|e| failed("EnumAudioEndpoints", &e))?;
            let n = all.GetCount().map_err(|e| failed("IMMDeviceCollection::GetCount", &e))?;
            Ok((0..n)
                .filter_map(|i| all.Item(i).ok())
                .filter_map(|d| Some(Endpoint { id: device_id(&d)?, name: friendly_name(&d).unwrap_or_default() }))
                .collect())
        }
    })
}

/// The device format, mix format and periods of the endpoint `id`.
pub fn endpoint_formats(id: &str) -> Result<EndpointFormats, OpenError> {
    let id = id.to_owned();
    on_com_thread(move || formats_of(&device(&enumerator()?, &id)?))
}

/// What `IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, …)` answers for each format, asked in
/// each of its representations ([`WaveFormat::exclusive_representations`]) until one is taken:
/// `Ok` for `S_OK`, else the HRESULTs.
pub fn supports_exclusive(id: &str, formats: &[WaveFormat]) -> Result<Vec<Result<(), String>>, OpenError> {
    let (id, formats) = (id.to_owned(), formats.to_vec());
    on_com_thread(move || {
        let client = activate(&device(&enumerator()?, &id)?)?;
        Ok(formats
            .iter()
            .map(|f| accepted_representation(&client, f).map(|_| ()).map_err(|(hr, tried)| tried.unwrap_or_else(|| hr_name(hr))))
            .collect())
    })
}

/// The first of `f`'s representations the driver takes in exclusive mode, or the HRESULT that
/// ends the search with what each representation was answered (`None` when only one was asked).
fn accepted_representation(client: &IAudioClient, f: &WaveFormat) -> Result<Vec<u8>, (HRESULT, Option<String>)> {
    let reps = f.exclusive_representations();
    let mut answers = Vec::new();
    let mut last = S_OK;
    for bytes in &reps {
        // SAFETY: `bytes` is a whole WAVEFORMATEXTENSIBLE or stand-alone WAVEFORMATEX (packed,
        // alignment 1) that lives across the call; no closest match is asked for.
        let hr = unsafe { client.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, bytes.as_ptr().cast::<WAVEFORMATEX>(), None) };
        if hr == S_OK {
            return Ok(bytes.clone());
        }
        let form = if bytes.len() == crate::format::PLAIN_LEN { "as WAVEFORMATEX" } else { "as WAVEFORMATEXTENSIBLE" };
        answers.push(format!("{form} {}", hr_name(hr)));
        last = hr;
        // The device refused exclusive mode itself: no other representation can help.
        if hr == AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED || hr == AUDCLNT_E_DEVICE_IN_USE {
            break;
        }
    }
    Err((last, (answers.len() > 1).then(|| answers.join(", "))))
}

/// An initialised client, its event, the format it runs, its buffer in frames and the device's
/// minimum and default periods in frames at that format's rate.
struct Opened {
    client: IAudioClient,
    /// The event the client signals each period. Declared after `client`: struct fields drop in
    /// declaration order, so the client is released before the event handle it was given closes,
    /// whatever the caller binds `Opened` with.
    event: Event,
    format: WaveFormat,
    frames: u32,
    periods: (u32, u32),
    /// The device's periods as `GetDevicePeriod` gives them.
    device: DevicePeriod,
    /// `GetStreamLatency` (100 ns), read in [`start`].
    latency_hns: i64,
    /// The endpoint's friendly name.
    name: String,
}

fn initialize_exclusive(client: &IAudioClient, format: &[u8], period: i64) -> windows::core::Result<()> {
    // SAFETY: `format` is a whole WAVEFORMATEXTENSIBLE or stand-alone WAVEFORMATEX (the bytes
    // IsFormatSupported took) that lives across the call; in exclusive event-driven mode the
    // buffer duration equals the period.
    unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_EXCLUSIVE,
            AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
            period,
            period,
            format.as_ptr().cast::<WAVEFORMATEX>(),
            None,
        )
    }
}

/// A new client initialised exclusively at `period`, or at the aligned period when the driver
/// answers `AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED`, in the steps `IAudioClient::Initialize`'s page
/// gives: GetBufferSize, release the failed client, the aligned period, a new client, Initialize
/// again. Returns the client and the period it runs.
fn initialize_at(d: &IMMDevice, format: &[u8], period: i64, rate: u32) -> windows::core::Result<(IAudioClient, i64)> {
    let client = activate_raw(d)?;
    match initialize_exclusive(&client, format, period) {
        Ok(()) => Ok((client, period)),
        Err(e) if e.code() == AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED => {
            // SAFETY: GetBufferSize is valid after this Initialize failure (documented).
            let frames = unsafe { client.GetBufferSize() }?;
            // Released before the new client is activated.
            drop(client);
            let aligned = frames_to_hns(frames, rate);
            let client = activate_raw(d)?;
            initialize_exclusive(&client, format, aligned)?;
            Ok((client, aligned))
        }
        Err(e) => Err(e),
    }
}

/// The refusals that end the open: no other format or period can help.
fn refused(hr: HRESULT, name: &str) -> Option<OpenError> {
    match hr {
        h if h == AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED => Some(OpenError::NotAllowed { device: name.to_owned() }),
        h if h == AUDCLNT_E_DEVICE_IN_USE => Some(OpenError::InUse { device: name.to_owned() }),
        _ => None,
    }
}

/// The first candidate the endpoint takes in exclusive mode, initialised event-driven at the
/// period for `want` frames ([`DevicePeriod::candidates`]: raised to the device's minimum, and
/// stepped up towards the default period while the driver refuses it).
fn open_exclusive(
    d: &IMMDevice,
    name: &str,
    candidates: &[WaveFormat],
    want: Option<u32>,
    (device_channels, width): (Option<u16>, Width),
) -> Result<Opened, OpenError> {
    let mut tried = Vec::new();
    // One client answers every IsFormatSupported; each Initialize gets a new one.
    let probe = activate(d)?;
    let periods = device_period(&probe)?;
    for f in candidates {
        let bytes = match accepted_representation(&probe, f) {
            Ok(bytes) => bytes,
            Err((hr, answers)) => {
                if let Some(e) = refused(hr, name) {
                    return Err(e);
                }
                tried.push(format!("{}: {}", f.describe(), answers.unwrap_or_else(|| hr_name(hr))));
                continue;
            }
        };
        let mut refused_periods = Vec::new();
        for period in periods.candidates(want, f.rate) {
            match initialize_at(d, &bytes, period, f.rate) {
                Ok((client, period)) => {
                    // SAFETY: the client is initialised.
                    let frames = unsafe { client.GetBufferSize() }.map_err(|e| failed("IAudioClient::GetBufferSize", &e))?;
                    let opened = Opened {
                        client,
                        event: Event::new()?,
                        format: *f,
                        frames,
                        periods: periods.frames(f.rate),
                        device: periods,
                        latency_hns: 0,
                        name: name.to_owned(),
                    };
                    if bytes.len() == crate::format::PLAIN_LEN {
                        log::info!("WASAPI exclusive: “{name}” took {} only as a stand-alone WAVEFORMATEX", f.describe());
                    }
                    log_opened(name, &opened, (want, period, &refused_periods), (device_channels, width));
                    return Ok(opened);
                }
                Err(e) => {
                    if let Some(e) = refused(e.code(), name) {
                        return Err(e);
                    }
                    refused_periods.push(format!("{} frames: {}", hns_to_frames(period, f.rate), hr_name(e.code())));
                    if !refuses_period(e.code().0 as u32) {
                        // A refusal of the format itself: no period will help.
                        break;
                    }
                }
            }
        }
        tried.push(format!("{}: Initialize {}", f.describe(), refused_periods.join(", ")));
    }
    Err(OpenError::NoFormat { device: name.to_owned(), tried })
}

/// Log the format, buffer and periods an exclusive stream opened at; a WARN when the buffer is
/// not the one chosen, with why.
fn log_opened(name: &str, o: &Opened, (want, period, refused): (Option<u32>, i64, &[String]), (device_channels, width): (Option<u16>, Width)) {
    let f = &o.format;
    let ms = f64::from(o.frames) * 1000.0 / f64::from(f.rate.max(1));
    let (min, default) = o.periods;
    let channels = match (device_channels, width) {
        (Some(c), Width::Most) if c != f.channels => {
            format!("; {} ch is the most the driver takes in exclusive mode (Windows' device format: {c} ch)", f.channels)
        }
        (Some(c), Width::Fewest(need)) if c != f.channels => {
            format!("; {} ch for the {need} ch played (Windows' device format: {c} ch)", f.channels)
        }
        _ => String::new(),
    };
    let asked = want.map_or_else(|| "no buffer chosen: the default period".to_string(), |w| format!("{w} frames chosen"));
    log::info!(
        "WASAPI exclusive: “{name}” opened at {} (buffer {} frames = {ms:.2} ms, period {period} × 100 ns; {asked}; device periods: minimum {min}, default {default} frames){channels}",
        f.describe(),
        o.frames
    );
    if let Some(w) = want.filter(|&w| w != o.frames) {
        let why = if w < min {
            format!("below the device's minimum period, {min} frames")
        } else if !refused.is_empty() {
            format!("the driver refused {}", refused.join("; "))
        } else {
            "the driver aligned it".to_string()
        };
        log::warn!("WASAPI exclusive: “{name}” runs at {} frames, not the {w} chosen ({why})", o.frames);
    }
}

/// Shared mode at the mix format, through Windows' audio engine; with effects processing off
/// (`AUDCLNT_STREAMOPTIONS_RAW`) when `raw`. `want` frames is the buffer duration asked for.
fn open_shared(d: &IMMDevice, name: &str, raw: bool, want: Option<u32>) -> Result<Opened, OpenError> {
    let client = activate(d)?;
    if raw {
        // A raw stream that did not get raw mode would be an ordinary shared stream reported as
        // raw: fail instead.
        let c2 = client.cast::<IAudioClient2>().map_err(|e| failed("IAudioClient2 (raw mode)", &e))?;
        let props = AudioClientProperties {
            cbSize: std::mem::size_of::<AudioClientProperties>() as u32,
            bIsOffload: false.into(),
            eCategory: AudioCategory_Other,
            Options: AUDCLNT_STREAMOPTIONS_RAW,
        };
        // SAFETY: `props` is a live, fully initialised AudioClientProperties.
        unsafe { c2.SetClientProperties(&props) }
            .map_err(|e| failed(&format!("“{name}” refused raw mode: IAudioClient2::SetClientProperties"), &e))?;
    }
    let (bytes, format) = mix_format(&client).ok_or_else(|| OpenError::Failed(format!("“{name}”: no mix format")))?;
    let format = format.ok_or_else(|| OpenError::Failed(format!("“{name}”: the mix format is not one SoundCraft converts")))?;
    let periods = device_period(&client)?;
    let duration = want.map_or(0, |w| frames_to_hns(w, format.rate));
    // SAFETY: `bytes` holds the whole mix format and lives across the call; shared event-driven
    // mode takes a zero period.
    unsafe {
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, duration, 0, bytes.as_ptr().cast::<WAVEFORMATEX>(), None)
    }
    .map_err(|e| failed("IAudioClient::Initialize(shared)", &e))?;
    // SAFETY: the client is initialised.
    let frames = unsafe { client.GetBufferSize() }.map_err(|e| failed("IAudioClient::GetBufferSize", &e))?;
    let event = Event::new()?;
    Ok(Opened { client, event, format, frames, periods: periods.frames(format.rate), device: periods, latency_hns: 0, name: name.to_owned() })
}

/// Find, negotiate and initialise the endpoint, with its event set.
fn start(id: &str, req: Request) -> Result<Opened, OpenError> {
    let d = device(&enumerator()?, id)?;
    let name = friendly_name(&d).unwrap_or_else(|| id.to_owned());
    let mut opened = match req.mode {
        Mode::Exclusive => {
            let f = formats_of(&d)?;
            let candidates = WaveFormat::exclusive_candidates(f.device.as_ref(), f.mix.as_ref(), req.rate, req.width);
            open_exclusive(&d, &name, &candidates, req.buffer_frames, (f.device.map(|d| d.channels), req.width))?
        }
        Mode::Shared => open_shared(&d, &name, false, req.buffer_frames)?,
        Mode::SharedRaw => open_shared(&d, &name, true, req.buffer_frames)?,
    };
    // SAFETY: the client is initialised event-driven; the event is a field of `opened` declared
    // after the client, so it is closed after the client is released, and the stream threads
    // stop the client before `opened` goes.
    unsafe { opened.client.SetEventHandle(opened.event.0) }.map_err(|e| failed("IAudioClient::SetEventHandle", &e))?;
    // SAFETY: the client is initialised. Diagnostic only: 0 when the driver doesn't say.
    opened.latency_hns = unsafe { opened.client.GetStreamLatency() }.unwrap_or(0);
    Ok(opened)
}

fn stream_error(e: &windows::core::Error) -> StreamError {
    StreamError { gone: crate::is_device_gone(e.code().0 as u32), message: e.to_string() }
}

/// The thread's MMCSS "Pro Audio" registration, reverted when dropped.
struct ProAudio(Option<HANDLE>);

impl ProAudio {
    fn join() -> ProAudio {
        let mut index = 0u32;
        // SAFETY: a static task name and a pointer to a live local.
        ProAudio(unsafe { AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut index) }.ok())
    }
}

impl Drop for ProAudio {
    fn drop(&mut self) {
        if let Some(h) = self.0 {
            // SAFETY: the handle came from AvSetMmThreadCharacteristicsW on this thread.
            let _ = unsafe { AvRevertMmThreadCharacteristics(h) };
        }
    }
}

/// A running stream on its own thread. Dropping it stops the stream and waits for the thread.
pub struct Stream {
    stop: Arc<AtomicBool>,
    /// Passes skipped because `GetBuffer` had no packet (`AUDCLNT_E_BUFFER_ERROR`).
    buffer_errors: Arc<AtomicU64>,
    thread: Option<JoinHandle<()>>,
    format: WaveFormat,
    frames: u32,
    periods: (u32, u32),
    latency_hns: i64,
    pace: Option<PaceNote>,
}

impl Stream {
    /// The format the stream runs.
    pub fn format(&self) -> WaveFormat {
        self.format
    }

    /// The endpoint buffer in frames, as `GetBufferSize` reports it: in exclusive mode, one
    /// period, the buffer the stream really runs at (which may be larger than the one asked for).
    pub fn buffer_frames(&self) -> u32 {
        self.frames
    }

    /// The device's minimum and default periods, in frames at the stream's rate.
    pub fn device_periods(&self) -> (u32, u32) {
        self.periods
    }

    /// `IAudioClient::GetStreamLatency`: the maximum latency for the stream, in 100 ns units (0
    /// when it says none). What the driver reports, unchanged; not a measurement, and not a delay
    /// to add on top of the buffer.
    pub fn stream_latency_hns(&self) -> i64 {
        self.latency_hns
    }

    /// Passes the stream skipped since it opened because `GetBuffer` had no packet for them
    /// (`AUDCLNT_E_BUFFER_ERROR`, [`crate::GetBufferFailure::NextPass`]).
    pub fn buffer_errors(&self) -> u64 {
        self.buffer_errors.load(Ordering::Relaxed)
    }

    /// When the exclusive render stream did not keep up at the period it first opened at and was
    /// reopened at a larger one ([`PaceNote`], #1963); `None` when it kept up (and for capture).
    pub fn pace_note(&self) -> Option<PaceNote> {
        self.pace
    }

    /// [`Stream::buffer_errors`] so far, counting afresh from here.
    pub fn take_buffer_errors(&self) -> u64 {
        self.buffer_errors.swap(0, Ordering::Relaxed)
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// What a stream thread reports once its stream runs.
struct Started {
    format: WaveFormat,
    frames: u32,
    periods: (u32, u32),
    latency_hns: i64,
    pace: Option<PaceNote>,
}

impl Started {
    fn of(o: &Opened, pace: Option<PaceNote>) -> Started {
        Started { format: o.format, frames: o.frames, periods: o.periods, latency_hns: o.latency_hns, pace }
    }
}

/// Start `run` on a stream thread and wait until it has opened the stream (or failed to).
fn spawn_stream(
    name: &str,
    run: impl FnOnce(&AtomicBool, &AtomicU64, &dyn Fn(Result<Started, OpenError>)) + Send + 'static,
) -> Result<Stream, OpenError> {
    let (tx, rx) = sync_channel(1);
    let stop = Arc::new(AtomicBool::new(false));
    let buffer_errors = Arc::new(AtomicU64::new(0));
    let (flag, skipped) = (Arc::clone(&stop), Arc::clone(&buffer_errors));
    let thread = std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            let _com = Com::init();
            run(&flag, &skipped, &|r| {
                let _ = tx.send(r);
            });
        })
        .map_err(|e| OpenError::Failed(e.to_string()))?;
    let mut stream = Stream {
        stop,
        buffer_errors,
        thread: Some(thread),
        format: WaveFormat { channels: 0, rate: 0, sample: crate::Sample::F32, channel_mask: 0 },
        frames: 0,
        periods: (0, 0),
        latency_hns: 0,
        pace: None,
    };
    match rx.recv_timeout(OPEN_TIMEOUT) {
        Ok(Ok(s)) => {
            (stream.format, stream.frames, stream.periods, stream.latency_hns, stream.pace) = (s.format, s.frames, s.periods, s.latency_hns, s.pace);
            Ok(stream)
        }
        Ok(Err(e)) => Err(e),
        Err(_) => {
            // Stuck in the driver: leave the thread to stop by itself instead of waiting on it.
            stream.thread.take();
            Err(OpenError::Failed(format!("{name}: the stream did not open within {} s", OPEN_TIMEOUT.as_secs())))
        }
    }
}

/// Open the capture endpoint `id` as `req` asks and deliver each packet, decoded to f32, to the
/// callback that `make` builds for the format the stream opened at (called once on the stream's
/// own thread, before the stream starts, so it may allocate). `on_error` hears once why the
/// stream stopped, if it stops by itself.
pub fn open_capture<M, B, E>(id: &str, req: Request, make: M, mut on_error: E) -> Result<Stream, OpenError>
where
    M: FnOnce(&WaveFormat) -> B + Send + 'static,
    B: FnMut(&CaptureBlock<'_>),
    E: FnMut(StreamError) + Send + 'static,
{
    let id = id.to_owned();
    spawn_stream("wasapi capture", move |stop, skipped, opened| {
        let o = match start(&id, req) {
            Ok(s) => s,
            Err(e) => return opened(Err(e)),
        };
        // SAFETY: the client is initialised; COM is initialised on this thread.
        let capture = match unsafe { o.client.GetService::<IAudioCaptureClient>() } {
            Ok(c) => c,
            Err(e) => return opened(Err(failed("GetService(IAudioCaptureClient)", &e))),
        };
        let mut on_block = make(&o.format);
        // SAFETY: the client is initialised.
        if let Err(e) = unsafe { o.client.Start() } {
            return opened(Err(failed("IAudioClient::Start", &e)));
        }
        opened(Ok(Started::of(&o, None)));
        let _task = ProAudio::join();
        let ch = usize::from(o.format.channels).max(1);
        // Packets never exceed the endpoint buffer; room for twice that.
        let mut scratch = vec![0.0f32; (o.frames as usize).max(1024) * ch * 2];
        while !stop.load(Ordering::Acquire) {
            // SAFETY: `o.event` is a live event handle.
            if unsafe { WaitForSingleObject(o.event.0, WAIT_MS) } != WAIT_OBJECT_0 {
                continue;
            }
            match drain_capture(&capture, &o.format, &mut scratch, &mut on_block) {
                Ok(Drained::All) => {}
                Ok(Drained::NoPacket) => {
                    skipped.fetch_add(1, Ordering::Relaxed);
                }
                Err(e) => {
                    on_error(stream_error(&e));
                    break;
                }
            }
        }
        // SAFETY: the client is initialised; stopping a stopped client is harmless.
        let _ = unsafe { o.client.Stop() };
    })
}

/// How a capture pass ended.
#[derive(Debug, PartialEq, Eq)]
enum Drained {
    /// Every packet the client held went to the callback.
    All,
    /// `GetBuffer` had no packet (`AUDCLNT_E_BUFFER_ERROR`): the rest waits for the next pass.
    NoPacket,
}

/// Hand every packet the capture client holds to `on_block`. A `GetBuffer` with no packet ends
/// the pass ([`GetBufferFailure::NextPass`]); any other failure, and a failed `ReleaseBuffer`,
/// is returned.
fn drain_capture(
    capture: &IAudioCaptureClient,
    format: &WaveFormat,
    scratch: &mut [f32],
    on_block: &mut impl FnMut(&CaptureBlock<'_>),
) -> windows::core::Result<Drained> {
    let ch = usize::from(format.channels).max(1);
    loop {
        // SAFETY: `capture` is a live capture client of a started stream.
        if unsafe { capture.GetNextPacketSize() }? == 0 {
            return Ok(Drained::All);
        }
        let (mut data, mut frames, mut flags, mut qpc) = (std::ptr::null_mut::<u8>(), 0u32, 0u32, 0u64);
        // SAFETY: every pointer is to a live local; no device position is asked for.
        if let Err(e) = unsafe { capture.GetBuffer(&mut data, &mut frames, &mut flags, None, Some(&mut qpc)) } {
            return match get_buffer_failure(e.code().0 as u32) {
                GetBufferFailure::NextPass => Ok(Drained::NoPacket),
                GetBufferFailure::Stop => Err(e),
            };
        }
        let silent = flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0;
        let samples = (frames as usize * ch).min(scratch.len());
        let out = scratch.get_mut(..samples).unwrap_or_default();
        if silent || data.is_null() {
            out.fill(0.0);
        } else {
            // SAFETY: GetBuffer handed out `frames` frames of `block_align` bytes at `data`, valid
            // until ReleaseBuffer below.
            let bytes = unsafe { std::slice::from_raw_parts(data, frames as usize * format.block_align()) };
            format.decode(bytes, out);
        }
        let discontinuity = flags & AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY.0 as u32 != 0;
        on_block(&CaptureBlock { data: out, channels: ch, silent, discontinuity, qpc_100ns: qpc });
        // SAFETY: releases exactly the packet GetBuffer handed out.
        unsafe { capture.ReleaseBuffer(frames) }?;
    }
}

/// A render client initialised and started on one buffer of silence.
fn start_render_once(id: &str, req: Request) -> Result<(Opened, IAudioRenderClient), OpenError> {
    let o = start(id, req)?;
    // SAFETY: the client is initialised; COM is initialised on this thread.
    let render = unsafe { o.client.GetService::<IAudioRenderClient>() }.map_err(|e| failed("GetService(IAudioRenderClient)", &e))?;
    // Start on a buffer of silence, as the exclusive event-driven model asks.
    // SAFETY: the whole buffer is asked for and released at once, before Start.
    let primed = unsafe { render.GetBuffer(o.frames).and_then(|_| render.ReleaseBuffer(o.frames, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) };
    // SAFETY: the client is initialised.
    primed.and_then(|()| unsafe { o.client.Start() }).map_err(|e| failed("IAudioClient::Start", &e))?;
    Ok((o, render))
}

/// At most this many reopens at a larger period after a stream that did not keep up.
const MAX_PACE_REOPENS: usize = 4;

/// Open and start the render endpoint. In exclusive mode, play silence until [`PaceCheck`] says
/// whether it keeps up with the rate; a stream that does not is closed and
/// reopened at the next period that covers the driver's own ([`next_buffer`]), up to the default
/// period, and the [`PaceNote`] says so (#1963).
fn start_render(id: &str, req: Request, stop: &AtomicBool) -> Result<(Opened, IAudioRenderClient, Option<PaceNote>), OpenError> {
    let mut want = req.buffer_frames;
    let mut note: Option<PaceNote> = None;
    for reopen in 0..=MAX_PACE_REOPENS {
        let (o, render) = start_render_once(id, Request { buffer_frames: want, ..req })?;
        if req.mode != Mode::Exclusive {
            return Ok((o, render, None));
        }
        let pace = match check_pace(&o, &render, stop) {
            Ok(pace) => pace,
            Err(e) => {
                // SAFETY: the client is initialised and started; it stops before it is released.
                let _ = unsafe { o.client.Stop() };
                return Err(e);
            }
        };
        let (name, rate) = (&o.name, o.format.rate);
        match pace {
            None | Some(Pace::Keeps { .. }) => {
                if let (Some(n), Some(Pace::Keeps { ratio })) = (note.as_mut(), pace) {
                    (n.running, n.keeps_up) = (o.frames, true);
                    log::warn!("WASAPI exclusive: “{name}” keeps up at {} frames ({ratio:.2} × the rate)", o.frames);
                }
                return Ok((o, render, note));
            }
            Some(Pace::Slow { ratio, event_interval_hns, driver_frames }) => {
                let n = note.get_or_insert(PaceNote { slow_frames: o.frames, event_interval_hns, ratio, running: o.frames, keeps_up: false });
                n.running = o.frames;
                let mut candidates: Vec<u32> = o.device.candidates(Some(o.frames), rate).iter().map(|&p| hns_to_frames(p, rate)).collect();
                candidates.sort_unstable();
                let next = next_buffer(o.frames, driver_frames, &candidates).filter(|_| reopen < MAX_PACE_REOPENS);
                let ms = event_interval_hns as f64 / 10_000.0;
                match next {
                    Some(next) => {
                        log::warn!(
                            "WASAPI exclusive: “{name}” at {} frames plays only {ratio:.2} × the rate (the driver signals every {ms:.2} ms = {driver_frames} frames, its own buffer); reopening at {next} frames",
                            o.frames
                        );
                        // SAFETY: the client is initialised and started.
                        let _ = unsafe { o.client.Stop() };
                        drop((render, o));
                        want = Some(next);
                    }
                    None => {
                        log::warn!(
                            "WASAPI exclusive: “{name}” at {} frames plays only {ratio:.2} × the rate (the driver signals every {ms:.2} ms) and no larger period is left: the output may not play",
                            o.frames
                        );
                        return Ok((o, render, note));
                    }
                }
            }
        }
    }
    Err(OpenError::Failed("the exclusive output did not keep up at any period".into()))
}

/// Play silence on a started exclusive stream until [`PaceCheck`] gives its verdict (about
/// 0.3 s after a few warm-up passes; `None` when `stop` is set first). It measures the frames
/// handed to the driver (one period per event) against QPC: where the driver signals only at its
/// own, larger buffer, the device position follows exactly those frames (measured with the
/// wintest/1963-diag probe), and unlike the position they don't depend on when a driver with a
/// long internal latency starts to count.
fn check_pace(o: &Opened, render: &IAudioRenderClient, stop: &AtomicBool) -> Result<Option<Pace>, OpenError> {
    let mut check = PaceCheck::new(o.format.rate, o.frames);
    let mut written = 0u64;
    while !stop.load(Ordering::Acquire) {
        // SAFETY: `o.event` is a live event handle.
        if unsafe { WaitForSingleObject(o.event.0, WAIT_MS) } != WAIT_OBJECT_0 {
            if let Some(p) = check.idle(now_100ns()) {
                return Ok(Some(p));
            }
            continue;
        }
        let t = now_100ns();
        // SAFETY: the whole buffer is asked for and released at once, marked silent.
        match unsafe { render.GetBuffer(o.frames) } {
            Ok(_) => {
                // SAFETY: releases exactly the packet GetBuffer handed out.
                unsafe { render.ReleaseBuffer(o.frames, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) }
                    .map_err(|e| failed("IAudioRenderClient::ReleaseBuffer", &e))?;
                written += u64::from(o.frames);
            }
            Err(e) if get_buffer_failure(e.code().0 as u32) == GetBufferFailure::NextPass => {}
            Err(e) => return Err(failed("IAudioRenderClient::GetBuffer", &e)),
        }
        if let Some(p) = check.pass(t, written) {
            return Ok(Some(p));
        }
    }
    Ok(None)
}

/// Open the render endpoint `id` as `req` asks (exclusive mode: at the format
/// [`WaveFormat::exclusive_candidates`] finds first, the session's rate first) and have the
/// callback that `make` builds for the opened format render each period: interleaved f32, as many
/// channels as the format has (the second argument), on the stream's own thread. The stream
/// starts on silence; in exclusive mode it plays silence until it is known to keep up with the
/// rate, reopened at a larger period when it does not ([`start_render`], [`Stream::pace_note`]).
/// `make` is called once there after that, before the first callback, so it may allocate.
/// `on_error` hears once why the stream stopped, if it stops by itself. Exclusive mode renders
/// the whole buffer each period; the shared modes (diagnostics) render what the engine has room
/// for.
pub fn open_render<M, F, E>(id: &str, req: Request, make: M, mut on_error: E) -> Result<Stream, OpenError>
where
    M: FnOnce(&WaveFormat) -> F + Send + 'static,
    F: FnMut(&mut [f32], usize),
    E: FnMut(StreamError) + Send + 'static,
{
    let id = id.to_owned();
    spawn_stream("wasapi render", move |stop, skipped, opened| {
        // Before the pace check, so it measures the thread as it will run.
        let _task = ProAudio::join();
        let (o, render, pace) = match start_render(&id, req, stop) {
            Ok(s) => s,
            Err(e) => return opened(Err(e)),
        };
        let mut fill = make(&o.format);
        opened(Ok(Started::of(&o, pace)));
        let ch = usize::from(o.format.channels).max(1);
        let mut scratch = vec![0.0f32; o.frames as usize * ch];
        let exclusive = req.mode == Mode::Exclusive;
        while !stop.load(Ordering::Acquire) {
            // SAFETY: `o.event` is a live event handle.
            if unsafe { WaitForSingleObject(o.event.0, WAIT_MS) } != WAIT_OBJECT_0 {
                continue;
            }
            // Exclusive event-driven mode takes the whole buffer each period; shared mode what is
            // free of it.
            // SAFETY: the client is initialised.
            let room = if exclusive { Ok(o.frames) } else { unsafe { o.client.GetCurrentPadding() }.map(|pad| o.frames.saturating_sub(pad)) };
            let done = room.and_then(|n| {
                if n == 0 {
                    return Ok(());
                }
                let out = scratch.get_mut(..n as usize * ch).unwrap_or_default();
                // SAFETY: `n` frames are asked for (at most the buffer).
                let p = match unsafe { render.GetBuffer(n) } {
                    Ok(p) => p,
                    // No packet this pass: nothing was handed out, so nothing is released; the
                    // next event brings the next one.
                    Err(e) if get_buffer_failure(e.code().0 as u32) == GetBufferFailure::NextPass => {
                        skipped.fetch_add(1, Ordering::Relaxed);
                        return Ok(());
                    }
                    Err(e) => return Err(e),
                };
                fill(out, ch);
                if !p.is_null() {
                    // SAFETY: GetBuffer handed out `n` frames of `block_align` bytes at `p`, valid
                    // until ReleaseBuffer below; they are written within their size.
                    o.format.encode(out, unsafe { std::slice::from_raw_parts_mut(p, n as usize * o.format.block_align()) });
                }
                // SAFETY: releases exactly the packet GetBuffer handed out.
                unsafe { render.ReleaseBuffer(n, 0) }
            });
            if let Err(e) = done {
                on_error(stream_error(&e));
                break;
            }
        }
        // SAFETY: the client is initialised; stopping a stopped client is harmless.
        let _ = unsafe { o.client.Stop() };
    })
}
