//! The only module with `unsafe`: hand-written AudioToolbox / CoreFoundation declarations, a
//! thin safe wrapper over one Audio Unit instance, and the host window of its Cocoa view (objc2).
//!
//! Every pointer handed to the Audio Unit points into memory this module owns for at least as
//! long as the unit can use it: the input state the render callback reads and the host time the
//! host callbacks read are leaked `Box`es freed only after the unit is disposed, and output buffers
//! are re-pointed before each render.

use crate::channel_layout::{self, AudioChannelLayout, BusLayout, ClearOutcome, TAG_LAYOUT_SIZE};
use soundcraft_dsp::Transport;
use std::ffi::{CStr, OsStr, c_char, c_void};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, AtomicUsize, Ordering};

type OSStatus = i32;
type AudioComponent = *mut c_void;
type AudioUnit = *mut c_void;
type CFTypeRef = *const c_void;
type CFIndex = isize;

/// Most channels on one Audio Unit bus that we set up.
pub const MAX_AU_CHANNELS: usize = 8;
/// Largest render slice we configure.
pub const MAX_SLICE: usize = 8192;
/// Most parameters read from one unit.
const MAX_PARAMS: usize = 4096;
/// Most components listed for one type.
const MAX_COMPONENTS: usize = 4096;
/// Most value strings read for one indexed parameter.
const MAX_VALUE_STRINGS: CFIndex = 256;
/// Largest state blob accepted or produced.
const MAX_STATE: usize = 64 << 20;
const CF_NUMBER_SINT64: CFIndex = 4;
/// Longest CFString converted (bytes).
const MAX_STRING: CFIndex = 4096;
/// Most parameter edits queued between two editor idles (extra edits are dropped).
const EDIT_CAP: usize = 1024;
/// Most view classes read from `kAudioUnitProperty_CocoaUI`.
const MAX_VIEW_CLASSES: usize = 16;

const K_AUDIO_COMPONENT_FLAG_REQUIRES_ASYNC: u32 = 8;

const PROP_CLASS_INFO: u32 = 0;
const PROP_PARAMETER_LIST: u32 = 3;
const PROP_PARAMETER_INFO: u32 = 4;
const PROP_STREAM_FORMAT: u32 = 8;
const PROP_LATENCY: u32 = 12;
const PROP_MAX_FRAMES: u32 = 14;
const PROP_PARAMETER_VALUE_STRINGS: u32 = 16;
const PROP_AUDIO_CHANNEL_LAYOUT: u32 = 19;
const PROP_TAIL_TIME: u32 = 20;
const PROP_SET_RENDER_CALLBACK: u32 = 23;
const PROP_FACTORY_PRESETS: u32 = 24;
const PROP_HOST_CALLBACKS: u32 = 27;
const PROP_OFFLINE_RENDER: u32 = 37;
const PROP_PARAMETER_STRING_FROM_VALUE: u32 = 33;
const PROP_PRESENT_PRESET: u32 = 36;
const PROP_PARAMETER_VALUE_FROM_STRING: u32 = 38;
const PROP_COCOA_UI: u32 = 31;

const SCOPE_GLOBAL: u32 = 0;
const SCOPE_INPUT: u32 = 1;
const SCOPE_OUTPUT: u32 = 2;

const FORMAT_LINEAR_PCM: u32 = u32::from_be_bytes(*b"lpcm");
const FORMAT_FLAG_FLOAT: u32 = 1;
const FORMAT_FLAG_PACKED: u32 = 1 << 3;
const FORMAT_FLAG_NON_INTERLEAVED: u32 = 1 << 5;

const TIMESTAMP_SAMPLE_TIME_VALID: u32 = 1;

const CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const CF_PROPERTY_LIST_BINARY_FORMAT: CFIndex = 200;

pub const PARAM_FLAG_CF_NAME_RELEASE: u32 = 1 << 4;
pub const PARAM_FLAG_HAS_CF_NAME: u32 = 1 << 27;
pub const PARAM_FLAG_DISPLAY_LOG: u32 = 1 << 22;
#[cfg(test)]
pub const PARAM_FLAG_READABLE: u32 = 1 << 30;
pub const PARAM_FLAG_WRITABLE: u32 = 1 << 31;
pub const PARAM_FLAG_METER_READ_ONLY: u32 = 1 << 15;
pub const PARAM_FLAG_NON_REAL_TIME: u32 = 1 << 24;

pub const UNIT_INDEXED: u32 = 1;
pub const UNIT_CUSTOM: u32 = 26;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct AudioComponentDescription {
    component_type: u32,
    component_sub_type: u32,
    component_manufacturer: u32,
    component_flags: u32,
    component_flags_mask: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct AudioStreamBasicDescription {
    sample_rate: f64,
    format_id: u32,
    format_flags: u32,
    bytes_per_packet: u32,
    frames_per_packet: u32,
    bytes_per_frame: u32,
    channels_per_frame: u32,
    bits_per_channel: u32,
    reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SmpteTime {
    subframes: i16,
    subframe_divisor: i16,
    counter: u32,
    smpte_type: u32,
    flags: u32,
    hours: i16,
    minutes: i16,
    seconds: i16,
    frames: i16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct AudioTimeStamp {
    sample_time: f64,
    host_time: u64,
    rate_scalar: f64,
    word_clock_time: u64,
    smpte_time: SmpteTime,
    flags: u32,
    reserved: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct AudioBuffer {
    number_channels: u32,
    data_byte_size: u32,
    data: *mut c_void,
}

/// `AudioBufferList` with room for [`MAX_AU_CHANNELS`] buffers (the unit reads only
/// `number_buffers` of them).
#[repr(C)]
struct AudioBufferList {
    number_buffers: u32,
    buffers: [AudioBuffer; MAX_AU_CHANNELS],
}

/// The variable-length list the unit hands the render callback (we only see its header and
/// index into the buffers it says it has).
#[repr(C)]
struct AudioBufferListHeader {
    number_buffers: u32,
    first: AudioBuffer,
}

type BeatAndTempoProc = unsafe extern "C" fn(*mut c_void, *mut f64, *mut f64) -> OSStatus;
type MusicalTimeProc = unsafe extern "C" fn(*mut c_void, *mut u32, *mut f32, *mut u32, *mut f64) -> OSStatus;
type TransportStateProc = unsafe extern "C" fn(*mut c_void, *mut u8, *mut u8, *mut f64, *mut u8, *mut f64, *mut f64) -> OSStatus;
type TransportState2Proc = unsafe extern "C" fn(*mut c_void, *mut u8, *mut u8, *mut u8, *mut f64, *mut u8, *mut f64, *mut f64) -> OSStatus;

#[derive(Clone, Copy)]
#[repr(C)]
struct HostCallbackInfo {
    host_user_data: *mut c_void,
    beat_and_tempo: Option<BeatAndTempoProc>,
    musical_time_location: Option<MusicalTimeProc>,
    transport_state: Option<TransportStateProc>,
    transport_state2: Option<TransportState2Proc>,
}

/// What the host callbacks report: the transport of the block being rendered. Atomics, because a
/// unit may also ask from another thread.
struct HostTime {
    playing: AtomicBool,
    recording: AtomicBool,
    changed: AtomicBool,
    samples: AtomicI64,
    tempo: AtomicU64,
    quarters: AtomicU64,
    bar_start: AtomicU64,
    numerator: AtomicU32,
    denominator: AtomicU32,
    sample_rate: AtomicU64,
}

impl HostTime {
    fn new() -> HostTime {
        HostTime {
            playing: AtomicBool::new(false),
            recording: AtomicBool::new(false),
            changed: AtomicBool::new(false),
            samples: AtomicI64::new(0),
            tempo: AtomicU64::new(120f64.to_bits()),
            quarters: AtomicU64::new(0),
            bar_start: AtomicU64::new(0),
            numerator: AtomicU32::new(4),
            denominator: AtomicU32::new(4),
            sample_rate: AtomicU64::new(48_000f64.to_bits()),
        }
    }

    fn set(&self, t: &Transport) {
        if self.playing.swap(t.playing, Ordering::Relaxed) != t.playing {
            self.changed.store(true, Ordering::Relaxed);
        }
        self.recording.store(t.recording, Ordering::Relaxed);
        self.samples.store(t.samples, Ordering::Relaxed);
        self.tempo.store(t.tempo.to_bits(), Ordering::Relaxed);
        self.quarters.store(t.quarters.to_bits(), Ordering::Relaxed);
        self.bar_start.store(t.bar_start.to_bits(), Ordering::Relaxed);
        self.numerator.store(t.numerator, Ordering::Relaxed);
        self.denominator.store(t.denominator, Ordering::Relaxed);
    }

    /// Moves on by `frames` of a block that is rendered in parts.
    fn advance(&self, frames: usize) {
        let rate = load_f64(&self.sample_rate);
        if !self.playing.load(Ordering::Relaxed) || rate <= 0.0 {
            return;
        }
        let quarters = load_f64(&self.quarters) + frames as f64 / rate * load_f64(&self.tempo) / 60.0;
        let bar = f64::from(self.numerator.load(Ordering::Relaxed)) * 4.0 / f64::from(self.denominator.load(Ordering::Relaxed).max(1));
        let bar_start = load_f64(&self.bar_start);
        if bar > 0.0 && quarters >= bar_start + bar {
            let bars = ((quarters - bar_start) / bar).floor();
            self.bar_start.store((bar_start + bars * bar).to_bits(), Ordering::Relaxed);
        }
        self.samples.fetch_add(i64::try_from(frames).unwrap_or(0), Ordering::Relaxed);
        self.quarters.store(quarters.to_bits(), Ordering::Relaxed);
    }
}

fn load_f64(a: &AtomicU64) -> f64 {
    f64::from_bits(a.load(Ordering::Relaxed))
}

/// Writes through an out-pointer the unit may leave null.
///
/// # Safety
/// `p` is null or valid for writing a `T`.
unsafe fn put<T>(p: *mut T, v: T) {
    // SAFETY: per the contract above.
    if let Some(p) = unsafe { p.as_mut() } {
        *p = v;
    }
}

unsafe extern "C" fn beat_and_tempo(user: *mut c_void, beat: *mut f64, tempo: *mut f64) -> OSStatus {
    // SAFETY: `user` is the `HostTime` leaked by `Instance::new`, alive until after the unit is
    // disposed.
    let Some(t) = (unsafe { (user as *const HostTime).as_ref() }) else { return -50 };
    // SAFETY: the unit's out-pointers (or null).
    unsafe {
        put(beat, load_f64(&t.quarters));
        put(tempo, load_f64(&t.tempo));
    }
    0
}

unsafe extern "C" fn musical_time(
    user: *mut c_void,
    to_next_beat: *mut u32,
    numerator: *mut f32,
    denominator: *mut u32,
    downbeat: *mut f64,
) -> OSStatus {
    // SAFETY: as in `beat_and_tempo`.
    let Some(t) = (unsafe { (user as *const HostTime).as_ref() }) else { return -50 };
    let q = load_f64(&t.quarters);
    let per_quarter = load_f64(&t.sample_rate) * 60.0 / load_f64(&t.tempo).max(1.0);
    let next = ((q.ceil() - q) * per_quarter).round();
    let next = if next.is_finite() { next.clamp(0.0, f64::from(u32::MAX)) as u32 } else { 0 };
    // SAFETY: the unit's out-pointers (or null).
    unsafe {
        put(to_next_beat, next);
        put(numerator, t.numerator.load(Ordering::Relaxed) as f32);
        put(denominator, t.denominator.load(Ordering::Relaxed));
        put(downbeat, load_f64(&t.bar_start));
    }
    0
}

unsafe extern "C" fn transport_state2(
    user: *mut c_void,
    playing: *mut u8,
    recording: *mut u8,
    changed: *mut u8,
    sample: *mut f64,
    cycling: *mut u8,
    cycle_start: *mut f64,
    cycle_end: *mut f64,
) -> OSStatus {
    // SAFETY: as in `beat_and_tempo`.
    let Some(t) = (unsafe { (user as *const HostTime).as_ref() }) else { return -50 };
    // SAFETY: the unit's out-pointers (or null).
    unsafe {
        put(playing, u8::from(t.playing.load(Ordering::Relaxed)));
        put(recording, u8::from(t.recording.load(Ordering::Relaxed)));
        put(changed, u8::from(t.changed.swap(false, Ordering::Relaxed)));
        put(sample, t.samples.load(Ordering::Relaxed) as f64);
        put(cycling, 0);
        put(cycle_start, 0.0);
        put(cycle_end, 0.0);
    }
    0
}

unsafe extern "C" fn transport_state(
    user: *mut c_void,
    playing: *mut u8,
    changed: *mut u8,
    sample: *mut f64,
    cycling: *mut u8,
    cycle_start: *mut f64,
    cycle_end: *mut f64,
) -> OSStatus {
    // SAFETY: the same pointers as `transport_state2`, without the recording flag.
    unsafe { transport_state2(user, playing, ptr::null_mut(), changed, sample, cycling, cycle_start, cycle_end) }
}

type AuRenderCallback = unsafe extern "C" fn(
    ref_con: *mut c_void,
    action_flags: *mut u32,
    time_stamp: *const AudioTimeStamp,
    bus: u32,
    frames: u32,
    data: *mut AudioBufferListHeader,
) -> OSStatus;

#[repr(C)]
struct AuRenderCallbackStruct {
    input_proc: Option<AuRenderCallback>,
    input_proc_ref_con: *mut c_void,
}

#[repr(C)]
struct AudioUnitParameterInfo {
    name: [c_char; 52],
    unit_name: CFTypeRef,
    clump_id: u32,
    cf_name_string: CFTypeRef,
    unit: u32,
    min_value: f32,
    max_value: f32,
    default_value: f32,
    flags: u32,
}

/// `AUPreset`.
#[repr(C)]
struct AuPreset {
    number: i32,
    name: CFTypeRef,
}

#[repr(C)]
struct AudioUnitParameterStringFromValue {
    in_param_id: u32,
    in_value: *const f32,
    out_string: CFTypeRef,
}

#[repr(C)]
struct AudioUnitParameterValueFromString {
    in_param_id: u32,
    in_string: CFTypeRef,
    out_value: f32,
}

/// `AudioUnitParameter`: one parameter of one unit, as parameter listeners name it.
#[repr(C)]
struct AudioUnitParameter {
    unit: AudioUnit,
    id: u32,
    scope: u32,
    element: u32,
}

type ParamListenerProc = unsafe extern "C" fn(user: *mut c_void, object: *mut c_void, param: *const AudioUnitParameter, value: f32);

// These values follow the LP64 declarations in CoreAudioTypes.h, AudioComponent.h,
// and AudioUnitProperties.h. The macOS targets supported by this host (x86_64 and
// arm64) share these layouts. Keep this compile-time check beside the FFI types
// so a Rust layout that differs from this recorded ABI fails every macOS build,
// not only its tests.
macro_rules! assert_ffi_layout {
    ($ty:ty, size = $size:expr, align = $align:expr, { $($field:ident = $offset:expr),+ $(,)? }) => {
        const _: () = {
            assert!(std::mem::size_of::<$ty>() == $size);
            assert!(std::mem::align_of::<$ty>() == $align);
            $(assert!(std::mem::offset_of!($ty, $field) == $offset);)+
        };
    };
}

assert_ffi_layout!(AudioComponentDescription, size = 20, align = 4, {
    component_type = 0,
    component_sub_type = 4,
    component_manufacturer = 8,
    component_flags = 12,
    component_flags_mask = 16,
});
assert_ffi_layout!(AudioStreamBasicDescription, size = 40, align = 8, {
    sample_rate = 0,
    format_id = 8,
    format_flags = 12,
    bytes_per_packet = 16,
    frames_per_packet = 20,
    bytes_per_frame = 24,
    channels_per_frame = 28,
    bits_per_channel = 32,
    reserved = 36,
});
assert_ffi_layout!(SmpteTime, size = 24, align = 4, {
    subframes = 0,
    subframe_divisor = 2,
    counter = 4,
    smpte_type = 8,
    flags = 12,
    hours = 16,
    minutes = 18,
    seconds = 20,
    frames = 22,
});
assert_ffi_layout!(AudioTimeStamp, size = 64, align = 8, {
    sample_time = 0,
    host_time = 8,
    rate_scalar = 16,
    word_clock_time = 24,
    smpte_time = 32,
    flags = 56,
    reserved = 60,
});
assert_ffi_layout!(AudioBuffer, size = 16, align = 8, {
    number_channels = 0,
    data_byte_size = 4,
    data = 8,
});
// The owned list is a fixed-capacity backing store (header plus eight buffers).
// The Audio Unit's variable-length list prefix is asserted separately below.
assert_ffi_layout!(AudioBufferList, size = 136, align = 8, {
    number_buffers = 0,
    buffers = 8,
});
assert_ffi_layout!(AudioBufferListHeader, size = 24, align = 8, {
    number_buffers = 0,
    first = 8,
});
assert_ffi_layout!(HostCallbackInfo, size = 40, align = 8, {
    host_user_data = 0,
    beat_and_tempo = 8,
    musical_time_location = 16,
    transport_state = 24,
    transport_state2 = 32,
});
assert_ffi_layout!(AuRenderCallbackStruct, size = 16, align = 8, {
    input_proc = 0,
    input_proc_ref_con = 8,
});
assert_ffi_layout!(AudioUnitParameterInfo, size = 104, align = 8, {
    name = 0,
    unit_name = 56,
    clump_id = 64,
    cf_name_string = 72,
    unit = 80,
    min_value = 84,
    max_value = 88,
    default_value = 92,
    flags = 96,
});
assert_ffi_layout!(AudioUnitParameterStringFromValue, size = 24, align = 8, {
    in_param_id = 0,
    in_value = 8,
    out_string = 16,
});
assert_ffi_layout!(AudioUnitParameterValueFromString, size = 24, align = 8, {
    in_param_id = 0,
    in_string = 8,
    out_value = 16,
});

#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
    fn AudioComponentFindNext(component: AudioComponent, desc: *const AudioComponentDescription) -> AudioComponent;
    fn AudioComponentCopyName(component: AudioComponent, name: *mut CFTypeRef) -> OSStatus;
    fn AudioComponentGetDescription(component: AudioComponent, desc: *mut AudioComponentDescription) -> OSStatus;
    fn AudioComponentGetVersion(component: AudioComponent, version: *mut u32) -> OSStatus;
    fn AudioComponentInstanceNew(component: AudioComponent, instance: *mut AudioUnit) -> OSStatus;
    fn AudioComponentInstanceDispose(instance: AudioUnit) -> OSStatus;
    fn AudioUnitInitialize(unit: AudioUnit) -> OSStatus;
    fn AudioUnitUninitialize(unit: AudioUnit) -> OSStatus;
    fn AudioUnitGetPropertyInfo(unit: AudioUnit, id: u32, scope: u32, element: u32, size: *mut u32, writable: *mut u8) -> OSStatus;
    fn AudioUnitGetProperty(unit: AudioUnit, id: u32, scope: u32, element: u32, data: *mut c_void, size: *mut u32) -> OSStatus;
    fn AudioUnitSetProperty(unit: AudioUnit, id: u32, scope: u32, element: u32, data: *const c_void, size: u32) -> OSStatus;
    fn AudioUnitGetParameter(unit: AudioUnit, id: u32, scope: u32, element: u32, value: *mut f32) -> OSStatus;
    fn AudioUnitSetParameter(unit: AudioUnit, id: u32, scope: u32, element: u32, value: f32, offset: u32) -> OSStatus;
    fn AudioUnitRender(
        unit: AudioUnit,
        action_flags: *mut u32,
        time_stamp: *const AudioTimeStamp,
        bus: u32,
        frames: u32,
        data: *mut AudioBufferList,
    ) -> OSStatus;
    fn AudioUnitReset(unit: AudioUnit, scope: u32, element: u32) -> OSStatus;
    fn MusicDeviceMIDIEvent(unit: AudioUnit, status: u32, data1: u32, data2: u32, offset: u32) -> OSStatus;
    fn MusicDeviceSysEx(unit: AudioUnit, data: *const u8, length: u32) -> OSStatus;
    fn AUListenerCreate(
        proc_: ParamListenerProc,
        user: *mut c_void,
        run_loop: CFTypeRef,
        mode: CFTypeRef,
        interval: f32,
        listener: *mut *mut c_void,
    ) -> OSStatus;
    fn AUListenerDispose(listener: *mut c_void) -> OSStatus;
    fn AUListenerAddParameter(listener: *mut c_void, object: *mut c_void, param: *const AudioUnitParameter) -> OSStatus;
    fn AUParameterSet(sender: *mut c_void, object: *mut c_void, param: *const AudioUnitParameter, value: f32, offset: u32) -> OSStatus;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: CFTypeRef);
    fn CFGetTypeID(cf: CFTypeRef) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFDictionaryGetTypeID() -> usize;
    fn CFStringGetLength(s: CFTypeRef) -> CFIndex;
    fn CFStringGetMaximumSizeForEncoding(length: CFIndex, encoding: u32) -> CFIndex;
    fn CFStringGetCString(s: CFTypeRef, buffer: *mut c_char, size: CFIndex, encoding: u32) -> u8;
    fn CFStringCreateWithBytes(alloc: CFTypeRef, bytes: *const u8, count: CFIndex, encoding: u32, is_external_representation: u8) -> CFTypeRef;
    fn CFDictionaryGetValue(d: CFTypeRef, key: CFTypeRef) -> CFTypeRef;
    fn CFNumberGetTypeID() -> usize;
    fn CFNumberGetValue(n: CFTypeRef, number_type: CFIndex, value: *mut i64) -> u8;
    fn CFArrayGetCount(a: CFTypeRef) -> CFIndex;
    fn CFArrayGetValueAtIndex(a: CFTypeRef, i: CFIndex) -> CFTypeRef;
    fn CFDataCreate(alloc: CFTypeRef, bytes: *const u8, length: CFIndex) -> CFTypeRef;
    fn CFDataGetLength(d: CFTypeRef) -> CFIndex;
    fn CFDataGetBytePtr(d: CFTypeRef) -> *const u8;
    fn CFPropertyListCreateData(alloc: CFTypeRef, plist: CFTypeRef, format: CFIndex, options: usize, error: *mut CFTypeRef) -> CFTypeRef;
    fn CFPropertyListCreateWithData(alloc: CFTypeRef, data: CFTypeRef, options: usize, format: *mut CFIndex, error: *mut CFTypeRef) -> CFTypeRef;
}

/// Releases a CF object we own (null is ignored).
fn release(cf: CFTypeRef) {
    if !cf.is_null() {
        // SAFETY: `cf` is a non-null CF object the caller owns a +1 reference to.
        unsafe { CFRelease(cf) }
    }
}

/// Converts a borrowed CFString to a Rust string (empty on any failure or a non-string).
fn cf_string(s: CFTypeRef) -> String {
    if s.is_null() {
        return String::new();
    }
    // SAFETY: `s` is a live, non-null CF object (borrowed from the caller); the type check
    // guards the CFString calls, and the buffer is sized by CoreFoundation's own maximum.
    unsafe {
        if CFGetTypeID(s) != CFStringGetTypeID() {
            return String::new();
        }
        let len = CFStringGetLength(s).clamp(0, MAX_STRING);
        let cap = CFStringGetMaximumSizeForEncoding(len, CF_STRING_ENCODING_UTF8);
        if cap <= 0 {
            return String::new();
        }
        let cap = cap.saturating_add(1).min(MAX_STRING * 4 + 1);
        let mut buf = vec![0 as c_char; cap as usize];
        if CFStringGetCString(s, buf.as_mut_ptr(), cap, CF_STRING_ENCODING_UTF8) == 0 {
            return String::new();
        }
        CStr::from_ptr(buf.as_ptr()).to_string_lossy().into_owned()
    }
}

/// One registered component.
#[derive(Debug, Clone)]
pub struct RawComponent {
    pub ty: u32,
    pub subtype: u32,
    pub manufacturer: u32,
    /// `"Vendor: Name"` as registered.
    pub name: String,
    pub version: u32,
}

fn component_query(ty: u32, apple_only: Option<&OsStr>) -> AudioComponentDescription {
    let manufacturer = if apple_only == Some(OsStr::new("1")) { u32::from_be_bytes(*b"appl") } else { 0 };
    AudioComponentDescription { component_type: ty, component_manufacturer: manufacturer, ..Default::default() }
}

/// Every synchronous component of type `ty` admitted by the process's discovery policy.
pub fn components(ty: u32) -> Vec<RawComponent> {
    let apple_only = std::env::var_os("SOUNDCRAFT_AU_APPLE_ONLY");
    let desc = component_query(ty, apple_only.as_deref());
    let mut out = Vec::new();
    let mut comp: AudioComponent = ptr::null_mut();
    for _ in 0..MAX_COMPONENTS {
        // SAFETY: `desc` is a valid description; `comp` is null or a component returned by the
        // previous call (components live for the process).
        comp = unsafe { AudioComponentFindNext(comp, &desc) };
        if comp.is_null() {
            break;
        }
        let mut d = AudioComponentDescription::default();
        let mut name: CFTypeRef = ptr::null();
        let mut version = 0u32;
        // SAFETY: `comp` is a live component; the out pointers point at locals of the right types.
        let (ds, ns) = unsafe {
            let ds = AudioComponentGetDescription(comp, &mut d);
            let ns = AudioComponentCopyName(comp, &mut name);
            let _ = AudioComponentGetVersion(comp, &mut version);
            (ds, ns)
        };
        let full = if ns == 0 { cf_string(name) } else { String::new() };
        release(name);
        if ds != 0
            || d.component_type != ty
            || (desc.component_manufacturer != 0 && d.component_manufacturer != desc.component_manufacturer)
            || d.component_flags & K_AUDIO_COMPONENT_FLAG_REQUIRES_ASYNC != 0
        {
            continue;
        }
        out.push(RawComponent { ty, subtype: d.component_sub_type, manufacturer: d.component_manufacturer, name: full, version });
    }
    out
}

/// One global-scope parameter as the unit describes it.
#[derive(Debug, Clone)]
pub struct RawParam {
    pub id: u32,
    pub name: String,
    pub unit: u32,
    pub custom_unit: String,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    pub flags: u32,
    /// Names of the values of an indexed parameter (when it has them).
    pub value_strings: Vec<String>,
}

/// The state the input render callback reads: one buffer per channel, filled by the host before
/// each render.
struct InputState {
    bufs: Vec<Vec<f32>>,
    frames: usize,
}

/// Supplies the effect's input: copies (or lends) our input buffers into the unit's list.
unsafe extern "C" fn input_callback(
    ref_con: *mut c_void,
    _action_flags: *mut u32,
    _time_stamp: *const AudioTimeStamp,
    _bus: u32,
    frames: u32,
    data: *mut AudioBufferListHeader,
) -> OSStatus {
    if ref_con.is_null() || data.is_null() {
        return -50; // paramErr
    }
    // SAFETY: `ref_con` is the `InputState` leaked by `Instance::new`, alive until after the unit
    // is disposed, and only read here while the host is inside `AudioUnitRender` (it does not
    // touch it concurrently). `data` is the unit's buffer list with `number_buffers` buffers laid
    // out contiguously from `first`.
    unsafe {
        let input = &mut *(ref_con as *mut InputState);
        let n = (*data).number_buffers as usize;
        let first: *mut AudioBuffer = ptr::addr_of_mut!((*data).first);
        let frames = (frames as usize).min(MAX_SLICE);
        let avail = input.frames.min(frames);
        for i in 0..n.min(64) {
            let b = &mut *first.add(i);
            let last = input.bufs.len().saturating_sub(1);
            let Some(src) = input.bufs.get_mut(i.min(last)) else { continue };
            if b.data.is_null() {
                // Lend our buffer (the unit may process in place; it is ours to scribble on).
                if src.len() >= frames {
                    b.data = src.as_mut_ptr().cast();
                    b.data_byte_size = (frames * 4) as u32;
                    b.number_channels = 1;
                }
                continue;
            }
            let room = (b.data_byte_size as usize / 4).min(frames);
            let dst = std::slice::from_raw_parts_mut(b.data as *mut f32, room);
            for (k, d) in dst.iter_mut().enumerate() {
                *d = if k < avail { src.get(k).copied().unwrap_or(0.0) } else { 0.0 };
            }
        }
    }
    0
}

/// A live Audio Unit instance.
pub struct Instance {
    unit: AudioUnit,
    /// Leaked `Box<InputState>` read by `input_callback`; freed in `Drop` after disposal.
    input: *mut InputState,
    /// Leaked `Box<HostTime>` read by the host callbacks; freed in `Drop` after disposal.
    time: *mut HostTime,
    outputs: Vec<Vec<f32>>,
    abl: AudioBufferList,
    has_input: bool,
    initialized: bool,
    /// What the unit was last told about rendering offline; `None` until it is told, so playback
    /// never writes the property.
    offline: Option<bool>,
    channels: usize,
    max_frames: usize,
    sample_rate: f64,
    sample_time: f64,
    link: std::sync::Arc<StateLink>,
}

// SAFETY: an Audio Unit instance may be used from any thread as long as calls are not
// concurrent; `Instance` is only reachable through `&mut`/`&` of its owner, which the `Plugin`
// contract keeps on one thread at a time. The input state and host time are owned exclusively by
// it (the host time is all atomics).
unsafe impl Send for Instance {}

/// Whether parameter text may go to the unit: not empty, no embedded NUL (as CLAP and VST3
/// refuse), and at most 256 Unicode scalars, counted only as far as the 257th so a huge string
/// is not scanned to the end.
fn param_text_fits(text: &str) -> bool {
    !text.is_empty() && !text.contains('\0') && text.chars().nth(256).is_none()
}

impl Instance {
    /// Creates (but does not initialize) the component `(ty, subtype, manufacturer)`.
    pub fn new(ty: u32, subtype: u32, manufacturer: u32, has_input: bool) -> Result<Instance, String> {
        let desc =
            AudioComponentDescription { component_type: ty, component_sub_type: subtype, component_manufacturer: manufacturer, ..Default::default() };
        // SAFETY: `desc` is a valid description.
        let comp = unsafe { AudioComponentFindNext(ptr::null_mut(), &desc) };
        if comp.is_null() {
            return Err("component not registered".into());
        }
        let mut d = AudioComponentDescription::default();
        // SAFETY: `comp` is a live component; `d` is a local of the right type.
        if unsafe { AudioComponentGetDescription(comp, &mut d) } == 0 && d.component_flags & K_AUDIO_COMPONENT_FLAG_REQUIRES_ASYNC != 0 {
            return Err("requires asynchronous instantiation (not supported)".into());
        }
        let mut unit: AudioUnit = ptr::null_mut();
        // SAFETY: `comp` is a live component; `unit` receives the new instance.
        let st = unsafe { AudioComponentInstanceNew(comp, &mut unit) };
        if st != 0 || unit.is_null() {
            return Err(format!("AudioComponentInstanceNew failed ({st})"));
        }
        let input = Box::into_raw(Box::new(InputState { bufs: Vec::new(), frames: 0 }));
        let time = Box::into_raw(Box::new(HostTime::new()));
        let empty = AudioBuffer { number_channels: 1, data_byte_size: 0, data: ptr::null_mut() };
        let inst = Instance {
            unit,
            input,
            time,
            outputs: Vec::new(),
            abl: AudioBufferList { number_buffers: 0, buffers: [empty; MAX_AU_CHANNELS] },
            has_input,
            link: std::sync::Arc::new(StateLink::new(unit)),
            initialized: false,
            offline: None,
            channels: 0,
            max_frames: 0,
            sample_rate: 48_000.0,
            sample_time: 0.0,
        };
        let callbacks = HostCallbackInfo {
            host_user_data: time.cast(),
            beat_and_tempo: Some(beat_and_tempo),
            musical_time_location: Some(musical_time),
            transport_state: Some(transport_state),
            transport_state2: Some(transport_state2),
        };
        // Units that never ask for host time may refuse it.
        let _ = inst.set_property(PROP_HOST_CALLBACKS, SCOPE_GLOBAL, 0, &callbacks);
        Ok(inst)
    }

    fn time(&self) -> &HostTime {
        // SAFETY: `time` is the `HostTime` leaked in `new`, freed only in `Drop`.
        unsafe { &*self.time }
    }

    /// The transport the host callbacks report during the next renders.
    pub fn set_transport(&self, t: &Transport) {
        self.time().set(t);
    }

    /// Moves that transport on by `frames`, for the next part of the same block.
    pub fn advance_transport(&self, frames: usize) {
        self.time().advance(frames);
    }

    fn set_property<T>(&self, id: u32, scope: u32, element: u32, value: &T) -> OSStatus {
        // SAFETY: `value` points at a live `T` of `size_of::<T>()` bytes, matching what the
        // property expects (callers pass the documented type).
        unsafe { AudioUnitSetProperty(self.unit, id, scope, element, (value as *const T).cast(), std::mem::size_of::<T>() as u32) }
    }

    fn format(&self, scope: u32, sample_rate: f64, channels: usize) -> OSStatus {
        let asbd = AudioStreamBasicDescription {
            sample_rate,
            format_id: FORMAT_LINEAR_PCM,
            format_flags: FORMAT_FLAG_FLOAT | FORMAT_FLAG_PACKED | FORMAT_FLAG_NON_INTERLEAVED,
            bytes_per_packet: 4,
            frames_per_packet: 1,
            bytes_per_frame: 4,
            channels_per_frame: channels as u32,
            bits_per_channel: 32,
            reserved: 0,
        };
        self.set_property(PROP_STREAM_FORMAT, scope, 0, &asbd)
    }

    /// Tells the unit whether it renders offline (a bounce) or in realtime, now and again each
    /// time `configure` has uninitialized it (a unit may refuse the write while initialized).
    /// False when the unit refuses it now, or has no such setting; it then renders the same way
    /// either way.
    pub fn set_offline(&mut self, offline: bool) -> bool {
        self.offline = Some(offline);
        self.write_offline(offline)
    }

    fn write_offline(&self, offline: bool) -> bool {
        self.set_property(PROP_OFFLINE_RENDER, SCOPE_GLOBAL, 0, &u32::from(offline)) == 0
    }

    /// (Re)configures and initializes the unit for `sample_rate`, `max_frames`-frame slices and
    /// (preferably) `channels` channels on its main input and output buses. Returns the channel
    /// count it accepted. Not realtime-safe (allocates the buffers).
    pub fn configure(&mut self, sample_rate: f64, max_frames: usize, channels: usize) -> Result<usize, String> {
        self.link.set_rate(None);
        if self.initialized {
            // SAFETY: the unit is live and initialized.
            unsafe { AudioUnitUninitialize(self.unit) };
            self.initialized = false;
        }
        if let Some(offline) = self.offline {
            let _ = self.write_offline(offline);
        }
        self.max_frames = 0;
        let mf = max_frames.clamp(1, MAX_SLICE);
        let _ = self.set_property(PROP_MAX_FRAMES, SCOPE_GLOBAL, 0, &(mf as u32));
        if self.has_input {
            let cb = AuRenderCallbackStruct { input_proc: Some(input_callback), input_proc_ref_con: self.input.cast() };
            let st = self.set_property(PROP_SET_RENDER_CALLBACK, SCOPE_INPUT, 0, &cb);
            if st != 0 {
                return Err(format!("cannot set the input callback ({st})"));
            }
        }
        let want = channels.clamp(1, MAX_AU_CHANNELS);
        let mut tried = [0usize; 3];
        let mut ok = None;
        let mut last = 0;
        for (k, ch) in [want, 2, 1].into_iter().enumerate() {
            if tried.contains(&ch) {
                continue;
            }
            if let Some(t) = tried.get_mut(k) {
                *t = ch;
            }
            // A layout from an earlier try or configure would not match a wider format.
            let cleared_o = self.clear_channel_layout(SCOPE_OUTPUT);
            let cleared_i = if self.has_input { self.clear_channel_layout(SCOPE_INPUT) } else { ClearOutcome::NotTaken };
            let o = self.format(SCOPE_OUTPUT, sample_rate, ch);
            let i = if self.has_input { self.format(SCOPE_INPUT, sample_rate, ch) } else { 0 };
            if o != 0 || i != 0 {
                last = if o != 0 { o } else { i };
                continue;
            }
            let o = self.settle_channel_layout(SCOPE_OUTPUT, ch, cleared_o);
            let i = if self.has_input { self.settle_channel_layout(SCOPE_INPUT, ch, cleared_i) } else { Ok(()) };
            if let Err(st) = o.and(i) {
                // No speaker order is made up for it: the next, narrower format is tried.
                log::debug!("au: the unit keeps a channel layout that doesn't fit {ch} channels ({st})");
                last = st;
                continue;
            }
            // SAFETY: the unit is live and uninitialized.
            let st = unsafe { AudioUnitInitialize(self.unit) };
            if st == 0 {
                ok = Some(ch);
                break;
            }
            last = st;
        }
        let ch = ok.ok_or_else(|| format!("the unit accepts no 1/2/{want}-channel float format ({last})"))?;
        self.initialized = true;
        self.channels = ch;
        self.sample_rate = sample_rate;
        self.time().sample_rate.store(sample_rate.to_bits(), Ordering::Relaxed);
        self.outputs = (0..ch).map(|_| vec![0.0; mf]).collect();
        // SAFETY: the callback only runs inside `AudioUnitRender`, which is not running now
        // (we hold `&mut self`), so this exclusive access does not alias.
        let input = unsafe { &mut *self.input };
        input.bufs = if self.has_input { (0..ch).map(|_| vec![0.0; mf]).collect() } else { Vec::new() };
        input.frames = 0;
        self.max_frames = mf;
        self.link.set_rate(Some(sample_rate));
        Ok(ch)
    }

    /// Tells the unit what the `channels` channels of a bus are (mono, stereo), so it doesn't
    /// have to guess (some show the layout in their view). True when the unit took it; false
    /// when it refused it or SoundCraft has no layout for that many channels. Units that take no
    /// layout refuse it, which is fine; other refusals are only logged.
    fn set_channel_layout(&self, scope: u32, channels: usize) -> bool {
        let Some(tag) = channel_layout::tag_for(channels) else { return false };
        let layout = AudioChannelLayout::from_tag(tag);
        // SAFETY: `layout` is a live `AudioChannelLayout`, the property's type, and a layout
        // named by its tag is its first `TAG_LAYOUT_SIZE` bytes; the unit copies them.
        let st = unsafe {
            AudioUnitSetProperty(
                self.unit,
                PROP_AUDIO_CHANNEL_LAYOUT,
                scope,
                0,
                (&layout as *const AudioChannelLayout).cast(),
                TAG_LAYOUT_SIZE as u32,
            )
        };
        Self::log_layout_refusal("set", scope, st);
        st == 0
    }

    /// Asks the unit to remove the bus's channel layout, so it goes back to assuming one from
    /// the channel count. A null value of size 0 is how a property is cleared. A unit with no
    /// layout property says so; a read-only layout, or one the bus requires, is kept, which
    /// [`Self::settle_channel_layout`] then checks against the format.
    fn clear_channel_layout(&self, scope: u32) -> ClearOutcome {
        // SAFETY: a null pointer with size 0 asks the unit to clear the property; it reads nothing.
        let st = unsafe { AudioUnitSetProperty(self.unit, PROP_AUDIO_CHANNEL_LAYOUT, scope, 0, ptr::null(), 0) };
        Self::log_layout_refusal("clear", scope, st);
        ClearOutcome::from_status(st)
    }

    /// Gives the bus the layout for `channels` channels, after the format, and makes sure no
    /// layout that doesn't fit them is left ([`channel_layout::settle`]): `cleared` is how
    /// clearing the bus went. When the unit didn't take our layout, the one it reports now must
    /// be absent or have `channels` channels, or the format isn't used.
    fn settle_channel_layout(&self, scope: u32, channels: usize, cleared: ClearOutcome) -> Result<(), OSStatus> {
        let set = self.set_channel_layout(scope, channels);
        channel_layout::settle(channels, cleared, set, || self.channel_layout(scope))
    }

    /// Logs a channel layout the unit refused, unless it takes no layout at all or its layout
    /// is read-only, which is fine here: the layout left is checked before the format is used.
    fn log_layout_refusal(what: &str, scope: u32, st: OSStatus) {
        if st != 0 && st != channel_layout::ERR_INVALID_PROPERTY && st != channel_layout::ERR_PROPERTY_NOT_WRITABLE {
            log::debug!("au: channel layout {what} refused on scope {scope} ({st})");
        }
    }

    /// The bus's channel layout as the unit reports it. `Err` is a read that failed; a bus
    /// with no layout is `Ok(NotTaken)` or `Ok(Empty)`, never an error.
    fn channel_layout(&self, scope: u32) -> Result<BusLayout, OSStatus> {
        let (mut size, mut writable) = (0u32, 0u8);
        // SAFETY: `size` and `writable` are locals of the documented types.
        let st = unsafe { AudioUnitGetPropertyInfo(self.unit, PROP_AUDIO_CHANNEL_LAYOUT, scope, 0, &mut size, &mut writable) };
        BusLayout::read((st, size), |buf| {
            let mut got = std::mem::size_of_val(buf) as u32;
            // SAFETY: `buf` has room for `got` bytes, at least the size the unit reported.
            let st = unsafe { AudioUnitGetProperty(self.unit, PROP_AUDIO_CHANNEL_LAYOUT, scope, 0, buf.as_mut_ptr().cast(), &mut got) };
            (st, got)
        })
    }

    pub fn is_ready(&self) -> bool {
        self.initialized && self.max_frames > 0
    }

    pub fn max_frames(&self) -> usize {
        self.max_frames
    }

    /// Input buffer `ch` (for effects), `max_frames` long.
    pub fn input_mut(&mut self, ch: usize) -> Option<&mut [f32]> {
        // SAFETY: see `configure`: no render is running while we hold `&mut self`.
        let input = unsafe { &mut *self.input };
        input.bufs.get_mut(ch).map(Vec::as_mut_slice)
    }

    /// Renders `frames` (≤ `max_frames`) into the output buffers. Never allocates.
    pub fn render(&mut self, frames: usize) -> Result<(), OSStatus> {
        if !self.is_ready() || frames == 0 || frames > self.max_frames {
            return Err(-50);
        }
        {
            // SAFETY: as in `input_mut`.
            let input = unsafe { &mut *self.input };
            input.frames = frames;
        }
        let n = self.outputs.len().min(MAX_AU_CHANNELS);
        for (b, out) in self.abl.buffers.iter_mut().zip(self.outputs.iter_mut()) {
            *b = AudioBuffer { number_channels: 1, data_byte_size: (frames * 4) as u32, data: out.as_mut_ptr().cast() };
        }
        self.abl.number_buffers = n as u32;
        let ts = AudioTimeStamp { sample_time: self.sample_time, flags: TIMESTAMP_SAMPLE_TIME_VALID, ..Default::default() };
        let mut flags = 0u32;
        // SAFETY: the unit is initialized; `ts` and `flags` are locals; `abl` holds `n` buffers
        // each pointing at `frames` floats we own; the input callback's state is alive.
        let st = unsafe { AudioUnitRender(self.unit, &mut flags, &ts, 0, frames as u32, &mut self.abl) };
        self.sample_time += frames as f64;
        if st == 0 { Ok(()) } else { Err(st) }
    }

    /// Output channel `ch` of the last render (`frames` long), wherever the unit left it.
    pub fn output(&self, ch: usize, frames: usize) -> Option<&[f32]> {
        if ch >= self.abl.number_buffers as usize {
            return None;
        }
        let b = self.abl.buffers.get(ch)?;
        if b.data.is_null() {
            return None;
        }
        let len = (b.data_byte_size as usize / 4).min(frames);
        // SAFETY: after a successful render each buffer points at `data_byte_size` bytes of
        // floats, either ours or the unit's own (valid until its next render).
        Some(unsafe { std::slice::from_raw_parts(b.data as *const f32, len) })
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn reset(&mut self) {
        // SAFETY: the unit is live.
        unsafe { AudioUnitReset(self.unit, SCOPE_GLOBAL, 0) };
    }

    /// Latency in samples at the configured rate, as the unit last gave it (see
    /// [`StateLink::refresh_latency`]). Any thread; asks the unit nothing.
    pub fn latency(&self) -> usize {
        self.link.latency.load(Ordering::Relaxed)
    }

    /// Asks the unit for its latency: for the owner, outside realtime playback (there, the editor
    /// handle asks on the main thread).
    pub fn refresh_latency(&self) {
        self.link.refresh_latency();
    }

    /// Tail in samples at the configured rate (capped at a minute).
    pub fn tail(&self) -> usize {
        unit_seconds(self.unit, PROP_TAIL_TIME).map_or(0, |s| seconds_to_samples(s, 60.0, self.sample_rate))
    }

    /// A MIDI channel message at `offset` frames into the next render.
    pub fn midi(&self, status: u8, data1: u8, data2: u8, offset: u32) -> bool {
        // SAFETY: the unit is live; the call only takes integers.
        unsafe { MusicDeviceMIDIEvent(self.unit, u32::from(status), u32::from(data1), u32::from(data2), offset) == 0 }
    }

    /// A SysEx message, from F0 to F7, at the start of the next render: the call takes no offset.
    pub fn sysex(&self, message: &[u8]) -> bool {
        let Ok(length) = u32::try_from(message.len()) else { return false };
        // SAFETY: the unit is live, and `message` is `length` readable bytes for the duration of the call.
        unsafe { MusicDeviceSysEx(self.unit, message.as_ptr(), length) == 0 }
    }

    pub fn get_param(&self, id: u32) -> Option<f32> {
        unit_param(self.unit, id)
    }

    pub fn set_param(&self, id: u32, value: f32) -> bool {
        // SAFETY: the unit is live; the call only takes plain values.
        unsafe { AudioUnitSetParameter(self.unit, id, SCOPE_GLOBAL, 0, value, 0) == 0 }
    }

    pub fn value_text(&self, id: u32, value: f32) -> Option<String> {
        unit_value_text(self.unit, id, value)
    }

    pub fn value_from_text(&self, id: u32, text: &str) -> Option<f32> {
        unit_value_from_text(self.unit, id, text)
    }

    /// The global-scope parameters.
    pub fn params(&self) -> Vec<RawParam> {
        let mut size = 0u32;
        let mut writable = 0u8;
        // SAFETY: the unit is live; out pointers are locals.
        let st = unsafe { AudioUnitGetPropertyInfo(self.unit, PROP_PARAMETER_LIST, SCOPE_GLOBAL, 0, &mut size, &mut writable) };
        if st != 0 || size == 0 {
            return Vec::new();
        }
        let n = (size as usize / 4).min(MAX_PARAMS);
        let mut ids = vec![0u32; n];
        let mut size = (n * 4) as u32;
        // SAFETY: `ids` has room for `size` bytes.
        let st = unsafe { AudioUnitGetProperty(self.unit, PROP_PARAMETER_LIST, SCOPE_GLOBAL, 0, ids.as_mut_ptr().cast(), &mut size) };
        if st != 0 {
            return Vec::new();
        }
        ids.truncate(size as usize / 4);
        ids.into_iter().filter_map(|id| self.param_info(id)).collect()
    }

    fn param_info(&self, id: u32) -> Option<RawParam> {
        // SAFETY: an all-zero `AudioUnitParameterInfo` is valid (null pointers, zero numbers).
        let mut info: AudioUnitParameterInfo = unsafe { std::mem::zeroed() };
        let mut size = std::mem::size_of::<AudioUnitParameterInfo>() as u32;
        // SAFETY: `info` is a local of the documented type and size.
        let st = unsafe {
            AudioUnitGetProperty(self.unit, PROP_PARAMETER_INFO, SCOPE_GLOBAL, id, (&mut info as *mut AudioUnitParameterInfo).cast(), &mut size)
        };
        if st != 0 {
            return None;
        }
        let owned = info.flags & PARAM_FLAG_CF_NAME_RELEASE != 0;
        let mut name = if info.flags & PARAM_FLAG_HAS_CF_NAME != 0 { cf_string(info.cf_name_string) } else { String::new() };
        if name.is_empty() {
            let bytes: Vec<u8> = info.name.iter().take_while(|&&c| c != 0).map(|&c| c as u8).collect();
            name = String::from_utf8_lossy(&bytes).into_owned();
        }
        let custom_unit = if info.unit == UNIT_CUSTOM { cf_string(info.unit_name) } else { String::new() };
        if owned {
            if info.flags & PARAM_FLAG_HAS_CF_NAME != 0 {
                release(info.cf_name_string);
            }
            if info.unit == UNIT_CUSTOM {
                release(info.unit_name);
            }
        }
        let value_strings = if info.unit == UNIT_INDEXED { self.value_strings(id) } else { Vec::new() };
        Some(RawParam {
            id,
            name,
            unit: info.unit,
            custom_unit,
            min: info.min_value,
            max: info.max_value,
            default: info.default_value,
            flags: info.flags,
            value_strings,
        })
    }

    fn value_strings(&self, id: u32) -> Vec<String> {
        let mut arr: CFTypeRef = ptr::null();
        let mut size = std::mem::size_of::<CFTypeRef>() as u32;
        // SAFETY: the property is a `CFArrayRef` (returned +1); `arr` is a local pointer.
        let st = unsafe {
            AudioUnitGetProperty(self.unit, PROP_PARAMETER_VALUE_STRINGS, SCOPE_GLOBAL, id, (&mut arr as *mut CFTypeRef).cast(), &mut size)
        };
        if st != 0 || arr.is_null() {
            return Vec::new();
        }
        // SAFETY: `arr` is a live CFArray we own; indices are below its count.
        let out = unsafe {
            let n = CFArrayGetCount(arr).clamp(0, MAX_VALUE_STRINGS);
            (0..n).map(|i| cf_string(CFArrayGetValueAtIndex(arr, i))).collect()
        };
        release(arr);
        out
    }

    /// Calls `each` with the presets the unit carries itself, in its order, until it returns `Some`, and gives that.
    fn find_factory_preset<T>(&self, mut each: impl FnMut(&AuPreset) -> Option<T>) -> Option<T> {
        let mut arr: CFTypeRef = ptr::null();
        let mut size = std::mem::size_of::<CFTypeRef>() as u32;
        // SAFETY: the property is a `CFArrayRef` (returned +1); `arr` is a local pointer.
        let st = unsafe { AudioUnitGetProperty(self.unit, PROP_FACTORY_PRESETS, SCOPE_GLOBAL, 0, (&mut arr as *mut CFTypeRef).cast(), &mut size) };
        if st != 0 || arr.is_null() {
            return None;
        }
        // SAFETY: `arr` is a live CFArray we own.
        let n = unsafe { CFArrayGetCount(arr) };
        let found = (0..n).find_map(|i| {
            // SAFETY: `i` is below the count. The elements are pointers to `AUPreset`s, which the live unit and array keep.
            let preset = unsafe { CFArrayGetValueAtIndex(arr, i).cast::<AuPreset>().as_ref() }?;
            // A negative number marks a user's preset.
            if preset.number < 0 { None } else { each(preset) }
        });
        release(arr);
        found
    }

    /// The numbers and names of the presets the unit carries itself.
    pub fn factory_presets(&self) -> Vec<(i32, String)> {
        let mut all = Vec::new();
        self.find_factory_preset(|p| {
            all.push((p.number, cf_string(p.name)));
            None::<()>
        });
        all
    }

    /// Sets the unit to its own preset `number` and gives the preset's name; `None` when it has none or refuses it.
    pub fn use_factory_preset(&self, number: i32) -> Option<String> {
        self.find_factory_preset(|p| {
            (p.number == number).then(|| (self.set_property(PROP_PRESENT_PRESET, SCOPE_GLOBAL, 0, p) == 0).then(|| cf_string(p.name)))
        })
        .flatten()
    }

    /// The link for state handles.
    pub fn state_link(&self) -> std::sync::Arc<StateLink> {
        std::sync::Arc::clone(&self.link)
    }

    /// Restores a blob from [`StateLink::save_state`] (hostile input: parsed by CoreFoundation,
    /// must be a dictionary, and the unit validates it).
    pub fn load_state(&self, bytes: &[u8]) -> bool {
        let Some(plist) = class_info(bytes) else { return false };
        let st = self.set_property(PROP_CLASS_INFO, SCOPE_GLOBAL, 0, &plist);
        release(plist);
        st == 0
    }
}

/// A time the unit gives in seconds (latency, tail). `unit` must still be alive for the call, as
/// for [`unit_param`].
fn unit_seconds(unit: AudioUnit, id: u32) -> Option<f64> {
    let mut v = 0f64;
    let mut size = std::mem::size_of::<f64>() as u32;
    // SAFETY: `unit` stays live for this call (see `unit_param`). The property is a `Float64`;
    // `v`/`size` are locals of the right types.
    let st = unsafe { AudioUnitGetProperty(unit, id, SCOPE_GLOBAL, 0, (&mut v as *mut f64).cast(), &mut size) };
    (st == 0 && v.is_finite()).then_some(v)
}

/// `seconds` (at most `cap`; a negative time counts as none) in samples at `rate`.
fn seconds_to_samples(seconds: f64, cap: f64, rate: f64) -> usize {
    (seconds.clamp(0.0, cap) * rate).round() as usize
}

/// The property list dictionary in `bytes`, which the caller releases.
fn class_info(bytes: &[u8]) -> Option<CFTypeRef> {
    if bytes.is_empty() || bytes.len() > MAX_STATE {
        return None;
    }
    // SAFETY: `bytes` is a live slice of `len` bytes (copied by CFDataCreate).
    let data = unsafe { CFDataCreate(ptr::null(), bytes.as_ptr(), bytes.len() as CFIndex) };
    if data.is_null() {
        return None;
    }
    let mut err: CFTypeRef = ptr::null();
    // SAFETY: `data` is a live CFData; the format out pointer may be null; `err` is local.
    let plist = unsafe { CFPropertyListCreateWithData(ptr::null(), data, 0, ptr::null_mut(), &mut err) };
    release(err);
    release(data);
    if plist.is_null() {
        return None;
    }
    // SAFETY: `plist` is a live CF object we own.
    if unsafe { CFGetTypeID(plist) == CFDictionaryGetTypeID() } {
        return Some(plist);
    }
    release(plist);
    None
}

/// The type, subtype and manufacturer codes a `ClassInfo` names (`AudioUnitProperties.h`: `kAUPresetTypeKey` and on).
pub fn preset_codes(bytes: &[u8]) -> Option<[u32; 3]> {
    let plist = class_info(bytes)?;
    let codes = ["type", "subtype", "manufacturer"].map(|key| {
        // SAFETY: CoreFoundation copies the live UTF-8 byte slice into a new CFString.
        let name = unsafe { CFStringCreateWithBytes(ptr::null(), key.as_ptr(), key.len() as CFIndex, CF_STRING_ENCODING_UTF8, 0) };
        if name.is_null() {
            return None;
        }
        let mut code = 0i64;
        // SAFETY: `plist` is a live dictionary and `name` a live string; the value is borrowed from `plist`, checked to
        // be a number before it is read, and `code` is the 64-bit integer `CF_NUMBER_SINT64` asks for.
        let read = unsafe {
            let value = CFDictionaryGetValue(plist, name);
            !value.is_null() && CFGetTypeID(value) == CFNumberGetTypeID() && CFNumberGetValue(value, CF_NUMBER_SINT64, &mut code) != 0
        };
        release(name);
        read.then_some(code as u32)
    });
    release(plist);
    let [ty, subtype, manufacturer] = codes;
    Some([ty?, subtype?, manufacturer?])
}

/// Current global-scope value. `unit` must still be alive for the call: an [`Instance`] uses its
/// own unit, and [`StateLink`] holds its mutex until this returns.
fn unit_param(unit: AudioUnit, id: u32) -> Option<f32> {
    let mut v = 0f32;
    // SAFETY: `unit` stays live for this call. The instance calls this on its own unit. A state
    // link holds the mutex `Instance::drop` takes before it disposes the unit, so the pointer
    // cannot be disposed under this call. `v` is a local `f32`.
    let st = unsafe { AudioUnitGetParameter(unit, id, SCOPE_GLOBAL, 0, &mut v) };
    (st == 0 && v.is_finite()).then_some(v)
}

/// The unit's own text for a value. `unit` must still be alive for the call (see [`unit_param`]).
fn unit_value_text(unit: AudioUnit, id: u32, value: f32) -> Option<String> {
    if !value.is_finite() {
        return None;
    }
    let mut request = AudioUnitParameterStringFromValue { in_param_id: id, in_value: &value, out_string: ptr::null() };
    let mut size = std::mem::size_of::<AudioUnitParameterStringFromValue>() as u32;
    // SAFETY: the property uses the SDK-documented struct layout; `request` and `size` are
    // writable locals. `unit` stays live for the same reason as [`unit_param`]. A non-null
    // `out_string` is an owned CFString even when the status is an error, and is released below.
    let status = unsafe {
        AudioUnitGetProperty(
            unit,
            PROP_PARAMETER_STRING_FROM_VALUE,
            SCOPE_GLOBAL,
            0,
            (&mut request as *mut AudioUnitParameterStringFromValue).cast(),
            &mut size,
        )
    };
    let string = request.out_string;
    let text = if status == 0 { cf_string(string) } else { String::new() };
    release(string);
    (status == 0 && !text.is_empty()).then_some(text)
}

/// Parses the unit's own text. Text longer than 256 scalars never reaches the unit. `unit` must
/// still be alive for the call (see [`unit_param`]).
fn unit_value_from_text(unit: AudioUnit, id: u32, text: &str) -> Option<f32> {
    if !param_text_fits(text) {
        return None;
    }
    // SAFETY: CoreFoundation copies the live UTF-8 byte slice into a new CFString.
    let string = unsafe { CFStringCreateWithBytes(ptr::null(), text.as_ptr(), text.len() as CFIndex, CF_STRING_ENCODING_UTF8, 0) };
    if string.is_null() {
        return None;
    }
    let mut request = AudioUnitParameterValueFromString { in_param_id: id, in_string: string, out_value: 0.0 };
    let mut size = std::mem::size_of::<AudioUnitParameterValueFromString>() as u32;
    // SAFETY: the property uses the SDK-documented struct layout; `request` and `size` are
    // writable locals and `in_string` stays live through the call. `unit` stays live for the
    // same reason as [`unit_param`].
    let status = unsafe {
        AudioUnitGetProperty(
            unit,
            PROP_PARAMETER_VALUE_FROM_STRING,
            SCOPE_GLOBAL,
            0,
            (&mut request as *mut AudioUnitParameterValueFromString).cast(),
            &mut size,
        )
    };
    release(string);
    (status == 0 && request.out_value.is_finite()).then_some(request.out_value)
}

/// The parameter edits a listener heard, until the editor's next `idle`. Bounded: once full, an
/// edit of a parameter already queued replaces that parameter's newest entry, and an edit of any
/// other parameter is dropped. The queue has its whole room from the start and `push` never
/// waits, so a unit that reports a change from its render callback does not allocate or block
/// on the audio thread.
struct Edits {
    queue: std::sync::Mutex<Vec<(u32, f32)>>,
    /// The newest edit that arrived while the queue was held (`NO_EDIT` when none): parameter
    /// id in the high half, the value's bits in the low half.
    missed: std::sync::atomic::AtomicU64,
}

/// No finite value has these bits, so no edit packs to this.
const NO_EDIT: u64 = u64::MAX;

impl Default for Edits {
    fn default() -> Self {
        Edits { queue: std::sync::Mutex::new(Vec::with_capacity(EDIT_CAP)), missed: std::sync::atomic::AtomicU64::new(NO_EDIT) }
    }
}

impl Edits {
    fn queue(&self) -> std::sync::MutexGuard<'_, Vec<(u32, f32)>> {
        self.queue.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Adds an edit to a queue that is held. When the queue is full, the newest value still
    /// wins for a parameter that is already in it; an edit of any other parameter is dropped.
    fn add(q: &mut Vec<(u32, f32)>, id: u32, value: f32) {
        if q.len() < EDIT_CAP {
            q.push((id, value));
        } else if let Some(last) = q.iter_mut().rev().find(|e| e.0 == id) {
            last.1 = value;
        }
    }

    /// Moves the edit kept aside, if any, to the end of a queue that is held: it is older than
    /// anything added from now on.
    fn settle(&self, q: &mut Vec<(u32, f32)>) {
        let missed = self.missed.swap(NO_EDIT, std::sync::atomic::Ordering::AcqRel);
        if missed != NO_EDIT {
            Self::add(q, (missed >> 32) as u32, f32::from_bits(missed as u32));
        }
    }

    /// Never waits. An edit that arrives while the queue is held is kept aside (the newest one
    /// only) and takes its place in the queue before any later edit.
    fn push(&self, id: u32, value: f32) {
        if !value.is_finite() {
            return;
        }
        let mut q = match self.queue.try_lock() {
            Ok(q) => q,
            Err(std::sync::TryLockError::Poisoned(q)) => q.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                self.missed.store(u64::from(id) << 32 | u64::from(value.to_bits()), std::sync::atomic::Ordering::Release);
                return;
            }
        };
        self.settle(&mut q);
        Self::add(&mut q, id, value);
    }

    /// The edits so far, oldest first; the queue keeps its room.
    fn take(&self) -> Vec<(u32, f32)> {
        let mut q = self.queue();
        self.settle(&mut q);
        q.drain(..).collect()
    }

    /// Forgets what was heard for one parameter: the host is about to write it, and an older
    /// edit must not come back over the newer value.
    fn forget(&self, id: u32) {
        let mut q = self.queue();
        self.settle(&mut q);
        q.retain(|&(i, _)| i != id);
    }
}

/// Called by the listener, on the thread that changed the parameter: the main thread for a view,
/// the audio thread for a unit that reports a change while it renders.
unsafe extern "C" fn param_changed(user: *mut c_void, _object: *mut c_void, param: *const AudioUnitParameter, value: f32) {
    // SAFETY: `user` is the `Edits` the listener was created with, freed only after the listener
    // is disposed; `param` is null or valid for this call.
    let (edits, param) = unsafe { (user.cast::<Edits>().cast_const().as_ref(), param.as_ref()) };
    if let (Some(edits), Some(p)) = (edits, param) {
        edits.push(p.id, value);
    }
}

/// A parameter listener on every parameter of one unit, hearing the edits made through
/// `AUParameterSet` (what Cocoa views use) by anyone but itself.
struct Listener {
    raw: *mut c_void,
    /// Leaked `Box<Edits>` the callback writes; freed in `dispose`.
    edits: *mut Edits,
}

impl Listener {
    fn new(unit: AudioUnit, ids: &[u32]) -> Option<Listener> {
        let edits = Box::into_raw(Box::<Edits>::default());
        let mut raw: *mut c_void = ptr::null_mut();
        // SAFETY: `edits` lives until `dispose` (after `AUListenerDispose`) or is leaked with the
        // listener. An interval of 0 calls back on the changing thread, without a run loop.
        let st = unsafe { AUListenerCreate(param_changed, edits.cast(), ptr::null(), ptr::null(), 0.0, &mut raw) };
        if st != 0 || raw.is_null() {
            // SAFETY: no listener holds `edits`.
            drop(unsafe { Box::from_raw(edits) });
            return None;
        }
        for &id in ids {
            let p = AudioUnitParameter { unit, id, scope: SCOPE_GLOBAL, element: 0 };
            // SAFETY: live listener and unit; `p` is a local.
            unsafe { AUListenerAddParameter(raw, ptr::null_mut(), &p) };
        }
        Some(Listener { raw, edits })
    }

    fn edits(&self) -> &Edits {
        // SAFETY: `edits` is the box leaked in `new`, freed only in `dispose`.
        unsafe { &*self.edits }
    }

    /// Without this call the listener and its queue are leaked (`Listener` has no destructor).
    fn dispose(self) {
        // SAFETY: a live listener; once disposed it no longer calls back, so `edits` can go.
        unsafe {
            AUListenerDispose(self.raw);
            drop(Box::from_raw(self.edits));
        }
    }
}

struct LinkedUnit {
    /// `None` once the instance is gone.
    unit: Option<AudioUnit>,
    /// The sample rate the unit is set up for; `None` while it isn't (its latency means nothing
    /// then).
    rate: Option<f64>,
    /// Created by the first editor handle, disposed with the instance.
    listener: Option<Listener>,
    /// The open (or user-closed) view and its window.
    editor: Option<window::Editor>,
}

// SAFETY: the unit and listener pointers are only used under the link's mutex, while the instance
// keeps the unit alive; the editor is `Send` on its own terms (main-thread use only).
unsafe impl Send for LinkedUnit {}

/// The link between an instance and its state and editor handles: the unit's state is read and
/// its Cocoa view driven on the main thread while the instance renders on the audio thread (hosts
/// make property and parameter calls from other threads during rendering). The audio thread never
/// takes this lock. The instance closes the view and clears the link under its lock before it
/// disposes of the unit, so a handle never reaches a dead unit.
/// Every property call holds that same lock for the whole call, so a handle never reads a disposed unit.
pub(crate) struct StateLink {
    linked: std::sync::Mutex<LinkedUnit>,
    /// The latency the unit last gave, in samples. The audio thread takes it from here instead of
    /// asking the unit.
    latency: AtomicUsize,
}

impl StateLink {
    fn new(unit: AudioUnit) -> StateLink {
        let linked = LinkedUnit { unit: Some(unit), rate: None, listener: None, editor: None };
        StateLink { linked: std::sync::Mutex::new(linked), latency: AtomicUsize::new(0) }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, LinkedUnit> {
        self.linked.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The unit is set up for this sample rate, or (`None`) is not set up: it then has no latency
    /// and isn't asked for one.
    fn set_rate(&self, rate: Option<f64>) {
        let mut g = self.lock();
        g.rate = rate;
        if rate.is_none() {
            self.latency.store(0, Ordering::Relaxed);
        }
    }

    /// Asks a unit that is set up for its latency, which may follow its settings. Not for the
    /// audio thread: the unit may take its time, and the link's lock with it. A unit that gives
    /// none now keeps the one it gave before.
    pub fn refresh_latency(&self) {
        // Stored under the lock, so an answer from before a new setup can't replace the one after.
        let g = self.lock();
        if let (Some(unit), Some(rate)) = (g.unit, g.rate)
            && let Some(seconds) = unit_seconds(unit, PROP_LATENCY)
        {
            self.latency.store(seconds_to_samples(seconds, 10.0, rate), Ordering::Relaxed);
        }
    }

    /// The unit's `ClassInfo` as a binary property list (`None` once the instance is gone).
    pub fn save_state(&self) -> Option<Vec<u8>> {
        let g = self.lock();
        let unit = g.unit?;
        let mut plist: CFTypeRef = ptr::null();
        let mut size = std::mem::size_of::<CFTypeRef>() as u32;
        // SAFETY: the unit is live while the link holds it (see the type); the property is a
        // `CFPropertyListRef` returned +1; `plist` is a local pointer.
        let st = unsafe { AudioUnitGetProperty(unit, PROP_CLASS_INFO, SCOPE_GLOBAL, 0, (&mut plist as *mut CFTypeRef).cast(), &mut size) };
        if st != 0 || plist.is_null() {
            release(plist);
            return None;
        }
        let mut err: CFTypeRef = ptr::null();
        // SAFETY: `plist` is a live property list; `err` is a local out pointer.
        let data = unsafe { CFPropertyListCreateData(ptr::null(), plist, CF_PROPERTY_LIST_BINARY_FORMAT, 0, &mut err) };
        release(err);
        release(plist);
        if data.is_null() {
            return None;
        }
        // SAFETY: `data` is a live CFData we own; its byte pointer is valid for its length.
        let out = unsafe {
            let len = CFDataGetLength(data);
            let p = CFDataGetBytePtr(data);
            if len <= 0 || len as usize > MAX_STATE || p.is_null() { None } else { Some(std::slice::from_raw_parts(p, len as usize).to_vec()) }
        };
        release(data);
        out
    }

    /// The current global-scope value (`None` once the instance is gone).
    ///
    /// The lock is held for the whole property call, as in [`Self::save_state`].
    /// [`Instance::drop`] clears this link and then disposes the unit; dropping the guard
    /// before `AudioUnitGetParameter` would let that dispose run while the call still uses
    /// the pointer.
    pub fn param_value(&self, id: u32) -> Option<f32> {
        let g = self.lock();
        let unit = g.unit?;
        unit_param(unit, id)
    }

    /// The unit's own text for a value (`None` once the instance is gone). The lock is held for
    /// the whole property call (see [`Self::param_value`]).
    pub fn value_text(&self, id: u32, value: f32) -> Option<String> {
        let g = self.lock();
        let unit = g.unit?;
        unit_value_text(unit, id, value)
    }

    /// Parses the unit's own text (`None` once the instance is gone). The lock is held for the
    /// whole property call (see [`Self::param_value`]).
    pub fn value_from_text(&self, id: u32, text: &str) -> Option<f32> {
        let g = self.lock();
        let unit = g.unit?;
        unit_value_from_text(unit, id, text)
    }

    /// True when the unit names a Cocoa view (`kAudioUnitProperty_CocoaUI`). Loads nothing.
    pub fn has_view(&self) -> bool {
        let g = self.lock();
        let Some(unit) = g.unit else { return false };
        let (mut size, mut writable) = (0u32, 0u8);
        // SAFETY: the unit is live while the link holds it; out pointers are locals.
        let st = unsafe { AudioUnitGetPropertyInfo(unit, PROP_COCOA_UI, SCOPE_GLOBAL, 0, &mut size, &mut writable) };
        st == 0 && size as usize >= 2 * std::mem::size_of::<CFTypeRef>()
    }

    /// Starts hearing edits of the parameters `ids` (once; later calls do nothing). False when
    /// the system gave no listener: edits made in the view would not be heard.
    pub fn listen(&self, ids: &[u32]) -> bool {
        let mut g = self.lock();
        if let (Some(unit), None) = (g.unit, &g.listener) {
            g.listener = Listener::new(unit, ids);
        }
        g.listener.is_some()
    }

    /// The parameter edits made by others (the view) since the last call, as `(id, value)`.
    pub fn take_edits(&self) -> Vec<(u32, f32)> {
        self.lock().listener.as_ref().map_or_else(Vec::new, |l| l.edits().take())
    }

    /// Sets a parameter and tells the unit's other listeners (the view), but not ours, so the
    /// change is not reported back as an edit.
    pub fn set_param(&self, id: u32, value: f32) {
        if !value.is_finite() {
            return;
        }
        let g = self.lock();
        let Some(unit) = g.unit else { return };
        let sender = g.listener.as_ref().map_or(ptr::null_mut(), |l| l.raw);
        if let Some(l) = g.listener.as_ref() {
            l.edits().forget(id);
        }
        let p = AudioUnitParameter { unit, id, scope: SCOPE_GLOBAL, element: 0 };
        // SAFETY: the unit is live while the link holds it; `sender` is null or our live
        // listener; `p` is a local.
        unsafe { AUParameterSet(sender, ptr::null_mut(), &p, value, 0) };
    }

    /// Creates the unit's view inside a host window that is not shown yet.
    fn make_editor(unit: AudioUnit, title: &str) -> Result<window::Editor, String> {
        let (url, class) = cocoa_view(unit)?;
        let made = window::Editor::new(title, unit, url, &class);
        release(url);
        made
    }

    /// Hides the view's window while SoundCraft asks something, or shows it again. Main thread only.
    pub fn set_aside(&self, aside: bool) {
        if let Some(e) = &self.lock().editor {
            objc2::rc::autoreleasepool(|_| e.set_aside(aside));
        }
    }

    /// Opens (or raises) the view in a host window. Main thread only.
    pub fn open(&self, title: &str) -> Result<(), String> {
        if !window::on_main_thread() {
            return Err("plug-in editors must be opened on the main thread".into());
        }
        let mut g = self.lock();
        if let Some(e) = &g.editor {
            if e.is_open() {
                e.raise();
                return Ok(());
            }
            // The user closed the window: start over.
            if let Some(e) = g.editor.take() {
                objc2::rc::autoreleasepool(|_| e.close());
            }
        }
        let unit = g.unit.ok_or_else(|| "the plug-in is gone".to_string())?;
        let editor = objc2::rc::autoreleasepool(|_| StateLink::make_editor(unit, title))?;
        editor.raise();
        g.editor = Some(editor);
        // What the view reported while it was being made is not an edit.
        if let Some(l) = &g.listener {
            let _ = l.edits().take();
        }
        Ok(())
    }

    /// The view's size in points without showing it: the open view's, or a view made inside a
    /// hidden window and torn down again. Main thread only.
    pub fn probe(&self) -> Result<(u32, u32), String> {
        if !window::on_main_thread() {
            return Err("plug-in editors must be opened on the main thread".into());
        }
        let g = self.lock();
        if let Some(e) = &g.editor {
            return Ok(e.size());
        }
        let unit = g.unit.ok_or_else(|| "the plug-in is gone".to_string())?;
        objc2::rc::autoreleasepool(|_| {
            let e = StateLink::make_editor(unit, "")?;
            let size = e.size();
            e.close();
            Ok(size)
        })
    }

    /// Closes the view. Main thread only (no-op elsewhere).
    pub fn close(&self) {
        if window::on_main_thread()
            && let Some(e) = self.lock().editor.take()
        {
            objc2::rc::autoreleasepool(|_| e.close());
        }
    }

    pub fn is_open(&self) -> bool {
        let g = self.lock();
        match &g.editor {
            Some(e) if window::on_main_thread() => e.is_open(),
            Some(_) => true,
            None => false,
        }
    }

    /// The next [`StateLink::idle`] tears the view down (main thread only, false elsewhere).
    pub fn close_pending(&self) -> bool {
        window::on_main_thread() && self.lock().editor.as_ref().is_some_and(|e| !e.is_open())
    }

    /// Main-thread housekeeping: tears the view down when the user closed its window, otherwise
    /// makes the window follow the view's size.
    pub fn idle(&self) {
        if !window::on_main_thread() {
            return;
        }
        let mut g = self.lock();
        objc2::rc::autoreleasepool(|_| {
            if g.editor.as_ref().is_some_and(|e| !e.is_open()) {
                if let Some(e) = g.editor.take() {
                    e.close();
                }
            } else if let Some(e) = &g.editor {
                e.fit();
            }
        });
    }

    /// Called by the instance before it disposes of the unit: closes the view and cuts the
    /// handles off. Returns true when the view was open off the main thread and had to be leaked:
    /// it may still call into the unit, which must then stay alive too.
    fn kill(&self) -> bool {
        let mut g = self.lock();
        let mut leaked = false;
        if let Some(e) = g.editor.take() {
            if window::on_main_thread() {
                // The pool drains here, before the unit is disposed.
                objc2::rc::autoreleasepool(|_| e.close());
            } else {
                log::warn!("au: editor still open while its plug-in is destroyed off the main thread");
                e.leak();
                leaked = true;
            }
        }
        // A leaked view keeps listening through its own listener; ours (and its queue) is left
        // alive with it.
        if let Some(l) = g.listener.take()
            && !leaked
        {
            l.dispose();
        }
        g.unit = None;
        leaked
    }
}

/// The bundle URL (owned: the caller releases it) and the first class name of the unit's Cocoa
/// view, from `kAudioUnitProperty_CocoaUI`.
fn cocoa_view(unit: AudioUnit) -> Result<(CFTypeRef, String), String> {
    let ptr_size = std::mem::size_of::<CFTypeRef>();
    let (mut size, mut writable) = (0u32, 0u8);
    // SAFETY: the unit is live (callers hold the link); out pointers are locals.
    let st = unsafe { AudioUnitGetPropertyInfo(unit, PROP_COCOA_UI, SCOPE_GLOBAL, 0, &mut size, &mut writable) };
    if st != 0 || (size as usize) < 2 * ptr_size {
        return Err("this plug-in has no editor".into());
    }
    let n = (size as usize / ptr_size).min(1 + MAX_VIEW_CLASSES);
    let mut refs: Vec<CFTypeRef> = vec![ptr::null(); n];
    let mut size = (n * ptr_size) as u32;
    // SAFETY: `refs` has room for `size` bytes: a `CFURLRef` then `CFStringRef`s, each returned +1.
    let st = unsafe { AudioUnitGetProperty(unit, PROP_COCOA_UI, SCOPE_GLOBAL, 0, refs.as_mut_ptr().cast(), &mut size) };
    let class = if st == 0 { refs.get(1).map_or_else(String::new, |&c| cf_string(c)) } else { String::new() };
    for &r in refs.iter().skip(1) {
        release(r);
    }
    let url = refs.first().copied().unwrap_or(ptr::null());
    if st != 0 || url.is_null() || class.is_empty() {
        release(url);
        return Err("the plug-in's editor could not be loaded".into());
    }
    Ok((url, class))
}

impl Drop for Instance {
    fn drop(&mut self) {
        if self.link.kill() {
            // A leaked view may still call into the unit: leave it, and what its callbacks read,
            // alive.
            return;
        }
        // SAFETY: the unit is live (disposed only here) and no view of it is left; after disposal
        // nothing can call the input callback or the host callbacks, so the leaked input state and
        // host time can be freed.
        unsafe {
            if self.initialized {
                AudioUnitUninitialize(self.unit);
            }
            AudioComponentInstanceDispose(self.unit);
            drop(Box::from_raw(self.input));
            drop(Box::from_raw(self.time));
        }
    }
}

/// `AudioObjectPropertyAddress`.
#[repr(C)]
struct PropertyAddress {
    selector: u32,
    scope: u32,
    element: u32,
}

/// `kAudioObjectSystemObject`.
const SYSTEM_OBJECT: u32 = 1;
/// `kAudioHardwarePropertyDevices`.
const PROP_DEVICES: u32 = u32::from_be_bytes(*b"dev#");
/// `kAudioDevicePropertyDeviceUID`.
const PROP_DEVICE_UID: u32 = u32::from_be_bytes(*b"uid ");
/// `kAudioObjectPropertyElementName`.
const PROP_ELEMENT_NAME: u32 = u32::from_be_bytes(*b"lchn");
/// `kAudioObjectPropertyScopeGlobal`, `…ScopeInput` and `…ScopeOutput`.
const HAL_SCOPE_GLOBAL: u32 = u32::from_be_bytes(*b"glob");
const HAL_SCOPE_INPUT: u32 = u32::from_be_bytes(*b"inpt");
const HAL_SCOPE_OUTPUT: u32 = u32::from_be_bytes(*b"outp");
/// Most devices and channels read.
const MAX_DEVICES: usize = 1024;
const MAX_DEVICE_CHANNELS: usize = 1024;

#[link(name = "CoreAudio", kind = "framework")]
unsafe extern "C" {
    fn AudioObjectGetPropertyDataSize(
        object: u32,
        address: *const PropertyAddress,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: *mut u32,
    ) -> OSStatus;
    fn AudioObjectGetPropertyData(
        object: u32,
        address: *const PropertyAddress,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: *mut u32,
        data: *mut c_void,
    ) -> OSStatus;
}

/// A CFString property of a Core Audio object (`None` when it cannot be read).
fn hal_string(object: u32, selector: u32, scope: u32, element: u32) -> Option<String> {
    let address = PropertyAddress { selector, scope, element };
    let mut value: CFTypeRef = ptr::null();
    let mut size = std::mem::size_of::<CFTypeRef>() as u32;
    // SAFETY: the address and size are live locals, and `value` has room for the one CF
    // reference these string properties write; it is ours to release (the create rule).
    let status = unsafe { AudioObjectGetPropertyData(object, &address, 0, ptr::null(), &mut size, ptr::from_mut(&mut value).cast()) };
    if status != 0 || value.is_null() {
        return None;
    }
    let text = cf_string(value);
    release(value);
    Some(text)
}

/// The Core Audio device whose UID is `uid`.
fn hal_device(uid: &str) -> Option<u32> {
    let address = PropertyAddress { selector: PROP_DEVICES, scope: HAL_SCOPE_GLOBAL, element: 0 };
    let mut size = 0u32;
    // SAFETY: the address and size are live locals.
    if unsafe { AudioObjectGetPropertyDataSize(SYSTEM_OBJECT, &address, 0, ptr::null(), &mut size) } != 0 {
        return None;
    }
    let mut ids = vec![0u32; (size as usize / std::mem::size_of::<u32>()).min(MAX_DEVICES)];
    let mut size = (ids.len() * std::mem::size_of::<u32>()) as u32;
    // SAFETY: `ids` holds `size` bytes; Core Audio writes at most that many and reports how
    // many it wrote.
    if unsafe { AudioObjectGetPropertyData(SYSTEM_OBJECT, &address, 0, ptr::null(), &mut size, ids.as_mut_ptr().cast()) } != 0 {
        return None;
    }
    ids.truncate(size as usize / std::mem::size_of::<u32>());
    ids.into_iter().find(|id| hal_string(*id, PROP_DEVICE_UID, HAL_SCOPE_GLOBAL, 0).is_some_and(|u| u == uid))
}

/// The names a Core Audio device gives its first `channels` input or output channels
/// (`kAudioObjectPropertyElementName` on elements 1…), an empty string for each channel without
/// one. Empty when no device has the UID `uid`.
pub fn device_channel_names(uid: &str, input: bool, channels: usize) -> Vec<String> {
    let Some(device) = hal_device(uid) else {
        return Vec::new();
    };
    let scope = if input { HAL_SCOPE_INPUT } else { HAL_SCOPE_OUTPUT };
    (1..=channels.min(MAX_DEVICE_CHANNELS) as u32).map(|element| hal_string(device, PROP_ELEMENT_NAME, scope, element).unwrap_or_default()).collect()
}

/// The host window of a unit's Cocoa view.
mod window {
    use super::AudioUnit;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject, ProtocolObject, Sel};
    use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
    use objc2_app_kit::{
        NSApplication, NSBackingStoreType, NSFloatingWindowLevel, NSView, NSWindow, NSWindowCollectionBehavior, NSWindowDelegate, NSWindowStyleMask,
    };
    use objc2_foundation::{NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString};
    use std::cell::Cell;
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// Largest window side, in points.
    const MAX_SIDE: f64 = 16_384.0;

    /// `uiViewForAudioUnit:withSize:` of `AUCocoaUIBase`.
    type UiViewFn = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, AudioUnit, NSSize) -> *mut AnyObject;

    pub fn on_main_thread() -> bool {
        MainThreadMarker::new().is_some()
    }

    fn clamp(s: NSSize) -> NSSize {
        let side = |v: f64| if v.is_finite() { v.clamp(1.0, MAX_SIDE) } else { 1.0 };
        NSSize::new(side(s.width), side(s.height))
    }

    define_class!(
        // SAFETY: NSObject has no subclassing requirements, and `CloseDelegate` implements no `Drop`.
        // No `#[name]`: objc2 then generates a crate- and version-specific name and reuses an
        // already registered class of that name instead of panicking.
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[ivars = Cell<bool>]
        struct CloseDelegate;

        // SAFETY: NSObjectProtocol has no safety requirements.
        unsafe impl NSObjectProtocol for CloseDelegate {}

        // SAFETY: the method below matches the NSWindowDelegate selector's signature.
        unsafe impl NSWindowDelegate for CloseDelegate {
            /// The user closed the window (the host's own `close` clears the delegate first); the
            /// link tears it down at its next `idle`. Kept here rather than read from `isVisible`,
            /// which is also false while the app is inactive and AppKit has hidden the window
            /// (`hidesOnDeactivate`): switching to another app must not close the view.
            #[unsafe(method(windowWillClose:))]
            fn window_will_close(&self, _notification: &NSNotification) {
                self.ivars().set(true);
            }
        }
    );

    impl CloseDelegate {
        fn new(mtm: MainThreadMarker) -> Retained<CloseDelegate> {
            let this = CloseDelegate::alloc(mtm).set_ivars(Cell::new(false));
            // SAFETY: `init` of NSObject on a freshly allocated instance whose ivars are set.
            unsafe { msg_send![super(this), init] }
        }
    }

    /// A unit's Cocoa view inside its host `NSWindow` (titled and closable, floating above the
    /// app, not minimizable: as the VST3 host's). A view only ever lives inside this window: a
    /// view left outside one can call into its unit after the unit is gone. Holds one retain of
    /// the window, its delegate, the view and the factory that made it; main thread only.
    pub struct Editor {
        window: *mut NSWindow,
        /// Knows whether the user closed the window, which only keeps a weak reference to it.
        delegate: *mut CloseDelegate,
        view: *mut NSView,
        factory: *mut AnyObject,
        /// Hidden by `set_aside`, to be shown again.
        aside: AtomicBool,
    }

    // SAFETY: the pointers are only dereferenced on the main thread (every method checks
    // `MainThreadMarker`); the struct merely carries the retains between threads' locks.
    unsafe impl Send for Editor {}

    impl Editor {
        /// Makes the view of `unit` (class `class` of the bundle at `url`) inside a new host
        /// window sized to it and not shown yet.
        pub fn new(title: &str, unit: AudioUnit, url: *const c_void, class: &str) -> Result<Editor, String> {
            let mtm = MainThreadMarker::new().ok_or_else(|| "not on the main thread".to_string())?;
            let failed = || "the plug-in's editor could not be loaded".to_string();
            let bundle_class = AnyClass::get(c"NSBundle").ok_or_else(failed)?;
            // SAFETY: `url` is a live CFURL, toll-free bridged to NSURL; the result is retained.
            let bundle: Option<Retained<AnyObject>> = unsafe { msg_send![bundle_class, bundleWithURL: url.cast::<AnyObject>()] };
            let bundle = bundle.ok_or_else(failed)?;
            let name = NSString::from_str(class);
            // SAFETY: `classNamed:` takes an NSString and returns a class or nil (loading the bundle).
            let factory_class: *const AnyClass = unsafe { msg_send![&*bundle, classNamed: &*name] };
            // SAFETY: a class pointer from the runtime, or null.
            let factory_class = unsafe { factory_class.as_ref() }.ok_or_else(failed)?;
            // SAFETY: `new` on a class returns a +1 instance or nil.
            let factory: Option<Retained<AnyObject>> = unsafe { msg_send![factory_class, new] };
            let factory = factory.ok_or_else(failed)?;
            let make = sel!(uiViewForAudioUnit:withSize:);
            // SAFETY: `respondsToSelector:` is NSObject's.
            let responds: bool = unsafe { msg_send![&*factory, respondsToSelector: make] };
            if !responds {
                return Err(failed());
            }

            let _app = NSApplication::sharedApplication(mtm);
            let rect = NSRect::new(NSPoint::new(200.0, 200.0), NSSize::new(400.0, 300.0));
            let style = NSWindowStyleMask::Titled | NSWindowStyleMask::Closable;
            // SAFETY: a freshly allocated window on the main thread; valid rect and style.
            let window = unsafe {
                NSWindow::initWithContentRect_styleMask_backing_defer(NSWindow::alloc(mtm), rect, style, NSBackingStoreType::Buffered, false)
            };
            // SAFETY: we keep our own retain and release it in `close`, so AppKit must not
            // release the window when the user closes it.
            unsafe { window.setReleasedWhenClosed(false) };
            window.setTitle(&NSString::from_str(title));
            window.setLevel(NSFloatingWindowLevel);
            window.setHidesOnDeactivate(true);
            window.setExcludedFromWindowsMenu(true);
            window.setCollectionBehavior(NSWindowCollectionBehavior::Transient | NSWindowCollectionBehavior::IgnoresCycle);
            let Some(content) = window.contentView() else {
                window.close();
                return Err(failed());
            };

            // The unit argument's declared type differs between plug-ins (and so its encoding),
            // which `msg_send!` would check: call `objc_msgSend` with the protocol's signature.
            // SAFETY: `objc_msgSend` takes the receiver, selector and arguments of the method.
            let send = unsafe { std::mem::transmute::<unsafe extern "C-unwind" fn(), UiViewFn>(objc2::ffi::objc_msgSend) };
            // SAFETY: the factory responds to `uiViewForAudioUnit:withSize:` (checked above); the
            // unit is live; the view comes back autoreleased (+0) and is retained right away.
            let view = unsafe { Retained::retain(send(Retained::as_ptr(&factory).cast_mut(), make, unit, NSSize::new(0.0, 0.0))) };
            let Some(view) = view.and_then(|v| v.downcast::<NSView>().ok()) else {
                window.close();
                return Err(failed());
            };
            // The window follows the view, never the other way round: many views have a sizable
            // autoresizing mask, and resizing them with the window would feed back into `fit`.
            content.setAutoresizesSubviews(false);
            view.setFrameOrigin(NSPoint::new(0.0, 0.0));
            content.addSubview(&view);
            window.setContentSize(clamp(view.frame().size));
            window.center();
            let delegate = CloseDelegate::new(mtm);
            window.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            Ok(Editor {
                window: Retained::into_raw(window),
                delegate: Retained::into_raw(delegate),
                view: Retained::into_raw(view),
                factory: Retained::into_raw(factory),
                aside: AtomicBool::new(false),
            })
        }

        fn get(&self) -> Option<(&NSWindow, &NSView)> {
            MainThreadMarker::new()?;
            // SAFETY: we hold a retain of both until `close`.
            unsafe { Some((self.window.as_ref()?, self.view.as_ref()?)) }
        }

        /// The view's size in points.
        pub fn size(&self) -> (u32, u32) {
            let s = self.get().map_or(NSSize::new(1.0, 1.0), |(_, v)| clamp(v.frame().size));
            (s.width.round() as u32, s.height.round() as u32)
        }

        /// Makes the window's content follow the view when the view changed its own size.
        pub fn fit(&self) {
            let Some((w, v)) = self.get() else { return };
            let want = clamp(v.frame().size);
            let have = w.contentView().map(|c| c.frame().size);
            if have.is_some_and(|h| (h.width - want.width).abs() >= 0.5 || (h.height - want.height).abs() >= 0.5) {
                w.setContentSize(want);
            }
        }

        pub fn raise(&self) {
            if let Some((w, _)) = self.get() {
                self.aside.store(false, Ordering::Relaxed);
                w.makeKeyAndOrderFront(None);
            }
        }

        /// The user has not closed the window (AppKit may have hidden it while the app is
        /// inactive). False off the main thread.
        pub fn is_open(&self) -> bool {
            // SAFETY: we hold a retain of the delegate until `close`; `get` checks the thread.
            self.get().is_some() && unsafe { self.delegate.as_ref() }.is_some_and(|d| !d.ivars().get())
        }

        /// Hides the window while SoundCraft asks something, or shows it again without making it key:
        /// it floats above SoundCraft's windows, so it would cover the question. While the app is
        /// inactive AppKit hides it anyway, so it comes back once the app is active.
        pub fn set_aside(&self, aside: bool) {
            let (Some(mtm), Some((w, _))) = (MainThreadMarker::new(), self.get()) else { return };
            if aside && w.isVisible() {
                self.aside.store(true, Ordering::Relaxed);
                w.orderOut(None);
            } else if !aside && self.aside.load(Ordering::Relaxed) && NSApplication::sharedApplication(mtm).isActive() {
                self.aside.store(false, Ordering::Relaxed);
                w.orderFront(None);
            }
        }

        /// Clears the window's delegate first (so closing the window here does not set the delegate's
        /// closed flag; this must stay before `w.close()`), takes the view out of the window and
        /// releases view, factory, window and delegate. Callers drain an autorelease pool around it,
        /// before the unit is disposed.
        pub fn close(self) {
            let Some((w, v)) = self.get() else { return self.leak() };
            w.setDelegate(None);
            v.removeFromSuperview();
            w.orderOut(None);
            w.close();
            // SAFETY: balances the retains taken in `new`; nothing uses the pointers after this.
            unsafe {
                drop(Retained::from_raw(self.view));
                drop(Retained::from_raw(self.factory));
                drop(Retained::from_raw(self.window));
                drop(Retained::from_raw(self.delegate));
            }
        }

        /// Leaves window, delegate, view and factory alive (off the main thread, where they can't be
        /// closed). `Editor` has no destructor: this only documents the intent.
        pub fn leak(self) {}
    }
}

#[cfg(test)]
pub(crate) mod test_unit;

#[cfg(test)]
mod tests {
    #[test]
    fn parameter_text_is_refused_when_empty_with_a_nul_or_past_256_scalars() {
        assert!(param_text_fits("12.5 ms"));
        assert!(param_text_fits(&"é".repeat(256)), "256 scalars still fit, whatever their byte length");
        assert!(!param_text_fits(&"é".repeat(257)));
        assert!(!param_text_fits(""));
        assert!(!param_text_fits("1\0"));
    }

    use super::*;

    /// The unit keeps the setting through initialization, and takes the other one back.
    #[test]
    fn a_unit_is_told_whether_it_renders_offline() {
        let code = u32::from_be_bytes;
        let offline = |i: &Instance| {
            let (mut v, mut size) = (u32::MAX, std::mem::size_of::<u32>() as u32);
            // SAFETY: the property is a `UInt32`; `v`/`size` are locals of the right types.
            let st = unsafe { AudioUnitGetProperty(i.unit, PROP_OFFLINE_RENDER, SCOPE_GLOBAL, 0, (&mut v as *mut u32).cast(), &mut size) };
            (st == 0).then_some(v)
        };
        let mut sampler = Instance::new(code(*b"aumu"), code(*b"samp"), code(*b"appl"), false).expect("AUSampler ships with macOS");
        assert_eq!(offline(&sampler), Some(0));
        assert!(sampler.set_offline(true));
        sampler.configure(48_000.0, 512, 2).unwrap();
        assert_eq!(offline(&sampler), Some(1));
        sampler.configure(44_100.0, 256, 2).unwrap();
        assert_eq!(offline(&sampler), Some(1), "told again when the unit is re-initialized");
        assert!(sampler.set_offline(false));
        assert_eq!(offline(&sampler), Some(0));
    }

    #[test]
    fn a_cleared_state_link_answers_none_without_a_unit() {
        let linked = LinkedUnit { unit: None, rate: None, listener: None, editor: None };
        let link = StateLink { linked: std::sync::Mutex::new(linked), latency: AtomicUsize::new(0) };
        assert_eq!(link.param_value(1), None);
        assert_eq!(link.value_text(1, 0.5), None);
        assert_eq!(link.value_from_text(1, "0.5"), None);
        link.kill();
        assert_eq!(link.param_value(1), None);
        assert_eq!(link.value_text(1, 0.0), None);
        assert_eq!(link.value_from_text(1, "1"), None);
    }

    #[test]
    fn host_callbacks_report_the_transport() {
        let time = HostTime::new();
        time.set(&Transport { playing: true, tempo: 120.0, numerator: 3, denominator: 4, samples: 48_000, quarters: 2.25, ..Transport::default() });
        let user = ptr::from_ref(&time).cast_mut().cast::<c_void>();
        let (mut beat, mut tempo) = (0.0, 0.0);
        // SAFETY: `user` points at a live `HostTime`; the out-pointers are locals.
        assert_eq!(unsafe { beat_and_tempo(user, &mut beat, &mut tempo) }, 0);
        assert_eq!((beat, tempo), (2.25, 120.0));
        let (mut next, mut num, mut den, mut down) = (0u32, 0f32, 0u32, -1.0);
        // SAFETY: as above.
        assert_eq!(unsafe { musical_time(user, &mut next, &mut num, &mut den, &mut down) }, 0);
        assert_eq!((next, num, den, down), (18_000, 3.0, 4, 0.0));
        let (mut playing, mut recording, mut changed, mut sample) = (0u8, 1u8, 0u8, 0.0);
        let (no_flag, no_beat) = (ptr::null_mut::<u8>(), ptr::null_mut::<f64>());
        // SAFETY: as above; the unit may pass null for what it doesn't want.
        let st = unsafe { transport_state2(user, &mut playing, &mut recording, &mut changed, &mut sample, no_flag, no_beat, no_beat) };
        assert_eq!((st, playing, recording, changed, sample), (0, 1, 0, 1, 48_000.0));
        // SAFETY: as above.
        unsafe { transport_state(user, &mut playing, &mut changed, no_beat, no_flag, no_beat, no_beat) };
        assert_eq!(changed, 0, "a change is reported once");
        // SAFETY: a null user pointer is refused before anything is read.
        assert_eq!(unsafe { beat_and_tempo(ptr::null_mut(), &mut beat, &mut tempo) }, -50);
    }

    #[test]
    fn struct_layouts_match_the_c_headers() {
        assert_eq!(std::mem::size_of::<AudioComponentDescription>(), 20);
        assert_eq!(std::mem::size_of::<AudioStreamBasicDescription>(), 40);
        assert_eq!(std::mem::size_of::<SmpteTime>(), 24);
        assert_eq!(std::mem::size_of::<AudioTimeStamp>(), 64);
        assert_eq!(std::mem::size_of::<AudioBuffer>(), 16);
        assert_eq!(std::mem::offset_of!(AudioBufferList, buffers), 8);
        assert_eq!(std::mem::offset_of!(AudioBufferListHeader, first), 8);
        assert_eq!(std::mem::size_of::<AuRenderCallbackStruct>(), 16);
        assert_eq!(std::mem::size_of::<HostCallbackInfo>(), 40);
        assert_eq!(std::mem::offset_of!(AudioUnitParameterInfo, unit_name), 56);
        assert_eq!(std::mem::offset_of!(AudioUnitParameterInfo, cf_name_string), 72);
        assert_eq!(std::mem::offset_of!(AudioUnitParameterInfo, flags), 96);
        assert_eq!(std::mem::size_of::<AudioUnitParameterInfo>(), 104);
        assert_eq!(std::mem::offset_of!(AudioUnitParameterStringFromValue, in_value), 8);
        assert_eq!(std::mem::offset_of!(AudioUnitParameterStringFromValue, out_string), 16);
        assert_eq!(std::mem::size_of::<AudioUnitParameterStringFromValue>(), 24);
        assert_eq!(std::mem::offset_of!(AudioUnitParameterValueFromString, in_string), 8);
        assert_eq!(std::mem::offset_of!(AudioUnitParameterValueFromString, out_value), 16);
        assert_eq!(std::mem::size_of::<AudioUnitParameterValueFromString>(), 24);
        assert_eq!(std::mem::size_of::<AudioUnitParameter>(), 24);
    }

    #[test]
    fn the_listener_hears_the_view_but_not_the_host() {
        let code = |c: &[u8; 4]| u32::from_be_bytes(*c);
        let Ok(inst) = Instance::new(code(b"aufx"), code(b"dely"), code(b"appl"), true) else {
            eprintln!("AUDelay not installed; skipping");
            return;
        };
        let link = inst.state_link();
        assert!(link.has_view());
        link.listen(&[0, 1, 2, 3]);
        link.listen(&[0, 1, 2, 3]);
        assert!(link.take_edits().is_empty());
        // What a Cocoa view does: `AUParameterSet` from a sender that is not ours.
        let wet = AudioUnitParameter { unit: inst.unit, id: 0, scope: SCOPE_GLOBAL, element: 0 };
        // SAFETY: the unit is live; a null sender stands for the view's own listener.
        assert_eq!(unsafe { AUParameterSet(ptr::null_mut(), ptr::null_mut(), &wet, 25.0, 0) }, 0);
        assert_eq!(link.take_edits(), vec![(0, 25.0)]);
        assert!(link.take_edits().is_empty(), "taken once");
        // The host's own changes reach the unit (and the view) but are not edits.
        link.set_param(1, 0.4);
        assert_eq!(inst.get_param(1), Some(0.4));
        assert!(link.take_edits().is_empty());
        drop(inst);
        assert!(!link.has_view());
        assert!(link.take_edits().is_empty());
        link.set_param(1, 0.5);
    }

    #[test]
    fn a_view_hears_of_a_value_the_host_sets() {
        let code = |c: &[u8; 4]| u32::from_be_bytes(*c);
        let Ok(inst) = Instance::new(code(b"aufx"), code(b"dely"), code(b"appl"), true) else {
            eprintln!("AUDelay not installed; skipping");
            return;
        };
        let link = inst.state_link();
        link.listen(&[0, 1]);
        // A Cocoa view listens to its unit's parameters in the same way.
        let view = Listener::new(inst.unit, &[0, 1]).unwrap();
        link.set_param(1, 0.4);
        assert_eq!(view.edits().take(), vec![(1, 0.4)]);
        view.dispose();
    }

    #[test]
    fn edits_are_bounded() {
        let e = Edits::default();
        for i in 0..EDIT_CAP + 10 {
            e.push(i as u32, 1.0);
        }
        e.push(0, f32::NAN);
        let got = e.take();
        assert_eq!(got.len(), EDIT_CAP);
        assert_eq!(got.last(), Some(&((EDIT_CAP - 1) as u32, 1.0)));
        assert!(e.take().is_empty());
    }

    #[test]
    fn an_edit_never_waits_or_grows_the_queue() {
        let e = Edits::default();
        let room = e.queue().capacity();
        assert!(room >= EDIT_CAP);
        for i in 0..EDIT_CAP {
            e.push(i as u32, 1.0);
        }
        assert_eq!(e.take().len(), EDIT_CAP);
        assert_eq!(e.queue().capacity(), room, "taking keeps the room");
    }

    #[test]
    fn the_newest_edit_that_arrives_while_the_queue_is_held_comes_with_the_next_take() {
        let e = Edits::default();
        e.push(7, 0.1);
        {
            let _held = e.queue();
            e.push(1, 0.25); // returns at once
            e.push(2, 0.5);
        }
        assert_eq!(e.take(), vec![(7, 0.1), (2, 0.5)]);
        assert!(e.take().is_empty());
    }

    #[test]
    fn an_edit_kept_aside_comes_before_a_later_edit_of_the_same_parameter() {
        let e = Edits::default();
        {
            let _held = e.queue(); // a host write to another parameter, say
            e.push(0, 0.25);
        }
        e.push(0, 0.5);
        assert_eq!(e.take(), vec![(0, 0.25), (0, 0.5)], "the session ends on the newer value");
    }

    #[test]
    fn a_full_queue_still_takes_the_newest_value_of_a_parameter_it_holds() {
        let e = Edits::default();
        for i in 0..EDIT_CAP {
            e.push(i as u32, 1.0);
        }
        e.push(5, 0.3);
        e.push(EDIT_CAP as u32 + 1, 0.3); // not in the queue: dropped
        let got = e.take();
        assert_eq!(got.len(), EDIT_CAP);
        assert_eq!(got.get(5), Some(&(5, 0.3)));
        assert!(got.iter().all(|e| e.0 != EDIT_CAP as u32 + 1));
    }

    #[test]
    fn a_host_write_forgets_the_older_edits_of_that_parameter_only() {
        let e = Edits::default();
        e.push(0, 0.25);
        e.push(3, 0.75);
        e.forget(0);
        assert_eq!(e.take(), vec![(3, 0.75)]);
        {
            let _held = e.queue();
            e.push(0, 0.25);
        }
        e.forget(0);
        assert!(e.take().is_empty());
        {
            let _held = e.queue();
            e.push(3, 0.5);
        }
        e.forget(0);
        assert_eq!(e.take(), vec![(3, 0.5)]);
    }

    /// The system's units take the layout or refuse the property; either way they initialize.
    /// The delay refuses it; the matrix reverb takes it on the buses that have the property and
    /// follows the format there. A bus with no layout property (the reverb's input, on some
    /// systems) is skipped, and a reverb with the property on neither bus leaves the checks
    /// unverified. Every read must succeed. A check that can't run, because a unit is missing
    /// or refuses a format, is printed as unverified, and with `SOUNDCRAFT_AU_REQUIRE_EVIDENCE`
    /// set it fails the test, so a run on a Mac can show that every check ran.
    #[test]
    fn system_units_configure_with_a_channel_layout() {
        use channel_layout::{BusLayout::*, TAG_MONO, TAG_STEREO};
        let unit = |sub: &[u8; 4]| Instance::new(u32::from_be_bytes(*b"aufx"), u32::from_be_bytes(*sub), u32::from_be_bytes(*b"appl"), true).ok();
        let both = |u: &Instance| (u.channel_layout(SCOPE_INPUT), u.channel_layout(SCOPE_OUTPUT));
        let (mono, stereo) = (Ok(Layout { tag: TAG_MONO, channels: 1 }), Ok(Layout { tag: TAG_STEREO, channels: 2 }));
        let mut unverified = Vec::new();
        // The buses that have a layout property hold `want`; the rest have none. False when no
        // bus has the property, so nothing was checked.
        let holds = |u: &Instance, want: Result<BusLayout, i32>, what: &str| {
            let (input, output) = both(u);
            let mut checked = false;
            for (bus, got) in [("input", input), ("output", output)] {
                if got != Ok(NotTaken) {
                    assert_eq!(got, want, "the reverb's {bus} bus at {what}");
                    checked = true;
                }
            }
            checked
        };
        match unit(b"dely") {
            Some(mut delay) => {
                assert_eq!(delay.configure(48_000.0, 512, 2), Ok(2), "a refused layout is not an error");
                let (input, output) = both(&delay);
                for (bus, got) in [("input", input), ("output", output)] {
                    assert!(matches!(got, Ok(NotTaken | Empty)), "the delay's {bus} bus reports no layout, not {got:?}");
                }
            }
            None => unverified.push("the delay is missing: a refused layout".to_owned()),
        }
        match unit(b"mrev") {
            Some(mut reverb) => {
                assert_eq!(reverb.configure(48_000.0, 512, 2), Ok(2));
                if !holds(&reverb, stereo, "stereo") {
                    unverified.push("the reverb has no layout property on either bus: every layout check on it".to_owned());
                }
                match reverb.configure(48_000.0, 512, 4).expect("reconfigures") {
                    4 => {
                        let (input, output) = both(&reverb);
                        let mut checked = false;
                        for (bus, got) in [("input", input), ("output", output)] {
                            let fits = matches!(got, Ok(NotTaken | Empty | Layout { channels: 4, .. }));
                            assert!(fits, "no stereo layout is left on the {bus} bus at 4 channels, but it reports {got:?}");
                            checked |= got != Ok(NotTaken);
                        }
                        unverified
                            .extend((!checked).then(|| "the reverb has no layout property on either bus at 4 channels: the clearing".to_owned()));
                    }
                    ch => unverified.push(format!("the reverb took {ch} channels, not 4: the clearing")),
                }
                match reverb.configure(48_000.0, 512, 1).expect("reconfigures") {
                    1 => {
                        if !holds(&reverb, mono, "mono") {
                            unverified.push("the reverb has no layout property on either bus at 1 channel: the mono layout".to_owned());
                        }
                    }
                    ch => unverified.push(format!("the reverb took {ch} channels, not 1: the mono layout")),
                }
            }
            None => unverified.push("the reverb is missing: every layout check on it".to_owned()),
        }
        for what in &unverified {
            eprintln!("unverified: {what}");
        }
        let strict = std::env::var_os("SOUNDCRAFT_AU_REQUIRE_EVIDENCE").is_some();
        assert!(!strict || unverified.is_empty(), "SOUNDCRAFT_AU_REQUIRE_EVIDENCE is set and checks were left unverified: {unverified:?}");
    }

    /// AUNewPitch has a layout on both buses and takes any channel count, which the matrix reverb
    /// doesn't: the clear alone removes a stereo layout, `configure` makes that call, and no layout
    /// is left at a wider format.
    #[test]
    fn a_stereo_layout_goes_from_both_buses_before_a_wider_format() {
        use channel_layout::{BusLayout::*, TAG_MONO, TAG_STEREO};
        const BUSES: [u32; 2] = [SCOPE_INPUT, SCOPE_OUTPUT];
        let code = |s: &[u8; 4]| u32::from_be_bytes(*s);
        let mut unit = Instance::new(code(b"aufx"), code(b"nutp"), code(b"appl"), true).expect("AUNewPitch ships with macOS");
        let both = |u: &Instance| BUSES.map(|bus| u.channel_layout(bus));
        let (mono, stereo) = (Ok(Layout { tag: TAG_MONO, channels: 1 }), Ok(Layout { tag: TAG_STEREO, channels: 2 }));
        assert_eq!(BUSES.map(|bus| unit.format(bus, 48_000.0, 2)), [0; 2]);
        assert_eq!(BUSES.map(|bus| unit.set_channel_layout(bus, 2)), [true; 2]);
        assert_eq!(both(&unit), [stereo; 2]);
        assert_eq!(BUSES.map(|bus| unit.clear_channel_layout(bus)), [ClearOutcome::Cleared; 2]);
        assert_eq!(both(&unit), [Ok(Empty); 2], "gone by the clear alone, the format is still stereo");

        // `kAudioChannelLayoutTag_Quadraphonic`. Setting the same format again would keep it.
        let quad = AudioChannelLayout::from_tag((108 << 16) | 4);
        let set_quad = |bus| {
            let (layout, size) = ((&quad as *const AudioChannelLayout).cast(), TAG_LAYOUT_SIZE as u32);
            // SAFETY: as in `set_channel_layout`: a live layout named by its tag, which the unit copies.
            unsafe { AudioUnitSetProperty(unit.unit, PROP_AUDIO_CHANNEL_LAYOUT, bus, 0, layout, size) }
        };
        assert_eq!(BUSES.map(|bus| unit.format(bus, 48_000.0, 4)), [0; 2]);
        assert_eq!(BUSES.map(set_quad), [0; 2]);
        assert_eq!(unit.configure(48_000.0, 512, 4), Ok(4));
        assert_eq!(both(&unit), [Ok(Empty); 2], "`configure` clears before it sets a format");

        for wide in [4, 6, 8] {
            assert_eq!(unit.configure(48_000.0, 512, 2), Ok(2));
            assert_eq!(both(&unit), [stereo; 2]);
            assert_eq!(unit.configure(48_000.0, 512, wide), Ok(wide));
            assert_eq!(both(&unit), [Ok(Empty); 2], "no layout is left at {wide} channels");
        }
        assert_eq!(unit.configure(48_000.0, 512, 1), Ok(1));
        assert_eq!(both(&unit), [mono; 2]);
    }
}

#[cfg(test)]
mod discovery_tests {
    use super::component_query;
    use std::ffi::OsStr;

    #[test]
    fn apple_only_is_selected_before_catalog_lookup() {
        const APPLE: u32 = u32::from_be_bytes(*b"appl");
        // These are sample descriptions, not installed components. No AudioToolbox calls are needed.
        let fixture_manufacturers = [APPLE, u32::from_be_bytes(*b"TEST")];
        for ty in crate::SUPPORTED_TYPES {
            let default = component_query(ty, None);
            assert_eq!((default.component_type, default.component_manufacturer), (ty, 0));
            let isolated = component_query(ty, Some(OsStr::new("1")));
            let admitted = fixture_manufacturers.map(|m| isolated.component_manufacturer == m);
            assert_eq!((isolated.component_type, admitted), (ty, [true, false]));
            assert_eq!(component_query(ty, Some(OsStr::new("0"))).component_manufacturer, 0);
        }
    }
}
