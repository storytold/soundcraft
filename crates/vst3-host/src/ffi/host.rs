use super::module::tuid_bytes;
use super::{
    Arc, AtomicBool, Class, ComPtr, ComRef, ComWrapper, EDIT_CAP, FUnknown, IComponentHandlerTrait, IConnectionPointTrait, IHostApplicationTrait,
    Interface, Mutex, Ordering, PoisonError, TryLockError, c_void, sb, sv, write_c16,
};
use std::collections::VecDeque;

// ---- host-side COM objects -----------------------------------------------------------------

/// The host context handed to `initialize` (`IHostApplication`) and to the controller
/// (`IComponentHandler`: parameter edits made in the plugin's editor are queued for the UI, which
/// writes them into the session, from where they reach the processor).
pub(crate) struct HostContext {
    pub latency_changed: AtomicBool,
    /// The controller changed values without `performEdit` (`kParamValuesChanged`: the plugin loaded a program, say).
    pub values_changed: AtomicBool,
    /// What MIDI does in the plugin changed (`kMidiCCAssignmentChanged`, `kNoteExpressionChanged`).
    pub midi_changed: AtomicBool,
    /// Its programs or their names changed.
    pub programs_changed: AtomicBool,
    /// The plugin's state changed in a way its parameters don't show (`IComponentHandler2::setDirty`).
    pub dirty: AtomicBool,
    /// `performEdit` values (normalized), bounded by `EDIT_CAP`.
    pub edits: Mutex<Vec<(u32, f64)>>,
}

impl Default for HostContext {
    fn default() -> Self {
        HostContext {
            latency_changed: AtomicBool::new(false),
            values_changed: AtomicBool::new(false),
            midi_changed: AtomicBool::new(false),
            programs_changed: AtomicBool::new(false),
            dirty: AtomicBool::new(false),
            edits: Mutex::new(Vec::with_capacity(EDIT_CAP)),
        }
    }
}

impl HostContext {
    /// Takes the queued editor edits.
    pub fn take_edits(&self) -> Vec<(u32, f64)> {
        let mut e = self.edits.lock().unwrap_or_else(PoisonError::into_inner);
        let out = e.clone();
        e.clear();
        out
    }
}

impl Class for HostContext {
    type Interfaces = (sv::IHostApplication, sv::IComponentHandler, sv::IComponentHandler2, sv::IPlugInterfaceSupport, sv::IUnitHandler);
}

/// Answers `IHostApplication::getName`.
fn host_name(name: *mut sv::String128) -> sb::tresult {
    // SAFETY: the plugin passes a pointer to a writable String128 (or null, handled).
    match unsafe { name.as_mut() } {
        Some(n) => {
            write_c16("Orion-Studio", n);
            sb::kResultOk
        }
        None => sb::kInvalidArgument,
    }
}

/// Answers `IPlugInterfaceSupport`: the plugin-side interfaces this host calls.
fn plug_interface_supported(iid: *const sb::TUID) -> sb::tresult {
    // SAFETY: the plugin passes a pointer to a 16-byte TUID (or null, handled).
    let Some(iid) = (unsafe { iid.as_ref() }) else { return sb::kInvalidArgument };
    let used = [
        sv::IComponent::IID,
        sv::IAudioProcessor::IID,
        sv::IEditController::IID,
        sv::IConnectionPoint::IID,
        sv::IMidiMapping::IID,
        sv::IUnitInfo::IID,
        sv::INoteExpressionController::IID,
        sv::INoteExpressionPhysicalUIMapping::IID,
        sb::IPlugView::IID,
    ];
    if used.contains(&tuid_bytes(iid)) { sb::kResultTrue } else { sb::kResultFalse }
}

/// The host as a module's factory knows it (`IPluginFactory3::setHostContext`), before any instance: its name, what
/// it supports and, on X11, the run loop plugins may use for as long as the module is loaded. VSTGUI takes the run loop
/// from here since SDK 3.8, and crashes when its editor opens without one.
#[derive(Default)]
pub(crate) struct FactoryHost {
    #[cfg(all(unix, not(target_os = "macos")))]
    run_loop: super::run_loop::RunLoop,
}

impl FactoryHost {
    /// The one of this process, which outlives every module.
    pub fn get() -> &'static ComWrapper<FactoryHost> {
        static HOST: std::sync::OnceLock<ComWrapper<FactoryHost>> = std::sync::OnceLock::new();
        HOST.get_or_init(|| ComWrapper::new(FactoryHost::default()))
    }

    /// Services the modules' run loop (X11 only), on the main thread.
    pub fn dispatch(&self) {
        #[cfg(all(unix, not(target_os = "macos")))]
        self.run_loop.dispatch(std::time::Instant::now());
    }
}

#[cfg(not(all(unix, not(target_os = "macos"))))]
impl Class for FactoryHost {
    type Interfaces = (sv::IHostApplication, sv::IPlugInterfaceSupport);
}

#[cfg(all(unix, not(target_os = "macos")))]
impl Class for FactoryHost {
    type Interfaces = (sv::IHostApplication, sv::IPlugInterfaceSupport, sb::Linux::IRunLoop);
}

#[cfg(all(unix, not(target_os = "macos")))]
super::run_loop::serve_run_loop!(FactoryHost);

impl IHostApplicationTrait for FactoryHost {
    unsafe fn getName(&self, name: *mut sv::String128) -> sb::tresult {
        host_name(name)
    }

    unsafe fn createInstance(&self, cid: *mut sb::TUID, iid: *mut sb::TUID, obj: *mut *mut c_void) -> sb::tresult {
        create_host_object(cid, iid, obj)
    }
}

impl sv::IPlugInterfaceSupportTrait for FactoryHost {
    unsafe fn isPlugInterfaceSupported(&self, iid: *const sb::TUID) -> sb::tresult {
        plug_interface_supported(iid)
    }
}

impl sv::IPlugInterfaceSupportTrait for HostContext {
    unsafe fn isPlugInterfaceSupported(&self, iid: *const sb::TUID) -> sb::tresult {
        plug_interface_supported(iid)
    }
}

impl IHostApplicationTrait for HostContext {
    unsafe fn getName(&self, name: *mut sv::String128) -> sb::tresult {
        host_name(name)
    }

    unsafe fn createInstance(&self, cid: *mut sb::TUID, iid: *mut sb::TUID, obj: *mut *mut c_void) -> sb::tresult {
        create_host_object(cid, iid, obj)
    }
}

/// Creates the objects plugins may ask the host for: `IMessage` (what a controller and its
/// processor send each other through `IConnectionPoint::notify`) and `IAttributeList`.
/// Plugins that talk between their halves this way fail without them (Line 6 Helix
/// reported "Failed to get content database recovery info (Out of memory condition)").
fn create_host_object(cid: *mut sb::TUID, iid: *mut sb::TUID, obj: *mut *mut c_void) -> sb::tresult {
    // SAFETY: `obj` is the plugin's out-pointer (or null, handled).
    let Some(out) = (unsafe { obj.as_mut() }) else { return sb::kInvalidArgument };
    *out = std::ptr::null_mut();
    // SAFETY: `cid` and `iid` point to 16-byte TUIDs (or are null, handled).
    let (Some(cid), Some(iid)) = (unsafe { cid.as_ref() }, unsafe { iid.as_ref() }) else { return sb::kInvalidArgument };
    let (cid, iid) = (tuid_bytes(cid), tuid_bytes(iid));
    let wants = |class: [u8; 16]| cid == class && (iid == class || iid == FUnknown::IID);
    let made = if wants(sv::IMessage::IID) {
        ComWrapper::new(HostMessage::default()).to_com_ptr::<sv::IMessage>().map(|p| p.into_raw().cast::<c_void>())
    } else if wants(sv::IAttributeList::IID) {
        ComWrapper::new(HostAttributes::default()).to_com_ptr::<sv::IAttributeList>().map(|p| p.into_raw().cast::<c_void>())
    } else {
        None
    };
    match made {
        Some(p) => {
            *out = p;
            sb::kResultOk
        }
        None => sb::kResultFalse,
    }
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
    unsafe fn restartComponent(&self, flags: sb::int32) -> sb::tresult {
        if flags as u32 & sv::RestartFlags_::kLatencyChanged as u32 != 0 {
            self.latency_changed.store(true, Ordering::Relaxed);
        }
        // New titles, units or ranges change what a value means as well.
        let values = sv::RestartFlags_::kParamValuesChanged as u32 | sv::RestartFlags_::kParamTitlesChanged as u32;
        if flags as u32 & values != 0 {
            self.values_changed.store(true, Ordering::Release);
        }
        if flags as u32 & sv::RestartFlags_::kParamTitlesChanged as u32 != 0 {
            self.programs_changed.store(true, Ordering::Release);
        }
        let midi = sv::RestartFlags_::kMidiCCAssignmentChanged as u32 | sv::RestartFlags_::kNoteExpressionChanged as u32;
        if flags as u32 & midi != 0 {
            self.midi_changed.store(true, Ordering::Release);
        }
        let done = values | midi | sv::RestartFlags_::kLatencyChanged as u32;
        // The plugin is told when it asked for something else, such as new buses, that is not done here.
        if flags as u32 & !done == 0 { sb::kResultOk } else { sb::kResultFalse }
    }
}

impl sv::IUnitHandlerTrait for HostContext {
    unsafe fn notifyUnitSelection(&self, _unit: sv::UnitID) -> sb::tresult {
        sb::kResultOk
    }
    unsafe fn notifyProgramListChange(&self, _list: sv::ProgramListID, _program: sb::int32) -> sb::tresult {
        self.programs_changed.store(true, Ordering::Release);
        self.values_changed.store(true, Ordering::Release);
        sb::kResultOk
    }
}

impl sv::IComponentHandler2Trait for HostContext {
    unsafe fn setDirty(&self, state: sb::TBool) -> sb::tresult {
        if state != 0 {
            self.dirty.store(true, Ordering::Release);
        }
        sb::kResultOk
    }
    unsafe fn requestOpenEditor(&self, _name: sb::FIDString) -> sb::tresult {
        sb::kNotImplemented
    }
    // Values edited together reach the session together anyway: they are collected once per frame.
    unsafe fn startGroupEdit(&self) -> sb::tresult {
        sb::kResultOk
    }
    unsafe fn finishGroupEdit(&self) -> sb::tresult {
        sb::kResultOk
    }
}

/// Longest string attribute kept, in UTF-16 units (longer ones are cut).
const ATTR_STRING_MAX: usize = 1 << 20;

/// Largest binary attribute kept.
const ATTR_BINARY_MAX: usize = 256 << 20;

/// One `IAttributeList` value. Binary data is shared immutable storage: a pointer handed out by
/// `getBinary` stays valid while that handout is retained, even when the sender replaces the
/// attribute before the receiver finishes reading.
enum Attr {
    Int(i64),
    Float(f64),
    Str(Box<[u16]>),
    Bin(Arc<[u8]>),
}

/// An attribute value plus the binary handout most recently returned from `getBinary`. Keeping
/// that one clone is the bounded deferred-delivery policy: no snapshot is made in `notify`, while
/// a receiver's pointer survives a rewrite until the attribute is read again or the list is released.
struct AttrEntry {
    value: Attr,
    lent_binary: Option<Arc<[u8]>>,
}

impl AttrEntry {
    fn new(value: Attr) -> AttrEntry {
        AttrEntry { value, lent_binary: None }
    }
}

/// The host's `IAttributeList`: what a plugin puts in an `IMessage`.
#[derive(Default)]
pub(crate) struct HostAttributes {
    values: Mutex<std::collections::HashMap<Vec<u8>, AttrEntry>>,
}

impl Class for HostAttributes {
    type Interfaces = (sv::IAttributeList,);
}

/// An attribute id's bytes (`None` for a null id).
fn attr_key(id: sv::IAttributeList_::AttrID) -> Option<Vec<u8>> {
    // SAFETY: a non-null AttrID is a NUL-terminated C string owned by the caller.
    (!id.is_null()).then(|| unsafe { std::ffi::CStr::from_ptr(id) }.to_bytes().to_vec())
}

impl HostAttributes {
    fn values(&self) -> std::sync::MutexGuard<'_, std::collections::HashMap<Vec<u8>, AttrEntry>> {
        self.values.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set(&self, id: sv::IAttributeList_::AttrID, v: Attr) -> sb::tresult {
        let Some(k) = attr_key(id) else { return sb::kInvalidArgument };
        let mut values = self.values();
        match values.get_mut(&k) {
            Some(entry) => entry.value = v,
            None => {
                values.insert(k, AttrEntry::new(v));
            }
        }
        sb::kResultOk
    }
}

impl sv::IAttributeListTrait for HostAttributes {
    unsafe fn setInt(&self, id: sv::IAttributeList_::AttrID, value: sb::int64) -> sb::tresult {
        self.set(id, Attr::Int(value))
    }

    unsafe fn getInt(&self, id: sv::IAttributeList_::AttrID, value: *mut sb::int64) -> sb::tresult {
        // SAFETY: `value` is the caller's out-pointer (or null, handled).
        match (
            attr_key(id).and_then(|k| match self.values().get(&k).map(|entry| &entry.value) {
                Some(Attr::Int(v)) => Some(*v),
                _ => None,
            }),
            unsafe { value.as_mut() },
        ) {
            (Some(v), Some(out)) => {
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
        // SAFETY: `value` is the caller's out-pointer (or null, handled).
        match (
            attr_key(id).and_then(|k| match self.values().get(&k).map(|entry| &entry.value) {
                Some(Attr::Float(v)) => Some(*v),
                _ => None,
            }),
            unsafe { value.as_mut() },
        ) {
            (Some(v), Some(out)) => {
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
        // SAFETY: a non-null string is NUL-terminated UTF-16 owned by the caller; reading stops at
        // the NUL or at ATTR_STRING_MAX units.
        while s.len() < ATTR_STRING_MAX {
            let c = unsafe { *string.add(s.len()) };
            if c == 0 {
                break;
            }
            s.push(c);
        }
        self.set(id, Attr::Str(s.into_boxed_slice()))
    }

    unsafe fn getString(&self, id: sv::IAttributeList_::AttrID, string: *mut sv::TChar, size_in_bytes: sb::uint32) -> sb::tresult {
        let units = size_in_bytes as usize / 2;
        if string.is_null() || units == 0 {
            return sb::kInvalidArgument;
        }
        let Some(k) = attr_key(id) else { return sb::kInvalidArgument };
        let values = self.values();
        let Some(entry) = values.get(&k) else { return sb::kResultFalse };
        let Attr::Str(s) = &entry.value else { return sb::kResultFalse };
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
        let mut values = self.values();
        let Some(entry) = values.get_mut(&k) else { return sb::kResultFalse };
        let (ptr, len, retained) = match &entry.value {
            Attr::Bin(b) => {
                let retained = b.clone();
                (retained.as_ptr(), retained.len(), retained)
            }
            _ => return sb::kResultFalse,
        };
        // Keep the exact allocation this call hands out until this attribute is read again or the
        // list is released. Rewriting the attribute replaces `value` but must not free this copy
        // while the receiver is still using the pointer deferred delivery gave it.
        entry.lent_binary = Some(retained);
        // SAFETY: both are the caller's out-pointers (or null, handled). The pointer is stable
        // because the Arc allocation is immutable and retained in `lent_binary`.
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
    type Interfaces = (sv::IMessage,);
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
/// The queue retains the message object, in order; it does not snapshot its contents in the
/// sender's callback. Every queued reference observes the contents current at delivery, so a
/// sender that reuses one message and rewrites it beforehand can deliver the newest contents more
/// than once, not each earlier payload. Host-created messages
/// keep the storage behind a returned binary pointer or message id alive until that attribute or
/// id is read again (or the object is released), so such a rewrite cannot free storage while the
/// receiver is reading it. Queue acceptance itself remains bounded and non-allocating: a full or
/// busy queue refuses the message instead of waiting or growing in the audio callback.
pub(crate) struct ConnProxy {
    /// The peer's connection point, registered by `connect`.
    target: Mutex<Option<ComPtr<sv::IConnectionPoint>>>,
    /// Undelivered messages, in order (preallocated: pushing never allocates).
    queue: Mutex<VecDeque<ComPtr<sv::IMessage>>>,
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
    /// Delivers every queued message to the connected peer. Called on the main thread under
    /// the link lock that keeps the plugin's objects alive, apart from the one connect-time
    /// round before a new instance is visible anywhere else.
    pub(super) fn deliver(&self) {
        // Refusals are raised in the sender's `notify` (often the audio thread) but logged here,
        // on the delivery thread: logging itself may lock or allocate.
        if self.full_refused.swap(false, Ordering::Relaxed) && !self.warned_full.swap(true, Ordering::Relaxed) {
            log::warn!("vst3: a plugin's connection message queue is full ({CONN_CAP}); messages are being refused");
        }
        if self.busy_refused.swap(false, Ordering::Relaxed) && !self.warned_busy.swap(true, Ordering::Relaxed) {
            log::warn!("vst3: a plugin's connection message queue was busy; messages are being refused");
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
        for m in queue {
            // SAFETY: the peer's connection point lives while the instance does; the caller
            // holds the link lock that guards that lifetime.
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
            q.push_back(msg);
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
