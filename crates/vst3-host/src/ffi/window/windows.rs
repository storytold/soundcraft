use std::ffi::{c_char, c_void};
use std::sync::OnceLock;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetActiveWindow, GetFocus, GetKeyState, VK_CONTROL, VK_SHIFT, VK_SPACE};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, GA_ROOT, GWL_EXSTYLE,
    GWL_STYLE, GetAncestor, GetClassNameW, GetWindowLongPtrW, IDC_ARROW, IsWindow, IsWindowVisible, LoadCursorW, RegisterClassExW, SW_HIDE, SW_SHOW,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SetForegroundWindow, SetWindowPos, SetWindowsHookExW, ShowWindow, WH_KEYBOARD, WM_CLOSE, WNDCLASSEXW,
    WS_CAPTION, WS_CLIPCHILDREN, WS_OVERLAPPED, WS_SYSMENU,
};

pub const PLATFORM_TYPE: Option<*const c_char> = Some(vst3::Steinberg::kPlatformTypeHWND);

/// Rust names the process's first thread "main"; the app runs its UI (and message loop) there.
pub fn on_main_thread() -> bool {
    std::thread::current().name() == Some("main")
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().filter(|&c| c != 0).chain(Some(0)).collect()
}

const STYLE: u32 = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;

/// The editor window class (see [`class_name`]).
const CLASS_NAME: &str = "SoundCraftVst3Editor";

/// The window class of `hwnd`, lossily decoded.
fn class_of(hwnd: HWND) -> String {
    let mut buf = [0u16; 64];
    // SAFETY: `buf` is writable for the `buf.len()` characters passed; a bad handle only returns 0.
    let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    String::from_utf16_lossy(&buf[..usize::try_from(n).unwrap_or(0).min(buf.len())])
}

/// Standard text-entry controls: a space typed there is text, not a transport key.
fn is_text_class(class: &str) -> bool {
    let c = class.to_ascii_lowercase();
    c.starts_with("edit") || c.starts_with("richedit") || c.starts_with("combo")
}

/// Whether the key goes to an editor window (or a plugin child of one) that isn't a text control.
fn editor_has_keyboard() -> bool {
    // SAFETY: `GetFocus` takes no arguments; it reports this thread's focused window (or null).
    let focus = unsafe { GetFocus() };
    if focus.is_null() {
        return false;
    }
    // SAFETY: `focus` was just returned for this thread; the call only reads the window tree.
    let root = unsafe { GetAncestor(focus, GA_ROOT) };
    !root.is_null() && class_of(root) == CLASS_NAME && !is_text_class(&class_of(focus))
}

/// Keyboard hook of the main thread. The editor window and the plugin windows in it get their keys
/// directly, so the app's own window never sees them: Space (alone, Shift or Ctrl, not held down)
/// is noted for the UI, which runs the transport command (see `editor_keys`). The key is passed on
/// either way, so a plugin that uses Space itself still gets it.
unsafe extern "system" fn key_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // HC_ACTION is 0; a negative code must be passed on untouched.
    if code == 0 && wparam == usize::from(VK_SPACE) {
        let flags = lparam as u32;
        let released = flags & (1 << 31) != 0;
        let repeat = flags & (1 << 30) != 0;
        let alt = flags & (1 << 29) != 0;
        if !released && !repeat && !alt && editor_has_keyboard() {
            // SAFETY: `GetKeyState` takes a virtual-key code and only reads the key state.
            let (shift, ctrl) = unsafe { (GetKeyState(i32::from(VK_SHIFT)) < 0, GetKeyState(i32::from(VK_CONTROL)) < 0) };
            crate::editor_keys::post(shift, ctrl);
        }
    }
    // SAFETY: passing the hook's own arguments on to the next hook; a null hook handle is allowed.
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
}

/// Installs the keyboard hook on the calling (main) thread, once.
fn install_key_hook() {
    static INSTALLED: OnceLock<()> = OnceLock::new();
    INSTALLED.get_or_init(|| {
        // SAFETY: a thread-local hook (null module, this thread's id) whose procedure is a plain
        // function that lives for the whole process.
        let hook = unsafe { SetWindowsHookExW(WH_KEYBOARD, Some(key_hook), std::ptr::null_mut(), GetCurrentThreadId()) };
        if hook.is_null() {
            log::warn!("VST3 editors: cannot watch for Space, so it won't start or stop playback from an editor window");
        }
    });
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_CLOSE {
        // SAFETY: `hwnd` is the window this procedure was called for.
        unsafe { ShowWindow(hwnd, SW_HIDE) };
        return 0;
    }
    // SAFETY: default handling of a message for the window it was sent to.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Registers the window class once; the name lives for the whole process.
fn class_name() -> Option<&'static [u16]> {
    static CLASS: OnceLock<Option<Vec<u16>>> = OnceLock::new();
    CLASS
        .get_or_init(|| {
            let name = wide(CLASS_NAME);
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
            return Err("not on the main thread".into());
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
        install_key_hook();
        Ok(HostWindow { hwnd })
    }

    /// The window handle (for the plug frame's resizes).
    pub fn raw(&self) -> *mut c_void {
        self.hwnd
    }

    /// The `HWND` the plugin view creates its child window in.
    pub fn parent(&self) -> *mut c_void {
        self.live().unwrap_or(std::ptr::null_mut())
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

    pub fn close(self) {
        if let Some(h) = self.live() {
            // SAFETY: our own live window; the view was detached before (see `teardown`).
            unsafe { DestroyWindow(h) };
        }
    }
}

/// Resizes a host window's client area (`window` from [`HostWindow::raw`]); main thread only.
pub fn resize(window: *mut c_void, w: f64, h: f64) {
    // SAFETY: `IsWindow` accepts any value.
    if !on_main_thread() || window.is_null() || unsafe { IsWindow(window) } == 0 {
        return;
    }
    // SAFETY: a live window of this thread; style values are read, not changed.
    let (style, ex) = unsafe { (GetWindowLongPtrW(window, GWL_STYLE) as u32, GetWindowLongPtrW(window, GWL_EXSTYLE) as u32) };
    let (ow, oh) = outer_size(style, ex, w, h);
    // SAFETY: as above; only the size changes.
    unsafe { SetWindowPos(window, std::ptr::null_mut(), 0, 0, ow, oh, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE) };
}

/// Hides every top-level window of the calling thread: the app's own window and any plugin editor
/// windows. Used at exit, so the windows vanish at once while plugins are still being unloaded.
pub(crate) fn hide_thread_windows() {
    unsafe extern "system" fn hide(hwnd: HWND, _: LPARAM) -> i32 {
        // SAFETY: `hwnd` is a window handle Windows just handed to this callback.
        unsafe { ShowWindow(hwnd, SW_HIDE) };
        1
    }
    // SAFETY: the callback only hides the windows it is given and does not outlive the call.
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::EnumThreadWindows(GetCurrentThreadId(), Some(hide), 0) };
}
