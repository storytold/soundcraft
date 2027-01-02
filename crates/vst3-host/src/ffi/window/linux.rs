//! Linux editor windows: a Wayland window (VST3 3.8, `kPlatformTypeWaylandSurfaceID`) or an X11
//! window (`kPlatformTypeX11EmbedWindowID`, through XWayland on Wayland desktops), whichever the
//! view supports, in the order [`platform_types`] gives.

use super::{wayland, x11};
use std::ffi::{CStr, c_void};
use std::sync::Arc;

pub use wayland::{Key, Objects, Parent};
pub use x11::{PLATFORM_TYPE, capture, mouse_down, offer_size, on_main_thread};

/// The Wayland window type.
pub const WAYLAND_TYPE: &CStr = c"WaylandSurfaceID";

/// The window types a view supports (`supports`), most preferred first. The compositor is only
/// asked about title bars when the view supports both types, so a view without Wayland never
/// waits on it.
pub fn platform_types(supports: impl Fn(&CStr) -> bool) -> Vec<&'static CStr> {
    ordered(supports, wayland::offers_title_bars)
}

/// The window types a view supports, without asking the compositor anything (for a probe that
/// opens no window: a compositor that doesn't answer must not turn Wayland off for later editors).
pub fn supported_types(supports: impl Fn(&CStr) -> bool) -> Vec<&'static CStr> {
    ordered(supports, || false)
}

/// Wayland first only where the compositor draws title bars: without one (GNOME) the window can't
/// be moved or closed by its frame, so a view that also supports X11 gets an X11 window, which
/// has one. A view that supports only Wayland still gets a Wayland window, bare or not.
fn ordered(supports: impl Fn(&CStr) -> bool, wayland_title_bars: impl FnOnce() -> bool) -> Vec<&'static CStr> {
    let x11: Vec<_> = PLATFORM_TYPE.into_iter().filter(|&p| supports(p)).collect();
    if !supports(WAYLAND_TYPE) {
        return x11;
    }
    let wayland = std::iter::once(WAYLAND_TYPE);
    if x11.is_empty() || wayland_title_bars() { wayland.chain(x11).collect() } else { x11.into_iter().chain(wayland).collect() }
}

/// Whether a view attached with `platform` goes into a Wayland window.
pub fn is_wayland(platform: &CStr) -> bool {
    platform == WAYLAND_TYPE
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

    /// A Wayland window, for views attached with [`WAYLAND_TYPE`]. With `needs_title_bar` (the
    /// view can also use X11), an error where the compositor gives the window none.
    pub fn wayland(title: &str, w: f64, h: f64, needs_title_bar: bool) -> Result<HostWindow, String> {
        wayland::HostWindow::new(title, w, h, needs_title_bar).map(|w| HostWindow::Wayland(Box::new(w)))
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

    pub fn set_title(&self, title: &str) {
        match self {
            HostWindow::X11(w) => w.set_title(title),
            HostWindow::Wayland(w) => w.set_title(title),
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

    /// A Wayland window can't go inside another client's.
    pub fn dock(&self, dock: &soundcraft_dsp::Dock) -> bool {
        match self {
            HostWindow::X11(w) => w.dock(dock),
            HostWindow::Wayland(_) => false,
        }
    }

    pub fn docked(&self) -> Option<(u32, u32)> {
        match self {
            HostWindow::X11(w) => w.docked(),
            HostWindow::Wayland(_) => None,
        }
    }

    pub fn undock(&self) {
        if let HostWindow::X11(w) = self {
            w.undock();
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

/// Regular service (#1447): only Windows starves editor timers and paints while repaints run.
pub fn service(window: *mut c_void) {
    x11::service(window);
}

/// The connection handed to plugins (`IWaylandHost::openWaylandConnection`); null without a
/// compositor.
pub fn wayland_display() -> *mut c_void {
    wayland::display()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wayland_probe_and_window_selection_agree_by_name() {
        // A plug-in knows the platform name, not the address of the host's string.
        let name = c"WaylandSurfaceID".to_owned();
        let types = supported_types(|p| p == name.as_c_str());
        assert_eq!(types, [name.as_c_str()]);
        assert!(is_wayland(&name));
        assert!(!is_wayland(PLATFORM_TYPE.unwrap()));
    }

    /// Without title bars from the compositor, a view that supports both window types gets X11
    /// first; with them, Wayland. The compositor is asked only for such a view.
    #[test]
    fn x11_comes_first_where_wayland_windows_get_no_title_bar() {
        let x11 = PLATFORM_TYPE.unwrap();
        let at = |list: &[&CStr], p: &CStr| list.iter().position(|&q| q == p);
        for bars in [false, true] {
            let list = ordered(|_| true, || bars);
            let (wl, x) = (at(&list, WAYLAND_TYPE), at(&list, x11));
            assert!(wl.is_some() && x.is_some(), "both types are offered");
            assert_eq!(wl < x, bars, "Wayland comes first exactly when it has title bars");
        }
        let asked = std::cell::Cell::new(false);
        let bars = || {
            asked.set(true);
            true
        };
        assert_eq!(ordered(|p| p == x11, bars), [x11], "an X11-only view gets X11");
        assert_eq!(ordered(|p| p == WAYLAND_TYPE, bars), [WAYLAND_TYPE], "a Wayland-only view gets Wayland");
        assert!(!asked.get(), "the compositor isn't asked for a view that supports one type");
    }
}
