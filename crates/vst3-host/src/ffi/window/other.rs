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
    pub fn parent(&self) -> *mut c_void {
        std::ptr::null_mut()
    }
    pub fn raise(&self) {}
    pub fn is_visible(&self) -> bool {
        false
    }
    pub fn close(self) {}
}

/// The largest client area a new window should get (no host windows on this platform).
pub fn fit_client(w: f64, h: f64) -> (f64, f64) {
    (w, h)
}

/// Like [`fit_client`] (no host windows on this platform).
pub fn fit_client_at(_window: *mut c_void, w: f64, h: f64) -> (f64, f64) {
    (w, h)
}

/// A host window's position and client size (no host windows on this platform).
pub fn bounds(_window: *mut c_void) -> Option<(i32, i32, f64, f64)> {
    None
}

pub fn resize(_window: *mut c_void, w: f64, h: f64) -> (f64, f64) {
    (w, h)
}

/// Puts a host window back where [`bounds`] found it (no host windows on this platform).
pub fn resize_at(_window: *mut c_void, _x: i32, _y: i32, w: f64, h: f64) -> (f64, f64) {
    (w, h)
}
