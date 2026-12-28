//! The WinMM calls: listing the input ports, opening one with a callback, and closing it
//! (`close` decides; this module only makes the calls). And the device notification that reports
//! a port's device removed (`watch` decides which connections that concerns).
//!
//! Every `unsafe` block of the crate is here. The memory WinMM is given (the callback's
//! [`Context`], the SysEx buffer headers and their data) lives on the heap at a fixed address
//! from `midiInOpen` until [`close::close`] says it may go, and is never freed otherwise.
//!
//! The callback makes no WinMM call: a SysEx buffer it gets back is queued again by the
//! connection's own thread ([`requeue`](crate::requeue)), which closing stops and waits for first.

use crate::close::{self, Closed, Handle, Limits, NO_ERROR, Stuck};
use crate::requeue::Requeue;
use crate::sysex::{self, Back};
use std::cell::UnsafeCell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::{self, NonNull, addr_of, addr_of_mut};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    CM_NOTIFY_ACTION, CM_NOTIFY_ACTION_DEVICEINTERFACEREMOVAL, CM_NOTIFY_EVENT_DATA, CM_NOTIFY_FILTER, CM_NOTIFY_FILTER_FLAG_ALL_INTERFACE_CLASSES,
    CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE, CM_Register_Notification, CR_SUCCESS, HCMNOTIFICATION,
};
use windows_sys::Win32::Media::Audio::{
    CALLBACK_FUNCTION, HMIDIIN, MHDR_INQUEUE, MIDIHDR, MIDIINCAPSW, midiInAddBuffer, midiInClose, midiInGetDevCapsW, midiInGetNumDevs, midiInMessage,
    midiInOpen, midiInPrepareHeader, midiInReset, midiInStart, midiInStop, midiInUnprepareHeader,
};
use windows_sys::Win32::Media::Multimedia::{DRV_QUERYDEVICEINTERFACE, DRV_QUERYDEVICEINTERFACESIZE, HDRVR};
use windows_sys::Win32::Media::{MM_MIM_CLOSE, MM_MIM_DATA, MM_MIM_LONGDATA, MM_MIM_LONGERROR};

/// SysEx buffers queued on a connection that takes SysEx, and the size of each.
const SYSEX_BUFFERS: usize = 4;
const SYSEX_BUFFER_SIZE: usize = 1024;
/// The longest device interface path read (in bytes; real ones are a few hundred).
const INTERFACE_PATH_MAX: u32 = 4096;
/// Closing tries 4 rounds and waits up to 25 × 4 ms (100 ms) for buffers in each, and as long
/// for the driver's last callback: at most about half a second, on a device that went away with
/// buffers queued.
const LIMITS: Limits = Limits { rounds: 4, pauses: 25 };
const PAUSE: Duration = Duration::from_millis(4);
const HEADER_SIZE: u32 = size_of::<MIDIHDR>() as u32;

/// The ports whose handle could not be closed, by [`Port::key`].
static STUCK: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// The generations of the names of ports without an interface path ([`crate::list::stand_in_ids`]),
/// kept from one listing to the next.
static GENERATIONS: Mutex<crate::list::Generations> = Mutex::new(crate::list::Generations::new());

/// The interface paths of the open connections, which a device removal marks.
static WATCH: Mutex<crate::watch::Watch> = Mutex::new(crate::watch::Watch::new());

/// Whether the device notification is registered (once per process, at the first open; it is
/// never unregistered).
static NOTIFIED: OnceLock<bool> = OnceLock::new();

/// A MIDI input port the system lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Port {
    /// The name the device gives (`szPname`, at most 31 characters).
    pub name: String,
    /// The device interface path: the same for the same device while it is there, and what
    /// tells two ports with one name apart. A port whose driver gives no interface path (an
    /// older, non-Plug and Play driver) has `#1@0`, `#2@0`, … instead: its place among the ports
    /// of its name that have none, in the system's order, and a generation that goes up when one
    /// of them goes away. Then the others change identity: which one went cannot be told, so none
    /// takes over the identity of another. One more coming keeps the others' identities.
    pub id: String,
    /// The interface path as WinMM gives it, without its terminating zero; empty when there is
    /// none.
    wide_id: Vec<u16>,
    /// The port's place (from 0) among the listed ports with its name and `wide_id`.
    place: usize,
}

impl Port {
    /// What marks the port as stuck: its path, or for one without, its place among the ports of
    /// its name without one (not the count, which changes when another of them goes).
    fn key(&self) -> String {
        format!("{}\u{1f}{}\u{1f}{}", String::from_utf16_lossy(&self.wide_id), self.place, self.name)
    }

    /// Whether a handle to this port could not be closed earlier in this process. Opening the
    /// port again would then very likely deliver nothing until the process ends.
    pub fn is_stuck(&self) -> bool {
        STUCK.lock().unwrap_or_else(PoisonError::into_inner).contains(&self.key())
    }

    /// The device number the port has now (it shifts when another port goes away).
    fn number(&self) -> Option<u32> {
        crate::list::number_of((0..device_count()).map(port_at), &self.name, &self.wide_id, self.place)
    }
}

/// The MIDI input ports there are now.
pub fn ports() -> Vec<Port> {
    let listed: Vec<(String, Vec<u16>)> = (0..device_count()).filter_map(port_at).collect();
    let places = crate::list::places(&listed);
    let stand_ins = crate::list::stand_in_ids(&listed, &mut GENERATIONS.lock().unwrap_or_else(PoisonError::into_inner));
    listed
        .into_iter()
        .zip(places)
        .zip(stand_ins)
        .map(|(((name, wide_id), place), stand_in)| {
            let id = if wide_id.is_empty() { stand_in } else { String::from_utf16_lossy(&wide_id) };
            Port { name, id, wide_id, place }
        })
        .collect()
}

fn device_count() -> u32 {
    // SAFETY: takes no arguments.
    unsafe { midiInGetNumDevs() }
}

/// The name and interface path (empty when it has none) of port `number`, or `None` when it is
/// gone or does not say what it is.
fn port_at(number: u32) -> Option<(String, Vec<u16>)> {
    // SAFETY: MIDIINCAPSW is plain data (integers and an array of u16), so all zeros is a value.
    let mut caps: MIDIINCAPSW = unsafe { std::mem::zeroed() };
    // SAFETY: `caps` is a writable MIDIINCAPSW and the size passed is its size.
    if unsafe { midiInGetDevCapsW(number as usize, &mut caps, size_of::<MIDIINCAPSW>() as u32) } != NO_ERROR {
        return None;
    }
    // The struct is packed: copy the array out rather than borrow it.
    let pname = caps.szPname;
    let name = String::from_utf16_lossy(&pname[..pname.iter().position(|&c| c == 0).unwrap_or(pname.len())]);
    // A port that answered the query above is there: one whose driver gives no interface path
    // (the size query fails, or succeeds with size 0) is listed without one.
    Some((name, interface_path(number).unwrap_or_default()))
}

/// The device interface path of port `number` (`DRV_QUERYDEVICEINTERFACE`); `None` when the
/// driver gives none.
fn interface_path(number: u32) -> Option<Vec<u16>> {
    // A device number stands in for the handle in these two queries.
    let device = ptr::without_provenance_mut::<core::ffi::c_void>(number as usize);
    let mut size: u32 = 0;
    // SAFETY: the query writes the path's size in bytes into the u32 it is given.
    if unsafe { midiInMessage(device, DRV_QUERYDEVICEINTERFACESIZE, addr_of_mut!(size) as usize, 0) } != NO_ERROR {
        return None;
    }
    if !(2..=INTERFACE_PATH_MAX).contains(&size) {
        return None;
    }
    let mut path = vec![0u16; size as usize / 2];
    // SAFETY: `path` has room for `size` bytes (rounded down to whole u16s, and the size passed
    // says so), and the query writes at most that many.
    if unsafe { midiInMessage(device, DRV_QUERYDEVICEINTERFACE, path.as_mut_ptr() as usize, path.len() * 2) } != NO_ERROR {
        return None;
    }
    let end = path.iter().position(|&c| c == 0).unwrap_or(path.len());
    path.truncate(end);
    Some(path)
}

/// What the callback of one connection uses. Shared with the driver's thread through a raw
/// pointer (the callback instance), so it only holds what may be used from there.
struct Context {
    /// Set first when the connection closes: the callback then does nothing more.
    closed: AtomicBool,
    /// Set just before `midiInClose` is called.
    close_called: AtomicBool,
    /// The callback got `MIM_CLOSE` after `midiInClose` was called.
    close_seen: AtomicBool,
    /// The callback got `MIM_CLOSE` before that: the driver closed the handle on its own (its
    /// device went away, or the driver dropped it for another reason; either way it hears
    /// nothing more).
    lost: AtomicBool,
    state: Mutex<State>,
    /// The SysEx buffer headers and their data, written by the driver.
    headers: Box<[Header]>,
    data: Box<[UnsafeCell<[u8; SYSEX_BUFFER_SIZE]>]>,
    /// Whether the driver gave each buffer back (or never had it).
    returned: Box<[AtomicBool]>,
    /// The open handle (an address), for queueing a SysEx buffer again.
    handle: AtomicUsize,
    /// The buffers the callback got back, for the connection's thread to queue again.
    requeue: Requeue,
}

/// A SysEx buffer header. `MIDIHDR` is packed; this keeps its 32-bit fields aligned, so that its
/// flags can be read while the driver may write them.
#[repr(C, align(8))]
struct Header(UnsafeCell<MIDIHDR>);

impl Header {
    fn get(&self) -> *mut MIDIHDR {
        self.0.get()
    }
}

/// What the callback changes, under the lock that closing takes to stop it.
struct State {
    /// What the messages go to; taken away when the connection closes.
    on_message: Option<Box<dyn FnMut(&[u8]) + Send>>,
}

impl Context {
    fn new(on_message: Box<dyn FnMut(&[u8]) + Send>, buffers: usize) -> Context {
        let data: Box<[UnsafeCell<[u8; SYSEX_BUFFER_SIZE]>]> = (0..buffers).map(|_| UnsafeCell::new([0; SYSEX_BUFFER_SIZE])).collect();
        let headers = data
            .iter()
            .enumerate()
            .map(|(i, d)| {
                Header(UnsafeCell::new(MIDIHDR {
                    lpData: d.get().cast(),
                    dwBufferLength: SYSEX_BUFFER_SIZE as u32,
                    dwBytesRecorded: 0,
                    dwUser: i,
                    dwFlags: 0,
                    lpNext: ptr::null_mut(),
                    reserved: 0,
                    dwOffset: 0,
                    dwReserved: [0; 8],
                }))
            })
            .collect();
        Context {
            closed: AtomicBool::new(false),
            close_called: AtomicBool::new(false),
            close_seen: AtomicBool::new(false),
            lost: AtomicBool::new(false),
            state: Mutex::new(State { on_message: Some(on_message) }),
            headers,
            data,
            returned: (0..buffers).map(|_| AtomicBool::new(true)).collect(),
            handle: AtomicUsize::new(0),
            requeue: Requeue::new(buffers),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Queue buffer `index` on the handle, unless the connection is closing. Never from the
    /// callback: from the thread that opens the connection, before input starts, and then from
    /// the connection's thread, which closing stops and waits for before it resets the handle, so
    /// closing cannot start between the check and the call.
    fn queue(&self, index: usize) -> u32 {
        let Some(header) = self.headers.get(index) else { return NO_ERROR };
        let Some(returned) = self.returned.get(index) else { return NO_ERROR };
        if self.closed.load(Ordering::Acquire) {
            return NO_ERROR;
        }
        returned.store(false, Ordering::Release);
        // SAFETY: `header` was prepared on this handle, lives as long as the handle may use it
        // (see the module docs), and the size is a MIDIHDR's.
        let r = unsafe { midiInAddBuffer(self.handle.load(Ordering::Acquire) as HMIDIIN, header.get(), HEADER_SIZE) };
        if r != NO_ERROR {
            returned.store(true, Ordering::Release);
        }
        r
    }
}

/// Pass `bytes` on, unless the connection is closing.
fn deliver(state: &mut State, bytes: &[u8]) {
    if let Some(f) = state.on_message.as_mut() {
        // A panic must not unwind into WinMM.
        let _ = catch_unwind(AssertUnwindSafe(|| f(bytes)));
    }
}

/// The length of a short message with this status byte (`None`: not a status byte).
fn short_len(status: u8) -> Option<usize> {
    Some(match status {
        0x00..=0x7F => return None,
        0x80..=0xBF | 0xE0..=0xEF | 0xF2 => 3,
        0xC0..=0xDF | 0xF1 | 0xF3 => 2,
        _ => 1,
    })
}

/// The WinMM input callback (`MidiInProc`). `instance` is the connection's [`Context`].
unsafe extern "system" fn on_input(_handle: HDRVR, message: u32, instance: usize, param1: usize, _param2: usize) {
    // SAFETY: `instance` is the Context pointer this callback was registered with. It is freed
    // only after `midiInClose` succeeded and this callback got `MIM_CLOSE`, its last message;
    // when that cannot be made sure of, it is never freed.
    let ctx = unsafe { &*(instance as *const Context) };
    match message {
        // Only a `MIM_CLOSE` after `midiInClose` was called stands for the close that frees the
        // context: one before it (while the connection is in use, or while closing waits for its
        // buffers) is the driver's own.
        MM_MIM_CLOSE if ctx.close_called.load(Ordering::Acquire) => ctx.close_seen.store(true, Ordering::Release),
        MM_MIM_CLOSE => ctx.lost.store(true, Ordering::Release),
        _ if ctx.closed.load(Ordering::Acquire) => {
            // Buffers coming back while closing: note it, do not queue them again.
            if matches!(message, MM_MIM_LONGDATA | MM_MIM_LONGERROR) {
                mark_returned(ctx, param1);
            }
        }
        MM_MIM_DATA => {
            let bytes = (param1 as u32).to_le_bytes();
            let Some(len) = short_len(bytes[0]) else { return };
            let mut state = ctx.lock();
            deliver(&mut state, &bytes[..len]);
        }
        MM_MIM_LONGDATA | MM_MIM_LONGERROR => long_message(ctx, message, param1),
        _ => {}
    }
}

/// Buffer `header` came back; its index, if it is one of this connection's.
fn mark_returned(ctx: &Context, header: usize) -> Option<usize> {
    let index = ctx.headers.iter().position(|h| h.get() as usize == header)?;
    ctx.returned.get(index)?.store(true, Ordering::Release);
    Some(index)
}

/// A SysEx buffer came back with a piece of a message, or with an error (see [`sysex`]).
fn long_message(ctx: &Context, message: u32, header: usize) {
    let Some(index) = mark_returned(ctx, header) else { return };
    let (Some(h), Some(d)) = (ctx.headers.get(index), ctx.data.get(index)) else { return };
    // SAFETY: the driver gave this header back (it is done with it until it is queued again),
    // and the header is packed, so the field is read unaligned through a raw pointer.
    let recorded = unsafe { ptr::read_unaligned(addr_of!((*h.get()).dwBytesRecorded)) } as usize;
    let mut state = ctx.lock();
    // SAFETY: as above; the driver wrote `recorded` bytes (at most the buffer's length) into
    // this buffer's data, which nothing else writes while it is not queued.
    let data: &[u8; SYSEX_BUFFER_SIZE] = unsafe { &*d.get() };
    let back = if message == MM_MIM_LONGDATA { Back::Data } else { Back::Error };
    let returned = sysex::returned(back, recorded, data);
    if let Some(piece) = returned.piece {
        deliver(&mut state, piece);
    }
    drop(state);
    if returned.queue {
        // Not from here: no multimedia call inside the callback (see `requeue`).
        ctx.requeue.ask(index);
    }
}

/// The context, for the connection's thread that queues SysEx buffers again.
struct Shared(NonNull<Context>);

// SAFETY: that thread uses the context only through atomics, its locks and WinMM calls on the
// handle (see `Input`'s Send), and it ends before the context is freed or kept: `Input`'s Drop
// stops and joins it first.
unsafe impl Send for Shared {}

/// Queue SysEx buffers again as the callback gets them back, until the connection closes.
fn requeue_buffers(shared: Shared) {
    // SAFETY: see `Shared`; the context outlives this thread.
    let ctx = unsafe { shared.0.as_ref() };
    ctx.requeue.run(|index| {
        let r = ctx.queue(index);
        if r != NO_ERROR {
            log::warn!("MIDI input: a SysEx buffer could not be queued again (WinMM error {r})");
        }
    });
}

/// How an open connection's device was found gone ([`Input::lost`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lost {
    /// The driver closed the handle on its own (`MIM_CLOSE`), and no removal was reported.
    DriverClosed,
    /// The system reported the device interface of the port removed.
    Removed,
}

/// The device notification's callback: a device interface was added or removed. Runs on a
/// thread of the system's; it marks the connections to a removed interface ([`WATCH`]).
unsafe extern "system" fn on_device_change(
    _notify: HCMNOTIFICATION,
    _context: *const core::ffi::c_void,
    action: CM_NOTIFY_ACTION,
    data: *const CM_NOTIFY_EVENT_DATA,
    size: u32,
) -> u32 {
    if action != CM_NOTIFY_ACTION_DEVICEINTERFACEREMOVAL || data.is_null() {
        return 0;
    }
    // SAFETY: the system passes event data of `size` bytes for an interface event: the class
    // and a zero-terminated path that runs to at most the end of the data. Only the address of
    // the path is taken here.
    let path = unsafe { addr_of!((*data).u.DeviceInterface.SymbolicLink) }.cast::<u16>();
    let offset = (path as usize).wrapping_sub(data as usize);
    let room = (size as usize).saturating_sub(offset) / 2;
    // SAFETY: `room` u16s from `path` lie within the event data (see above).
    let all = unsafe { std::slice::from_raw_parts(path, room) };
    let path = &all[..all.iter().position(|&c| c == 0).unwrap_or(all.len())];
    // A panic must not unwind into the system.
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let marked = WATCH.lock().unwrap_or_else(PoisonError::into_inner).removed(path);
        if marked > 0 {
            log::info!("MIDI input: the system reported the device of {marked} open input(s) removed");
        } else {
            log::debug!("MIDI input: device interface removed, no open input on it: {}", String::from_utf16_lossy(path));
        }
    }));
    0
}

/// Register the device notification once per process; whether it is registered.
fn follow_removals() -> bool {
    *NOTIFIED.get_or_init(|| {
        // SAFETY: CM_NOTIFY_FILTER is plain data; all zeros is a valid value of its union.
        let mut filter: CM_NOTIFY_FILTER = unsafe { std::mem::zeroed() };
        filter.cbSize = size_of::<CM_NOTIFY_FILTER>() as u32;
        filter.Flags = CM_NOTIFY_FILTER_FLAG_ALL_INTERFACE_CLASSES;
        filter.FilterType = CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE;
        let mut notify: HCMNOTIFICATION = ptr::null_mut();
        // SAFETY: the filter is filled in as the call asks; the callback has its signature and
        // uses no context. The registration is kept for the rest of the process.
        let r = unsafe { CM_Register_Notification(&filter, ptr::null(), Some(on_device_change), &mut notify) };
        if r == CR_SUCCESS {
            true
        } else {
            log::warn!(
                "MIDI input: device removals are not followed (error {r}); a device replugged quickly is found only when its driver closes the connection"
            );
            false
        }
    })
}

/// An open MIDI input port. Dropping it closes the port.
pub struct Input {
    ctx: NonNull<Context>,
    handle: HMIDIIN,
    /// This connection in [`WATCH`], and the mark a removal of its device sets.
    watched: (u64, Arc<AtomicBool>),
    /// Buffers prepared on the handle, from the first.
    prepared: usize,
    port: Port,
    /// The thread that queues SysEx buffers again; only with SysEx.
    requeue: Option<JoinHandle<()>>,
}

// SAFETY: the handle and the context pointer may be used from any thread; WinMM calls on one
// handle are not tied to the thread that opened it, and the context is only touched through
// atomics and its lock.
unsafe impl Send for Input {}

impl Input {
    /// Open `port` and pass every message it sends to `on_message`, on a thread of the system's.
    /// With `sysex`, SysEx messages come too, in pieces as the driver gives the buffers back (each
    /// at most 1 KiB; the first begins with `F0`, the last ends with `F7`; see the `sysex`
    /// module), and `on_message` joins them. Without, no buffers are queued on the handle, so
    /// closing it does not depend on the driver giving them back.
    pub fn open(port: &Port, sysex: bool, on_message: Box<dyn FnMut(&[u8]) + Send>) -> Result<Input, String> {
        if port.is_stuck() {
            return Err("its previous connection could not be closed".to_string());
        }
        let number = port.number().ok_or_else(|| "the port is gone".to_string())?;
        let buffers = if sysex { SYSEX_BUFFERS } else { 0 };
        follow_removals();
        // Followed before it is opened: a removal while it opens marks it too. A removal reported
        // late (the port's earlier interface, gone before this opens) can mark it while it works:
        // it is then closed and opened again once.
        let watched = WATCH.lock().unwrap_or_else(PoisonError::into_inner).add(&port.wide_id);
        let ctx = NonNull::from(Box::leak(Box::new(Context::new(on_message, buffers))));
        let mut handle: HMIDIIN = ptr::null_mut();
        // SAFETY: `handle` is writable; the callback has MidiInProc's signature and `ctx` stays
        // valid for as long as it may be called (see `on_input`).
        let r = unsafe { midiInOpen(&mut handle, number, on_input as *const () as usize, ctx.as_ptr() as usize, CALLBACK_FUNCTION) };
        if r != NO_ERROR {
            // SAFETY: no handle was opened, so nothing else holds the pointer.
            drop(unsafe { Box::from_raw(ctx.as_ptr()) });
            WATCH.lock().unwrap_or_else(PoisonError::into_inner).forget(watched.0);
            return Err(format!("it could not be opened (WinMM error {r})"));
        }
        // From here on, a failure closes the handle through `Drop`.
        let mut input = Input { ctx, handle, watched, prepared: 0, port: port.clone(), requeue: None };
        input.start()?;
        Ok(input)
    }

    /// Queue the SysEx buffers and start input.
    fn start(&mut self) -> Result<(), String> {
        self.context().handle.store(self.handle as usize, Ordering::Release);
        if !self.context().headers.is_empty() {
            let shared = Shared(self.ctx);
            let thread = std::thread::Builder::new().name("MIDI input SysEx".to_string()).spawn(move || requeue_buffers(shared));
            self.requeue = Some(thread.map_err(|e| format!("its SysEx thread could not be started ({e})"))?);
        }
        for i in 0..self.context().headers.len() {
            let Some(header) = self.context().headers.get(i).map(Header::get) else { break };
            // SAFETY: the handle is open; the header and its data live at a fixed address until
            // closing frees them.
            let r = unsafe { midiInPrepareHeader(self.handle, header, HEADER_SIZE) };
            if r != NO_ERROR {
                return Err(format!("a SysEx buffer could not be prepared (WinMM error {r})"));
            }
            self.prepared = i + 1;
            let r = self.context().queue(i);
            if r != NO_ERROR {
                return Err(format!("a SysEx buffer could not be queued (WinMM error {r})"));
            }
        }
        // SAFETY: the handle is open.
        let r = unsafe { midiInStart(self.handle) };
        if r != NO_ERROR {
            return Err(format!("input could not be started (WinMM error {r})"));
        }
        Ok(())
    }

    /// Whether the port's device went away while this connection was open, and how that was
    /// found: the connection hears nothing more, even when the port is listed again (it was
    /// removed and created again). Close it and open the port again. A port without an interface
    /// path is found gone only when its driver closes the handle.
    pub fn lost(&self) -> Option<Lost> {
        if self.watched.1.load(Ordering::Acquire) {
            Some(Lost::Removed)
        } else if self.context().lost.load(Ordering::Acquire) {
            Some(Lost::DriverClosed)
        } else {
            None
        }
    }

    fn context(&self) -> &Context {
        // SAFETY: the context is freed only in `drop`, after which `self` is gone.
        unsafe { self.ctx.as_ref() }
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        WATCH.lock().unwrap_or_else(PoisonError::into_inner).forget(self.watched.0);
        let requeue = self.requeue.take();
        let ctx = self.context();
        {
            // Under the lock: a message being passed on finishes first, none is passed on after,
            // and what the messages went to (with what it holds) goes now.
            let mut state = ctx.lock();
            ctx.closed.store(true, Ordering::Release);
            state.on_message = None;
        }
        // No buffer is queued from here on: a queueing under way ends before the handle is reset.
        ctx.requeue.stop();
        if let Some(thread) = requeue
            && thread.join().is_err()
        {
            // It stopped early: SysEx buffers that came back since were not queued again.
            log::warn!("MIDI input {}: the thread that queues SysEx buffers again had stopped", self.port.name);
        }
        let outcome = close::close(&mut Open { handle: self.handle, ctx, prepared: self.prepared }, self.prepared, &LIMITS);
        match outcome {
            Closed::Clean => {
                // SAFETY: the handle is closed, every buffer is unprepared and the callback got
                // its last message: nothing else uses the context.
                drop(unsafe { Box::from_raw(self.ctx.as_ptr()) });
            }
            Closed::Keep(why) => {
                // The driver closed the handle on its own before: `midiInClose` may fail on it, and
                // no second `MIM_CLOSE` may come. That is no handle left open on the port, so the
                // port is not marked stuck (it is to be opened again); the memory is kept all the
                // same, as the driver's handling of the handle cannot be told.
                let driver_closed = ctx.lost.load(Ordering::Acquire);
                let what = match why {
                    Stuck::Open(r) if driver_closed => format!("the driver had closed it, and closing it again failed (WinMM error {r})"),
                    Stuck::Open(r) => {
                        STUCK.lock().unwrap_or_else(PoisonError::into_inner).push(self.port.key());
                        format!("it could not be closed (WinMM error {r}); it may stay silent until SoundCraft restarts")
                    }
                    Stuck::Buffers(n) => format!("{n} SysEx buffer(s) could not be released"),
                    Stuck::NoCloseNotice => "the system did not confirm that it closed".to_string(),
                };
                // The context stays allocated for the rest of the process (a few hundred bytes,
                // and the SysEx buffers if any): WinMM may still use it.
                if driver_closed {
                    log::info!("MIDI input {}: keeping its connection's memory: {what}", self.port.name);
                } else {
                    log::warn!("MIDI input {}: keeping its connection's memory: {what}", self.port.name);
                }
            }
        }
    }
}

/// [`Handle`] on an open WinMM input handle.
struct Open<'a> {
    handle: HMIDIIN,
    ctx: &'a Context,
    prepared: usize,
}

impl Handle for Open<'_> {
    fn stop(&mut self) -> u32 {
        // SAFETY: the handle is open (closing has not succeeded yet).
        unsafe { midiInStop(self.handle) }
    }
    fn reset(&mut self) -> u32 {
        // SAFETY: as above.
        unsafe { midiInReset(self.handle) }
    }
    fn returned(&self, index: usize) -> bool {
        let (Some(r), Some(h)) = (self.ctx.returned.get(index), self.ctx.headers.get(index)) else { return true };
        // SAFETY: the header lives as long as the context and is aligned (`Header`), so its flags
        // field is too; the driver may write them, so they are read volatile.
        let flags = unsafe { ptr::read_volatile(addr_of!((*h.get()).dwFlags)) };
        r.load(Ordering::Acquire) || flags & MHDR_INQUEUE == 0
    }
    fn unprepare(&mut self, index: usize) -> u32 {
        let Some(h) = self.ctx.headers.get(index).filter(|_| index < self.prepared) else { return NO_ERROR };
        // SAFETY: the handle is open and the header was prepared on it.
        unsafe { midiInUnprepareHeader(self.handle, h.get(), HEADER_SIZE) }
    }
    fn close(&mut self) -> u32 {
        // A `MIM_CLOSE` from here on is this close's (see `on_input`).
        self.ctx.close_called.store(true, Ordering::Release);
        // SAFETY: the handle is open; after this succeeds it is not used again.
        unsafe { midiInClose(self.handle) }
    }
    fn close_seen(&self) -> bool {
        self.ctx.close_seen.load(Ordering::Acquire)
    }
    fn pause(&mut self) {
        std::thread::sleep(PAUSE);
    }
}
