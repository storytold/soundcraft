use clap_sys::ext::gui::clap_window_handle;
use std::ffi::c_void;

pub const SUPPORTED: bool = false;

pub struct HostWindow;

impl HostWindow {
    pub fn new(_title: &str, _w: f64, _h: f64) -> Result<HostWindow, String> {
        Err("embedded plugin editors are not hosted on this platform".into())
    }
    pub fn raw(&self) -> *mut c_void {
        std::ptr::null_mut()
    }
    pub fn handle(&self) -> clap_window_handle {
        clap_window_handle { ptr: std::ptr::null_mut() }
    }
    pub fn set_sizer(&mut self, _sizer: &std::sync::Arc<super::sizer::GuiSizer>) {}
    pub fn set_resizable(&self, _resizable: bool) {}
    pub fn raise(&self) {}
    /// Per-frame service (#1447): only Windows starves editor timers/paints while repaints run.
    pub fn service(&self) {}

    pub fn set_aside(&self, _aside: bool) {}

    pub fn is_visible(&self) -> bool {
        false
    }
    /// The main thread can't be reached from another thread here.
    pub fn poster(&self) -> Option<Poster> {
        None
    }
    pub fn close(self) {}
}

pub fn resize(_window: *mut c_void, _w: f64, _h: f64) {}

/// Work for the main thread (never posted here).
pub type MainJob = Box<dyn FnOnce() + Send>;

/// Never made here: see [`HostWindow::poster`].
pub enum Poster {}

impl Poster {
    pub fn post(self, _job: MainJob) -> Result<(), MainJob> {
        match self {}
    }
}

/// Reaches the main thread with no host window to go through (never here).
pub fn main_poster() -> Option<Poster> {
    None
}
