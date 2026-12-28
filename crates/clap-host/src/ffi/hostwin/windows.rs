#[cfg(test)]
use super::sizer::SizeTarget;
use super::sizer::{GuiSizer, sizing_rect};
use clap_sys::ext::gui::clap_window_handle;
use std::ffi::c_void;
use std::sync::{Arc, OnceLock};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, MonitorFromWindow, RDW_ALLCHILDREN,
    RDW_UPDATENOW, RedrawWindow,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWL_EXSTYLE, GWL_STYLE,
    GWLP_USERDATA, GetClientRect, GetCursorPos, GetWindowLongPtrW, GetWindowRect, IDC_ARROW, IsWindow, IsWindowVisible, LoadCursorW, MSG, PM_REMOVE,
    PeekMessageW, PostQuitMessage, RegisterClassExW, SIZE_MINIMIZED, SW_HIDE, SW_SHOW, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, ShowWindow, WM_CLOSE, WM_NCDESTROY, WM_QUIT, WM_SIZE, WM_SIZING, WM_TIMER,
    WNDCLASSEXW, WS_CAPTION, WS_CLIPCHILDREN, WS_OVERLAPPED, WS_SYSMENU, WS_THICKFRAME,
};

pub const SUPPORTED: bool = true;

/// Rust names the process's first thread "main"; the app runs its UI (and message loop) there.
fn on_main_thread() -> bool {
    std::thread::current().name() == Some("main")
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().filter(|&c| c != 0).chain(Some(0)).collect()
}

const STYLE: u32 = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;

/// The sizer stored in the window's user data by `set_sizer` (one `Arc` reference, released
/// on `WM_NCDESTROY`), borrowed for one message.
fn window_sizer(hwnd: HWND) -> Option<Arc<GuiSizer>> {
    // SAFETY: `hwnd` is the window the procedure was called for; its user data is 0 or a
    // pointer from `Arc::into_raw`, kept alive until `WM_NCDESTROY` (the last message).
    let p = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const GuiSizer;
    if p.is_null() {
        return None;
    }
    // SAFETY: as above; this message takes a reference of its own, so the sizer outlives it
    // even when a plugin destroys the window from a nested event loop meanwhile.
    unsafe { Arc::increment_strong_count(p) };
    // SAFETY: balances the increment just made.
    Some(unsafe { Arc::from_raw(p) })
}

/// The window's frame (outer minus client size), measured: right at any monitor's DPI, unlike
/// `AdjustWindowRectEx` (system DPI). `None` when the window can't be measured.
fn frame_size(hwnd: HWND) -> Option<(i32, i32)> {
    let (mut w, mut c) = (RECT { left: 0, top: 0, right: 0, bottom: 0 }, RECT { left: 0, top: 0, right: 0, bottom: 0 });
    // SAFETY: a window of this thread (or a stale handle, which fails); both rects are writable.
    if unsafe { GetWindowRect(hwnd, &mut w) } == 0 || unsafe { GetClientRect(hwnd, &mut c) } == 0 {
        return None;
    }
    let fw = w.right.saturating_sub(w.left).saturating_sub(c.right.saturating_sub(c.left));
    let fh = w.bottom.saturating_sub(w.top).saturating_sub(c.bottom.saturating_sub(c.top));
    Some((fw.max(0), fh.max(0)))
}

/// Outer size for a client area of `w`×`h`: measured frame, else `AdjustWindowRectEx`.
fn outer_for(hwnd: HWND, w: f64, h: f64) -> (i32, i32) {
    match frame_size(hwnd) {
        Some((fw, fh)) => ((w as i32).saturating_add(fw), (h as i32).saturating_add(fh)),
        None => {
            // SAFETY: a window of this thread; style values are only read.
            let (style, ex) = unsafe { (GetWindowLongPtrW(hwnd, GWL_STYLE) as u32, GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32) };
            outer_size(style, ex, w, h)
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_CLOSE => {
            // The editor is closed from now on, though the link destroys it only at its next
            // `idle`: no resize reaches the plugin meanwhile (deferred to the end of the call
            // when this close runs inside one, as `GuiLink::close` does).
            if let Some(s) = window_sizer(hwnd) {
                s.set_target(None, false);
            }
            // SAFETY: `hwnd` is the window this procedure was called for.
            unsafe { ShowWindow(hwnd, SW_HIDE) };
            return 0;
        }
        // Live user resizes: keep the dragged edges at a size the plugin accepts.
        WM_SIZING => {
            // SAFETY: for WM_SIZING, `lparam` points to the window's writable drag rect.
            if let (Some(s), Some(r), Some((fw, fh))) = (window_sizer(hwnd), unsafe { (lparam as *mut RECT).as_mut() }, frame_size(hwnd)) {
                let (w, h) = (r.right.saturating_sub(r.left).saturating_sub(fw), r.bottom.saturating_sub(r.top).saturating_sub(fh));
                if let Some((cw, ch)) = s.constrain(f64::from(w.max(1)), f64::from(h.max(1))) {
                    let (ow, oh) = ((cw as i32).saturating_add(fw), (ch as i32).saturating_add(fh));
                    (r.left, r.top, r.right, r.bottom) = sizing_rect(wparam, (r.left, r.top, r.right, r.bottom), (ow, oh));
                    return 1;
                }
            }
        }
        // Every completed resize: settle on the adjusted size and tell the plugin.
        WM_SIZE if wparam != SIZE_MINIMIZED as usize => {
            if let Some(s) = window_sizer(hwnd) {
                let (w, h) = (f64::from((lparam & 0xFFFF) as u16), f64::from(((lparam >> 16) & 0xFFFF) as u16));
                // The user placed the window: a resize they drag never moves it.
                s.user_resized(w, h, |cw, ch| resize_without_moving(hwnd, cw, ch));
            }
        }
        WM_NCDESTROY => {
            // SAFETY: the window's last message: take the user data back and release the
            // `Arc` reference `set_sizer` stored there; nothing reads it afterwards.
            let p = unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) } as *const GuiSizer;
            if !p.is_null() {
                // SAFETY: `p` came from `Arc::into_raw` in `set_sizer`, released exactly once.
                drop(unsafe { Arc::from_raw(p) });
            }
        }
        _ => {}
    }
    // SAFETY: default handling of a message for the window it was sent to.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Registers the window class once; the name lives for the whole process.
fn class_name() -> Option<&'static [u16]> {
    static CLASS: OnceLock<Option<Vec<u16>>> = OnceLock::new();
    CLASS
        .get_or_init(|| {
            let name = wide("SoundCraftClapEditor");
            // SAFETY: null asks for this process's module handle.
            let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(wndproc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: instance,
                hIcon: std::ptr::null_mut(),
                // SAFETY: a system cursor (null instance + predefined id).
                hCursor: unsafe { LoadCursorW(std::ptr::null_mut(), IDC_ARROW) },
                hbrBackground: std::ptr::null_mut(),
                lpszMenuName: std::ptr::null(),
                lpszClassName: name.as_ptr(),
                hIconSm: std::ptr::null_mut(),
            };
            // SAFETY: a fully initialised class description whose strings outlive the call
            // (the name is kept for the process lifetime in this `OnceLock`).
            (unsafe { RegisterClassExW(&wc) } != 0).then_some(name)
        })
        .as_deref()
}

/// Outer window size for a client area of `w`×`h`.
fn outer_size(style: u32, ex_style: u32, w: f64, h: f64) -> (i32, i32) {
    let mut r = RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 };
    // SAFETY: `r` is a valid, writable rect.
    unsafe { AdjustWindowRectEx(&mut r, style, 0, ex_style) };
    (r.right.saturating_sub(r.left), r.bottom.saturating_sub(r.top))
}

/// Owns the window handle; destroyed in `close` (main thread only).
pub struct HostWindow {
    hwnd: HWND,
}

// SAFETY: the handle is only used on the main thread (every method checks); the struct
// merely carries it between threads' locks.
unsafe impl Send for HostWindow {}

impl HostWindow {
    fn live(&self) -> Option<HWND> {
        // SAFETY: `IsWindow` accepts any value and only reports whether it names a window.
        (on_main_thread() && unsafe { IsWindow(self.hwnd) } != 0).then_some(self.hwnd)
    }

    pub fn new(title: &str, w: f64, h: f64) -> Result<HostWindow, String> {
        if !on_main_thread() {
            return Err("plugin editors must be opened on the main thread".into());
        }
        let class = class_name().ok_or_else(|| "cannot register the editor window class".to_string())?;
        let title = wide(title);
        let (ow, oh) = outer_size(STYLE, 0, w, h);
        // #1448: land inside the work area of the monitor under the pointer — the slot that was
        // clicked — rather than wherever Windows happens to cascade the window. The size stays
        // the caller's; shrinking it here would clip the editor's controls.
        let (x, y) = opening_pos(ow, oh);
        // SAFETY: main thread; the active window (or null) of this thread's queue.
        let owner = unsafe { GetActiveWindow() };
        // SAFETY: registered class and NUL-terminated strings that outlive the call; the
        // owner is null or a window of this thread.
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                title.as_ptr(),
                STYLE,
                x,
                y,
                ow,
                oh,
                owner,
                std::ptr::null_mut(),
                GetModuleHandleW(std::ptr::null()),
                std::ptr::null(),
            )
        };
        if hwnd.is_null() {
            return Err("cannot create the editor window".into());
        }
        // `AdjustWindowRectEx` assumed the system DPI; size the client area by the real frame.
        resize(hwnd, w, h);
        Ok(HostWindow { hwnd })
    }

    /// The window handle (for resizes).
    pub fn raw(&self) -> *mut c_void {
        self.hwnd
    }

    /// Routes the window's resizes through `sizer` (the window procedure reads it from the
    /// window's user data). Once per window.
    pub fn set_sizer(&mut self, sizer: &Arc<GuiSizer>) {
        let Some(h) = self.live() else { return };
        if window_sizer(h).is_some() {
            return;
        }
        let p = Arc::into_raw(sizer.clone());
        // SAFETY: a live window of this thread; the pointer stays valid until `WM_NCDESTROY`
        // releases it.
        unsafe { SetWindowLongPtrW(h, GWLP_USERDATA, p as _) };
    }

    /// Gives the window a sizing border (the plugin said `can_resize`), or takes it away,
    /// keeping the client size.
    pub fn set_resizable(&self, resizable: bool) {
        let Some(h) = self.live() else { return };
        // SAFETY: a live window of this thread; the style is only read.
        if ((unsafe { GetWindowLongPtrW(h, GWL_STYLE) } as u32 & WS_THICKFRAME) != 0) == resizable {
            return;
        }
        let mut c = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        // SAFETY: a live window of this thread; `c` is writable.
        unsafe { GetClientRect(h, &mut c) };
        // SAFETY: as above; only the sizing-border bit of the style changes.
        unsafe {
            let style = GetWindowLongPtrW(h, GWL_STYLE) as u32;
            let style = if resizable { style | WS_THICKFRAME } else { style & !WS_THICKFRAME };
            SetWindowLongPtrW(h, GWL_STYLE, style as _);
        }
        // SAFETY: as above; the frame is recomputed for the new style, nothing else changes.
        unsafe { SetWindowPos(h, std::ptr::null_mut(), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED) };
        // The new frame took room from the client area: give it back.
        resize(h, f64::from(c.right), f64::from(c.bottom));
    }

    /// The `HWND` the plugin creates its child window in.
    pub fn parent(&self) -> *mut c_void {
        self.live().unwrap_or(std::ptr::null_mut())
    }

    pub fn handle(&self) -> clap_window_handle {
        clap_window_handle { win32: self.parent() }
    }

    pub fn raise(&self) {
        if let Some(h) = self.live() {
            // SAFETY: a live window of this thread.
            unsafe {
                ShowWindow(h, SW_SHOW);
                SetForegroundWindow(h);
            }
        }
    }

    pub fn is_visible(&self) -> bool {
        // SAFETY: a live window of this thread.
        self.live().is_some_and(|h| unsafe { IsWindowVisible(h) } != 0)
    }

    /// Per-frame service on the main thread (#1447): while the transport plays eframe always keeps a
    /// repaint pending, and Win32 only synthesizes `WM_TIMER` and `WM_PAINT` when the queue runs dry —
    /// so a timer-driven editor is starved until playback pauses. Dispatches the thread's pending
    /// timers (thread-wide on purpose: nothing else on this thread uses Win32 timers, and a timer
    /// with a `TIMERPROC` only runs through dispatch) and flushes the paint they invalidate.
    pub fn service(&self) {
        let Some(hwnd) = self.live() else { return };
        pump_timers();
        // SAFETY: a live window of this thread; ALLCHILDREN reaches the plugin's child windows.
        unsafe { RedrawWindow(hwnd, std::ptr::null(), std::ptr::null_mut(), RDW_UPDATENOW | RDW_ALLCHILDREN) };
    }

    pub fn close(self) {
        if let Some(h) = self.live() {
            // SAFETY: our own live window; the plugin's GUI was destroyed first.
            unsafe { DestroyWindow(h) };
        }
    }
}

/// Adds the work area of one monitor found by `EnumDisplayMonitors` to the vector in `data`.
unsafe extern "system" fn collect_work_area(monitor: HMONITOR, _dc: HDC, _rect: *mut RECT, data: LPARAM) -> i32 {
    // SAFETY: zero is a valid bit pattern for this plain Win32 struct before `cbSize` is set.
    let mut info: MONITORINFO = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    // SAFETY: `monitor` is live for this enumeration callback and `info` is valid, writable memory.
    if unsafe { GetMonitorInfoW(monitor, &mut info) } != 0 {
        // SAFETY: `data` is the `Vec<RECT>` passed to `EnumDisplayMonitors`; the vector outlives
        // the enumeration and the callback does not retain the pointer.
        unsafe { &mut *(data as *mut Vec<RECT>) }.push(info.rcWork);
    }
    1
}

/// The work areas of the monitors `rect` intersects.
fn work_areas_intersecting(rect: RECT) -> Vec<RECT> {
    let mut areas = Vec::new();
    // SAFETY: `rect` is readable for the call, `areas` is writable and outlives the enumeration,
    // and the callback does not retain its data pointer.
    let _ = unsafe { EnumDisplayMonitors(std::ptr::null_mut(), &rect, Some(collect_work_area), (&mut areas as *mut Vec<RECT>) as LPARAM) };
    areas
}

/// An outer rectangle at `x`,`y` with dimensions `w`×`h`.
fn rect_at(x: i32, y: i32, w: i32, h: i32) -> RECT {
    RECT { left: x, top: y, right: x.saturating_add(w), bottom: y.saturating_add(h) }
}

/// Whether every part of `rect` lies in at least one of the monitor work areas. This is stronger
/// than a bounding-box check: gaps between monitors and vertically staggered monitor layouts do not
/// count as covered.
fn rect_covered_by_work_areas(rect: RECT, areas: &[RECT]) -> bool {
    if areas.is_empty() {
        return false;
    }
    let mut xs = vec![rect.left, rect.right];
    for area in areas {
        if area.left < rect.right && rect.left < area.right && area.top < rect.bottom && rect.top < area.bottom {
            xs.push(area.left.clamp(rect.left, rect.right));
            xs.push(area.right.clamp(rect.left, rect.right));
        }
    }
    xs.sort_unstable();
    xs.dedup();
    for slab in xs.windows(2) {
        let (left, right) = (slab[0], slab[1]);
        if left == right {
            continue;
        }
        let mut vertical: Vec<(i32, i32)> = areas
            .iter()
            .filter(|area| area.left < right && left < area.right && area.top < rect.bottom && rect.top < area.bottom)
            .map(|area| (area.top.max(rect.top), area.bottom.min(rect.bottom)))
            .collect();
        if vertical.is_empty() {
            return false;
        }
        vertical.sort_unstable();
        let mut covered_to = rect.top;
        for (top, bottom) in vertical {
            if bottom <= covered_to {
                continue;
            }
            if top > covered_to {
                return false;
            }
            covered_to = bottom;
            if covered_to >= rect.bottom {
                break;
            }
        }
        if covered_to < rect.bottom {
            return false;
        }
    }
    true
}

/// Where a resize anchored at `x`,`y` should go: kept there while the resized window remains
/// covered by the monitors it spans, or fitted into `work` when it would leave the visible desktop.
fn resize_position(x: i32, y: i32, w: i32, h: i32, areas: &[RECT], work: RECT) -> (i32, i32) {
    if rect_covered_by_work_areas(rect_at(x, y, w, h), areas) { (x, y) } else { place_inside(x, y, w, h, work) }
}

/// The work area (screen minus taskbar and docked bars) of the monitor nearest `pt`.
fn work_area_at(pt: POINT) -> RECT {
    let unclamped = RECT { left: i32::MIN / 2, top: i32::MIN / 2, right: i32::MAX / 2, bottom: i32::MAX / 2 };
    // SAFETY: `monitor` is null or a monitor handle; `info` is valid, writable memory.
    unsafe {
        let monitor = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if monitor.is_null() || GetMonitorInfoW(monitor, &mut info) == 0 { unclamped } else { info.rcWork }
    }
}

/// The work area of the monitor `window` is mostly on.
fn work_area_of(window: HWND) -> RECT {
    let unclamped = RECT { left: i32::MIN / 2, top: i32::MIN / 2, right: i32::MAX / 2, bottom: i32::MAX / 2 };
    // SAFETY: as for `work_area_at`.
    unsafe {
        let monitor = MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if monitor.is_null() || GetMonitorInfoW(monitor, &mut info) == 0 { unclamped } else { info.rcWork }
    }
}

/// Where a `w`×`h` window opens: at the pointer inside that monitor's work area; centered on the
/// primary monitor's work area when the pointer cannot be read (#1448).
fn opening_pos(w: i32, h: i32) -> (i32, i32) {
    let mut pt = POINT { x: 0, y: 0 };
    // SAFETY: `pt` is valid, writable memory.
    if unsafe { GetCursorPos(&mut pt) } != 0 {
        return place_inside(pt.x, pt.y, w, h, work_area_at(pt));
    }
    let work = work_area_at(pt);
    let x = work.left + ((work.right - work.left - w) / 2).max(0);
    let y = work.top + ((work.bottom - work.top - h) / 2).max(0);
    place_inside(x, y, w, h, work)
}

/// A `w`×`h` window's top-left inside `work` (#1448): fully inside when it fits. A window wider
/// than the work area may sit anywhere that still covers the work area's full width, so an
/// oversized editor's controls can be dragged into view (and stay there across host resizes)
/// rather than clipped away; one at the pointer opens at the work area's left edge. A taller one
/// stays at the work area's top, so the title bar remains reachable either way.
fn place_inside(x: i32, y: i32, w: i32, h: i32, work: RECT) -> (i32, i32) {
    let span = work.right.saturating_sub(w);
    let x = x.clamp(span.min(work.left), span.max(work.left));
    let y = y.clamp(work.top, work.top.max(work.bottom.saturating_sub(h)));
    (x, y)
}

/// Resizes a host window's client area, optionally correcting its position in the same call.
fn resize_window(window: *mut c_void, w: f64, h: f64, correct_position: bool) {
    // SAFETY: `IsWindow` accepts any value.
    if !on_main_thread() || window.is_null() || unsafe { IsWindow(window) } == 0 {
        return;
    }
    let (ow, oh) = outer_for(window, w, h);
    let mut rect = RECT::default();
    // SAFETY: a live window of this thread; `rect` is valid, writable memory.
    if unsafe { GetWindowRect(window, &mut rect) } == 0 {
        return;
    }
    let (x, y) = if correct_position {
        let candidate = rect_at(rect.left, rect.top, ow, oh);
        resize_position(rect.left, rect.top, ow, oh, &work_areas_intersecting(candidate), work_area_of(window))
    } else {
        (rect.left, rect.top)
    };
    // SAFETY: as above; the window keeps its negotiated size.
    unsafe { SetWindowPos(window, std::ptr::null_mut(), x, y, ow, oh, SWP_NOZORDER | SWP_NOACTIVATE) };
}

/// Resizes a host window's client area (`window` from [`HostWindow::raw`]); main thread only.
/// The negotiated size itself is kept; only the position is corrected when the resized window
/// would otherwise leave the visible monitor work areas (#1448).
pub fn resize(window: *mut c_void, w: f64, h: f64) {
    resize_window(window, w, h, true);
}

/// Resizes a host window's client area and leaves its position to the user; main thread only.
/// The window-message handler uses this for resizes the user drags.
fn resize_without_moving(window: *mut c_void, w: f64, h: f64) {
    resize_window(window, w, h, false);
}

/// Dispatches up to 32 `WM_TIMER`s pending on this thread (main thread only). The cap keeps a timer
/// that re-arms on every dispatch from starving the frame; leftovers are served next tick.
fn pump_timers() {
    // SAFETY: `PeekMessageW`/`DispatchMessageW`/`PostQuitMessage` on this thread's own queue;
    // `msg` outlives them all.
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        for _ in 0..32 {
            if PeekMessageW(&mut msg, std::ptr::null_mut(), WM_TIMER, WM_TIMER, PM_REMOVE) == 0 {
                break;
            }
            if msg.message == WM_QUIT {
                // PeekMessageW returns WM_QUIT regardless of the filter — repost it with its
                // exit code so the app's own message loop still sees the quit, and stop here.
                PostQuitMessage(msg.wParam as i32);
                break;
            }
            DispatchMessageW(&msg);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::atomic::{AtomicUsize, Ordering};
    use windows_sys::Win32::Graphics::Gdi::{GetUpdateRect, InvalidateRect};
    use windows_sys::Win32::UI::WindowsAndMessaging::{KillTimer, SendMessageW, SetTimer};

    const WORK: RECT = RECT { left: -1920, top: 0, right: 0, bottom: 1040 };
    const RIGHT_WORK: RECT = RECT { left: 0, top: 0, right: 1920, bottom: 1040 };

    #[test]
    fn resize_position_keeps_a_window_covered_across_two_monitors() {
        let areas = [WORK, RIGHT_WORK];
        let (x, y) = (-100, 100);
        assert!(rect_covered_by_work_areas(rect_at(x, y, 300, 300), &areas));
        assert_eq!(resize_position(x, y, 300, 300, &areas, WORK), (x, y), "a covered span moved");
    }

    #[test]
    fn work_area_coverage_rejects_gaps_and_staggered_monitor_layouts() {
        let gapped_right = RECT { left: 100, top: 0, right: 2020, bottom: 1040 };
        assert!(!rect_covered_by_work_areas(rect_at(-100, 100, 300, 300), &[WORK, gapped_right]));

        let staggered_right = RECT { left: 0, top: 200, right: 1920, bottom: 1200 };
        assert!(!rect_covered_by_work_areas(rect_at(-100, 0, 200, 1200), &[WORK, staggered_right]));
    }

    #[test]
    fn place_inside_keeps_oversized_windows_draggable() {
        // A window that cannot shrink keeps its size and, at the pointer, sits at the work area's
        // left edge and top, so its clipped-side controls are reached by dragging, not lost (#1448).
        assert_eq!(place_inside(500, 500, 4000, 2000, WORK), (WORK.left, WORK.top));
        // A window wider than the work area may be dragged sideways and keeps that x while it
        // still covers the work area's full width.
        assert_eq!(place_inside(WORK.left - 500, 500, 4000, 2000, WORK).0, WORK.left - 500);
        // A fitting window still lands fully inside near the pointer.
        let (x, y) = place_inside(-50, 1000, 400, 300, WORK);
        assert!(x >= WORK.left && y >= WORK.top && x + 400 <= WORK.right && y + 300 <= WORK.bottom);
    }

    /// A plugin resize is applied at the negotiated size, but not at a position outside every
    /// monitor's work area. This exercises the real Win32 path: before the fix the resize kept
    /// the far-off-screen position with `SWP_NOMOVE`.
    #[test]
    fn resize_pulls_an_offscreen_window_back_into_the_work_area() {
        std::thread::Builder::new()
            .name("main".into())
            .spawn(|| {
                let window = HostWindow::new("offscreen resize test", 320.0, 240.0).expect("host window");
                let h = window.raw() as HWND;
                let mut before = RECT::default();
                // SAFETY: a live window of this thread; `before` is valid, writable memory.
                assert_ne!(unsafe { GetWindowRect(h, &mut before) }, 0);
                let (width, height) = (before.right - before.left, before.bottom - before.top);
                let work = work_area_of(h);
                let x = work.right.saturating_add(100_000);
                let y = work.bottom.saturating_add(100_000);
                // SAFETY: a live window of this thread; only its position changes.
                assert_ne!(unsafe { SetWindowPos(h, std::ptr::null_mut(), x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE) }, 0);

                resize(h, 320.0, 240.0);

                let mut r = RECT::default();
                // SAFETY: as above.
                assert_ne!(unsafe { GetWindowRect(h, &mut r) }, 0);
                let work = work_area_of(h);
                assert!(r.left >= work.left && r.top >= work.top && r.right <= work.right && r.bottom <= work.bottom);
                assert_eq!((r.right - r.left, r.bottom - r.top), (width, height), "the negotiated size changed");
                window.close();
            })
            .expect("spawn")
            .join()
            .expect("join");
    }

    static FIRED: AtomicUsize = AtomicUsize::new(0);

    /// Accepts 200..=800 × 100..=600.
    unsafe extern "C" fn clamp_adjust(_p: *const super::super::clap_plugin, w: *mut u32, h: *mut u32) -> bool {
        // SAFETY: the sizer passes valid out-pointers.
        unsafe {
            *w = (*w).clamp(200, 800);
            *h = (*h).clamp(100, 600);
        }
        true
    }

    /// `set_size` calls of the window test's fake plugin.
    static TOLD: std::sync::Mutex<Vec<(u32, u32)>> = std::sync::Mutex::new(Vec::new());

    unsafe extern "C" fn record_set_size(_p: *const super::super::clap_plugin, w: u32, h: u32) -> bool {
        TOLD.lock().unwrap().push((w, h));
        true
    }

    fn client(h: HWND) -> (i32, i32) {
        let mut c = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        // SAFETY: a live window of this thread; `c` is writable.
        unsafe { GetClientRect(h, &mut c) };
        (c.right, c.bottom)
    }

    /// The window procedure routes resizes through the sizer in the window's user data: a
    /// sizing border that keeps the client size, drags shaped by `adjust_size`, a finished
    /// resize told with `set_size`, and the user data's reference released when the window goes.
    #[test]
    fn the_window_negotiates_user_resizes_and_releases_its_sizer() {
        std::thread::Builder::new()
            .name("main".into())
            .spawn(|| {
                let mut window = HostWindow::new("resize test", 320.0, 240.0).expect("host window");
                let h = window.raw() as HWND;
                assert_eq!(client(h), (320, 240), "the client area has the plugin's size");
                let sizer = Arc::new(GuiSizer::new(320, 240));
                let target = SizeTarget { plugin: std::ptr::null(), adjust_size: Some(clamp_adjust), set_size: Some(record_set_size) };
                sizer.set_target(Some(target), true);
                window.set_sizer(&sizer);
                assert_eq!(Arc::strong_count(&sizer), 2, "the window holds one reference");
                {
                    let _applying = sizer.applying();
                    window.set_resizable(true);
                }
                // SAFETY: a live window of this thread; the style is only read.
                assert_ne!(unsafe { GetWindowLongPtrW(h, GWL_STYLE) } as u32 & WS_THICKFRAME, 0, "a sizing border");
                assert_eq!(client(h), (320, 240), "the border did not take room from the plugin");
                assert!(TOLD.lock().unwrap().is_empty(), "the border change was not a user resize");

                // A drag of the bottom-right corner to a client area the plugin refuses.
                let (fw, fh) = frame_size(h).expect("frame");
                let mut r = RECT { left: 100, top: 100, right: 100 + 50 + fw, bottom: 100 + 5000 + fh };
                // SAFETY: WM_SIZING to our own window with a writable rect, as Windows sends it.
                let handled = unsafe { SendMessageW(h, WM_SIZING, 8, &mut r as *mut RECT as LPARAM) };
                assert_eq!(handled, 1);
                assert_eq!((r.left, r.top, r.right - r.left - fw, r.bottom - r.top - fh), (100, 100, 200, 600), "adjust_size shaped the drag");

                // A finished resize: the plugin is told, the window snaps to its adjusted size.
                // SAFETY: WM_SIZE to our own window, with the client size packed as Windows does.
                unsafe { SendMessageW(h, WM_SIZE, 0, (1000 | (50 << 16)) as LPARAM) };
                assert_eq!(*TOLD.lock().unwrap(), vec![(800, 100)]);
                assert_eq!(client(h), (800, 100));

                window.close();
                assert_eq!(Arc::strong_count(&sizer), 1, "WM_NCDESTROY released the window's reference");
            })
            .expect("spawn")
            .join()
            .expect("join");
    }

    /// The window the closing `adjust_size` below sends its close to.
    static CLOSE_TARGET: AtomicUsize = AtomicUsize::new(0);
    /// `set_size` calls reaching the plugin of the close-in-adjust window test.
    static TOLD_AFTER_CLOSE: std::sync::Mutex<Vec<(u32, u32)>> = std::sync::Mutex::new(Vec::new());

    /// Delivers the title-bar close to its window from inside the call, the way a plugin
    /// pumping a nested message loop in `adjust_size` can, then shrinks the proposal.
    unsafe extern "C" fn closing_adjust(_p: *const super::super::clap_plugin, w: *mut u32, h: *mut u32) -> bool {
        // SAFETY: a live window of this thread, recorded by the test before the resize.
        unsafe { SendMessageW(CLOSE_TARGET.load(Ordering::Relaxed) as HWND, WM_CLOSE, 0, 0) };
        // SAFETY: the sizer passes valid out-pointers.
        unsafe {
            *w = (*w).min(400);
            *h = (*h).min(300);
        }
        true
    }

    unsafe extern "C" fn record_set_size_after_close(_p: *const super::super::clap_plugin, w: u32, h: u32) -> bool {
        TOLD_AFTER_CLOSE.lock().unwrap().push((w, h));
        true
    }

    /// The user closing the window (Windows only hides it until the link's next `idle`) takes
    /// the plugin off resizes at once, even when the close arrives from inside its
    /// `adjust_size`: no `set_size` follows and the hidden window keeps its size.
    #[test]
    fn a_title_bar_close_during_adjust_size_stops_the_resize() {
        std::thread::Builder::new()
            .name("main".into())
            .spawn(|| {
                let mut window = HostWindow::new("close test", 320.0, 240.0).expect("host window");
                let h = window.raw() as HWND;
                CLOSE_TARGET.store(h as usize, Ordering::Relaxed);
                let sizer = Arc::new(GuiSizer::new(320, 240));
                let target = SizeTarget { plugin: std::ptr::null(), adjust_size: Some(closing_adjust), set_size: Some(record_set_size_after_close) };
                sizer.set_target(Some(target), true);
                window.set_sizer(&sizer);
                {
                    let _applying = sizer.applying();
                    window.set_resizable(true);
                }
                // A new window is hidden: show it, so that the close has something to hide.
                window.raise();
                assert!(window.is_visible(), "the window shows before it is closed");
                // SAFETY: WM_SIZE to our own window, with the client size packed as Windows does.
                unsafe { SendMessageW(h, WM_SIZE, 0, (1000 | (900 << 16)) as LPARAM) };
                assert!(!window.is_visible(), "the close hid the window");
                assert!(TOLD_AFTER_CLOSE.lock().unwrap().is_empty(), "set_size reached the closed editor");
                assert!(!sizer.resizable(), "a closed editor still negotiates resizes");
                // A later resize of the hidden window reaches nothing either.
                // SAFETY: as above.
                unsafe { SendMessageW(h, WM_SIZE, 0, (500 | (400 << 16)) as LPARAM) };
                assert!(TOLD_AFTER_CLOSE.lock().unwrap().is_empty(), "set_size reached the closed editor");
                window.close();
            })
            .expect("spawn")
            .join()
            .expect("join");
    }

    unsafe extern "system" fn on_timer(hwnd: HWND, _msg: u32, _id: usize, _time: u32) {
        FIRED.fetch_add(1, Ordering::Relaxed);
        // SAFETY: a live window of this thread.
        unsafe { InvalidateRect(hwnd, std::ptr::null(), 1) };
    }

    /// #1447: while the transport plays eframe always has a repaint pending, and Win32 only
    /// synthesizes `WM_TIMER`/`WM_PAINT` when the queue runs dry — an editor that animates from a
    /// timer freezes until Pause. `service` must dispatch the timer and its paint without a
    /// message loop ever waiting.
    #[test]
    fn an_editors_timer_and_paint_run_while_the_thread_never_waits_for_messages() {
        // windows are created and served on the app's UI thread — named "main" here.
        std::thread::Builder::new()
            .name("main".into())
            .spawn(|| {
                let window = HostWindow::new("timer test", 120.0, 80.0).expect("host window");
                let h = window.raw() as HWND;
                FIRED.store(0, Ordering::Relaxed);
                // SAFETY: live window of this thread; proc outlives the timer (killed below).
                unsafe { SetTimer(h, 1, 10, Some(on_timer)) };
                std::thread::sleep(std::time::Duration::from_millis(100));
                assert_eq!(FIRED.load(Ordering::Relaxed), 0, "the timer fired without anyone pumping");
                window.service();
                assert!(FIRED.load(Ordering::Relaxed) > 0, "service() did not dispatch WM_TIMER");
                // SAFETY: `GetUpdateRect` accepts any window; false means the paint was flushed.
                assert_eq!(unsafe { GetUpdateRect(h, std::ptr::null_mut(), 0) }, 0, "the timer's paint is still pending");
                unsafe { KillTimer(h, 1) };
                window.close();
            })
            .expect("spawn")
            .join()
            .expect("join");
    }

    /// `PeekMessageW` returns `WM_QUIT` regardless of the filter range, so the pump can swallow
    /// the quit the app's own loop is waiting for. It must repost it — with its exit code — and
    /// stop, leaving the signal for the owning loop.
    #[test]
    fn the_pump_leaves_a_quit_and_its_exit_code_for_the_owning_loop() {
        std::thread::Builder::new()
            .name("main".into())
            .spawn(|| {
                // SAFETY: this thread owns the queue it posts to and peeks.
                unsafe { PostQuitMessage(7) };
                pump_timers();
                // SAFETY: `MSG` is a plain Win32 data struct made of integer and pointer fields,
                // so an all-zero value is valid initialized storage.
                let mut msg: MSG = unsafe { std::mem::zeroed() };
                // SAFETY: `msg` is live owned storage, so `&mut msg` remains valid and writable
                // for the duration of the call.
                assert_ne!(unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) }, 0, "the pump swallowed the quit");
                assert_eq!((msg.message, msg.wParam), (WM_QUIT, 7), "the quit signal or its exit code changed");
            })
            .expect("spawn")
            .join()
            .expect("join");
    }
}
