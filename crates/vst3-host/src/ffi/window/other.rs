use std::ffi::{c_char, c_void};

pub const PLATFORM_TYPE: Option<*const c_char> = None;

/// The thread the host registered as its UI thread. A thread name is not identity: any worker
/// can be called "main", while plugin callbacks documented as UI-thread calls must not follow it.
pub fn on_main_thread() -> bool {
    super::on_registered_ui_thread()
}

/// Whether a mouse button is down. Not known here, so a control held without moving it counts as
/// nobody's (see `soundcraft_dsp::GestureTracker::begin`).
pub fn mouse_down() -> bool {
    false
}

pub struct HostWindow;

impl HostWindow {
    pub fn new(_title: &str, _w: f64, _h: f64) -> Result<HostWindow, String> {
        Err("VST3 editors are not hosted on this platform yet".into())
    }
    pub fn raw(&self) -> *mut c_void {
        std::ptr::null_mut()
    }
    pub fn set_sizer(&mut self, _sizer: &std::sync::Arc<super::sizer::ViewSizer>) {}
    pub fn set_resizable(&self, _resizable: bool) {}
    pub fn parent(&self) -> *mut c_void {
        std::ptr::null_mut()
    }
    pub fn raise(&self) {}
    pub fn set_title(&self, _title: &str) {}
    pub fn set_aside(&self, _aside: bool) {}

    pub fn is_open(&self) -> bool {
        false
    }
    /// Only Windows and X11 put one window inside another here.
    pub fn dock(&self, _dock: &soundcraft_dsp::Dock) -> bool {
        false
    }
    pub fn docked(&self) -> Option<(u32, u32)> {
        None
    }
    pub fn undock(&self) {}

    pub fn close(self) {}
}

/// User resizes aren't negotiated on this system yet (see `set_resizable`).
pub fn offer_size(_window: *mut c_void, _w: f64, _h: f64) {}

/// Per-frame service (#1447): only Windows starves editor timers/paints while repaints run.
pub fn service(_window: *mut c_void) {}

pub fn resize(_window: *mut c_void, _w: f64, _h: f64) {}

/// Capturing a host window (`window` from [`HostWindow::raw`]) isn't built on this system yet
/// (see `PluginEditor::capture`).
pub fn capture(_window: *mut c_void) -> Result<(u32, u32, Vec<u8>), String> {
    Err(soundcraft_dsp::CAPTURE_UNSUPPORTED.into())
}
