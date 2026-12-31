use super::module::tuid_bytes;
use super::{
    Arc, AtomicBool, AtomicU32, Class, ComPtr, ComRef, ComWrapper, EDIT_CAP, FUnknown, IComponentHandler2Trait, IComponentHandlerTrait,
    IConnectionPointTrait, IHostApplicationTrait, Interface, Mutex, Ordering, PoisonError, TryLockError, c_void, sb, sv, write_c16,
};
use std::collections::{HashMap, VecDeque};
use vst3::com_scrape_types::{Construct, Guid, Header, Inherits, Unknown, Wrapper};

// ---- host-side COM objects -----------------------------------------------------------------

/// The host context handed to `initialize` (`IHostApplication`) and to the controller
/// (`IComponentHandler`: parameter edits made in the plugin's editor are queued for the UI, whose
/// editor handle passes them on to the processor and reports them for the session; `IComponentHandler2`: a
/// change its parameters don't show).
pub(crate) struct HostContext {
    /// The latency the plugin last gave. The audio thread takes it from here instead of asking.
    pub latency: AtomicU32,
    pub restart_requested: AtomicBool,
    /// The plugin said its state changed (`setDirty`).
    pub dirty: AtomicBool,
    /// The plugin said the parameter Program Change drives, or its step count, may have changed
    /// (`kMidiCCAssignmentChanged`, or `kParamTitlesChanged`, which covers step counts).
    pub program_params_changed: AtomicBool,
    /// `performEdit` values (normalized), bounded by `EDIT_CAP`.
    pub edits: Mutex<Vec<(u32, f64)>>,
}

impl Default for HostContext {
    fn default() -> Self {
        HostContext {
            latency: AtomicU32::new(0),
            restart_requested: AtomicBool::new(false),
            dirty: AtomicBool::new(false),
            program_params_changed: AtomicBool::new(false),
            edits: Mutex::new(Vec::with_capacity(EDIT_CAP)),
        }
    }
}

thread_local! {
    /// This thread is reading a plugin's state (see [`HostContext::while_read`]).
    static READING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

impl HostContext {
    /// Runs `read`, which asks a plugin for its state. A `setDirty` from inside it says nothing new: heard, it
    /// would ask for the next read, and so on.
    pub fn while_read<T>(read: impl FnOnce() -> T) -> T {
        let was = READING.replace(true);
        let out = read();
        READING.set(was);
        out
    }

    /// Takes the queued editor edits.
    pub fn take_edits(&self) -> Vec<(u32, f64)> {
        let mut e = self.edits.lock().unwrap_or_else(PoisonError::into_inner);
        let out = e.clone();
        e.clear();
        out
    }
}

#[cfg(not(target_os = "linux"))]
impl Class for HostContext {
    type Interfaces = (sv::IHostApplication, sv::IComponentHandler, sv::IComponentHandler2);
}

/// On Linux the host context is also the plugin's `IWaylandHost` (VST3 3.8): Wayland editors draw
/// on the connection it hands out, the one SoundCraft's editor windows are on.
#[cfg(target_os = "linux")]
impl Class for HostContext {
    type Interfaces = (sv::IHostApplication, sv::IComponentHandler, sb::IWaylandHost);
}

#[cfg(target_os = "linux")]
impl sb::IWaylandHostTrait for HostContext {
    unsafe fn openWaylandConnection(&self) -> *mut vst3::wl_display {
        super::window::wayland_display().cast::<vst3::wl_display>()
    }

    /// The connection is shared and stays open for the process.
    unsafe fn closeWaylandConnection(&self, _display: *mut vst3::wl_display) -> sb::tresult {
        sb::kResultOk
    }
}

/// The `IWaylandHost` that `IHostApplication::createInstance` hands out, the way the SDK says
/// plugins get it. Like the host context's, it hands out the one shared connection, so every
/// instance of it is the same host.
#[cfg(target_os = "linux")]
#[derive(Default)]
struct WaylandHost;

#[cfg(target_os = "linux")]
impl Class for WaylandHost {
    type Interfaces = (sb::IWaylandHost,);
}

#[cfg(target_os = "linux")]
impl sb::IWaylandHostTrait for WaylandHost {
    unsafe fn openWaylandConnection(&self) -> *mut vst3::wl_display {
        super::window::wayland_display().cast::<vst3::wl_display>()
    }

    /// The connection is shared and stays open for the process.
    unsafe fn closeWaylandConnection(&self, _display: *mut vst3::wl_display) -> sb::tresult {
        sb::kResultOk
    }
}

impl IHostApplicationTrait for HostContext {
    unsafe fn getName(&self, name: *mut sv::String128) -> sb::tresult {
        // SAFETY: the plugin passes a pointer to a writable String128 (or null, handled).
        match unsafe { name.as_mut() } {
            Some(n) => {
                write_c16("SoundCraft", n);
                sb::kResultOk
            }
            None => sb::kInvalidArgument,
        }
    }

    /// Creates the objects plugins may ask the host for: `IMessage` (what a controller and its
    /// processor send each other through `IConnectionPoint::notify`), `IAttributeList` and, on
    /// Linux, `IWaylandHost` (VST3 3.8).
    /// Plugins that talk between their halves this way fail without them (Line 6 Helix
    /// reported "Failed to get content database recovery info (Out of memory condition)").
    unsafe fn createInstance(&self, cid: *mut sb::TUID, iid: *mut sb::TUID, obj: *mut *mut c_void) -> sb::tresult {
        // SAFETY: `obj` is the plugin's out-pointer (or null, handled).
        let Some(out) = (unsafe { obj.as_mut() }) else { return sb::kInvalidArgument };
        *out = std::ptr::null_mut();
        // SAFETY: `cid` and `iid` point to 16-byte TUIDs (or are null, handled).
        let (Some(cid), Some(iid)) = (unsafe { cid.as_ref() }, unsafe { iid.as_ref() }) else { return sb::kInvalidArgument };
        let (cid, iid) = (tuid_bytes(cid), tuid_bytes(iid));
        let wants = |class: [u8; 16]| cid == class && (iid == class || iid == FUnknown::IID);
        let made = if wants(sv::IMessage::IID) {
            HostMessage::default().into_com().map(|p| p.into_raw().cast::<c_void>())
        } else if wants(sv::IAttributeList::IID) {
            ComWrapper::new(HostAttributes::default()).to_com_ptr::<sv::IAttributeList>().map(|p| p.into_raw().cast::<c_void>())
        } else {
            wayland_host(wants)
        };
        match made {
            Some(p) => {
                *out = p;
                sb::kResultOk
            }
            None => sb::kResultFalse,
        }
    }
}

/// A new `IWaylandHost` for `createInstance`, when that is what `wants` asks for.
#[cfg(target_os = "linux")]
fn wayland_host(wants: impl Fn([u8; 16]) -> bool) -> Option<*mut c_void> {
    if !wants(sb::IWaylandHost::IID) {
        return None;
    }
    ComWrapper::new(WaylandHost).to_com_ptr::<sb::IWaylandHost>().map(|p| p.into_raw().cast::<c_void>())
}

/// No `IWaylandHost` off Linux.
#[cfg(not(target_os = "linux"))]
fn wayland_host(_wants: impl Fn([u8; 16]) -> bool) -> Option<*mut c_void> {
    None
}

impl IComponentHandlerTrait for HostContext {
    unsafe fn beginEdit(&self, _id: sv::ParamID) -> sb::tresult {
        sb::kResultOk
    }
    unsafe fn performEdit(&self, id: sv::ParamID, value: sv::ParamValue) -> sb::tresult {
        if value.is_finite() {
            let mut e = self.edits.lock().unwrap_or_else(PoisonError::into_inner);
            let v = value.clamp(0.0, 1.0);
            if let Some(x) = e.iter_mut().find(|(i, _)| *i == id) {
                x.1 = v;
            } else if e.len() < EDIT_CAP {
                e.push((id, v));
            }
        }
        sb::kResultOk
    }
    unsafe fn endEdit(&self, _id: sv::ParamID) -> sb::tresult {
        sb::kResultOk
    }
    /// `kLatencyChanged` needs nothing here: every `idle` asks for the latency, since some plugins
    /// announce a new one late or never.
    unsafe fn restartComponent(&self, flags: sb::int32) -> sb::tresult {
        let programs = sv::RestartFlags_::kMidiCCAssignmentChanged as u32 | sv::RestartFlags_::kParamTitlesChanged as u32;
        if flags as u32 & programs != 0 {
            self.program_params_changed.store(true, Ordering::Relaxed);
        }
        self.restart_requested.store(true, Ordering::Relaxed);
        sb::kResultOk
    }
}

/// Only `setDirty`: a plugin that asks for the rest is told that it isn't there.
impl IComponentHandler2Trait for HostContext {
    unsafe fn setDirty(&self, state: sb::TBool) -> sb::tresult {
        if state != 0 && !READING.get() {
            self.dirty.store(true, Ordering::Relaxed);
        }
        sb::kResultOk
    }
    unsafe fn requestOpenEditor(&self, _name: sb::FIDString) -> sb::tresult {
        sb::kNotImplemented
    }
    unsafe fn startGroupEdit(&self) -> sb::tresult {
        sb::kNotImplemented
    }
    unsafe fn finishGroupEdit(&self) -> sb::tresult {
        sb::kNotImplemented
    }
}

/// Longest string attribute kept, in UTF-16 units (longer ones are cut).
const ATTR_STRING_MAX: usize = 1 << 20;

/// Largest binary attribute kept.
const ATTR_BINARY_MAX: usize = 256 << 20;

/// One `IAttributeList` value. Strings and binary data are shared immutable storage, so copying a
/// list's values copies none of their bytes.
#[derive(Clone)]
enum Attr {
    Int(i64),
    Float(f64),
    Str(Arc<[u16]>),
    Bin(Arc<[u8]>),
}

/// The values of an attribute list by id.
type Attrs = HashMap<Arc<[u8]>, Attr>;

/// The host's `IAttributeList`: what a plugin puts in an `IMessage`.
#[derive(Default)]
pub(crate) struct HostAttributes {
    /// Shared with the [`Contents`] taken of them; a change after that goes into a copy.
    values: Mutex<Arc<Attrs>>,
    /// The binary data most recently returned from `getBinary`, by id. A receiver's pointer survives
    /// a rewrite until the attribute is read again or the list is released.
    lent: Mutex<HashMap<Arc<[u8]>, Arc<[u8]>>>,
}

impl Class for HostAttributes {
    type Interfaces = (sv::IAttributeList,);
}

/// An attribute id's bytes (`None` for a null id).
fn attr_key(id: sv::IAttributeList_::AttrID) -> Option<Arc<[u8]>> {
    // SAFETY: a non-null AttrID is a NUL-terminated C string owned by the caller.
    (!id.is_null()).then(|| Arc::from(unsafe { std::ffi::CStr::from_ptr(id) }.to_bytes()))
}

impl HostAttributes {
    fn get(&self, id: sv::IAttributeList_::AttrID) -> Option<Attr> {
        let k = attr_key(id)?;
        self.values.lock().unwrap_or_else(PoisonError::into_inner).get(&k).cloned()
    }

    fn set(&self, id: sv::IAttributeList_::AttrID, v: Attr) -> sb::tresult {
        let Some(k) = attr_key(id) else { return sb::kInvalidArgument };
        Arc::make_mut(&mut self.values.lock().unwrap_or_else(PoisonError::into_inner)).insert(k, v);
        sb::kResultOk
    }
}

impl sv::IAttributeListTrait for HostAttributes {
    unsafe fn setInt(&self, id: sv::IAttributeList_::AttrID, value: sb::int64) -> sb::tresult {
        self.set(id, Attr::Int(value))
    }

    unsafe fn getInt(&self, id: sv::IAttributeList_::AttrID, value: *mut sb::int64) -> sb::tresult {
        match (
            self.get(id),
            // SAFETY: the caller must pass null or valid, aligned, exclusively writable `int64`
            // storage; `as_mut` maps null to `None` before the output is written.
            unsafe { value.as_mut() },
        ) {
            (Some(Attr::Int(v)), Some(out)) => {
                *out = v;
                sb::kResultOk
            }
            _ => sb::kResultFalse,
        }
    }

    unsafe fn setFloat(&self, id: sv::IAttributeList_::AttrID, value: f64) -> sb::tresult {
        self.set(id, Attr::Float(value))
    }

    unsafe fn getFloat(&self, id: sv::IAttributeList_::AttrID, value: *mut f64) -> sb::tresult {
        match (
            self.get(id),
            // SAFETY: the caller must pass null or valid, aligned, exclusively writable `f64`
            // storage; `as_mut` maps null to `None` before the output is written.
            unsafe { value.as_mut() },
        ) {
            (Some(Attr::Float(v)), Some(out)) => {
                *out = v;
                sb::kResultOk
            }
            _ => sb::kResultFalse,
        }
    }

    unsafe fn setString(&self, id: sv::IAttributeList_::AttrID, string: *const sv::TChar) -> sb::tresult {
        if string.is_null() {
            return sb::kInvalidArgument;
        }
        let mut s = Vec::new();
        while s.len() < ATTR_STRING_MAX {
            // SAFETY: the caller must provide readable storage through the NUL or for at least
            // ATTR_STRING_MAX units; the loop does not read beyond that limit.
            let c = unsafe { *string.add(s.len()) };
            if c == 0 {
                break;
            }
            s.push(c);
        }
        self.set(id, Attr::Str(Arc::from(s)))
    }

    unsafe fn getString(&self, id: sv::IAttributeList_::AttrID, string: *mut sv::TChar, size_in_bytes: sb::uint32) -> sb::tresult {
        let units = size_in_bytes as usize / 2;
        if string.is_null() || units == 0 {
            return sb::kInvalidArgument;
        }
        if id.is_null() {
            return sb::kInvalidArgument;
        }
        let Some(Attr::Str(s)) = self.get(id) else { return sb::kResultFalse };
        let n = s.len().min(units - 1);
        // SAFETY: the caller's buffer holds `units` UTF-16 units; `n + 1 <= units` are written.
        unsafe {
            std::ptr::copy_nonoverlapping(s.as_ptr(), string, n);
            *string.add(n) = 0;
        }
        sb::kResultOk
    }

    unsafe fn setBinary(&self, id: sv::IAttributeList_::AttrID, data: *const c_void, size_in_bytes: sb::uint32) -> sb::tresult {
        let n = size_in_bytes as usize;
        if n > ATTR_BINARY_MAX {
            return sb::kOutOfMemory;
        }
        let bytes: Arc<[u8]> = if n == 0 || data.is_null() {
            Arc::from(&[][..])
        } else {
            // SAFETY: the caller's `data` holds `n` readable bytes.
            Arc::from(unsafe { std::slice::from_raw_parts(data.cast::<u8>(), n) })
        };
        self.set(id, Attr::Bin(bytes))
    }

    unsafe fn getBinary(&self, id: sv::IAttributeList_::AttrID, data: *mut *const c_void, size_in_bytes: *mut sb::uint32) -> sb::tresult {
        let Some(k) = attr_key(id) else { return sb::kInvalidArgument };
        let Some(Attr::Bin(bytes)) = self.get(id) else { return sb::kResultFalse };
        let (ptr, len) = (bytes.as_ptr(), bytes.len());
        // Keep the exact allocation this call hands out until this attribute is read again or the
        // list is released. Rewriting the attribute must not free it while the receiver still uses
        // the pointer.
        self.lent.lock().unwrap_or_else(PoisonError::into_inner).insert(k, bytes);
        // SAFETY: both are the caller's out-pointers (or null, handled). The pointer is stable
        // because the Arc allocation is immutable and retained in `lent`.
        match (unsafe { data.as_mut() }, unsafe { size_in_bytes.as_mut() }) {
            (Some(d), Some(sz)) => {
                *d = ptr.cast::<c_void>();
                *sz = u32::try_from(len).unwrap_or(u32::MAX);
                sb::kResultOk
            }
            _ => sb::kInvalidArgument,
        }
    }
}

/// The current message id and the id most recently handed out. The bytes include their NUL
/// terminator and are immutable; a receiver's pointer survives a later `setMessageID` until the
/// id is read again or the message is released.
struct MessageId {
    current: Arc<[u8]>,
    lent: Option<Arc<[u8]>>,
}

impl Default for MessageId {
    fn default() -> MessageId {
        MessageId { current: Arc::from(&[0u8][..]), lent: None }
    }
}

/// The host's `IMessage`: an id and an attribute list, created for a plugin through
/// `IHostApplication::createInstance`.
pub(crate) struct HostMessage {
    id: Mutex<MessageId>,
    attributes: ComWrapper<HostAttributes>,
}

impl Default for HostMessage {
    fn default() -> Self {
        HostMessage { id: Mutex::new(MessageId::default()), attributes: ComWrapper::new(HostAttributes::default()) }
    }
}

impl Class for HostMessage {
    type Interfaces = (sv::IMessage, IHostMessage);
}

/// The `IMessage` table of every [`HostMessage`]; null until the first one is made.
static HOST_MESSAGE_TABLE: std::sync::atomic::AtomicPtr<sv::IMessageVtbl> = std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());

/// What a [`HostMessage`] holds at one moment. Taking it copies no data and allocates nothing.
#[derive(Clone)]
struct Contents {
    id: Arc<[u8]>,
    values: Arc<Attrs>,
}

impl HostMessage {
    /// The message's contents now; `None` while another thread is reading or writing them.
    fn contents(&self) -> Option<Contents> {
        fn now<T>(m: &Mutex<T>) -> Option<std::sync::MutexGuard<'_, T>> {
            match m.try_lock() {
                Ok(guard) => Some(guard),
                Err(TryLockError::Poisoned(p)) => Some(p.into_inner()),
                Err(TryLockError::WouldBlock) => None,
            }
        }
        Some(Contents { id: now(&self.id)?.current.clone(), values: Arc::clone(&*now(&self.attributes.values)?) })
    }

    /// The message as a plugin gets it. Every host message is made here, the one place that names its
    /// table, so they all have the same one ([`HostMessage::of`]).
    #[inline(never)]
    fn into_com(self) -> Option<ComPtr<sv::IMessage>> {
        let message = ComWrapper::new(self).to_com_ptr::<sv::IMessage>()?;
        // SAFETY: a live `IMessage`, which starts with the pointer to its table.
        HOST_MESSAGE_TABLE.store(unsafe { (*message.as_ptr()).vtbl }.cast_mut(), Ordering::Release);
        Some(message)
    }

    /// `message` when the host made it. Told by its table, without a call into a plugin's own message:
    /// that could take its time on the audio thread, or say it has an interface it doesn't have.
    fn of(message: &ComPtr<sv::IMessage>) -> Option<ComPtr<IHostMessage>> {
        // SAFETY: a live `IMessage`, which starts with the pointer to its table.
        let table = unsafe { (*message.as_ptr()).vtbl };
        if std::ptr::eq(table, HOST_MESSAGE_TABLE.load(Ordering::Acquire)) { message.cast() } else { None }
    }

    /// A message of its own with these contents.
    fn with(contents: Contents) -> HostMessage {
        HostMessage {
            id: Mutex::new(MessageId { current: contents.id, lent: None }),
            attributes: ComWrapper::new(HostAttributes { values: Mutex::new(contents.values), lent: Mutex::default() }),
        }
    }
}

/// An interface only [`HostMessage`] has: how [`ConnProxy`] gets at the contents of a message the host
/// made. Only asked of those ([`HostMessage::of`]).
#[repr(C)]
pub(crate) struct IHostMessage {
    vtbl: *const IHostMessageVtbl,
}

#[repr(C)]
pub(crate) struct IHostMessageVtbl {
    base: sb::FUnknownVtbl,
    /// Writes an `Option<Contents>` to `out`, which points to one.
    contents: unsafe extern "system" fn(this: *mut IHostMessage, out: *mut c_void),
}

impl IHostMessage {
    /// [`HostMessage::contents`] of `message`.
    fn contents(message: &ComPtr<IHostMessage>) -> Option<Contents> {
        let mut out: Option<Contents> = None;
        let this = message.as_ptr();
        // SAFETY: `this` is a live `IHostMessage`, whose table is the one `Construct` makes below;
        // `out` is what its `contents` writes to.
        unsafe { ((*(*this).vtbl).contents)(this, (&raw mut out).cast()) };
        out
    }
}

impl Unknown for IHostMessage {
    unsafe fn query_interface(this: *mut Self, iid: &Guid) -> Option<*mut c_void> {
        // SAFETY: the caller's; an `IHostMessage` starts with `FUnknown`'s table.
        unsafe { FUnknown::query_interface(this.cast(), iid) }
    }

    unsafe fn add_ref(this: *mut Self) -> usize {
        // SAFETY: as above.
        unsafe { FUnknown::add_ref(this.cast()) }
    }

    unsafe fn release(this: *mut Self) -> usize {
        // SAFETY: as above.
        unsafe { FUnknown::release(this.cast()) }
    }
}

// SAFETY: the struct is one pointer to its table, and the table starts with `FUnknown`'s.
unsafe impl Interface for IHostMessage {
    type Vtbl = IHostMessageVtbl;
    const IID: Guid = *b"SoundCraftHostMs";

    fn inherits(iid: &Guid) -> bool {
        *iid == Self::IID || FUnknown::inherits(iid)
    }
}

// SAFETY: as above.
unsafe impl Inherits<FUnknown> for IHostMessage {}

// SAFETY: `OBJ` points to a table of this interface for a `HostMessage` in `W`, at `OFFSET` in its header.
unsafe impl<W: Wrapper<HostMessage>, const OFFSET: isize> Construct<HostMessage, W, OFFSET> for IHostMessage {
    const OBJ: IHostMessage = {
        unsafe extern "system" fn contents<W: Wrapper<HostMessage>, const OFFSET: isize>(this: *mut IHostMessage, out: *mut c_void) {
            // SAFETY: `this` lies `OFFSET` bytes into the header of a live `HostMessage`, and `out` is
            // the `Option<Contents>` that `IHostMessage::contents`, the only caller, passes.
            unsafe {
                let header = this.cast::<u8>().offset(-OFFSET).cast::<Header<HostMessage>>();
                *out.cast::<Option<Contents>>() = (*W::data_from_header(header)).contents();
            }
        }
        IHostMessage {
            vtbl: &IHostMessageVtbl {
                // SAFETY: `FUnknown`'s own object holds a valid pointer to its table.
                base: unsafe { *<FUnknown as Construct<HostMessage, W, OFFSET>>::OBJ.vtbl },
                contents: contents::<W, OFFSET>,
            },
        }
    };
}

impl sv::IMessageTrait for HostMessage {
    unsafe fn getMessageID(&self) -> sb::FIDString {
        let mut id = self.id.lock().unwrap_or_else(PoisonError::into_inner);
        let current = id.current.clone();
        let ptr = current.as_ptr();
        id.lent = Some(current);
        // The Arc allocation is immutable, includes the NUL terminator, and is retained above.
        ptr.cast()
    }

    unsafe fn setMessageID(&self, id: sb::FIDString) {
        // SAFETY: a non-null id is a NUL-terminated C string owned by the caller.
        let bytes: &[u8] = if id.is_null() { &[0] } else { unsafe { std::ffi::CStr::from_ptr(id) }.to_bytes_with_nul() };
        self.id.lock().unwrap_or_else(PoisonError::into_inner).current = Arc::from(bytes);
    }

    unsafe fn getAttributes(&self) -> *mut sv::IAttributeList {
        // Not add-ref'ed: the list belongs to the message (VST3 contract).
        self.attributes.as_com_ref::<sv::IAttributeList>().map_or(std::ptr::null_mut(), |r| r.as_ptr())
    }
}

/// A message queued for delivery.
struct Sent {
    /// The sender's message. Kept also when `contents` is delivered instead, so that a sender that
    /// lets go of it right after sending doesn't free it in the audio callback.
    message: ComPtr<sv::IMessage>,
    /// What it held when it was sent; `None` for a message the host didn't make.
    contents: Option<Contents>,
}

/// Most `IConnectionPoint` messages queued for delivery; a chatty processor may not grow the
/// queue without bound (NI instruments post once per `process` call — #1358).
pub(crate) const CONN_CAP: usize = 1024;

/// An `IConnectionPoint` that queues `IMessage`s for delivery to its peer on the main thread.
/// The one exception is the connect-time round drained before a new instance is visible anywhere
/// else, so a controller that learns its parameter set while the halves connect can answer the
/// host's first parameter query. The VST3 SDK prescribes this proxy between a component and its
/// controller instead of a direct `connect`: a direct link runs the receiver's `notify` on the
/// sender's thread, and NI instruments' processors post every block, so their controllers did
/// browser/database work per block on the audio thread and pinned every core (#1358). Deferred delivery costs
/// the sender the peer's return value: `notify` reports whether the message was accepted for
/// dispatch, not whether the peer handled it; a peer's refusal surfaces in the delivery log.
///
/// The queue keeps each message as it was when it was sent. A sender may rewrite a message and send
/// it again before the delivery: the peer gets a message of its own for each send, with the id and
/// attributes of that moment. Taking them copies no data and allocates nothing in `notify`: the
/// sender's next change goes into a copy, made in its own `set…` call, which allocates anyway. A
/// message the plugin made itself can't be read this way (an attribute list can't be listed), so it
/// is delivered as it is by then. Queue acceptance itself is bounded and non-allocating: a full or
/// busy queue, or a message another thread has hold of, is refused instead of waiting or growing in
/// the audio callback.
pub(crate) struct ConnProxy {
    /// The peer's connection point, registered by `connect`.
    target: Mutex<Option<ComPtr<sv::IConnectionPoint>>>,
    /// Undelivered messages, in order (preallocated: pushing never allocates).
    queue: Mutex<VecDeque<Sent>>,
    /// Set in `notify` when a full queue refuses a message; `deliver` logs it off the audio thread.
    full_refused: AtomicBool,
    /// Set in `notify` when the queue lock is busy; `deliver` logs it off the audio thread.
    busy_refused: AtomicBool,
    /// Set once a full queue has been reported, so a chatty sender doesn't spam the log.
    warned_full: AtomicBool,
    /// Set once a busy queue has been reported.
    warned_busy: AtomicBool,
    /// Set once the peer's refusal of a delivered message has been reported.
    warned_rejected: AtomicBool,
}

impl Default for ConnProxy {
    fn default() -> Self {
        ConnProxy {
            target: Mutex::new(None),
            queue: Mutex::new(VecDeque::with_capacity(CONN_CAP)),
            full_refused: AtomicBool::new(false),
            busy_refused: AtomicBool::new(false),
            warned_full: AtomicBool::new(false),
            warned_busy: AtomicBool::new(false),
            warned_rejected: AtomicBool::new(false),
        }
    }
}

impl Class for ConnProxy {
    type Interfaces = (sv::IConnectionPoint,);
}

impl ConnProxy {
    /// Delivers every queued message to the connected peer. Called on the main thread,
    /// counted in the link's `calls`, which keeps the plugin's objects alive, apart from the one connect-time
    /// round before a new instance is visible anywhere else.
    pub(super) fn deliver(&self) {
        // Refusals are raised in the sender's `notify` (often the audio thread) but logged here,
        // on the delivery thread: logging itself may lock or allocate.
        if self.full_refused.swap(false, Ordering::Relaxed) && !self.warned_full.swap(true, Ordering::Relaxed) {
            log::warn!("vst3: a plugin's connection message queue is full ({CONN_CAP}); messages are being refused");
        }
        if self.busy_refused.swap(false, Ordering::Relaxed) && !self.warned_busy.swap(true, Ordering::Relaxed) {
            log::warn!("vst3: a plugin's connection message queue or a message in it was busy; messages are being refused");
        }
        let target = self.target.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let Some(t) = target else { return };
        if self.queue.lock().unwrap_or_else(PoisonError::into_inner).is_empty() {
            return;
        }
        // Allocate the replacement before taking the lock again: `notify` refuses while the lock
        // is held, so the locked section stays as short as possible. The reserve means the
        // sender's push itself never allocates.
        let mut replacement = VecDeque::with_capacity(CONN_CAP);
        let queue = {
            let mut q = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
            std::mem::swap(&mut replacement, &mut *q);
            replacement
        };
        for Sent { message, contents } in queue {
            let as_sent = contents.and_then(|c| HostMessage::with(c).into_com());
            let m = as_sent.as_ref().unwrap_or(&message);
            // SAFETY: the peer's connection point lives while the instance does; the caller
            // counts this delivery with the link, which guards that lifetime.
            let r = unsafe { t.notify(m.as_ptr()) };
            // The sender cannot see this result — it already got its `kResultOk` for accepted-
            // for-dispatch back in `notify` — so a peer's refusal is at least diagnosable here.
            if r != sb::kResultOk && !self.warned_rejected.swap(true, Ordering::Relaxed) {
                log::warn!("vst3: a plugin refused a delivered connection message ({r:#x}); the sender cannot retry it");
            }
        }
    }
}

impl IConnectionPointTrait for ConnProxy {
    unsafe fn connect(&self, other: *mut sv::IConnectionPoint) -> sb::tresult {
        // SAFETY: `other` is the peer's valid connection point for the call (or null, handled);
        // the clone add-refs it for as long as it stays registered.
        let Some(other) = (unsafe { ComRef::from_raw(other) }) else { return sb::kInvalidArgument };
        *self.target.lock().unwrap_or_else(PoisonError::into_inner) = Some(other.to_com_ptr());
        sb::kResultOk
    }

    unsafe fn disconnect(&self, other: *mut sv::IConnectionPoint) -> sb::tresult {
        let mut t = self.target.lock().unwrap_or_else(PoisonError::into_inner);
        if t.as_ref().is_some_and(|p| p.as_ptr() == other) {
            *t = None;
        }
        sb::kResultOk
    }

    unsafe fn notify(&self, message: *mut sv::IMessage) -> sb::tresult {
        // SAFETY: `message` is the sender's valid message for the call; the clone add-refs it
        // so it stays alive until delivery.
        let Some(msg) = (unsafe { ComRef::from_raw(message) }).map(|m| m.to_com_ptr()) else {
            return sb::kInvalidArgument;
        };
        // `notify` commonly runs on the audio thread. Never wait for the delivery thread there:
        // a busy queue is a refusal the sender can see and handle, just like a full one.
        let mut q = match self.queue.try_lock() {
            Ok(q) => q,
            Err(TryLockError::Poisoned(p)) => p.into_inner(),
            Err(TryLockError::WouldBlock) => {
                self.busy_refused.store(true, Ordering::Relaxed);
                return sb::kResultFalse;
            }
        };
        if q.len() < CONN_CAP {
            let contents = match HostMessage::of(&msg) {
                None => None,
                Some(ours) => match IHostMessage::contents(&ours) {
                    None => {
                        self.busy_refused.store(true, Ordering::Relaxed);
                        return sb::kResultFalse;
                    }
                    contents => contents,
                },
            };
            q.push_back(Sent { message: msg, contents });
            sb::kResultOk
        } else {
            // The bound protects the audio path; a dropped message the sender believes
            // delivered is worse than a failure it can see and retry. Logging is deferred
            // to `deliver`: this callback must not take a second lock or allocate.
            self.full_refused.store(true, Ordering::Relaxed);
            sb::kOutOfMemory
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vst3::Steinberg::Vst::{IAttributeListTrait as _, IConnectionPointTrait as _, IMessageTrait as _};

    /// Asks the host for an `IMessage` the way a plugin does.
    fn create_message(host: &ComWrapper<HostContext>) -> Option<ComPtr<sv::IMessage>> {
        let app = host.to_com_ptr::<sv::IHostApplication>()?;
        let mut cid = sv::IMessage::IID.map(|b| b as std::ffi::c_char);
        let mut iid = sv::IMessage::IID.map(|b| b as std::ffi::c_char);
        let mut obj: *mut c_void = std::ptr::null_mut();
        // SAFETY: valid TUIDs and out-pointer, as a plugin passes them.
        let r = unsafe { app.createInstance(&mut cid, &mut iid, &mut obj) };
        // SAFETY: on success `obj` is an owned (add-ref'ed) `IMessage` pointer.
        (r == sb::kResultOk).then(|| unsafe { ComPtr::from_raw(obj.cast::<sv::IMessage>()) }).flatten()
    }

    /// The SDK's route to `IWaylandHost` (`gui/iwaylandframe.h`): `createInstance`, not only
    /// `queryInterface` on the host context.
    #[cfg(target_os = "linux")]
    #[test]
    fn plugins_can_create_the_wayland_host_through_the_host_application() {
        let host = ComWrapper::new(HostContext::default());
        let app = host.to_com_ptr::<sv::IHostApplication>().expect("IHostApplication");
        for asked in [sb::IWaylandHost::IID, FUnknown::IID] {
            let mut cid = sb::IWaylandHost::IID.map(|b| b as std::ffi::c_char);
            let mut iid = asked.map(|b| b as std::ffi::c_char);
            let mut obj: *mut c_void = std::ptr::null_mut();
            // SAFETY: valid TUIDs and out-pointer, as a plugin passes them.
            let r = unsafe { app.createInstance(&mut cid, &mut iid, &mut obj) };
            assert_eq!(r, sb::kResultOk);
            // SAFETY: on success `obj` is an owned (add-ref'ed) `IWaylandHost` pointer.
            let made = unsafe { ComPtr::from_raw(obj.cast::<sb::IWaylandHost>()) };
            assert!(made.is_some(), "an IWaylandHost comes back");
        }
    }

    #[test]
    fn rewritten_host_message_contents_keep_the_storage_already_handed_out() {
        // Deferred delivery can put a sender's rewrite between the receiver's read and the end of
        // that read. The rewrite must install new storage, not free the storage already handed out.
        let host = ComWrapper::new(HostContext::default());
        let msg = create_message(&host).expect("IMessage");
        // SAFETY: the host-created message, its attribute list, and the out-pointers are valid
        // for the duration of the test; every pointer read is a pointer returned by that list or
        // message whose documented handout lifetime is the behaviour under test.
        unsafe {
            msg.setMessageID(c"first-id".as_ptr());
            let first_id = msg.getMessageID();
            msg.setMessageID(c"second-id".as_ptr());
            // Same reuse check as the binary handout below: if the rewrite freed the first id,
            // these exact-size allocations are likely to overwrite it before the read.
            let id_clobber: Vec<Box<[u8]>> = (0..4).map(|_| vec![0xAAu8; b"first-id\0".len()].into_boxed_slice()).collect();
            assert_eq!(std::ffi::CStr::from_ptr(first_id).to_bytes(), b"first-id", "the rewrite freed the handed-out id");
            drop(id_clobber);
            assert_eq!(std::ffi::CStr::from_ptr(msg.getMessageID()).to_bytes(), b"second-id");

            let attrs = ComRef::from_raw(msg.getAttributes()).expect("attribute list");
            let first = [1u8, 2, 3];
            assert_eq!(attrs.setBinary(c"payload".as_ptr(), first.as_ptr().cast(), first.len() as u32), sb::kResultOk);
            let (mut first_ptr, mut first_len): (*const c_void, u32) = (std::ptr::null(), 0);
            assert_eq!(attrs.getBinary(c"payload".as_ptr(), &mut first_ptr, &mut first_len), sb::kResultOk);
            assert_eq!(std::slice::from_raw_parts(first_ptr.cast::<u8>(), first_len as usize), first);

            let second = [9u8, 8, 7];
            assert_eq!(attrs.setBinary(c"payload".as_ptr(), second.as_ptr().cast(), second.len() as u32), sb::kResultOk);
            // Reuse the exact size class a broken implementation just freed. Kept alive until
            // after the read, these allocations would overwrite the handout if the rewrite had
            // released it.
            let clobber: Vec<Box<[u8]>> = (0..4).map(|_| vec![0xAAu8; first.len()].into_boxed_slice()).collect();
            assert_eq!(
                std::slice::from_raw_parts(first_ptr.cast::<u8>(), first_len as usize),
                first,
                "the rewrite freed the handed-out binary storage"
            );
            drop(clobber);
            let (mut second_ptr, mut second_len): (*const c_void, u32) = (std::ptr::null(), 0);
            assert_eq!(attrs.getBinary(c"payload".as_ptr(), &mut second_ptr, &mut second_len), sb::kResultOk);
            assert_eq!(std::slice::from_raw_parts(second_ptr.cast::<u8>(), second_len as usize), second);
        }
    }

    /// Keeps, from every message it gets, the id and each kind of attribute under `v`.
    #[derive(Default)]
    struct Reader {
        got: Mutex<Vec<(String, i64, f64, String, Vec<u8>)>>,
    }

    impl Class for Reader {
        type Interfaces = (sv::IConnectionPoint,);
    }

    impl IConnectionPointTrait for Reader {
        unsafe fn connect(&self, _: *mut sv::IConnectionPoint) -> sb::tresult {
            sb::kResultOk
        }
        unsafe fn disconnect(&self, _: *mut sv::IConnectionPoint) -> sb::tresult {
            sb::kResultOk
        }
        unsafe fn notify(&self, message: *mut sv::IMessage) -> sb::tresult {
            let (mut int, mut float, mut text, mut data, mut len) = (0, 0.0, [0u16; 16], std::ptr::null(), 0);
            // SAFETY: a valid message for the call, and out-pointers of the sizes given.
            let read = unsafe {
                let m = ComRef::from_raw(message).expect("message");
                let id = std::ffi::CStr::from_ptr(m.getMessageID()).to_string_lossy().into_owned();
                if let Some(a) = ComRef::from_raw(m.getAttributes()) {
                    a.getInt(c"int".as_ptr(), &mut int);
                    a.getFloat(c"float".as_ptr(), &mut float);
                    a.getString(c"text".as_ptr(), text.as_mut_ptr().cast(), 32);
                    a.getBinary(c"data".as_ptr(), &mut data, &mut len);
                }
                let data = if data.is_null() { Vec::new() } else { std::slice::from_raw_parts(data.cast::<u8>(), len as usize).to_vec() };
                (id, int, float, String::from_utf16_lossy(&text).trim_end_matches('\0').to_owned(), data)
            };
            self.got.lock().unwrap_or_else(PoisonError::into_inner).push(read);
            sb::kResultOk
        }
    }

    /// A message made by a plugin instead of the host: it has an id and no attributes.
    struct Foreign(Mutex<&'static std::ffi::CStr>);

    impl Class for Foreign {
        type Interfaces = (sv::IMessage,);
    }

    impl sv::IMessageTrait for Foreign {
        unsafe fn getMessageID(&self) -> sb::FIDString {
            self.0.lock().unwrap_or_else(PoisonError::into_inner).as_ptr()
        }
        unsafe fn setMessageID(&self, _: sb::FIDString) {}
        unsafe fn getAttributes(&self) -> *mut sv::IAttributeList {
            std::ptr::null_mut()
        }
    }

    /// A proxy whose messages arrive in the returned [`Reader`].
    fn read_through_proxy() -> (ComWrapper<ConnProxy>, ComWrapper<Reader>) {
        let (proxy, reader) = (ComWrapper::new(ConnProxy::default()), ComWrapper::new(Reader::default()));
        let peer = reader.as_com_ref::<sv::IConnectionPoint>().expect("reader");
        // SAFETY: both are valid; the proxy add-refs the reader.
        assert_eq!(unsafe { proxy.as_com_ref::<sv::IConnectionPoint>().expect("proxy").connect(peer.as_ptr()) }, sb::kResultOk);
        (proxy, reader)
    }

    /// A processor keeps one message, and fills and sends it several times before the main thread
    /// delivers (#3092).
    #[test]
    fn each_send_of_a_reused_message_arrives_as_it_was_sent() {
        let (proxy, reader) = read_through_proxy();
        let msg = create_message(&ComWrapper::new(HostContext::default())).expect("IMessage");
        let sent = |n: u8| (format!("id {n}"), i64::from(n), f64::from(n) / 4.0, format!("text {n}"), vec![n; 3]);
        // SAFETY: a valid message and attribute list; every pointer passed lives for its call.
        unsafe {
            let p = proxy.as_com_ref::<sv::IConnectionPoint>().expect("proxy");
            let a = ComRef::from_raw(msg.getAttributes()).expect("attributes");
            for n in 1..=3 {
                let (id, int, float, text, data) = sent(n);
                msg.setMessageID(std::ffi::CString::new(id).expect("id").as_ptr());
                a.setInt(c"int".as_ptr(), int);
                a.setFloat(c"float".as_ptr(), float);
                a.setString(c"text".as_ptr(), text.encode_utf16().chain([0]).collect::<Vec<_>>().as_ptr().cast());
                a.setBinary(c"data".as_ptr(), data.as_ptr().cast(), 3);
                assert_eq!(p.notify(msg.as_ptr()), sb::kResultOk);
            }
            // Not sent any more.
            a.setInt(c"int".as_ptr(), 99);
        }
        proxy.deliver();
        assert_eq!(*reader.got.lock().unwrap_or_else(PoisonError::into_inner), [sent(1), sent(2), sent(3)]);
        let mut now = 0;
        // SAFETY: as above.
        unsafe { ComRef::from_raw(msg.getAttributes()).expect("attributes").getInt(c"int".as_ptr(), &mut now) };
        assert_eq!(now, 99, "the sender's own message is still the sender's");
    }

    #[test]
    fn a_message_a_plugin_made_itself_is_delivered_too() {
        let (proxy, reader) = read_through_proxy();
        let foreign = ComWrapper::new(Foreign(Mutex::new(c"theirs")));
        let msg = foreign.as_com_ref::<sv::IMessage>().expect("IMessage");
        // SAFETY: valid message and connection point.
        assert_eq!(unsafe { proxy.as_com_ref::<sv::IConnectionPoint>().expect("proxy").notify(msg.as_ptr()) }, sb::kResultOk);
        proxy.deliver();
        let got = reader.got.lock().unwrap_or_else(PoisonError::into_inner);
        assert_eq!(got.iter().map(|m| m.0.as_str()).collect::<Vec<_>>(), ["theirs"]);
    }

    /// A plugin's own message that claims to have every interface it is asked for.
    #[test]
    fn a_plugins_own_message_is_not_asked_what_it_is() {
        use std::sync::atomic::AtomicUsize;
        static ASKED: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "system" fn yes(this: *mut FUnknown, _: *const sb::TUID, obj: *mut *mut c_void) -> sb::tresult {
            ASKED.fetch_add(1, Ordering::Relaxed);
            // SAFETY: the caller's out-pointer.
            unsafe { *obj = this.cast() };
            sb::kResultOk
        }
        unsafe extern "system" fn count(_: *mut FUnknown) -> sb::uint32 {
            1
        }
        unsafe extern "system" fn id(_: *mut sv::IMessage) -> sb::FIDString {
            c"theirs".as_ptr()
        }
        unsafe extern "system" fn set_id(_: *mut sv::IMessage, _: sb::FIDString) {}
        unsafe extern "system" fn attributes(_: *mut sv::IMessage) -> *mut sv::IAttributeList {
            std::ptr::null_mut()
        }
        let table = sv::IMessageVtbl {
            base: sb::FUnknownVtbl { queryInterface: yes, addRef: count, release: count },
            getMessageID: id,
            setMessageID: set_id,
            getAttributes: attributes,
        };
        let mut theirs = sv::IMessage { vtbl: &table };
        let (proxy, reader) = read_through_proxy();
        // The host's own table is known by now.
        create_message(&ComWrapper::new(HostContext::default())).expect("IMessage");
        // SAFETY: a valid connection point, and a message that outlives the delivery below.
        assert_eq!(unsafe { proxy.as_com_ref::<sv::IConnectionPoint>().expect("proxy").notify(&mut theirs) }, sb::kResultOk);
        proxy.deliver();
        assert_eq!(ASKED.load(Ordering::Relaxed), 0);
        assert_eq!(reader.got.lock().unwrap_or_else(PoisonError::into_inner).iter().map(|m| m.0.as_str()).collect::<Vec<_>>(), ["theirs"]);
    }

    #[test]
    fn a_message_another_thread_is_writing_is_refused_instead_of_waited_for() {
        let (proxy, reader) = read_through_proxy();
        let message = HostMessage::default();
        let attributes = message.attributes.clone();
        let msg = message.into_com().expect("IMessage");
        let p = proxy.as_com_ref::<sv::IConnectionPoint>().expect("proxy");
        let writing = attributes.values.lock().unwrap_or_else(PoisonError::into_inner);
        // SAFETY: valid message and connection point.
        assert_eq!(unsafe { p.notify(msg.as_ptr()) }, sb::kResultFalse, "it returns at once");
        drop(writing);
        // SAFETY: as above.
        assert_eq!(unsafe { p.notify(msg.as_ptr()) }, sb::kResultOk);
        proxy.deliver();
        assert_eq!(reader.got.lock().unwrap_or_else(PoisonError::into_inner).len(), 1);
    }

    #[test]
    fn a_busy_connection_queue_refuses_instead_of_waiting() {
        // `notify` commonly runs on the audio thread: with delivery holding the queue it must
        // report the refusal at once rather than park that thread behind the main thread.
        let proxy = ComWrapper::new(ConnProxy::default());
        let host = ComWrapper::new(HostContext::default());
        let msg = create_message(&host).expect("IMessage");
        let p = proxy.as_com_ref::<sv::IConnectionPoint>().expect("proxy cp");
        let hold = proxy.queue.lock().unwrap_or_else(PoisonError::into_inner);
        // SAFETY: valid message and connection point for the duration of the test.
        assert_eq!(unsafe { p.notify(msg.as_ptr()) }, sb::kResultFalse);
        assert!(proxy.busy_refused.load(Ordering::Relaxed), "the deferred log flag was not raised");
        drop(hold);
        proxy.deliver();
        assert!(!proxy.busy_refused.load(Ordering::Relaxed), "delivery did not take the deferred report");
    }
}
