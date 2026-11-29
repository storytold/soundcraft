//! The COM and WASAPI calls: the only module where `unsafe` is allowed. Every call runs on a thread
//! this module starts and initialises for the multithreaded apartment ([`Com`]), so the interfaces
//! it holds never meet another apartment.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::sync_channel;
use std::thread::JoinHandle;
use std::time::Duration;

use windows::Win32::Devices::Properties::DEVPKEY_Device_FriendlyName;
use windows::Win32::Foundation::{CloseHandle, HANDLE, PROPERTYKEY, S_OK, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_DATA_DISCONTINUITY, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED, AUDCLNT_E_DEVICE_IN_USE,
    AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED, AUDCLNT_E_UNSUPPORTED_FORMAT, AUDCLNT_SHAREMODE_EXCLUSIVE,
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMOPTIONS_RAW, AudioCategory_Other, AudioClientProperties,
    DEVICE_STATE_ACTIVE, EDataFlow, IAudioCaptureClient, IAudioClient, IAudioClient2, IAudioRenderClient, IMMDevice, IMMDeviceEnumerator,
    MMDeviceEnumerator, PKEY_AudioEngine_DeviceFormat, WAVEFORMATEX, eCapture, eRender,
};
use windows::Win32::System::Com::StructuredStorage::PropVariantClear;
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, STGM_READ};
use windows::Win32::System::Threading::{AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, CreateEventW, WaitForSingleObject};
use windows::Win32::System::Variant::{VT_BLOB, VT_LPWSTR};
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::core::{HRESULT, Interface, PCWSTR, w};

use crate::format::{WaveFormat, frames_to_hns};
use crate::{CaptureBlock, Endpoint, EndpointFormats, Flow, Mode, OpenError, StreamError};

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

fn activate(d: &IMMDevice) -> Result<IAudioClient, OpenError> {
    // SAFETY: `d` is a live IMMDevice; COM is initialised on this thread.
    unsafe { d.Activate::<IAudioClient>(CLSCTX_ALL, None) }.map_err(|e| failed("IMMDevice::Activate(IAudioClient)", &e))
}

fn formats_of(d: &IMMDevice) -> Result<EndpointFormats, OpenError> {
    // SAFETY: `d` is a live IMMDevice.
    let store = unsafe { d.OpenPropertyStore(STGM_READ) }.ok();
    let device = store.as_ref().and_then(device_format);
    let client = activate(d)?;
    let mix = mix_format(&client).and_then(|(_, f)| f);
    let (mut default, mut min) = (0i64, 0i64);
    // SAFETY: both pointers are to live locals.
    unsafe { client.GetDevicePeriod(Some(&mut default), Some(&mut min)) }.map_err(|e| failed("IAudioClient::GetDevicePeriod", &e))?;
    Ok(EndpointFormats { device, mix, period_hns: (default, min) })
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

/// What `IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, …)` answers for each format: `Ok` for
/// `S_OK`, else the HRESULT.
pub fn supports_exclusive(id: &str, formats: &[WaveFormat]) -> Result<Vec<Result<(), String>>, OpenError> {
    let (id, formats) = (id.to_owned(), formats.to_vec());
    on_com_thread(move || {
        let client = activate(&device(&enumerator()?, &id)?)?;
        Ok(formats
            .iter()
            .map(|f| {
                let bytes = f.to_bytes();
                // SAFETY: `bytes` is a whole WAVEFORMATEXTENSIBLE (packed, alignment 1) that lives
                // across the call; no closest match is asked for.
                let hr = unsafe { client.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, bytes.as_ptr().cast::<WAVEFORMATEX>(), None) };
                if hr == S_OK { Ok(()) } else { Err(hr_name(hr)) }
            })
            .collect())
    })
}

/// An initialised client, the format it runs and its buffer in frames.
struct Opened {
    client: IAudioClient,
    format: WaveFormat,
    frames: u32,
}

fn initialize_exclusive(client: &IAudioClient, format: &[u8; crate::format::EXTENSIBLE_LEN], period: i64) -> windows::core::Result<()> {
    // SAFETY: `format` is a whole WAVEFORMATEXTENSIBLE that lives across the call; in exclusive
    // event-driven mode the buffer duration equals the period.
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

/// The first candidate the endpoint takes in exclusive mode, initialised event-driven at the
/// device period (aligned when the driver asks).
fn open_exclusive(d: &IMMDevice, name: &str, candidates: &[WaveFormat]) -> Result<Opened, OpenError> {
    let mut tried = Vec::new();
    for f in candidates {
        let bytes = f.to_bytes();
        let mut client = activate(d)?;
        // SAFETY: as in `supports_exclusive`.
        let hr = unsafe { client.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, bytes.as_ptr().cast::<WAVEFORMATEX>(), None) };
        let refused = |hr: HRESULT| match hr {
            h if h == AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED => Some(OpenError::NotAllowed { device: name.to_owned() }),
            h if h == AUDCLNT_E_DEVICE_IN_USE => Some(OpenError::InUse { device: name.to_owned() }),
            _ => None,
        };
        if hr != S_OK {
            if let Some(e) = refused(hr) {
                return Err(e);
            }
            tried.push(format!("{}: {}", f.describe(), hr_name(hr)));
            continue;
        }
        let mut period = 0i64;
        // SAFETY: the pointer is to a live local.
        unsafe { client.GetDevicePeriod(Some(&mut period), None) }.map_err(|e| failed("IAudioClient::GetDevicePeriod", &e))?;
        let mut outcome = initialize_exclusive(&client, &bytes, period);
        if let Err(e) = &outcome
            && e.code() == AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED
        {
            // The aligned buffer, then a new client: one that failed Initialize can't try again.
            // SAFETY: GetBufferSize is valid after this Initialize failure (documented).
            let frames = unsafe { client.GetBufferSize() }.map_err(|e| failed("IAudioClient::GetBufferSize", &e))?;
            period = frames_to_hns(frames, f.rate);
            client = activate(d)?;
            outcome = initialize_exclusive(&client, &bytes, period);
        }
        match outcome {
            Ok(()) => {
                // SAFETY: the client is initialised.
                let frames = unsafe { client.GetBufferSize() }.map_err(|e| failed("IAudioClient::GetBufferSize", &e))?;
                log::info!("WASAPI exclusive: “{name}” opened at {} (buffer {frames} frames, period {period} × 100 ns)", f.describe());
                return Ok(Opened { client, format: *f, frames });
            }
            Err(e) => {
                if let Some(e) = refused(e.code()) {
                    return Err(e);
                }
                tried.push(format!("{}: Initialize {}", f.describe(), hr_name(e.code())));
            }
        }
    }
    Err(OpenError::NoFormat { device: name.to_owned(), tried })
}

/// Shared mode at the mix format, with effects processing off (`AUDCLNT_STREAMOPTIONS_RAW`).
fn open_shared_raw(d: &IMMDevice, name: &str) -> Result<Opened, OpenError> {
    let client = activate(d)?;
    if let Ok(c2) = client.cast::<IAudioClient2>() {
        let props = AudioClientProperties {
            cbSize: std::mem::size_of::<AudioClientProperties>() as u32,
            bIsOffload: false.into(),
            eCategory: AudioCategory_Other,
            Options: AUDCLNT_STREAMOPTIONS_RAW,
        };
        // SAFETY: `props` is a live, fully initialised AudioClientProperties.
        if let Err(e) = unsafe { c2.SetClientProperties(&props) } {
            log::warn!("WASAPI: “{name}” refused raw mode: {e}");
        }
    }
    let (bytes, format) = mix_format(&client).ok_or_else(|| OpenError::Failed(format!("“{name}”: no mix format")))?;
    let format = format.ok_or_else(|| OpenError::Failed(format!("“{name}”: the mix format is not one SoundCraft converts")))?;
    // SAFETY: `bytes` holds the whole mix format and lives across the call; shared event-driven
    // mode takes a zero period.
    unsafe { client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, 0, 0, bytes.as_ptr().cast::<WAVEFORMATEX>(), None) }
        .map_err(|e| failed("IAudioClient::Initialize(shared, raw)", &e))?;
    // SAFETY: the client is initialised.
    let frames = unsafe { client.GetBufferSize() }.map_err(|e| failed("IAudioClient::GetBufferSize", &e))?;
    Ok(Opened { client, format, frames })
}

/// Find, negotiate and initialise the endpoint, with its event set.
fn start(id: &str, rate: Option<u32>, mode: Mode) -> Result<(Opened, Event), OpenError> {
    let d = device(&enumerator()?, id)?;
    let name = friendly_name(&d).unwrap_or_else(|| id.to_owned());
    let opened = match mode {
        Mode::Exclusive => {
            let f = formats_of(&d)?;
            open_exclusive(&d, &name, &WaveFormat::exclusive_candidates(f.device.as_ref(), f.mix.as_ref(), rate))?
        }
        Mode::SharedRaw => open_shared_raw(&d, &name)?,
    };
    let event = Event::new()?;
    // SAFETY: the client is initialised event-driven; `event` outlives it (both live on the
    // stream thread, the event dropped last).
    unsafe { opened.client.SetEventHandle(event.0) }.map_err(|e| failed("IAudioClient::SetEventHandle", &e))?;
    Ok((opened, event))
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
    thread: Option<JoinHandle<()>>,
    format: WaveFormat,
    frames: u32,
}

impl Stream {
    /// The format the stream runs.
    pub fn format(&self) -> WaveFormat {
        self.format
    }

    /// The endpoint buffer in frames: in exclusive mode, one period.
    pub fn buffer_frames(&self) -> u32 {
        self.frames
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

/// Start `run` on a stream thread and wait until it has opened the stream (or failed to).
fn spawn_stream(
    name: &str,
    run: impl FnOnce(&AtomicBool, &dyn Fn(Result<(WaveFormat, u32), OpenError>)) + Send + 'static,
) -> Result<Stream, OpenError> {
    let (tx, rx) = sync_channel(1);
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    let thread = std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            let _com = Com::init();
            run(&flag, &|r| {
                let _ = tx.send(r);
            });
        })
        .map_err(|e| OpenError::Failed(e.to_string()))?;
    let mut stream =
        Stream { stop, thread: Some(thread), format: WaveFormat { channels: 0, rate: 0, sample: crate::Sample::F32, channel_mask: 0 }, frames: 0 };
    match rx.recv_timeout(OPEN_TIMEOUT) {
        Ok(Ok((format, frames))) => {
            (stream.format, stream.frames) = (format, frames);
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

/// Open the capture endpoint `id` and deliver each packet, decoded to f32, to the callback that
/// `make` builds for the format the stream opened at (called once on the stream's own thread, before
/// the stream starts, so it may allocate). `rate` is the session's, tried first in exclusive mode.
/// `on_error` hears once why the stream stopped, if it stops by itself.
pub fn open_capture<M, B, E>(id: &str, rate: Option<u32>, mode: Mode, make: M, mut on_error: E) -> Result<Stream, OpenError>
where
    M: FnOnce(&WaveFormat) -> B + Send + 'static,
    B: FnMut(&CaptureBlock<'_>),
    E: FnMut(StreamError) + Send + 'static,
{
    let id = id.to_owned();
    spawn_stream("wasapi capture", move |stop, opened| {
        let (o, event) = match start(&id, rate, mode) {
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
        opened(Ok((o.format, o.frames)));
        let _task = ProAudio::join();
        let ch = usize::from(o.format.channels).max(1);
        // Packets never exceed the endpoint buffer; room for twice that.
        let mut scratch = vec![0.0f32; (o.frames as usize).max(1024) * ch * 2];
        while !stop.load(Ordering::Acquire) {
            // SAFETY: `event` is a live event handle.
            if unsafe { WaitForSingleObject(event.0, WAIT_MS) } != WAIT_OBJECT_0 {
                continue;
            }
            if let Err(e) = drain_capture(&capture, &o.format, &mut scratch, &mut on_block) {
                on_error(stream_error(&e));
                break;
            }
        }
        // SAFETY: the client is initialised; stopping a stopped client is harmless.
        let _ = unsafe { o.client.Stop() };
    })
}

/// Hand every packet the capture client holds to `on_block`.
fn drain_capture(
    capture: &IAudioCaptureClient,
    format: &WaveFormat,
    scratch: &mut [f32],
    on_block: &mut impl FnMut(&CaptureBlock<'_>),
) -> windows::core::Result<()> {
    let ch = usize::from(format.channels).max(1);
    loop {
        // SAFETY: `capture` is a live capture client of a started stream.
        if unsafe { capture.GetNextPacketSize() }? == 0 {
            return Ok(());
        }
        let (mut data, mut frames, mut flags, mut qpc) = (std::ptr::null_mut::<u8>(), 0u32, 0u32, 0u64);
        // SAFETY: every pointer is to a live local; no device position is asked for.
        unsafe { capture.GetBuffer(&mut data, &mut frames, &mut flags, None, Some(&mut qpc)) }?;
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

/// Open the render endpoint `id` in exclusive mode at its device format (`rate`, the session's,
/// first) and have the callback that `make` builds for the opened format render each period:
/// interleaved f32, as many channels as the format has (the second argument), on the stream's own
/// thread. `make` is called once there before the stream starts, so it may allocate. `on_error`
/// hears once why the stream stopped, if it stops by itself.
pub fn open_render<M, F, E>(id: &str, rate: Option<u32>, make: M, mut on_error: E) -> Result<Stream, OpenError>
where
    M: FnOnce(&WaveFormat) -> F + Send + 'static,
    F: FnMut(&mut [f32], usize),
    E: FnMut(StreamError) + Send + 'static,
{
    let id = id.to_owned();
    spawn_stream("wasapi render", move |stop, opened| {
        let (o, event) = match start(&id, rate, Mode::Exclusive) {
            Ok(s) => s,
            Err(e) => return opened(Err(e)),
        };
        // SAFETY: the client is initialised; COM is initialised on this thread.
        let render = match unsafe { o.client.GetService::<IAudioRenderClient>() } {
            Ok(r) => r,
            Err(e) => return opened(Err(failed("GetService(IAudioRenderClient)", &e))),
        };
        let mut fill = make(&o.format);
        // Start on a buffer of silence, as the exclusive event-driven model asks.
        // SAFETY: the whole buffer is asked for and released at once, before Start.
        let primed = unsafe { render.GetBuffer(o.frames).and_then(|_| render.ReleaseBuffer(o.frames, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) };
        // SAFETY: the client is initialised.
        if let Err(e) = primed.and_then(|()| unsafe { o.client.Start() }) {
            return opened(Err(failed("IAudioClient::Start", &e)));
        }
        opened(Ok((o.format, o.frames)));
        let _task = ProAudio::join();
        let ch = usize::from(o.format.channels).max(1);
        let mut scratch = vec![0.0f32; o.frames as usize * ch];
        let bytes = o.frames as usize * o.format.block_align();
        while !stop.load(Ordering::Acquire) {
            // SAFETY: `event` is a live event handle.
            if unsafe { WaitForSingleObject(event.0, WAIT_MS) } != WAIT_OBJECT_0 {
                continue;
            }
            // SAFETY: in exclusive event-driven mode each period takes the whole buffer; it is
            // written within its size and released at once.
            let done = unsafe {
                render.GetBuffer(o.frames).and_then(|p| {
                    fill(&mut scratch, ch);
                    if !p.is_null() {
                        o.format.encode(&scratch, std::slice::from_raw_parts_mut(p, bytes));
                    }
                    render.ReleaseBuffer(o.frames, 0)
                })
            };
            if let Err(e) = done {
                on_error(stream_error(&e));
                break;
            }
        }
        // SAFETY: the client is initialised; stopping a stopped client is harmless.
        let _ = unsafe { o.client.Stop() };
    })
}
