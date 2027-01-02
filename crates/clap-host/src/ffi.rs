//! The FFI boundary: the only module in SoundCraft allowed to use `unsafe`.
//!
//! It loads CLAP binaries (`libloading`), calls the plugin entry/factory/plugin vtables
//! (`clap-sys` raw bindings) and implements the host callbacks. Everything it exposes to the rest
//! of the crate is a safe API returning `Result`.
//!
//! Soundness rests on the CLAP contract (the plugin honours the vtable signatures and the
//! documented pointer lifetimes). A plugin that violates it (e.g. dereferences garbage) can still
//! crash the process: hosting in-process can't prevent that. What this module guarantees is that
//! *SoundCraft* never hands the plugin dangling or mis-sized pointers, never calls a missing
//! (null) function pointer, and never reads plugin strings beyond their bounds.

use crate::{ClapError, scan};
use clap_sys::audio_buffer::clap_audio_buffer;
use clap_sys::entry::clap_plugin_entry;
use clap_sys::events::{
    CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_DONT_RECORD, CLAP_EVENT_MIDI, CLAP_EVENT_MIDI_SYSEX, CLAP_EVENT_NOTE_OFF, CLAP_EVENT_NOTE_ON,
    CLAP_EVENT_PARAM_GESTURE_BEGIN, CLAP_EVENT_PARAM_GESTURE_END, CLAP_EVENT_PARAM_VALUE, CLAP_EVENT_TRANSPORT, CLAP_TRANSPORT_HAS_BEATS_TIMELINE,
    CLAP_TRANSPORT_HAS_SECONDS_TIMELINE, CLAP_TRANSPORT_HAS_TEMPO, CLAP_TRANSPORT_HAS_TIME_SIGNATURE, CLAP_TRANSPORT_IS_PLAYING,
    CLAP_TRANSPORT_IS_RECORDING, clap_event_header, clap_event_midi, clap_event_midi_sysex, clap_event_note, clap_event_param_gesture,
    clap_event_param_value, clap_event_transport, clap_input_events, clap_output_events,
};
use clap_sys::ext::audio_ports::{CLAP_AUDIO_PORT_IS_MAIN, CLAP_EXT_AUDIO_PORTS, clap_audio_port_info, clap_plugin_audio_ports};
use clap_sys::ext::gui::{CLAP_EXT_GUI, clap_host_gui, clap_plugin_gui, clap_window};
use clap_sys::ext::latency::{CLAP_EXT_LATENCY, clap_host_latency, clap_plugin_latency};
use clap_sys::ext::log::{CLAP_EXT_LOG, CLAP_LOG_ERROR, CLAP_LOG_FATAL, CLAP_LOG_WARNING, clap_host_log, clap_log_severity};
use clap_sys::ext::note_ports::{CLAP_EXT_NOTE_PORTS, clap_note_port_info, clap_plugin_note_ports};
use clap_sys::ext::params::{
    CLAP_EXT_PARAMS, CLAP_PARAM_RESCAN_VALUES, clap_host_params, clap_param_clear_flags, clap_param_info, clap_param_rescan_flags, clap_plugin_params,
};
use clap_sys::ext::render::{CLAP_EXT_RENDER, CLAP_RENDER_OFFLINE, CLAP_RENDER_REALTIME, clap_plugin_render};
use clap_sys::ext::state::{CLAP_EXT_STATE, clap_host_state, clap_plugin_state};
use clap_sys::ext::track_info::{
    CLAP_EXT_TRACK_INFO, CLAP_EXT_TRACK_INFO_COMPAT, CLAP_TRACK_INFO_HAS_TRACK_NAME, clap_host_track_info, clap_plugin_track_info, clap_track_info,
};
#[cfg(all(unix, not(target_os = "macos")))]
use clap_sys::ext::{
    posix_fd_support::{CLAP_EXT_POSIX_FD_SUPPORT, clap_host_posix_fd_support, clap_plugin_posix_fd_support},
    timer_support::{CLAP_EXT_TIMER_SUPPORT, clap_host_timer_support, clap_plugin_timer_support},
};
use clap_sys::factory::plugin_factory::{CLAP_PLUGIN_FACTORY_ID, clap_plugin_factory};
use clap_sys::fixedpoint::{CLAP_BEATTIME_FACTOR, CLAP_SECTIME_FACTOR};
use clap_sys::host::clap_host;
use clap_sys::id::clap_id;
use clap_sys::plugin::clap_plugin;
use clap_sys::process::{CLAP_PROCESS_ERROR, clap_process};
use clap_sys::stream::{clap_istream, clap_ostream};
use clap_sys::version::{CLAP_VERSION, clap_version_is_compatible};
use soundcraft_dsp::Transport;
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_void};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};

mod activation;
mod bundle;
mod events;
mod gui;
pub(crate) use gui::on_main_thread;
pub(crate) use hostwin::mouse_down;
mod host;
mod instance;
/// The timers and descriptors a plugin registered through `clap.timer-support` and
/// `clap.posix-fd-support`. X11 editors have no event loop of their own: they register their
/// display connection's descriptor and their repaint timers, and the host calls them back on the
/// main thread. SoundCraft does that from the editor's `idle`, once per UI frame (the UI repaints
/// at least every 30 ms while an editor is open).
#[cfg(all(unix, not(target_os = "macos")))]
mod run_loop;
/// Negotiates embedded editors' host-window resizes with the plugin.
mod sizer;

pub(crate) use bundle::Bundle;
#[cfg(test)]
use events::transport_event;
pub(crate) use events::{Event, HostSet, Report};
pub(crate) use gui::GuiLink;
pub(crate) use instance::{Hosted, Instance, NotePort, PortBuffers, PortInfo, ProcessInput, RawParam, release_dropped};

/// Most plugins one factory may report (hostile-input cap).
const MAX_PLUGINS_PER_FACTORY: u32 = 1024;
/// Most parameters read from one plugin.
pub(crate) const MAX_PARAMS: u32 = 4096;
/// Most audio ports per direction we provide buffers for.
pub(crate) const MAX_PORTS: u32 = 64;
/// Most channels per audio port.
pub(crate) const MAX_PORT_CHANNELS: u32 = 64;
/// Most feature strings read from a descriptor.
const MAX_FEATURES: usize = 64;
/// Capacity of the per-block event list (preallocated: `process` never allocates).
// A seek can restore 16 channels of CCs, bend, pressure, program and bank state
// before current-block events arrive. Leave space for that chase and note-offs.
pub(crate) const EVENT_CAP: usize = 8192;
/// Largest plugin state we accept from `clap_plugin_state.save` (hostile-input cap).
pub(crate) const MAX_STATE_BYTES: usize = 64 << 20;
/// Most editor parameter edits buffered between two UI frames: up to `VALUE_CAP` values, and the begins and ends of
/// gestures in room of their own.
const EDIT_CAP: usize = events::VALUE_CAP + events::GESTURE_CAP;

// ---- plugin strings ------------------------------------------------------------------------

/// Reads a NUL-terminated plugin string (`None` for null).
///
/// SAFETY contract for callers: `p` is null or points to a NUL-terminated string that stays valid
/// for the duration of the call (CLAP guarantees this for descriptor fields).
unsafe fn read_cstr(p: *const c_char) -> Option<String> {
    if p.is_null() {
        return None;
    }
    // SAFETY: non-null and NUL-terminated per this function's contract.
    Some(unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned())
}

/// Reads a fixed-size `char[N]` name buffer, stopping at the first NUL or the end of the array.
/// `c_char` is `i8` on x86 and `u8` on ARM/RISC-V Linux; the byte reinterpretation is the same for both.
fn read_name(buf: &[c_char]) -> String {
    let bytes: Vec<u8> = buf.iter().take_while(|c| **c != 0).map(|c| u8::from_ne_bytes(c.to_ne_bytes())).collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Writes `s` into a fixed-size `char[N]` name buffer as UTF-8, cut on a character boundary to
/// leave room for the NUL it always ends with. NULs in `s` are left out: the name would end there.
fn write_name(s: &str, dst: &mut [c_char]) {
    let Some(room) = dst.len().checked_sub(1) else { return };
    let s = s.replace('\0', "");
    let text = &s[..s.floor_char_boundary(room)];
    for (d, b) in dst.iter_mut().zip(text.bytes().chain(Some(0))) {
        *d = c_char::from_ne_bytes([b]);
    }
}

// ---- host window for embedded editors ------------------------------------------------------

/// The Windows host window for embedded editors: a top-level window owned by the app's active
/// window (no taskbar button) whose client area is the plugin's parent `HWND`. Closing it only
/// hides it; the editor link notices in `idle`, destroys the plugin's GUI, then the window.
/// Messages are dispatched by the app's own event loop on the main thread.
#[cfg(windows)]
#[path = "ffi/hostwin/windows.rs"]
mod hostwin;

/// The X11 host window for embedded editors (Linux and the BSDs): a top-level window on our own
/// connection to the X server (XWayland on Wayland desktops) that the plugin parents its GUI in.
/// The close button only hides it (`WM_DELETE_WINDOW`); the editor link notices in `idle`,
/// destroys the plugin's GUI, then the window. Our connection's events are read whenever a
/// window's visibility is asked, which the UI does every frame while an editor is open.
#[cfg(all(unix, not(target_os = "macos")))]
#[path = "ffi/hostwin/x11.rs"]
mod hostwin;

/// The macOS host window for embedded editors: a floating, transient `NSWindow` whose content view
/// is the `NSView` the plugin adds its GUI's view to. Closing it only orders it out; the editor
/// link notices in `idle`, destroys the GUI, then closes the window. Modelled on the VST3 host's
/// window (same behaviour, `GuiSizer` in place of its `ViewSizer`).
#[cfg(target_os = "macos")]
#[path = "ffi/hostwin/macos.rs"]
mod hostwin;

/// Other platforms: embedded editors are not hosted (floating ones still are).
#[cfg(not(any(windows, target_os = "macos", all(unix, not(target_os = "macos")))))]
#[path = "ffi/hostwin/other.rs"]
mod hostwin;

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

    #[test]
    fn the_transport_reaches_clap_in_fixed_point() {
        let t = Transport {
            playing: true,
            tempo: 90.0,
            numerator: 3,
            denominator: 4,
            samples: 96_000,
            seconds: 2.0,
            quarters: 3.5,
            bar_start: 3.0,
            bar: 1,
            ..Transport::default()
        };
        let e = transport_event(&t);
        assert_eq!((e.header.type_, e.header.size as usize), (CLAP_EVENT_TRANSPORT, size_of::<clap_event_transport>()));
        assert_eq!(e.flags & CLAP_TRANSPORT_IS_PLAYING, CLAP_TRANSPORT_IS_PLAYING);
        assert_eq!(e.flags & CLAP_TRANSPORT_IS_RECORDING, 0);
        assert_eq!((e.song_pos_beats, e.bar_start), (7 * CLAP_BEATTIME_FACTOR / 2, 3 * CLAP_BEATTIME_FACTOR));
        assert_eq!(e.song_pos_seconds, 2 * CLAP_SECTIME_FACTOR);
        assert_eq!((e.tempo, e.bar_number, e.tsig_num, e.tsig_denom), (90.0, 1, 3, 4));
        let nan = transport_event(&Transport { quarters: f64::NAN, ..t });
        assert_eq!(nan.song_pos_beats, 0);
    }

    /// A value the plugin reported while the UI was reading the queue is not lost.
    #[test]
    fn a_report_made_while_the_queue_is_read_is_published_later() {
        let queue = Mutex::new(Vec::with_capacity(4));
        let mut reported = vec![Report::Value(7, 0.5)];
        let reading = queue.lock().unwrap();
        instance::publish_edits(&mut reported, &queue);
        drop(reading);
        reported.push(Report::Value(7, 0.75));
        instance::publish_edits(&mut reported, &queue);
        assert_eq!(*queue.lock().unwrap(), [Report::Value(7, 0.5), Report::Value(7, 0.75)], "both, in the order reported");
        assert!(reported.is_empty());
    }
}
