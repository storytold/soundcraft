//! Linux editor windows: a Wayland window (VST3 3.8, `kPlatformTypeWaylandSurfaceID`) for views
//! that support it while a Wayland compositor runs, else an X11 window
//! (`kPlatformTypeX11EmbedWindowID`, through XWayland on Wayland desktops).

use super::{wayland, x11};
use std::ffi::{CStr, c_char, c_void};

pub use wayland::{Key, Parent};
pub use x11::{PLATFORM_TYPE, on_main_thread};

/// The window type preferred over [`PLATFORM_TYPE`] when the view supports it.
pub const WAYLAND_TYPE: *const c_char = vst3::Steinberg::kPlatformTypeWaylandSurfaceID;

/// Whether a view attached with `platform` goes into a Wayland window.
pub fn is_wayland(platform: *const c_char) -> bool {
    // SAFETY: platform types are the static NUL-terminated strings above (or null, handled).
    !platform.is_null() && unsafe { CStr::from_ptr(platform) } == c"WaylandSurfaceID"
}

pub enum HostWindow {
    X11(x11::HostWindow),
    Wayland(Box<wayland::HostWindow>),
}

impl HostWindow {
    /// An X11 window, for views attached with [`PLATFORM_TYPE`].
    pub fn new(title: &str, w: f64, h: f64) -> Result<HostWindow, String> {
        x11::HostWindow::new(title, w, h).map(HostWindow::X11)
    }

    /// A Wayland window, for views attached with [`WAYLAND_TYPE`].
    pub fn wayland(title: &str, w: f64, h: f64) -> Result<HostWindow, String> {
        wayland::HostWindow::new(title, w, h).map(|w| HostWindow::Wayland(Box::new(w)))
    }

    /// The X11 window id (for the plug frame's resizes); null for a Wayland window, whose resizes
    /// the editor link applies on its next `idle`.
    pub fn raw(&self) -> *mut c_void {
        match self {
            HostWindow::X11(w) => w.raw(),
            HostWindow::Wayland(_) => std::ptr::null_mut(),
        }
    }

    /// What the view is attached to: the X11 window id, or the Wayland window's `wl_surface`.
    pub fn parent(&self) -> *mut c_void {
        match self {
            HostWindow::X11(w) => w.parent(),
            HostWindow::Wayland(w) => w.parent(),
        }
    }

    /// The Wayland window's objects, for the view's `IWaylandFrame` (`None` on X11).
    pub fn wayland_objects(&self) -> Option<Parent> {
        match self {
            HostWindow::X11(_) => None,
            HostWindow::Wayland(w) => Some(w.objects()),
        }
    }

    pub fn raise(&self) {
        match self {
            HostWindow::X11(w) => w.raise(),
            HostWindow::Wayland(w) => w.raise(),
        }
    }

    /// Per-frame service (#1447): only Windows starves editor timers/paints while repaints run.
    pub fn service(&self) {
        if let HostWindow::X11(w) = self {
            w.service();
        }
    }

    pub fn is_visible(&self) -> bool {
        match self {
            HostWindow::X11(w) => w.is_visible(),
            HostWindow::Wayland(w) => w.is_visible(),
        }
    }

    /// Resizes a Wayland window (X11 windows are resized by the frame, through [`resize`]).
    pub fn resize(&self, w: f64, h: f64) {
        if let HostWindow::Wayland(win) = self {
            win.resize(w, h);
        }
    }

    /// Commits a Wayland window, placing the plugin's subsurface (no-op on X11).
    pub fn commit(&self) {
        if let HostWindow::Wayland(w) = self {
            w.commit();
        }
    }

    /// Keys typed in a Wayland window, for the view (X11 views read their own).
    pub fn take_keys(&self) -> Vec<Key> {
        match self {
            HostWindow::X11(_) => Vec::new(),
            HostWindow::Wayland(w) => w.take_keys(),
        }
    }

    pub fn close(self) {
        match self {
            HostWindow::X11(w) => w.close(),
            HostWindow::Wayland(w) => (*w).close(),
        }
    }
}

/// Resizes an X11 host window (`window` from [`HostWindow::raw`]; null is ignored).
pub fn resize(window: *mut c_void, w: f64, h: f64) {
    x11::resize(window, w, h);
}

/// The connection handed to plugins (`IWaylandHost::openWaylandConnection`); null without a
/// compositor.
pub fn wayland_display() -> *mut c_void {
    wayland::display()
}
