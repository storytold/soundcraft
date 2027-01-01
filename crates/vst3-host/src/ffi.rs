//! The FFI boundary: the only module of this crate allowed to use `unsafe`.
//!
//! It loads VST3 binaries (`libloading`), runs the platform module entry, calls the COM
//! interfaces of the factory, component, audio processor and edit controller (`vst3` raw
//! bindings), and implements the host-side COM objects (host context, parameter changes, event
//! lists, a memory stream). Everything it exposes to the rest of the crate is a safe API.
//!
//! Soundness rests on the VST3 contract (the plugin honours the COM vtable signatures and the
//! documented pointer lifetimes). A plugin that violates it can still crash the process: hosting
//! in-process can't prevent that. What this module guarantees is that *SoundCraft* never hands
//! the plugin dangling or mis-sized pointers and never reads plugin strings beyond their bounds.

// VST3 enum constants are `c_int` on Windows and `c_uint` elsewhere, so casts that are no-ops on
// one platform are needed on another.
#![allow(clippy::unnecessary_cast)]

use crate::{Vst3Error, scan};
use soundcraft_dsp::Transport;
use std::ffi::{c_char, c_int, c_void};
use std::mem::ManuallyDrop;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, TryLockError, mpsc};
use std::time::Duration;
use vst3::Steinberg::Vst::{self as sv};
use vst3::Steinberg::Vst::{
    IAudioProcessorTrait, IComponentHandler2Trait, IComponentHandlerTrait, IComponentTrait, IConnectionPointTrait, IEditControllerTrait,
    IEventListTrait, IHostApplicationTrait, IMidiMappingTrait, IParamValueQueueTrait, IParameterChangesTrait,
};
use vst3::Steinberg::{self as sb};
use vst3::Steinberg::{FUnknown, IBStreamTrait, IPlugFrameTrait, IPlugViewTrait, IPluginBaseTrait, IPluginFactory2Trait, IPluginFactoryTrait};
use vst3::{Class, ComPtr, ComRef, ComWrapper, Interface};

mod editor;
mod host;
mod instance;
mod module;
mod process;
/// The `Linux::IRunLoop` a view gets through its frame. X11 plugin editors have no event loop of
/// their own: they register their display connection's file descriptor and their repaint timers
/// here, and the host calls them back on the main thread. SoundCraft drives this from the editor
/// link's `idle`, once per UI frame (the UI repaints at least every 30 ms while an editor is open).
#[cfg(all(unix, not(target_os = "macos")))]
mod run_loop;
/// Negotiates host-window resizes with the plugin view.
mod sizer;

pub(crate) use editor::EditorLink;
pub(crate) use host::HostContext;
pub(crate) use instance::{
    ControlPoint, Hosted, Instance, PARAM_AUTOMATABLE, PARAM_BYPASS, PARAM_HIDDEN, PARAM_READ_ONLY, ProcessInput, ProgramParams, RawParam, Release,
    any_waiting, release_dropped, release_waiting, split_state,
};
#[cfg(test)]
use instance::{apply_transport, program_assignments};
pub(crate) use module::{Bundle, exit_modules, hex};
use process::QUEUE_POINTS;
pub(crate) use process::{BusBuffers, NoteEvent};
#[cfg(test)]
pub(crate) use process::{EventList, MemoryStream, ParamChanges};
#[cfg(windows)]
pub(crate) use window::{hide_thread_windows, install_key_hook};

/// Most classes one factory may report (hostile-input cap).
const MAX_CLASSES: i32 = 1024;
/// Most parameters read from one controller.
pub(crate) const MAX_PARAMS: i32 = 4096;
/// Most audio buses per direction we provide buffers for. Multi-out instruments declare dozens
/// of (mostly inactive) aux buses, e.g. 32 for a drum sampler; every one still gets buffers.
const MAX_BUSES: i32 = 64;
/// Most channels per audio bus.
const MAX_BUS_CHANNELS: u32 = 64;
/// Capacity of the per-block event lists (preallocated: `process` never allocates).
pub(crate) const EVENT_CAP: usize = 4096;
/// Most parameter queues per block (preallocated; the host's side is sized to the plugin, see
/// `Instance::size_param_queues`). Matches [`MAX_PARAMS`] so `requeue_host_values`
/// (used by `prepare` and `reactivate`) can never drop an exposed parameter.
pub(crate) const PARAM_QUEUE_CAP: usize = MAX_PARAMS as usize;
const _: () = assert!(PARAM_QUEUE_CAP >= MAX_PARAMS as usize);
/// Largest plugin state we buffer (component or controller state).
const MAX_STATE_BYTES: usize = 64 << 20;
/// Most editor parameter edits buffered between two UI frames.
const EDIT_CAP: usize = 256;
use crate::preset::STATE_MAGIC;

// ---- strings -------------------------------------------------------------------------------

/// Reads a fixed-size `char8[N]` buffer, stopping at the first NUL or the end of the array.
fn read_c8(buf: &[c_char]) -> String {
    let bytes: Vec<u8> = buf.iter().take_while(|c| **c != 0).map(|c| *c as u8).collect();
    String::from_utf8_lossy(&bytes).trim().to_string()
}

/// Reads a fixed-size UTF-16 `String128`, stopping at the first NUL or the end of the array.
fn read_c16(buf: &[u16]) -> String {
    let units: Vec<u16> = buf.iter().take_while(|c| **c != 0).copied().collect();
    String::from_utf16_lossy(&units).trim().to_string()
}

/// Writes `s` into a UTF-16 buffer, truncated and always NUL-terminated.
pub(crate) fn write_c16(s: &str, dst: &mut [u16]) {
    let Some(room) = dst.len().checked_sub(1) else { return };
    let mut n = 0;
    for (d, u) in dst.iter_mut().zip(s.encode_utf16().take(room)) {
        *d = u;
        n += 1;
    }
    if let Some(z) = dst.get_mut(n) {
        *z = 0;
    }
}

/// Whether `text` fits a VST3 `String128`: no embedded NUL, and at most 127 UTF-16 units so the
/// 128th can be the terminator. A string that does not fit is refused whole. [`write_c16`] would
/// otherwise pass a truncated prefix to the plugin.
pub(crate) fn param_text_fits(text: &str) -> bool {
    !text.contains('\0') && text.encode_utf16().take(128).count() <= 127
}

fn ok(r: sb::tresult) -> bool {
    r == sb::kResultOk
}

/// The host-declared UI thread. Windows and the other non-macOS platforms have no OS-level
/// "main thread" predicate, so embedding applications register the thread that may run UI-thread
/// plugin callbacks. The first registration is authoritative for the process.
static UI_THREAD: OnceLock<std::thread::ThreadId> = OnceLock::new();

pub(crate) fn register_ui_thread() {
    UI_THREAD.get_or_init(|| std::thread::current().id());
}

/// Unit tests stand in for the registered UI thread. The guard serializes them: a process has
/// only one UI thread, while libtest runs window tests beside one another.
#[cfg(test)]
pub(crate) struct TestUiThread {
    _serial: std::sync::MutexGuard<'static, ()>,
    previous: Option<std::thread::ThreadId>,
}

#[cfg(test)]
static TEST_UI_THREAD: Mutex<()> = Mutex::new(());
#[cfg(test)]
static TEST_UI_THREAD_ID: Mutex<Option<std::thread::ThreadId>> = Mutex::new(None);

#[cfg(test)]
fn test_ui_thread_id() -> std::sync::MutexGuard<'static, Option<std::thread::ThreadId>> {
    TEST_UI_THREAD_ID.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
pub(crate) fn claim_test_ui_thread() -> TestUiThread {
    let serial = TEST_UI_THREAD.lock().unwrap_or_else(PoisonError::into_inner);
    let previous = test_ui_thread_id().replace(std::thread::current().id());
    TestUiThread { _serial: serial, previous }
}

#[cfg(test)]
impl Drop for TestUiThread {
    fn drop(&mut self) {
        *test_ui_thread_id() = self.previous;
    }
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn on_registered_ui_thread() -> bool {
    let current = std::thread::current().id();
    #[cfg(test)]
    if test_ui_thread_id().as_ref().is_some_and(|id| *id == current) {
        return true;
    }
    UI_THREAD.get().is_some_and(|id| *id == current)
}

/// VST3's numbers for the MIDI controllers that aren't CCs.
pub(crate) const AFTERTOUCH: usize = sv::ControllerNumbers_::kAfterTouch as usize;
pub(crate) const PITCH_BEND: usize = sv::ControllerNumbers_::kPitchBend as usize;
pub(crate) const PROGRAM_CHANGE: usize = sv::ControllerNumbers_::kCtrlProgramChange as usize;
pub(crate) const MIDI_CHANNELS: usize = 16;

/// The platform host window for plugin views.
#[cfg(target_os = "macos")]
#[path = "ffi/window/macos.rs"]
pub(crate) mod window;

/// The Windows host window: a top-level window owned by the app's active window (so it stays
/// above it and has no taskbar button) whose client area is the plugin view's `HWND` parent.
/// Closing it only hides it; the editor link notices in `idle`, detaches the view, then destroys
/// the window. Messages are dispatched by the app's own event loop on the main thread.
#[cfg(windows)]
#[path = "ffi/window/windows.rs"]
pub(crate) mod window;

/// The X11 host window (Linux and the BSDs): a top-level window on our own connection to the X
/// server (XWayland on Wayland desktops) whose id the plugin view embeds its window into. The
/// close button only hides it (`WM_DELETE_WINDOW`); the editor link notices in `idle`, detaches
/// the view, then destroys the window. Our connection's events are read whenever a window's
/// visibility is asked, which the UI does every frame while an editor is open.
#[cfg(all(unix, not(any(target_os = "macos", target_os = "linux"))))]
#[path = "ffi/window/x11.rs"]
mod window;

#[cfg(target_os = "linux")]
#[path = "ffi/window/x11.rs"]
mod x11;

/// The Wayland host window (Linux, VST3 3.8): an xdg toplevel on our own connection to the
/// compositor, under whose surface the plugin view puts its editor as a subsurface.
#[cfg(target_os = "linux")]
#[path = "ffi/window/wayland.rs"]
mod wayland;

/// Linux: a Wayland window for views that support one while a compositor runs, else X11.
#[cfg(target_os = "linux")]
#[path = "ffi/window/linux.rs"]
mod window;

/// Other platforms: no editor windows yet (opening reports "unsupported").
#[cfg(not(any(target_os = "macos", windows, unix)))]
#[path = "ffi/window/other.rs"]
mod window;

/// Whether this is the thread the controller's text calls are allowed on (see [`window`]).
pub(crate) use window::on_main_thread;

/// Ends this process at once. Not with `exit`: that would run the exit code of the plugin, which may hang.
pub(crate) fn end_now() -> ! {
    // `abort` counts as a crash on Windows, which then writes a report, and holds the process for as long as that takes.
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
        // SAFETY: no pointers are passed, and the pseudo handle of this process is always valid and is not closed.
        unsafe { TerminateProcess(GetCurrentProcess(), 1) };
    }
    // So does it on macOS. `_exit` runs no exit code either.
    #[cfg(unix)]
    // SAFETY: ends the process without returning, and takes no pointers.
    unsafe {
        libc::_exit(1)
    }
    #[cfg(not(unix))]
    std::process::abort()
}

#[cfg(test)]
mod tests {
    use super::*;
    use sv::{IAttributeListTrait as _, IMessageTrait as _};

    fn tuid(iid: [u8; 16]) -> sb::TUID {
        iid.map(|b| b as c_char)
    }

    /// Asks the host for an object the way a plugin does.
    pub(super) fn create<I: Interface>(host: &ComWrapper<HostContext>, cid: [u8; 16]) -> Option<ComPtr<I>> {
        let app = host.to_com_ptr::<sv::IHostApplication>()?;
        let (mut c, mut i) = (tuid(cid), tuid(I::IID));
        let mut obj: *mut c_void = std::ptr::null_mut();
        // SAFETY: valid TUIDs and out-pointer, as a plugin passes them.
        let r = unsafe { app.createInstance(&mut c, &mut i, &mut obj) };
        // SAFETY: on success `obj` is an owned (add-ref'ed) pointer to `I`.
        (r == sb::kResultOk).then(|| unsafe { ComPtr::from_raw(obj.cast::<I>()) }).flatten()
    }

    #[test]
    fn plugins_get_messages_and_attribute_lists_from_the_host() {
        let host = ComWrapper::new(HostContext::default());
        let msg = create::<sv::IMessage>(&host, sv::IMessage::IID).expect("IMessage");
        // SAFETY: calls through the interface with valid C strings and buffers.
        unsafe {
            msg.setMessageID(c"DatabaseInfo".as_ptr());
            assert_eq!(std::ffi::CStr::from_ptr(msg.getMessageID()).to_str(), Ok("DatabaseInfo"));
            let attrs = vst3::ComRef::from_raw(msg.getAttributes()).expect("attributes");
            assert_eq!(attrs.setInt(c"count".as_ptr(), 42), sb::kResultOk);
            assert_eq!(attrs.setFloat(c"gain".as_ptr(), 0.5), sb::kResultOk);
            let text: Vec<u16> = "Helix".encode_utf16().chain([0]).collect();
            assert_eq!(attrs.setString(c"name".as_ptr(), text.as_ptr()), sb::kResultOk);
            assert_eq!(attrs.setBinary(c"blob".as_ptr(), [1u8, 2, 3].as_ptr().cast(), 3), sb::kResultOk);

            let (mut i, mut f) = (0i64, 0f64);
            assert_eq!(attrs.getInt(c"count".as_ptr(), &mut i), sb::kResultOk);
            assert_eq!(attrs.getFloat(c"gain".as_ptr(), &mut f), sb::kResultOk);
            assert_eq!((i, f), (42, 0.5));
            assert_eq!(attrs.getInt(c"gain".as_ptr(), &mut i), sb::kResultFalse, "a float is not an int");
            assert_eq!(attrs.getInt(c"missing".as_ptr(), &mut i), sb::kResultFalse);
            // A buffer of 4 units takes 3 characters and the NUL.
            let mut buf = [0xFFFFu16; 4];
            assert_eq!(attrs.getString(c"name".as_ptr(), buf.as_mut_ptr(), 8), sb::kResultOk);
            assert_eq!(buf, ['H' as u16, 'e' as u16, 'l' as u16, 0]);
            let (mut p, mut n): (*const c_void, u32) = (std::ptr::null(), 0);
            assert_eq!(attrs.getBinary(c"blob".as_ptr(), &mut p, &mut n), sb::kResultOk);
            assert_eq!(std::slice::from_raw_parts(p.cast::<u8>(), n as usize), [1, 2, 3]);
            assert_eq!(attrs.setInt(std::ptr::null(), 1), sb::kInvalidArgument, "a null id is refused");
        }
        assert!(create::<sv::IAttributeList>(&host, sv::IAttributeList::IID).is_some());
        // Anything else is still not provided.
        assert!(create::<sv::IMessage>(&host, sv::IComponentHandler::IID).is_none());
    }

    #[test]
    fn the_transport_fills_the_process_context() {
        use sv::ProcessContext_::StatesAndFlags_::*;
        // SAFETY: `ProcessContext` is plain data (numbers and small structs); all-zero is valid.
        let mut c: sv::ProcessContext = unsafe { std::mem::zeroed() };
        let t = Transport {
            playing: true,
            tempo: 90.0,
            numerator: 3,
            denominator: 4,
            samples: 96_000,
            quarters: 3.5,
            bar_start: 3.0,
            ..Transport::default()
        };
        apply_transport(&mut c, &t, 0);
        let playing = kPlaying as u32;
        assert_eq!(c.state & playing, playing);
        assert_eq!(c.state & kRecording as u32, 0);
        assert_eq!((c.tempo, c.timeSigNumerator, c.timeSigDenominator), (90.0, 3, 4));
        assert_eq!((c.projectTimeSamples, c.projectTimeMusic, c.barPositionMusic), (96_000, 3.5, 3.0));
        apply_transport(&mut c, &Transport { playing: false, ..t }, 0);
        assert_eq!(c.state & playing, 0);
    }

    #[test]
    fn sub_block_transport_crosses_a_bar_without_accumulating_offsets() {
        // SAFETY: ProcessContext is plain data and all-zero is valid.
        let mut c: sv::ProcessContext = unsafe { std::mem::zeroed() };
        c.sampleRate = 48_000.0;
        let t = Transport {
            playing: true,
            tempo: 120.0,
            numerator: 4,
            denominator: 4,
            samples: 48_000,
            quarters: 3.9,
            bar_start: 0.0,
            ..Transport::default()
        };
        apply_transport(&mut c, &t, 4_800);
        assert_eq!(c.projectTimeSamples, 52_800);
        assert!((c.projectTimeMusic - 4.1).abs() < 1e-12);
        assert_eq!(c.barPositionMusic, 4.0);
        apply_transport(&mut c, &t, 9_600);
        assert_eq!(c.projectTimeSamples, 57_600);
        assert!((c.projectTimeMusic - 4.3).abs() < 1e-12);
        assert_eq!(c.barPositionMusic, 4.0);
    }

    #[test]
    fn stopped_sub_blocks_keep_the_project_position_fixed() {
        // SAFETY: ProcessContext is plain data and all-zero is valid.
        let mut c: sv::ProcessContext = unsafe { std::mem::zeroed() };
        c.sampleRate = 48_000.0;
        let t = Transport {
            playing: false,
            tempo: 120.0,
            numerator: 4,
            denominator: 4,
            samples: 48_000,
            quarters: 3.9,
            bar_start: 0.0,
            ..Transport::default()
        };
        for offset in [0, 4_800, 9_600] {
            apply_transport(&mut c, &t, offset);
            assert_eq!((c.projectTimeSamples, c.projectTimeMusic, c.barPositionMusic), (48_000, 3.9, 0.0));
            assert_eq!(c.state & sv::ProcessContext_::StatesAndFlags_::kPlaying as u32, 0);
        }
    }

    #[test]
    fn state_container_parses_strictly() {
        let mut blob = b"SCV3".to_vec();
        blob.extend_from_slice(&3u32.to_le_bytes());
        blob.extend_from_slice(b"abc");
        blob.extend_from_slice(&2u32.to_le_bytes());
        blob.extend_from_slice(b"xy");
        assert_eq!(split_state(&blob), Some((&b"abc"[..], &b"xy"[..])));
        assert_eq!(split_state(b"raw component"), Some((&b"raw component"[..], &[][..])), "bare component state");
        assert_eq!(split_state(b""), None);
        let mut trailing = blob.clone();
        trailing.push(0);
        assert_eq!(split_state(&trailing), None);
        assert_eq!(split_state(&blob[..blob.len() - 1]), None);
        let mut huge = b"SCV3".to_vec();
        huge.extend_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(split_state(&huge), None);
        assert_eq!(split_state(b"SCV3"), None);
    }

    /// `save_state` writes up to `MAX_STATE_BYTES` for each section, and its 12 bytes of framing come on top.
    #[test]
    fn a_container_with_two_full_size_sections_splits() {
        let full = vec![7u8; MAX_STATE_BYTES];
        let mut blob = b"SCV3".to_vec();
        for _ in 0..2 {
            blob.extend_from_slice(&(MAX_STATE_BYTES as u32).to_le_bytes());
            blob.extend_from_slice(&full);
        }
        assert_eq!(blob.len(), 2 * MAX_STATE_BYTES + 12);
        let (comp, ctrl) = split_state(&blob).expect("two sections at the limit");
        assert_eq!((comp.len(), ctrl.len()), (MAX_STATE_BYTES, MAX_STATE_BYTES));
        blob.push(0);
        assert_eq!(split_state(&blob), None, "more than the framed sections");
        assert_eq!(split_state(&vec![1u8; 2 * MAX_STATE_BYTES + 1]), None, "a bare state is still limited");
    }

    #[test]
    fn strings_are_bounded() {
        let mut b = [0u16; 4];
        write_c16("SoundCraft", &mut b);
        assert_eq!(read_c16(&b), "Sou");
        let full: Vec<u16> = "abcd".encode_utf16().collect();
        assert_eq!(read_c16(&full), "abcd");
        let c: Vec<c_char> = b"Fx|EQ\0junk".iter().map(|&x| x as c_char).collect();
        assert_eq!(read_c8(&c), "Fx|EQ");
        write_c16("x", &mut []);
    }

    /// `getParamValueByString` takes a `String128`. Anything that would be cut, or hide a tail
    /// behind an embedded NUL, is refused rather than passed on.
    #[test]
    fn param_text_is_refused_whole_when_it_does_not_fit_a_string128() {
        assert!(param_text_fits(""));
        assert!(param_text_fits(&"a".repeat(127)));
        assert!(!param_text_fits(&"a".repeat(128)), "128 units would drop the last character");
        assert!(!param_text_fits("cut\0here"), "an embedded NUL would end the string early");
        assert!(!param_text_fits("\0"));
        // U+1F600 encodes as two UTF-16 units: 63 fit (126), 64 do not (128, no room for the NUL).
        assert!(param_text_fits(&"😀".repeat(63)));
        assert!(!param_text_fits(&"😀".repeat(64)));
        assert!(param_text_fits(&format!("{}a", "😀".repeat(63))), "126 units plus one BMP character is 127");
    }

    #[test]
    fn param_queues_keep_points_in_offset_order_and_the_later_call_at_one_offset() {
        let points = |pc: &ParamChanges, queue: usize| {
            let q = pc.queues[queue].as_com_ref::<sv::IParamValueQueue>().unwrap();
            // SAFETY: test calls through our own implementation.
            let n = unsafe { q.getPointCount() };
            (0..n)
                .map(|i| {
                    let (mut o, mut v) = (0, 0.0);
                    // SAFETY: as above.
                    assert_eq!(unsafe { q.getPoint(i, &mut o, &mut v) }, sb::kResultOk);
                    (o, v)
                })
                .collect::<Vec<_>>()
        };
        let pc = ParamChanges::new(2, QUEUE_POINTS);
        pc.set(5, 40, 0.4, 3);
        pc.set(6, 7, 0.7, 5);
        pc.set(5, 0, 0.1, 2);
        pc.set(5, 0, 0.9, 1);
        pc.set(5, 63, 0.6, 4);
        assert_eq!(points(&pc, 0), [(0, 0.1), (40, 0.4), (63, 0.6)], "the earlier call at offset 0 lost");
        assert_eq!(points(&pc, 1), [(7, 0.7)], "each queue has its own part of the storage");
        // Full: a new point takes the place of the one just before it; an earliest one is dropped.
        pc.clear();
        pc.set(5, 0, 0.0, 0);
        pc.clear();
        for i in 0..QUEUE_POINTS {
            pc.set(5, 10 + i as i32, i as f64, i as u64);
        }
        pc.set(6, 1, 0.5, 0);
        pc.set(5, 1000, 0.5, 100);
        pc.set(5, 0, 0.25, 101);
        let mut want: Vec<(i32, f64)> = (0..QUEUE_POINTS).map(|i| (10 + i as i32, i as f64)).collect();
        want[QUEUE_POINTS - 1] = (1000, 0.5);
        assert_eq!(points(&pc, 0), want);
        assert_eq!(points(&pc, 1), [(1, 0.5)], "a full queue leaves its neighbour alone");
    }

    /// A queue is made for the latest write of a parameter at an offset, not for its first: a host
    /// value handed over first still comes after an older controller point of another parameter.
    #[test]
    fn param_queues_are_made_in_the_order_of_the_winning_points() {
        let point = |seq, offset, order, id| process::HostPoint { offset, order, seq, id, value: 0.0 };
        let pc = ParamChanges::new(3, QUEUE_POINTS);
        // A host value (9, call 4), then controller points: 5 (call 1), 7 (call 2), 5 again (call 3).
        let mut points = vec![point(0, 0, 4, 9), point(1, 0, 1, 5), point(2, 0, 2, 7), point(3, 0, 3, 5)];
        pc.set_all(&mut points);
        // SAFETY: test calls through our own implementation.
        let ids: Vec<u32> = pc.queues.iter().map(|q| unsafe { q.as_com_ref::<sv::IParamValueQueue>().unwrap().getParameterId() }).collect();
        assert_eq!(ids, [7, 5, 9]);
    }

    /// A 130-per-channel table answers Program Change with the next channel's Bank Select; the last
    /// channel has none to compare with.
    #[test]
    fn program_change_answers_past_a_channels_row_are_refused() {
        let past_the_row: [Option<u32>; MIDI_CHANNELS] = std::array::from_fn(|channel| Some(101 + channel as u32));
        let bank = |channel: usize| Some(100 + channel as u32);
        assert_eq!(program_assignments(past_the_row, bank, |_| false), [None; MIDI_CHANNELS]);
        // A parameter that says it is a Program Change one is one, wherever it sits.
        assert_eq!(program_assignments(past_the_row, bank, |_| true), past_the_row);
        // Without any sign of the overread, unflagged answers stand, the last channel's too.
        let honest = [Some(7); MIDI_CHANNELS];
        assert_eq!(program_assignments(honest, bank, |_| false), honest);
        // Only channel 3 shows the overread: it and the last channel are refused, the others stand.
        let mut one = [Some(7); MIDI_CHANNELS];
        one[2] = Some(103);
        let mut kept = one;
        kept[2] = None;
        kept[MIDI_CHANNELS - 1] = None;
        assert_eq!(program_assignments(one, bank, |_| false), kept);
    }

    #[test]
    fn restart_flags_that_touch_program_parameters_are_noted() {
        let h = HostContext::default();
        // SAFETY: a host object called as a plugin would, with plain flags.
        assert_eq!(unsafe { h.restartComponent(sv::RestartFlags_::kLatencyChanged as i32) }, sb::kResultOk);
        assert!(!h.program_params_changed.load(Ordering::Relaxed), "a latency change says nothing of the programs");
        for flag in [sv::RestartFlags_::kMidiCCAssignmentChanged, sv::RestartFlags_::kParamTitlesChanged] {
            h.program_params_changed.store(false, Ordering::Relaxed);
            // SAFETY: as above.
            assert_eq!(unsafe { h.restartComponent(flag as i32) }, sb::kResultOk);
            assert!(h.program_params_changed.load(Ordering::Relaxed), "restart flag {flag:#x} rereads the program parameters");
        }
    }

    #[test]
    fn host_objects_behave() {
        let pc = ParamChanges::new(2, 1);
        pc.set(5, 0, 0.25, 1);
        pc.set(5, 0, 0.5, 2);
        pc.set(6, 0, 1.0, 3);
        pc.set(7, 0, 1.0, 4);
        // SAFETY: test calls through our own implementation.
        unsafe {
            assert_eq!(pc.getParameterCount(), 2, "full pool drops extra params");
            assert!(pc.getParameterData(2).is_null());
            assert!(pc.getParameterData(-1).is_null());
            let q = pc.queues[0].as_com_ref::<sv::IParamValueQueue>().unwrap();
            let (mut o, mut v) = (9, 0.0);
            assert_eq!(q.getPoint(0, &mut o, &mut v), sb::kResultOk);
            assert_eq!((o, v), (0, 0.5));
            assert_ne!(q.getPoint(1, &mut o, &mut v), sb::kResultOk);
            assert_ne!(q.getPoint(0, std::ptr::null_mut(), &mut v), sb::kResultOk);
        }
        let el = EventList::new(1);
        let mut e = NoteEvent::On { channel: 9, time: 5, key: 60, velocity: 1.0 }.to_raw(&soundcraft_dsp::SysExQueue::default(), 2);
        // SAFETY: as above.
        unsafe {
            assert_eq!(el.addEvent(&mut e), sb::kResultOk);
            assert_ne!(el.addEvent(&mut e), sb::kResultOk, "bounded");
            assert_eq!(el.getEventCount(), 1);
            let mut out: sv::Event = std::mem::zeroed();
            assert_eq!(el.getEvent(0, &mut out), sb::kResultOk);
            assert_eq!(out.sampleOffset, 3);
            assert_eq!(out.__field0.noteOn.pitch, 60);
            assert_eq!(out.__field0.noteOn.channel, 9);
            assert_ne!(el.getEvent(1, &mut out), sb::kResultOk);
        }
        let s = MemoryStream { inner: Mutex::new((Vec::new(), 0)) };
        let mut buf = *b"hello";
        // SAFETY: as above; buffers are valid for the given sizes.
        unsafe {
            let mut n = 0;
            assert_eq!(s.write(buf.as_mut_ptr().cast(), 5, &mut n), sb::kResultOk);
            assert_eq!(n, 5);
            let mut pos = 0i64;
            assert_eq!(s.seek(1, sb::IBStream_::IStreamSeekMode_::kIBSeekSet as i32, &mut pos), sb::kResultOk);
            let mut out = [0u8; 8];
            assert_eq!(s.read(out.as_mut_ptr().cast(), 8, &mut n), sb::kResultOk);
            assert_eq!((n, &out[..4]), (4, &b"ello"[..]));
            assert_eq!(s.seek(-100, sb::IBStream_::IStreamSeekMode_::kIBSeekEnd as i32, &mut pos), sb::kResultOk);
            assert_eq!(pos, 0);
            assert_eq!(s.write(std::ptr::null_mut(), 5, &mut n), sb::kResultFalse);
        }
        let h = HostContext::default();
        let mut name: sv::String128 = [0; 128];
        // SAFETY: as above.
        unsafe {
            assert_eq!(h.getName(&mut name), sb::kResultOk);
            assert_eq!(h.restartComponent(sv::RestartFlags_::kLatencyChanged as i32), sb::kResultOk);
        }
        assert_eq!(read_c16(&name), "SoundCraft");
        assert_eq!(hex(&[0xAB; 16]), "AB".repeat(16));
    }

    /// An `IConnectionPoint` that records the ids of the messages it receives.
    #[derive(Default)]
    struct Recorder {
        got: Mutex<Vec<String>>,
    }

    impl Class for Recorder {
        type Interfaces = (sv::IConnectionPoint,);
    }

    impl IConnectionPointTrait for Recorder {
        unsafe fn connect(&self, _other: *mut sv::IConnectionPoint) -> sb::tresult {
            sb::kResultOk
        }
        unsafe fn disconnect(&self, _other: *mut sv::IConnectionPoint) -> sb::tresult {
            sb::kResultOk
        }
        unsafe fn notify(&self, message: *mut sv::IMessage) -> sb::tresult {
            // SAFETY: `message` is a live IMessage for the call (test provides it).
            let id = unsafe { ComRef::from_raw(message) }
                .and_then(|m| unsafe { std::ffi::CStr::from_ptr(m.getMessageID()) }.to_str().ok().map(str::to_string));
            self.got.lock().unwrap_or_else(PoisonError::into_inner).push(id.unwrap_or_default());
            sb::kResultOk
        }
    }

    /// An `IConnectionPoint` that answers every message with a second one, as a component
    /// replying to its controller does.
    #[derive(Default)]
    struct Replier {
        got: Mutex<Vec<String>>,
        reply_to: Mutex<Option<ComPtr<sv::IConnectionPoint>>>,
        reply: Mutex<Option<ComPtr<sv::IMessage>>>,
    }

    impl Class for Replier {
        type Interfaces = (sv::IConnectionPoint,);
    }

    impl IConnectionPointTrait for Replier {
        unsafe fn connect(&self, _other: *mut sv::IConnectionPoint) -> sb::tresult {
            sb::kResultOk
        }
        unsafe fn disconnect(&self, _other: *mut sv::IConnectionPoint) -> sb::tresult {
            sb::kResultOk
        }
        unsafe fn notify(&self, message: *mut sv::IMessage) -> sb::tresult {
            // SAFETY: `message` is a live IMessage for the call (test provides it).
            let id = unsafe { ComRef::from_raw(message) }
                .and_then(|m| unsafe { std::ffi::CStr::from_ptr(m.getMessageID()) }.to_str().ok().map(str::to_string));
            self.got.lock().unwrap_or_else(PoisonError::into_inner).push(id.unwrap_or_default());
            let to = self.reply_to.lock().unwrap_or_else(PoisonError::into_inner).clone();
            let reply = self.reply.lock().unwrap_or_else(PoisonError::into_inner).clone();
            if let (Some(to), Some(reply)) = (to, reply) {
                // SAFETY: both connection points and the message live for the rest of the test.
                unsafe { to.notify(reply.as_ptr()) };
            }
            sb::kResultOk
        }
    }

    #[test]
    fn connection_proxies_deliver_on_the_main_thread() {
        use host::ConnProxy;
        // A notify through the proxy must not reach the peer on the caller's thread — that is
        // what pinned NI plugins' database work onto the audio thread (#1358).
        let proxy = ComWrapper::new(ConnProxy::default());
        let peer = ComWrapper::new(Recorder::default());
        let host = ComWrapper::new(HostContext::default());
        let msg = create::<sv::IMessage>(&host, sv::IMessage::IID).expect("IMessage");
        // SAFETY: valid message; the id is a static C string.
        unsafe { msg.setMessageID(c"BrowserQuery".as_ptr()) };
        let p = proxy.as_com_ref::<sv::IConnectionPoint>().expect("proxy cp");
        let r = peer.as_com_ref::<sv::IConnectionPoint>().expect("peer cp");
        // SAFETY: both connection points are valid for the rest of the test.
        unsafe {
            assert_eq!(p.connect(r.as_ptr()), sb::kResultOk);
            assert_eq!(p.notify(msg.as_ptr()), sb::kResultOk);
        }
        assert!(peer.got.lock().unwrap_or_else(PoisonError::into_inner).is_empty(), "notify ran synchronously");
        proxy.deliver();
        assert_eq!(peer.got.lock().unwrap_or_else(PoisonError::into_inner).as_slice(), ["BrowserQuery"]);
        // SAFETY: as above.
        unsafe { p.disconnect(r.as_ptr()) };
    }

    #[test]
    fn a_component_reply_is_carried_back_in_the_same_delivery_round() {
        use host::ConnProxy;
        // `deliver_conn` drains controller-bound messages, then component-bound ones, then the
        // controller-bound side once more: an answer posted while the component is delivered must
        // not wait a frame (or disappear after an offline render's final block).
        let (to_ctrl, to_comp) = (ComWrapper::new(ConnProxy::default()), ComWrapper::new(ConnProxy::default()));
        let (ctrl, comp) = (ComWrapper::new(Recorder::default()), ComWrapper::new(Replier::default()));
        let host = ComWrapper::new(HostContext::default());
        let query = create::<sv::IMessage>(&host, sv::IMessage::IID).expect("query");
        let answer = create::<sv::IMessage>(&host, sv::IMessage::IID).expect("answer");
        // SAFETY: valid messages; the ids are static C strings.
        unsafe {
            query.setMessageID(c"Query".as_ptr());
            answer.setMessageID(c"Answer".as_ptr());
        }
        let (ptc, ppc) =
            (to_ctrl.as_com_ref::<sv::IConnectionPoint>().expect("to ctrl"), to_comp.as_com_ref::<sv::IConnectionPoint>().expect("to comp"));
        let (rc, rp) = (ctrl.as_com_ref::<sv::IConnectionPoint>().expect("ctrl"), comp.as_com_ref::<sv::IConnectionPoint>().expect("comp"));
        // SAFETY: every endpoint lives for the rest of the test.
        unsafe {
            assert_eq!(ptc.connect(rc.as_ptr()), sb::kResultOk);
            assert_eq!(ppc.connect(rp.as_ptr()), sb::kResultOk);
        }
        *comp.reply_to.lock().unwrap_or_else(PoisonError::into_inner) = to_ctrl.to_com_ptr::<sv::IConnectionPoint>();
        *comp.reply.lock().unwrap_or_else(PoisonError::into_inner) = Some(answer);
        // SAFETY: `query` stays alive for the test; `notify` is the interface under test.
        assert_eq!(unsafe { ppc.notify(query.as_ptr()) }, sb::kResultOk);
        editor::EditorLink::deliver_conn_pair(&to_ctrl, &to_comp);
        assert_eq!(comp.got.lock().unwrap_or_else(PoisonError::into_inner).as_slice(), ["Query"]);
        assert_eq!(ctrl.got.lock().unwrap_or_else(PoisonError::into_inner).as_slice(), ["Answer"]);
        // SAFETY: as above.
        unsafe {
            ptc.disconnect(rc.as_ptr());
            ppc.disconnect(rp.as_ptr());
        }
    }

    #[test]
    fn a_full_connection_queue_fails_instead_of_dropping() {
        use host::{CONN_CAP, ConnProxy};
        // The bound protects the audio path; a message the sender believes delivered is worse
        // than a failure it can see.
        let proxy = ComWrapper::new(ConnProxy::default());
        let host = ComWrapper::new(HostContext::default());
        let msg = create::<sv::IMessage>(&host, sv::IMessage::IID).expect("IMessage");
        // SAFETY: valid message; the id is a static C string.
        unsafe { msg.setMessageID(c"x".as_ptr()) };
        let p = proxy.as_com_ref::<sv::IConnectionPoint>().expect("proxy cp");
        // SAFETY: `msg` stays alive for the test; `notify` is the interface under test.
        unsafe {
            for _ in 0..CONN_CAP {
                assert_eq!(p.notify(msg.as_ptr()), sb::kResultOk);
            }
            assert_eq!(p.notify(msg.as_ptr()), sb::kOutOfMemory);
        }
    }

    #[test]
    fn param_queue_cap_holds_max_params() {
        let pc = ParamChanges::new(PARAM_QUEUE_CAP, 1);
        for id in 0..MAX_PARAMS as u32 {
            pc.set(id, 0, f64::from(id) / f64::from(MAX_PARAMS), 0);
        }
        // SAFETY: test calls through our own implementation.
        unsafe {
            assert_eq!(pc.getParameterCount(), MAX_PARAMS);
            let last = pc.queues[(MAX_PARAMS - 1) as usize].as_com_ref::<sv::IParamValueQueue>().unwrap();
            assert_eq!(last.getParameterId(), (MAX_PARAMS - 1) as u32);
        }
    }
}
