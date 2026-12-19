use std::ffi::{c_char, c_void};

pub const PLATFORM_TYPE: Option<*const c_char> = None;

pub fn on_main_thread() -> bool {
    true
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
    /// Per-frame service (#1447): only Windows starves editor timers/paints while repaints run.
    pub fn service(&self) {}

    pub fn is_visible(&self) -> bool {
        false
    }
    pub fn close(self) {}
}

pub fn resize(_window: *mut c_void, _w: f64, _h: f64) {}

/// Capturing a host window (`window` from [`HostWindow::raw`]) isn't built on this system yet
/// (see `PluginEditor::capture`).
pub fn capture(_window: *mut c_void) -> Result<(u32, u32, Vec<u8>), String> {
    Err(soundcraft_dsp::CAPTURE_UNSUPPORTED.into())
}
