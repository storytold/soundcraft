//! Keeps an X11 error made by a plugin from closing Orion-Studio.
//!
//! Xlib has one error handler for the whole process, and the window library (winit) sets it. A plugin draws its own
//! window over a connection of its own, so its errors arrive there too. winit remembers the last error and takes it
//! for the result of its own next request, some of which it expects to succeed: a plugin's failed drawing then ended
//! the app when a window lost the keyboard focus.

use std::sync::atomic::{AtomicBool, Ordering};
use winit::platform::x11::register_xlib_error_hook;
use winit::raw_window_handle::{HasDisplayHandle, RawDisplayHandle};

/// Marks the errors of every X11 connection but `app`'s as handled, for the rest of the run, and logs the first. Does
/// nothing when the app isn't an X11 one.
pub fn ignore_other_connections(app: &impl HasDisplayHandle) {
    let Ok(RawDisplayHandle::Xlib(handle)) = app.display_handle().map(|h| h.as_raw()) else { return };
    let Some(ours) = handle.display.map(|d| d.as_ptr().addr()) else { return };
    let logged = AtomicBool::new(false);
    register_xlib_error_hook(Box::new(move |display, _| {
        let theirs = display.addr() != ours;
        if theirs && !logged.swap(true, Ordering::Relaxed) {
            log::warn!("X11 error on a connection that isn't Orion-Studio's own, probably a plugin's window; more of them won't be logged");
        }
        theirs
    }));
}
