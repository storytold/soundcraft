#[cfg(test)]
use super::sizer::SizeTarget;
use super::sizer::{GuiSizer, sizing_rect};
use clap_sys::ext::gui::clap_window_handle;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use windows_sys::Win32::Foundation::{ERROR_INVALID_WINDOW_HANDLE, GetLastError, HWND, LPARAM, LRESULT, RECT, SetLastError, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{RDW_ALLCHILDREN, RDW_UPDATENOW, RedrawWindow};
use windows_sys::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleHandleExW, GetModuleHandleW,
};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetActiveWindow, SetActiveWindow};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EnumThreadWindows,
    FindWindowExW, GW_OWNER, GWL_EXSTYLE, GWL_STYLE, GWLP_HINSTANCE, GWLP_USERDATA, GetClientRect, GetWindow, GetWindowLongPtrW, GetWindowRect,
    GetWindowThreadProcessId, HWND_MESSAGE, IDC_ARROW, IsIconic, IsWindow, IsWindowVisible, LoadCursorW, MSG, PM_REMOVE, PeekMessageW,
    PostQuitMessage, RegisterClassExW, SIZE_MINIMIZED, SW_HIDE, SW_SHOW, SW_SHOWNA, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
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

/// What the window procedure shares with its `HostWindow`, kept in the window's user data
/// (one `Arc` reference, stored by `new` and released on `WM_NCDESTROY`).
#[derive(Default)]
struct WindowState {
    /// Set once by `set_sizer`.
    sizer: OnceLock<Arc<GuiSizer>>,
    /// The user closed the window (`WM_CLOSE` only hides it). Tracked instead of reading
    /// `IsWindowVisible`, which is also false while the owner window is minimized (owned
    /// windows are hidden with it): that must not close the editor.
    closed: AtomicBool,
}

/// The window's state from its user data, borrowed for one message.
fn window_state(hwnd: HWND) -> Option<Arc<WindowState>> {
    // SAFETY: `hwnd` is the window the procedure was called for; its user data is 0 or a
    // pointer from `Arc::into_raw`, kept alive until `WM_NCDESTROY` (the last message).
    let p = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const WindowState;
    if p.is_null() {
        return None;
    }
    // SAFETY: as above; this message takes a reference of its own, so the state outlives it
    // even when a plugin destroys the window from a nested event loop meanwhile.
    unsafe { Arc::increment_strong_count(p) };
    // SAFETY: balances the increment just made.
    Some(unsafe { Arc::from_raw(p) })
}

/// The sizer `set_sizer` gave the window, borrowed for one message.
fn window_sizer(hwnd: HWND) -> Option<Arc<GuiSizer>> {
    window_state(hwnd)?.sizer.get().cloned()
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

/// Where a window keeps, in its extra bytes, that `set_aside` hid it, so that it still counts as open.
const ASIDE: i32 = 0;

fn is_aside(h: HWND) -> bool {
    // SAFETY: a window of our class, whose extra bytes hold one such value.
    unsafe { GetWindowLongPtrW(h, ASIDE) != 0 }
}

fn mark_aside(h: HWND, aside: bool) {
    // SAFETY: as in `is_aside`.
    unsafe { SetWindowLongPtrW(h, ASIDE, aside as _) };
}

/// The app window: the last of a window's owners. An editor opened while another one was active
/// belongs to that one.
fn app_window(h: HWND) -> Option<HWND> {
    // SAFETY: only walks the owners of a live window of this thread, up to a null end.
    let owner = |h: &HWND| Some(unsafe { GetWindow(*h, GW_OWNER) }).filter(|o| !o.is_null());
    std::iter::successors(owner(&h), owner).last()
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
            if let Some(s) = window_state(hwnd) {
                s.closed.store(true, Ordering::Relaxed);
            }
            // One hidden by `set_aside` doesn't come back either.
            mark_aside(hwnd, false);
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
                s.user_resized(w, h, |cw, ch| resize(hwnd, cw, ch));
            }
        }
        WM_NCDESTROY => {
            // SAFETY: the window's last message: take the user data back and release the
            // `Arc` reference `new` stored there; nothing reads it afterwards.
            let p = unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) } as *const WindowState;
            if !p.is_null() {
                // SAFETY: `p` came from `Arc::into_raw` in `new`, released exactly once.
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
                cbWndExtra: std::mem::size_of::<isize>() as i32,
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
    /// Shared with the window procedure (see `WindowState`).
    state: Arc<WindowState>,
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
                CW_USEDEFAULT,
                CW_USEDEFAULT,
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
        let state = Arc::new(WindowState::default());
        let p = Arc::into_raw(state.clone());
        // SAFETY: our new window of this thread; the pointer stays valid until `WM_NCDESTROY`
        // releases it.
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, p as _) };
        // SAFETY: as above; only reads the value back.
        if unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const WindowState != p {
            // SAFETY: the reference was not stored: take it back, and destroy our window.
            unsafe {
                drop(Arc::from_raw(p));
                DestroyWindow(hwnd);
            }
            return Err("cannot set up the editor window".into());
        }
        // `AdjustWindowRectEx` assumed the system DPI; size the client area by the real frame.
        resize(hwnd, w, h);
        Ok(HostWindow { hwnd, state })
    }

    /// The window handle (for resizes).
    pub fn raw(&self) -> *mut c_void {
        self.hwnd
    }

    /// Routes the window's resizes through `sizer` (the window procedure reads it from the
    /// window's state). Once per window.
    pub fn set_sizer(&mut self, sizer: &Arc<GuiSizer>) {
        let _ = self.state.sizer.set(sizer.clone());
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

    /// Shows the window and brings it forward. One the user closed stays closed: its plugin is
    /// off resizes already, and the editor link frees it and makes a new one.
    pub fn raise(&self) {
        if let Some(h) = self.live().filter(|_| self.is_open()) {
            mark_aside(h, false);
            // SAFETY: a live window of this thread.
            unsafe {
                ShowWindow(h, SW_SHOW);
                SetForegroundWindow(h);
            }
        }
    }

    /// The window exists and the user has not closed it (it may be hidden with its
    /// minimized owner).
    pub fn is_open(&self) -> bool {
        #[cfg(test)]
        if self.hwnd.is_null() {
            return !self.state.closed.load(Ordering::Relaxed);
        }
        self.live().is_some() && !self.state.closed.load(Ordering::Relaxed)
    }

    /// Hides the window while SoundCraft asks something, or shows it again without activating it.
    /// Windows keeps an owned window above its owner, so it would cover the question. The app
    /// window becomes the active one, which gives the question the keyboard. Hiding the window does
    /// that by itself only while SoundCraft is in front.
    /// It comes back above its owner, and not while that is minimized.
    pub fn set_aside(&self, aside: bool) {
        let Some(h) = self.live() else { return };
        // SAFETY: a live window of this thread, here and below.
        if aside && unsafe { IsWindowVisible(h) } != 0 {
            mark_aside(h, true);
            // SAFETY: as above; the app window is one of this thread too.
            unsafe {
                if GetActiveWindow() == h
                    && let Some(app) = app_window(h)
                {
                    SetActiveWindow(app);
                }
                ShowWindow(h, SW_HIDE);
            }
        } else if !aside && is_aside(h) && !app_window(h).is_some_and(|app| unsafe { IsIconic(app) } != 0) {
            mark_aside(h, false);
            // SAFETY: as above.
            unsafe { ShowWindow(h, SW_SHOWNA) };
        }
    }

    pub fn close(self) {
        if let Some(h) = self.live() {
            // SAFETY: our own live window; the plugin's GUI was destroyed first.
            unsafe { DestroyWindow(h) };
        }
    }

    /// A window value that names no window and says it is `open`, for tests of the editor link.
    #[cfg(test)]
    pub fn stand_in(open: bool) -> HostWindow {
        let w = HostWindow { hwnd: std::ptr::null_mut(), state: Arc::default() };
        w.state.closed.store(!open, Ordering::Relaxed);
        w
    }
}

/// A host window's client area (`window` from [`HostWindow::raw`]) as RGBA pixels (top row
/// first, opaque), for the plugin's thumbnail; main thread only. Asks the window, and the
/// plugin's child windows in it, to draw into a bitmap of our own (`PrintWindow` with full
/// content, which also reads windows drawn with Direct3D or OpenGL and ones partly off screen or
/// covered). By handle, so the editor link can draw without holding its lock; a handle whose
/// window is gone, or goes while it draws, fails rather than being read.
pub fn capture(window: *mut c_void) -> Result<(u32, u32, Vec<u8>), String> {
    // SAFETY: `IsWindow` accepts any value.
    if !on_main_thread() || window.is_null() || unsafe { IsWindow(window) } == 0 {
        return Err("the plugin's window is not open".into());
    }
    capture_window(window)
}

/// Reads a live window's client area; see [`capture`]. Main thread only.
fn capture_window(hwnd: HWND) -> Result<(u32, u32, Vec<u8>), String> {
    use windows_sys::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleBitmap, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits,
        ReleaseDC, SelectObject,
    };
    use windows_sys::Win32::Storage::Xps::PrintWindow;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetClientRect;
    // Checked before the bitmap and the pixel buffer are made: an editor larger than this (64 MiB of pixels at
    // most) is refused rather than allocated. A 4K screen is about half of it.
    const MAX_SIDE: i32 = 8192;
    const MAX_PIXELS: i64 = 16 * 1024 * 1024;
    let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    // SAFETY: a live window of this thread and a RECT to write into.
    if unsafe { GetClientRect(hwnd, &mut r) } == 0 {
        return Err("the plugin's window size can't be read".into());
    }
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    if w <= 0 || h <= 0 {
        return Err("the plugin's window has no picture to capture".into());
    }
    if w > MAX_SIDE || h > MAX_SIDE || i64::from(w) * i64::from(h) > MAX_PIXELS {
        return Err(format!("the plugin's window ({w}x{h}) is too large to capture"));
    }
    // SAFETY: the window's own device context, released below.
    let screen = unsafe { GetDC(hwnd) };
    if screen.is_null() {
        return Err("the plugin's window can't be drawn".into());
    }
    // SAFETY: a memory DC and bitmap compatible with the window's DC; each is freed below,
    // whatever happens in between.
    let (dc, bitmap) = unsafe { (CreateCompatibleDC(screen), CreateCompatibleBitmap(screen, w, h)) };
    let result = (|| {
        if dc.is_null() || bitmap.is_null() {
            return Err("there is not enough memory to capture the plugin's window".to_string());
        }
        // SAFETY: our DC and bitmap; the old object is put back before either is freed.
        let old = unsafe { SelectObject(dc, bitmap) };
        // SAFETY: a live window of this thread drawing into our DC.
        let drawn = unsafe { PrintWindow(hwnd, dc, PW_CLIENTONLY_FULL) } != 0;
        // SAFETY: restores the DC's original bitmap so ours can be read and freed.
        unsafe { SelectObject(dc, old) };
        if !drawn {
            return Err("the plugin's window didn't draw itself".to_string());
        }
        let mut info: BITMAPINFO = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                // Negative: rows top first.
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            bmiColors: [windows_sys::Win32::Graphics::Gdi::RGBQUAD { rgbBlue: 0, rgbGreen: 0, rgbRed: 0, rgbReserved: 0 }],
        };
        let mut pixels = vec![0u8; w as usize * h as usize * 4];
        // SAFETY: the buffer holds exactly `h` rows of `w` 32-bit pixels, the format `info` asks
        // for; the bitmap is not selected into any DC.
        let rows = unsafe { GetDIBits(dc, bitmap, 0, h as u32, pixels.as_mut_ptr().cast(), &mut info, DIB_RGB_COLORS) };
        if rows != h {
            return Err("the plugin's window picture can't be read".to_string());
        }
        // BGRA → RGBA; GDI leaves the alpha byte undefined, so the picture is made opaque.
        for px in pixels.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
            px[3] = 255;
        }
        Ok((w as u32, h as u32, pixels))
    })();
    // SAFETY: frees what was made above (null handles are skipped) and releases the window DC.
    unsafe {
        if !bitmap.is_null() {
            DeleteObject(bitmap);
        }
        if !dc.is_null() {
            DeleteDC(dc);
        }
        ReleaseDC(hwnd, screen);
    }
    result
}

/// `PrintWindow` flags: the client area only, drawn in full (`PW_CLIENTONLY | PW_RENDERFULLCONTENT`).
const PW_CLIENTONLY_FULL: u32 = windows_sys::Win32::Storage::Xps::PW_CLIENTONLY | windows_sys::Win32::UI::WindowsAndMessaging::PW_RENDERFULLCONTENT;

/// Per-frame service on the main thread (#1447): while the transport plays eframe always keeps a
/// repaint pending, and Win32 only synthesizes `WM_TIMER` and `WM_PAINT` when the queue runs dry —
/// so a timer-driven editor is starved until playback pauses. Dispatches the thread's pending
/// timers (thread-wide on purpose: nothing else on this thread uses Win32 timers, and a timer
/// with a `TIMERPROC` only runs through dispatch) and flushes the paint they invalidate.
///
/// By handle (`window` from [`HostWindow::raw`]), so the editor link can serve it without holding
/// its lock: what is dispatched here runs the plugin's code.
pub fn service(window: *mut c_void) {
    if !on_main_thread() {
        return;
    }
    pump_timers();
    // One of the timers may have closed the window.
    // SAFETY: `IsWindow` accepts any value.
    if window.is_null() || unsafe { IsWindow(window) } == 0 {
        return;
    }
    // SAFETY: a live window of this thread; ALLCHILDREN reaches the plugin's child windows.
    unsafe { RedrawWindow(window, std::ptr::null(), std::ptr::null_mut(), RDW_UPDATENOW | RDW_ALLCHILDREN) };
}

/// Resizes a host window's client area (`window` from [`HostWindow::raw`]); main thread only.
pub fn resize(window: *mut c_void, w: f64, h: f64) {
    // SAFETY: `IsWindow` accepts any value.
    if !on_main_thread() || window.is_null() || unsafe { IsWindow(window) } == 0 {
        return;
    }
    let (ow, oh) = outer_for(window, w, h);
    // SAFETY: a live window of this thread; only the size changes.
    unsafe { SetWindowPos(window, std::ptr::null_mut(), 0, 0, ow, oh, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE) };
}

/// Hands the plugin whose code holds `code` the messages waiting for its own hidden windows on this
/// thread. Plugins post themselves work there to finish on the main thread, through one window for
/// all their instances. Call it before an instance goes: a message for it that arrives later finds
/// it freed, and the plugin crashes. Messages of the app and of other plugins stay where they are, and
/// so do those for windows a plugin gets from another library, unless they sit inside one of its own.
pub fn deliver_waiting(code: *const c_void) {
    unsafe extern "system" fn collect(h: HWND, out: LPARAM) -> i32 {
        // SAFETY: `out` is the vector passed to `EnumThreadWindows` below, which outlives the call.
        unsafe { (*(out as *mut Vec<HWND>)).push(h) };
        1
    }
    let mut module = std::ptr::null_mut();
    let flags = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
    // SAFETY: with `FROM_ADDRESS` the second argument is an address, only looked up; `module` is writable.
    if unsafe { GetModuleHandleExW(flags, code.cast(), &mut module) } == 0 {
        return;
    }
    // SAFETY: takes no arguments and cannot fail.
    let thread = unsafe { GetCurrentThreadId() };
    let mut windows: Vec<HWND> = Vec::new();
    // SAFETY: `collect` gets the vector's address, valid for the whole call.
    unsafe { EnumThreadWindows(thread, Some(collect), &raw mut windows as LPARAM) };
    let top_level = windows.len();
    let mut h = std::ptr::null_mut();
    let mut restarts = 0;
    loop {
        // SAFETY: only sets this thread's last error. The end of the list leaves an older one standing.
        unsafe { SetLastError(0) };
        // SAFETY: walks the message-only windows, which `EnumThreadWindows` leaves out; no class or title given.
        h = unsafe { FindWindowExW(HWND_MESSAGE, h, std::ptr::null(), std::ptr::null()) };
        if h.is_null() {
            // SAFETY: reads this thread's last error.
            if restarts < 3 && unsafe { GetLastError() } == ERROR_INVALID_WINDOW_HANDLE {
                // The window it had got to went away meanwhile: start over.
                restarts += 1;
                windows.truncate(top_level);
                continue;
            }
            break;
        }
        windows.push(h);
    }
    let started = std::time::Instant::now();
    for h in windows {
        // SAFETY: these accept any handle, also one of a window that is gone by now.
        let own = unsafe {
            GetWindowThreadProcessId(h, std::ptr::null_mut()) == thread
                && GetWindowLongPtrW(h, GWLP_HINSTANCE) == module as isize
                && IsWindowVisible(h) == 0
        };
        // A window that keeps sending itself messages must not hold the app up, nor use up the time
        // of the ones after it: each gets what a plugin leaves waiting for one, whatever the time.
        const ALWAYS: usize = 16;
        let mut done = 0;
        while own && done < 1000 && (done < ALWAYS || started.elapsed() < DELIVER_FOR) && dispatch(h, 0, 1) {
            done += 1;
        }
    }
}

/// The longest [`deliver_waiting`] keeps handing out messages.
const DELIVER_FOR: std::time::Duration = std::time::Duration::from_millis(100);

/// Dispatches up to `limit` messages waiting on this thread for `hwnd` (null: any window), only
/// those numbered `only` unless that is 0. False once none is waiting.
fn dispatch(hwnd: HWND, only: u32, limit: usize) -> bool {
    // SAFETY: `PeekMessageW`/`DispatchMessageW`/`PostQuitMessage` on this thread's own queue;
    // `msg` outlives them all.
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        for _ in 0..limit {
            if PeekMessageW(&mut msg, hwnd, only, only, PM_REMOVE) == 0 {
                return false;
            }
            if msg.message == WM_QUIT {
                // PeekMessageW returns WM_QUIT regardless of the filter — repost it with its
                // exit code so the app's own message loop still sees the quit, and stop here.
                PostQuitMessage(msg.wParam as i32);
                return false;
            }
            DispatchMessageW(&msg);
        }
    }
    true
}

/// Dispatches up to 32 `WM_TIMER`s pending on this thread (main thread only). The cap keeps a timer
/// that re-arms on every dispatch from starving the frame; leftovers are served next tick.
fn pump_timers() {
    dispatch(std::ptr::null_mut(), WM_TIMER, 32);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use windows_sys::Win32::Foundation::HINSTANCE;
    use windows_sys::Win32::Graphics::Gdi::{GetUpdateRect, InvalidateRect};
    use windows_sys::Win32::UI::WindowsAndMessaging::{KillTimer, PostMessageW, SendMessageW, SetTimer, WM_APP};

    /// An editor window that Windows hides along with its minimized owner (the app window) stays
    /// open and comes back with it. Only the user's close (`WM_CLOSE`) closes it, for good.
    #[test]
    fn host_window_is_closed_only_by_the_user() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{GW_OWNER, GetWindow, IsWindowVisible, SW_MINIMIZE, SW_RESTORE, SendMessageW};
        // Host windows live on the thread named "main" (the app's UI thread).
        let t = std::thread::Builder::new().name("main".into()).spawn(|| {
            // Stands in for the app window: once shown it is the thread's active window, which
            // `new` makes the owner.
            let app = HostWindow::new("App", 300.0, 200.0).expect("app window");
            app.raise();
            let w = HostWindow::new("Editor", 200.0, 100.0).expect("window");
            let h = w.raw();
            w.raise();
            // SAFETY: our live window, on its own thread.
            assert_eq!(unsafe { GetWindow(h, GW_OWNER) }, app.raw(), "the app window owns the editor");
            // SAFETY: both are our live windows, on their own thread.
            let visible_after = |cmd| unsafe {
                ShowWindow(app.raw(), cmd);
                IsWindowVisible(h) != 0
            };
            assert!(!visible_after(SW_MINIMIZE), "Windows hides the editor with its owner");
            assert!(w.is_open(), "hidden is not closed");
            assert!(visible_after(SW_RESTORE), "the editor comes back with its owner");
            // SAFETY: as above; the window procedure runs before this returns.
            unsafe { SendMessageW(h, WM_CLOSE, 0, 0) };
            assert!(!w.is_open(), "closed by the user");
            w.raise();
            assert!(!w.is_open(), "raising a closed window does not reopen it");
            // SAFETY: our live window, on its own thread.
            assert_eq!(unsafe { IsWindowVisible(h) }, 0, "nor show it");
            w.close();
            // SAFETY: `IsWindow` accepts any value.
            assert_eq!(unsafe { IsWindow(h) }, 0, "closed: destroyed");
            app.close();
        });
        assert!(t.expect("spawn").join().is_ok());
    }

    /// Set aside, an editor window hides and still counts as open; back again, it leaves the
    /// keyboard where it is. One the user closed doesn't come back.
    #[test]
    fn a_window_set_aside_hides_but_stays_open() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{GW_HWNDPREV, SW_MINIMIZE, SW_RESTORE};
        // Host windows live on the thread named "main" (the app's UI thread).
        let t = std::thread::Builder::new().name("main".into()).spawn(|| {
            // Stands in for the app window: the active window, which `new` makes the owner.
            let app = HostWindow::new("App", 300.0, 200.0).expect("app window");
            app.raise();
            let w = HostWindow::new("Editor", 200.0, 100.0).expect("window");
            w.raise();
            // SAFETY: our live window, on its own thread.
            let on_screen = || unsafe { IsWindowVisible(w.raw()) } != 0;
            // SAFETY: only reads this thread's active window.
            let active = || unsafe { GetActiveWindow() };
            assert_eq!(active(), w.raw());
            // One opened while an editor is active belongs to that editor.
            let second = HostWindow::new("Second", 200.0, 100.0).expect("window");
            second.raise();
            // SAFETY: our live window, on its own thread.
            let second_on_screen = || unsafe { IsWindowVisible(second.raw()) } != 0;
            second.set_aside(true);
            assert_eq!(active(), app.raw(), "past the first editor");
            w.set_aside(true);
            assert!(!on_screen() && w.is_open(), "hidden, and still open");
            assert_eq!(active(), app.raw(), "the app window has the keyboard");
            w.set_aside(true);
            // SAFETY: our live window, on its own thread, here and below.
            unsafe { ShowWindow(app.raw(), SW_MINIMIZE) };
            w.set_aside(false);
            second.set_aside(false);
            assert!(!on_screen() && w.is_open(), "not while the app is minimized");
            assert!(!second_on_screen() && second.is_open(), "nor the editor of an editor");
            // SAFETY: as above.
            unsafe { ShowWindow(app.raw(), SW_RESTORE) };
            w.set_aside(false);
            // SAFETY: walks the windows above the app window, up to a null end.
            let above = |h: &HWND| Some(unsafe { GetWindow(*h, GW_HWNDPREV) }).filter(|h| !h.is_null());
            let in_front = std::iter::successors(Some(app.raw()), above).any(|h| h == w.raw());
            assert!(on_screen() && in_front, "back above the app window");
            assert_eq!(active(), app.raw(), "and keeps it");
            // SAFETY: our live window; the window procedure runs before this returns.
            unsafe { SendMessageW(second.raw(), WM_CLOSE, 0, 0) };
            second.set_aside(false);
            assert!(!second_on_screen() && !second.is_open(), "closed while it was set aside");
            second.close();
            // SAFETY: our live window; the window procedure runs before this returns.
            unsafe { SendMessageW(w.raw(), WM_CLOSE, 0, 0) };
            w.set_aside(true);
            w.set_aside(false);
            assert!(!on_screen() && !w.is_open(), "closed by the user");
            w.close();
            app.close();
        });
        assert!(t.expect("spawn").join().is_ok());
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
                    // Showing a new window sends WM_SIZE, which is not a user resize either.
                    let _applying = sizer.applying();
                    window.set_resizable(true);
                    // A new window is hidden: show it, so that the close has something to hide.
                    window.raise();
                }
                assert!(window.is_open(), "the window is open before it is closed");
                // SAFETY: WM_SIZE to our own window, with the client size packed as Windows does.
                unsafe { SendMessageW(h, WM_SIZE, 0, (1000 | (900 << 16)) as LPARAM) };
                assert!(!window.is_open(), "the close closed the window");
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

    static HANDLED: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "system" fn count(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if msg == WM_APP {
            HANDLED.fetch_add(w, Ordering::Relaxed);
            return 0;
        }
        // SAFETY: the arguments this procedure was called with.
        unsafe { DefWindowProcW(h, msg, w, l) }
    }

    /// A hidden window that counts its messages, made by the module `instance`.
    fn hidden(parent: HWND, instance: HINSTANCE, class: &str) -> HWND {
        let class = wide(class);
        // SAFETY: the class name outlives both calls, the procedure lives as long as the test binary.
        unsafe {
            let mut c: WNDCLASSEXW = std::mem::zeroed();
            c.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
            c.lpfnWndProc = Some(count);
            c.hInstance = instance;
            c.lpszClassName = class.as_ptr();
            assert_ne!(RegisterClassExW(&c), 0, "a window class");
            CreateWindowExW(0, class.as_ptr(), std::ptr::null(), 0, 0, 0, 0, 0, parent, std::ptr::null_mut(), instance, std::ptr::null())
        }
    }

    #[test]
    fn a_plugin_gets_the_messages_waiting_for_its_hidden_windows_and_no_others() {
        std::thread::spawn(|| {
            // SAFETY: module lookups of loaded binaries: this one, and one that plays the other plugin.
            let (this, other) = unsafe { (GetModuleHandleW(std::ptr::null()), GetModuleHandleW(wide("kernel32.dll").as_ptr())) };
            let all = [
                hidden(std::ptr::null_mut(), this, "sc-own"),
                hidden(HWND_MESSAGE, this, "sc-own-message-only"),
                hidden(std::ptr::null_mut(), other, "sc-other"),
            ];
            for (h, n) in all.into_iter().zip([1, 10, 100]) {
                assert!(!h.is_null());
                // SAFETY: a live window of this thread.
                unsafe { PostMessageW(h, WM_APP, n, 0) };
            }
            // SAFETY: only posts to this thread's queue.
            unsafe { PostQuitMessage(7) };
            deliver_waiting(count as *const c_void);
            assert_eq!(HANDLED.load(Ordering::Relaxed), 11, "both of its own, not the other's");
            // SAFETY: `msg` is writable; the windows are this thread's.
            unsafe {
                let mut msg: MSG = std::mem::zeroed();
                assert_ne!(PeekMessageW(&mut msg, all[2], WM_APP, WM_APP, PM_REMOVE), 0, "the other's still waits");
                while msg.message != WM_QUIT {
                    assert_ne!(PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE), 0, "the quit is still there");
                }
                assert_eq!(msg.wParam, 7);
                for h in all {
                    DestroyWindow(h);
                }
            }
        })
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
                service(window.raw());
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

    /// A thumbnail is the editor's own pixels: a child window painted one colour inside the host
    /// window (as a plugin's GUI is) comes back in that colour, right side up, opaque.
    #[test]
    fn capture_reads_the_plugins_child_window_pixels() {
        use windows_sys::Win32::Graphics::Gdi::CreateSolidBrush;
        use windows_sys::Win32::UI::WindowsAndMessaging::{WS_CHILD, WS_VISIBLE};
        std::thread::Builder::new()
            .name("main".into())
            .spawn(|| {
                let window = HostWindow::new("capture test", 160.0, 100.0).expect("host window");
                window.raise();
                let class = wide("SoundCraftClapCaptureTest");
                // SAFETY: a solid brush owned by the class for the rest of the process.
                let brush = unsafe { CreateSolidBrush(0x0028_28C8) };
                let wc = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    style: 0,
                    lpfnWndProc: Some(DefWindowProcW),
                    cbClsExtra: 0,
                    cbWndExtra: 0,
                    // SAFETY: null asks for this process's module handle.
                    hInstance: unsafe { GetModuleHandleW(std::ptr::null()) },
                    hIcon: std::ptr::null_mut(),
                    hCursor: std::ptr::null_mut(),
                    hbrBackground: brush,
                    lpszMenuName: std::ptr::null(),
                    lpszClassName: class.as_ptr(),
                    hIconSm: std::ptr::null_mut(),
                };
                // SAFETY: a filled-in class whose strings outlive the call.
                unsafe { RegisterClassExW(&wc) };
                // SAFETY: the registered class, a child of our live host window.
                let child = unsafe {
                    CreateWindowExW(
                        0,
                        class.as_ptr(),
                        std::ptr::null(),
                        WS_CHILD | WS_VISIBLE,
                        0,
                        0,
                        160,
                        40,
                        window.parent(),
                        std::ptr::null_mut(),
                        GetModuleHandleW(std::ptr::null()),
                        std::ptr::null(),
                    )
                };
                assert!(!child.is_null(), "child window");
                // The compositor shows a new window's first paint a moment later (a real editor has
                // been open for a while when it is captured): try for up to two seconds.
                let red = |px: &[u8], w: u32, _h: u32| {
                    let i = (20 * w as usize + (w / 2) as usize) * 4;
                    px[i] > 150 && px[i + 1] < 90
                };
                let mut shot = capture(window.raw()).expect("capture");
                for _ in 0..40 {
                    if red(&shot.2, shot.0, shot.1) {
                        break;
                    }
                    service(window.raw());
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    shot = capture(window.raw()).expect("capture");
                }
                let (w, h, px) = shot;
                assert!(w >= 100 && h >= 60, "{w}x{h}");
                assert_eq!(px.len(), w as usize * h as usize * 4);
                let at = |x: u32, y: u32| {
                    let i = (y as usize * w as usize + x as usize) * 4;
                    [px[i], px[i + 1], px[i + 2], px[i + 3]]
                };
                // The plugin's child fills the top 40 rows only: red there, not below, so an image upside down fails.
                for (x, y) in [(w / 2, 20), (2, 2), (w - 3, 37)] {
                    let [r, g, b, a] = at(x, y);
                    assert!(r > 150 && g < 90 && b < 90 && a == 255, "pixel at {x},{y} is {r},{g},{b},{a}");
                }
                for (x, y) in [(w / 2, h - 3), (2, h - 3)] {
                    let [r, g, b, a] = at(x, y);
                    assert!(!(r > 150 && g < 90 && b < 90) && a == 255, "below the child, pixel at {x},{y} is {r},{g},{b},{a}");
                }
                window.close();
            })
            .expect("spawn")
            .join()
            .expect("join");
    }

    /// An editor window larger than the capture limit is refused before its pixels are allocated.
    #[test]
    fn a_window_too_large_to_capture_is_refused() {
        std::thread::Builder::new()
            .name("main".into())
            .spawn(|| {
                let window = HostWindow::new("capture limit test", 200.0, 100.0).expect("host window");
                // A child window keeps the size it is given (a top-level one is kept to the screen), as a plugin's
                // editor inside the host window does.
                let class = wide("STATIC");
                // SAFETY: a system class, as a child of our live host window.
                let big = unsafe {
                    CreateWindowExW(
                        0,
                        class.as_ptr(),
                        std::ptr::null(),
                        windows_sys::Win32::UI::WindowsAndMessaging::WS_CHILD,
                        0,
                        0,
                        9000,
                        2000,
                        window.parent(),
                        std::ptr::null_mut(),
                        GetModuleHandleW(std::ptr::null()),
                        std::ptr::null(),
                    )
                };
                assert!(!big.is_null(), "child window");
                let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
                // SAFETY: our live child window and a RECT to write into.
                unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetClientRect(big, &mut r) };
                let (w, h) = (r.right - r.left, r.bottom - r.top);
                assert!(i64::from(w) * i64::from(h) > 16 * 1024 * 1024, "the window is larger than the limit: {w}x{h}");
                let err = capture_window(big).expect_err("refused");
                assert!(err.contains("too large"), "{err}");
                window.close();
            })
            .expect("spawn")
            .join()
            .expect("join");
    }
}
