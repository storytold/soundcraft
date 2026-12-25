//! Linux editor windows: a Wayland window (VST3 3.8, `kPlatformTypeWaylandSurfaceID`) or an X11
//! window (`kPlatformTypeX11EmbedWindowID`, through XWayland on Wayland desktops), whichever the
//! view supports, in the order [`platform_types`] gives.

use super::{wayland, x11};
use std::ffi::{CStr, c_char, c_void};
use std::sync::Arc;

pub use wayland::{Key, Objects, Parent};
pub use x11::{PLATFORM_TYPE, on_main_thread};

/// The Wayland window type.
pub const WAYLAND_TYPE: *const c_char = vst3::Steinberg::kPlatformTypeWaylandSurfaceID;

/// The window types offered to a view, most preferred first.
pub fn platform_types() -> Vec<*const c_char> {
    ordered(wayland::offers_title_bars())
}

/// Wayland first only where the compositor draws title bars: without one (GNOME) the window can't
/// be moved or closed by its frame, so a view that also supports X11 gets an X11 window, which
/// has one. A view that supports only Wayland still gets a Wayland window, bare or not.
fn ordered(wayland_title_bars: bool) -> Vec<*const c_char> {
    let x11 = PLATFORM_TYPE.into_iter();
    if wayland_title_bars { std::iter::once(WAYLAND_TYPE).chain(x11).collect() } else { x11.chain(std::iter::once(WAYLAND_TYPE)).collect() }
}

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

    /// The X11 window id (for the plug frame's resizes); null for a Wayland window, which the
    /// frame resizes through its [`HostWindow::wayland_parent`].
    pub fn raw(&self) -> *mut c_void {
        match self {
            HostWindow::X11(w) => w.raw(),
            HostWindow::Wayland(_) => std::ptr::null_mut(),
        }
    }

    /// Neither window negotiates user resizes yet: both keep the plugin's size.
    pub fn set_sizer(&mut self, sizer: &Arc<super::sizer::ViewSizer>) {
        if let HostWindow::X11(w) = self {
            w.set_sizer(sizer);
        }
    }

    pub fn set_resizable(&self, resizable: bool) {
        if let HostWindow::X11(w) = self {
            w.set_resizable(resizable);
        }
    }

    /// What the view is attached to: the X11 window id, or the Wayland window's `wl_surface`.
    pub fn parent(&self) -> *mut c_void {
        match self {
            HostWindow::X11(w) => w.parent(),
            HostWindow::Wayland(w) => w.parent(),
        }
    }

    /// The Wayland window, for the view's `IWaylandFrame` and resizes (`None` on X11).
    pub fn wayland_parent(&self) -> Option<Arc<dyn Parent>> {
        match self {
            HostWindow::X11(_) => None,
            HostWindow::Wayland(w) => Some(w.handle()),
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

    /// A Wayland client can't put its window behind another, so a Wayland window stays as it is.
    pub fn set_aside(&self, aside: bool) {
        if let HostWindow::X11(w) = self {
            w.set_aside(aside);
        }
    }

    pub fn is_open(&self) -> bool {
        match self {
            HostWindow::X11(w) => w.is_open(),
            HostWindow::Wayland(w) => w.is_open(),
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Without title bars from the compositor, a view that supports both window types gets X11;
    /// with them, Wayland. Either way both are offered, so a view supporting one still opens.
    #[test]
    fn x11_comes_first_where_wayland_windows_get_no_title_bar() {
        let at = |list: &[*const c_char], p: *const c_char| list.iter().position(|&q| q == p);
        for bars in [false, true] {
            let list = ordered(bars);
            let (wl, x) = (at(&list, WAYLAND_TYPE), at(&list, PLATFORM_TYPE.unwrap()));
            assert!(wl.is_some() && x.is_some(), "both types are offered");
            assert_eq!(wl < x, bars, "Wayland comes first exactly when it has title bars");
        }
    }
}
