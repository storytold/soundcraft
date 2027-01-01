//! An instrument registered in the test process only. It is silent, and tells what MIDI it got and when: no Audio Unit
//! that comes with macOS shows whether a SysEx message reached it.

use super::{
    AudioComponentDescription, AudioTimeStamp, CF_STRING_ENCODING_UTF8, CFIndex, CFStringCreateWithBytes, CFTypeRef, HostCallbackInfo, Instance,
    OSStatus, PROP_HOST_CALLBACKS, c_void, ptr,
};
use std::cell::{Cell, RefCell};

/// A MIDI message, with the frame it came at since the thread's first render.
pub(crate) type Got = (u32, Vec<u8>);

thread_local! {
    static GOT: RefCell<(u32, Vec<Got>)> = const { RefCell::new((0, Vec::new())) };
    static HOST: Cell<Option<HostCallbackInfo>> = const { Cell::new(None) };
    static BEATS: RefCell<Vec<f64>> = const { RefCell::new(Vec::new()) };
}

#[repr(C)]
struct PlugInInterface {
    open: unsafe extern "C" fn(*mut c_void, *mut c_void) -> OSStatus,
    close: unsafe extern "C" fn(*mut c_void) -> OSStatus,
    lookup: unsafe extern "C" fn(i16) -> *const c_void,
    reserved: *mut c_void,
}

#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
    fn AudioComponentRegister(
        desc: *const AudioComponentDescription,
        name: CFTypeRef,
        version: u32,
        factory: unsafe extern "C" fn(*const AudioComponentDescription) -> *mut PlugInInterface,
    ) -> *mut c_void;
}

const NO_SUCH_PROPERTY: OSStatus = -10879;

unsafe extern "C" fn open(_this: *mut c_void, _instance: *mut c_void) -> OSStatus {
    0
}

unsafe extern "C" fn plain(_this: *mut c_void) -> OSStatus {
    0
}

unsafe extern "C" fn property_info(_this: *mut c_void, _id: u32, _scope: u32, _element: u32, _size: *mut u32, _writable: *mut u8) -> OSStatus {
    NO_SUCH_PROPERTY
}

unsafe extern "C" fn get_property(_this: *mut c_void, _id: u32, _scope: u32, _element: u32, _data: *mut c_void, _size: *mut u32) -> OSStatus {
    NO_SUCH_PROPERTY
}

/// Takes the stream format (8), the longest render (14) and the host's callbacks.
unsafe extern "C" fn set_property(_this: *mut c_void, id: u32, _scope: u32, _element: u32, data: *const c_void, _size: u32) -> OSStatus {
    if id == PROP_HOST_CALLBACKS {
        // SAFETY: the value of this property is a `HostCallbackInfo`.
        HOST.set(Some(unsafe { *data.cast::<HostCallbackInfo>() }));
        return 0;
    }
    if matches!(id, 8 | 14) { 0 } else { NO_SUCH_PROPERTY }
}

unsafe extern "C" fn render(
    _this: *mut c_void,
    _flags: *mut u32,
    _at: *const AudioTimeStamp,
    _bus: u32,
    frames: u32,
    _data: *mut c_void,
) -> OSStatus {
    if let Some((host, beat)) = HOST.get().and_then(|host| Some((host, host.beat_and_tempo?))) {
        let (mut at, mut tempo) = (0.0, 0.0);
        // SAFETY: the instance that renders gave the callback and its data; the out pointers are to locals.
        unsafe { beat(host.host_user_data, &mut at, &mut tempo) };
        BEATS.with_borrow_mut(|beats| beats.push(at));
    }
    GOT.with_borrow_mut(|(now, _)| *now += frames);
    0
}

unsafe extern "C" fn midi(_this: *mut c_void, status: u32, data1: u32, data2: u32, offset: u32) -> OSStatus {
    GOT.with_borrow_mut(|(now, got)| got.push((*now + offset, vec![status as u8, data1 as u8, data2 as u8])));
    0
}

unsafe extern "C" fn sysex(_this: *mut c_void, data: *const u8, length: u32) -> OSStatus {
    // SAFETY: the caller's `length` readable bytes.
    let message = unsafe { std::slice::from_raw_parts(data, length as usize) }.to_vec();
    GOT.with_borrow_mut(|(now, got)| got.push((*now, message)));
    0
}

unsafe extern "C" fn lookup(selector: i16) -> *const c_void {
    match selector {
        1 | 2 => plain as *const c_void,
        3 => property_info as *const c_void,
        4 => get_property as *const c_void,
        5 => set_property as *const c_void,
        14 => render as *const c_void,
        0x101 => midi as *const c_void,
        0x102 => sysex as *const c_void,
        _ => ptr::null(),
    }
}

unsafe extern "C" fn factory(_desc: *const AudioComponentDescription) -> *mut PlugInInterface {
    // Never freed: one per instance, in tests only.
    Box::into_raw(Box::new(PlugInInterface { open, close: plain, lookup, reserved: ptr::null_mut() }))
}

/// A new instance of the unit, registered the first time.
pub(crate) fn instance() -> Instance {
    static REGISTERED: std::sync::Once = std::sync::Once::new();
    let four = |code: &[u8; 4]| u32::from_be_bytes(*code);
    let (ty, subtype, manufacturer) = (four(b"aumu"), four(b"midi"), four(b"SCts"));
    REGISTERED.call_once(|| {
        let desc =
            AudioComponentDescription { component_type: ty, component_sub_type: subtype, component_manufacturer: manufacturer, ..Default::default() };
        let name = b"SoundCraft tests: MIDI";
        // SAFETY: `name` is readable for its length, `desc` is valid for the call, and `factory` has the signature it
        // asks for.
        let registered = unsafe {
            let name = CFStringCreateWithBytes(ptr::null(), name.as_ptr(), name.len() as CFIndex, CF_STRING_ENCODING_UTF8, 0);
            AudioComponentRegister(&desc, name, 1, factory)
        };
        assert!(!registered.is_null());
    });
    Instance::new(ty, subtype, manufacturer, false).expect("the unit is registered")
}

/// The beat the host told at each render on this thread since the last call. For one instance at a time.
pub(crate) fn take_beats() -> Vec<f64> {
    BEATS.take()
}

/// What this thread's units got since the last call.
pub(crate) fn take_got() -> Vec<Got> {
    GOT.with_borrow_mut(|(_, got)| std::mem::take(got))
}
