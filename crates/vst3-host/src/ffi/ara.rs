//! ARA's extension of a VST3 component (`ARAVST3.h`): getting at the plugin's ARA factory, and binding an instance to a
//! document before it is first used.

use super::ara_host::{Bound, Document, Factory, Role};
use super::{Instance, sb};
use std::ffi::c_void;

/// The class category of a plugin's stand-alone ARA factory. A binary that has one for a plugin (by the same name)
/// speaks ARA, which a scan can tell without making an instance.
pub(crate) const ARA_CATEGORY: &str = "ARA Main Factory Class";

/// `IPlugInEntryPoint`: the ARA factory of a component.
const ENTRY_POINT: sb::TUID = vst3::uid(0x1281_4E54, 0xA1CE_4076, 0x82B9_6813, 0x1695_0BD6);
/// `IPlugInEntryPoint2`: binding with roles (ARA 2).
const ENTRY_POINT_2: sb::TUID = vst3::uid(0xCD9A_5913, 0xC9EB_46D7, 0x96CA_53AD, 0xD1DB_89F5);

#[repr(C)]
struct Unknown {
    query: unsafe extern "system" fn(*mut c_void, *const sb::TUID, *mut *mut c_void) -> sb::tresult,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
}

#[repr(C)]
struct EntryPoint {
    base: Unknown,
    get_factory: unsafe extern "system" fn(*mut c_void) -> *const c_void,
    _bind_ara_1: *const c_void,
}

#[repr(C)]
struct EntryPoint2 {
    base: Unknown,
    bind: unsafe extern "system" fn(*mut c_void, *mut c_void, i32, i32) -> *const c_void,
}

/// A counted reference to an interface the `vst3` crate doesn't know.
struct Held(*mut c_void);

impl Held {
    /// Asks the component of `inst` for interface `iid`.
    fn query(inst: &Instance, iid: &sb::TUID) -> Option<Held> {
        let unknown = inst.component.as_ptr().cast::<c_void>();
        let mut out = std::ptr::null_mut();
        // SAFETY: every VST3 object starts with a pointer to `FUnknown`'s three functions; `iid` is 16 bytes, `out`
        // is writable.
        let r = unsafe {
            let table = *unknown.cast::<*const Unknown>();
            ((*table).query)(unknown, std::ptr::from_ref(iid), &raw mut out)
        };
        (r == sb::kResultOk && !out.is_null()).then_some(Held(out))
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        // SAFETY: a live object whose one reference we own (`query`).
        unsafe {
            let table = *self.0.cast::<*const Unknown>();
            ((*table).release)(self.0);
        }
    }
}

impl Instance {
    /// The plugin's ARA factory, when it speaks a generation of ARA we do.
    pub fn ara_factory(&self) -> Option<Factory> {
        Held::query(self, &ENTRY_POINT_2)?;
        let entry = Held::query(self, &ENTRY_POINT)?;
        // SAFETY: a live `IPlugInEntryPoint`; the factory it returns is constant data of the plugin's binary, which
        // stays mapped for the life of the process ([`super::Bundle`] never closes it).
        unsafe {
            let table = *entry.0.cast::<*const EntryPoint>();
            Factory::from_raw(((*table).get_factory)(entry.0))
        }
    }

    /// Binds this instance to `doc` in `role`, a renderer for the clips `ids`. Once, on a fresh instance: before it is
    /// set up, given a state or asked for a view.
    pub fn bind_ara(&mut self, doc: &mut Document, role: Role, ids: &[u64]) -> Option<Bound> {
        debug_assert!(!self.active, "ARA binds before `setActive`");
        let entry = Held::query(self, &ENTRY_POINT_2)?;
        // SAFETY: a live `IPlugInEntryPoint2` of a fresh component; the controller reference is `doc`'s. The extension
        // stays valid as long as the component, and the caller drops what `bind` returns with it.
        unsafe {
            let table = *entry.0.cast::<*const EntryPoint2>();
            let ext = ((*table).bind)(entry.0, doc.controller(), Role::known(), role.flags());
            doc.bind(ext, ids)
        }
    }
}
