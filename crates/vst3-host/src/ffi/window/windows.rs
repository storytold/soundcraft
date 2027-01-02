use super::sizer::{ViewSizer, sizing_rect};
use soundcraft_dsp::Dock;
use std::cell::RefCell;
use std::ffi::{c_char, c_void};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use windows_sys::Win32::Foundation::{
    ERROR_INVALID_WINDOW_HANDLE, GetLastError, HANDLE, HMODULE, HWND, LPARAM, LRESULT, POINT, RECT, SetLastError, WPARAM,
};
use windows_sys::Win32::Graphics::Gdi::{
    CombineRgn, CreateRectRgn, DeleteObject, EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromPoint, MonitorFromWindow, RDW_ALLCHILDREN, RDW_INTERNALPAINT, RDW_UPDATENOW, RGN_DIFF, RedrawWindow, SetWindowRgn,
};
use windows_sys::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW, GetModuleHandleExW, GetModuleHandleW,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentThreadId, GetProcessIoCounters, IO_COUNTERS};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetActiveWindow, GetAsyncKeyState, GetFocus, GetKeyState, SetActiveWindow, SetFocus, VK_CONTROL, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON, VK_SHIFT,
    VK_SPACE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, CS_GLOBALCLASS, CS_HREDRAW, CS_VREDRAW, CallNextHookEx, CallWindowProcA, CallWindowProcW, CreateWindowExW, DefWindowProcA,
    DefWindowProcW, DestroyWindow, DispatchMessageW, EnumChildWindows, EnumThreadWindows, FindWindowExW, GA_PARENT, GA_ROOT, GCLP_WNDPROC,
    GUI_INMENUMODE, GUITHREADINFO, GW_OWNER, GWL_EXSTYLE, GWL_STYLE, GWLP_HINSTANCE, GWLP_HWNDPARENT, GWLP_USERDATA, GWLP_WNDPROC, GetAncestor,
    GetClassInfoExW, GetClassLongPtrA, GetClassLongPtrW, GetClassNameW, GetClientRect, GetCursorPos, GetGUIThreadInfo, GetPropW, GetWindow,
    GetWindowLongPtrA, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, HC_ACTION, HHOOK, HWND_MESSAGE, HWND_TOP, IDC_ARROW, IsChild,
    IsIconic, IsWindow, IsWindowUnicode, IsWindowVisible, LoadCursorW, MSG, PM_REMOVE, PeekMessageW, PostMessageW, PostQuitMessage, RegisterClassExW,
    RemovePropW, SIZE_MINIMIZED, SW_HIDE, SW_SHOW, SW_SHOWNA, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    SetForegroundWindow, SetParent, SetPropW, SetWindowLongPtrA, SetWindowLongPtrW, SetWindowPos, SetWindowTextW, SetWindowsHookExW, ShowWindow,
    UnhookWindowsHookEx, WH_GETMESSAGE, WH_KEYBOARD, WM_APP, WM_CLOSE, WM_CREATE, WM_IME_COMPOSITION, WM_IME_COMPOSITIONFULL, WM_IME_ENDCOMPOSITION,
    WM_IME_NOTIFY, WM_IME_SELECT, WM_IME_SETCONTEXT, WM_IME_STARTCOMPOSITION, WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_NCDESTROY, WM_PARENTNOTIFY, WM_QUIT,
    WM_RBUTTONDOWN, WM_SIZE, WM_SIZING, WM_TIMER, WNDCLASSEXW, WNDPROC, WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN, WS_MAXIMIZEBOX, WS_MINIMIZEBOX,
    WS_OVERLAPPED, WS_POPUP, WS_SYSMENU, WS_THICKFRAME, WindowFromPoint,
};
use windows_sys::core::{PCWSTR, w};

pub const PLATFORM_TYPE: Option<*const c_char> = Some(vst3::Steinberg::kPlatformTypeHWND);

/// The thread the host registered as its UI thread. A thread name is not identity: any worker
/// can be called "main", while plugin callbacks documented as UI-thread calls must not follow it.
pub fn on_main_thread() -> bool {
    super::on_registered_ui_thread()
}

/// Whether a mouse button is down with the pointer on one of these host windows: taking hold of a
/// control in a plugin's window begins so.
pub fn mouse_down() -> bool {
    // SAFETY: reads the state of three keys; no pointers.
    [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON].into_iter().any(|key| unsafe { GetAsyncKeyState(i32::from(key)) } < 0) && pointer_on_host_window()
}

fn pointer_on_host_window() -> bool {
    let (mut at, mut name) = (POINT { x: 0, y: 0 }, [0u16; 64]);
    // SAFETY: `at` and `name` are valid, writable and live through the calls, and `name`'s length is
    // passed along; the window functions accept a null or stale handle.
    let len = unsafe {
        if GetCursorPos(&mut at) == 0 {
            return false;
        }
        GetClassNameW(GetAncestor(WindowFromPoint(at), GA_ROOT), name.as_mut_ptr(), name.len() as i32)
    };
    let name = usize::try_from(len).ok().and_then(|len| name.get(..len)).unwrap_or_default();
    !name.is_empty() && class_name().is_some_and(|class| class.strip_suffix(&[0]) == Some(name))
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().filter(|&c| c != 0).chain(Some(0)).collect()
}

const STYLE: u32 = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;

/// The editor window class (see [`class_name`]).
const CLASS_NAME: &str = "SoundCraftVst3Editor";
/// The one of `soundcraft-clap-host`'s editor windows, which [`key_hook`] watches too.
const CLAP_CLASS_NAME: &str = "SoundCraftClapEditor";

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

/// Whether this thread shows a caret, as a text field does, or a menu.
fn typing_or_in_menu() -> bool {
    // SAFETY: plain data, for which zeroes are valid.
    let mut gui: GUITHREADINFO = unsafe { std::mem::zeroed() };
    gui.cbSize = std::mem::size_of::<GUITHREADINFO>() as u32;
    // SAFETY: this thread's own state, written to `gui`, whose size is given.
    let known = unsafe { GetGUIThreadInfo(GetCurrentThreadId(), &mut gui) } != 0;
    known && (!gui.hwndCaret.is_null() || gui.flags & GUI_INMENUMODE != 0)
}

/// The editor window of a VST3 or CLAP plugin that has the keyboard, itself or in a plugin's window in it: one of its own,
/// or one docked in SoundCraft's plugin window.
fn editor_with_keyboard() -> Option<HWND> {
    // SAFETY: `GetFocus` takes no arguments; it reports this thread's focused window (or null).
    let mut h = unsafe { GetFocus() };
    while !h.is_null() {
        if matches!(class_of(h).as_str(), CLASS_NAME | CLAP_CLASS_NAME) {
            return Some(h);
        }
        // SAFETY: a window of this thread; only reads the one it is in, which is null for a top-level window's desktop.
        h = unsafe { GetAncestor(h, GA_PARENT) };
    }
    None
}

/// Keyboard hook of the main thread, for the editors of both plugin formats. The editor window and the plugin windows in
/// it get their keys directly, so the app's own window never sees them: Space (alone, Shift or Ctrl, not held down) is
/// noted for the UI, which runs the transport command (see `editor_keys`). An editor in a window of its own gets the key
/// too, so a plugin that uses Space itself still works. One docked in SoundCraft's window doesn't: a plugin that hands on
/// the keys it doesn't use would give it to SoundCraft a second time.
unsafe extern "system" fn key_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && wparam == usize::from(VK_SPACE) {
        let flags = lparam as u32;
        let released = flags & (1 << 31) != 0;
        let repeat = flags & (1 << 30) != 0;
        let alt = flags & (1 << 29) != 0;
        // SAFETY: `GetFocus` takes no arguments; it reports this thread's focused window (or null).
        let text = || is_text_class(&class_of(unsafe { GetFocus() })) || typing_or_in_menu();
        if !released
            && !alt
            && let Some(editor) = editor_with_keyboard().filter(|_| !text())
        {
            if !repeat {
                // SAFETY: `GetKeyState` takes a virtual-key code and only reads the key state.
                let (shift, ctrl) = unsafe { (GetKeyState(i32::from(VK_SHIFT)) < 0, GetKeyState(i32::from(VK_CONTROL)) < 0) };
                crate::editor_keys::post(shift, ctrl);
            }
            if is_docked(editor) {
                return 1;
            }
        }
    }
    // SAFETY: passing the hook's own arguments on to the next hook; a null hook handle is allowed.
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
}

/// Installs the keyboard hook on the calling (main) thread, once.
pub(crate) fn install_key_hook() {
    static INSTALLED: OnceLock<()> = OnceLock::new();
    INSTALLED.get_or_init(|| {
        // SAFETY: a thread-local hook (null module, this thread's id) whose procedure is a plain
        // function that lives for the whole process.
        let hook = unsafe { SetWindowsHookExW(WH_KEYBOARD, Some(key_hook), std::ptr::null_mut(), GetCurrentThreadId()) };
        if hook.is_null() {
            log::warn!("Plugin editors: cannot watch for Space, so it won't start or stop playback from an editor window");
        }
    });
}

/// What the window procedure shares with its `HostWindow`, kept in the window's user data
/// (one `Arc` reference, stored by `new` and released on `WM_NCDESTROY`).
#[derive(Default)]
struct WindowState {
    /// Set once by `set_sizer`.
    sizer: OnceLock<Arc<ViewSizer>>,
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
fn window_sizer(hwnd: HWND) -> Option<Arc<ViewSizer>> {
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

/// Whether a host window is inside a window of SoundCraft's (see [`HostWindow::dock`]).
fn is_docked(h: HWND) -> bool {
    // SAFETY: a window of this thread (or a stale handle, which reads as 0); the style is only read.
    (unsafe { GetWindowLongPtrW(h, GWL_STYLE) } as u32) & WS_CHILD != 0
}

/// The top-level window a host window is in: SoundCraft's when it is docked, or else itself.
fn top_level(h: HWND) -> HWND {
    // SAFETY: a live window of this thread; only walks its parents.
    let root = unsafe { GetAncestor(h, GA_ROOT) };
    if root.is_null() { h } else { root }
}

thread_local! {
    /// The docked host windows, each with the hook that takes the keyboard back from them ([`hand_back_keyboard`]).
    static DOCKED: RefCell<Vec<(HWND, HHOOK)>> = const { RefCell::new(Vec::new()) };
}

fn watch_clicks(h: HWND) {
    // SAFETY: a hook on this thread's own messages, taken off by `stop_watching` before the window goes.
    let hook = unsafe { SetWindowsHookExW(WH_GETMESSAGE, Some(hand_back_keyboard), std::ptr::null_mut(), GetCurrentThreadId()) };
    if !hook.is_null() {
        DOCKED.with_borrow_mut(|docked| docked.push((h, hook)));
    }
}

fn stop_watching(h: HWND) {
    let hooks: Vec<HHOOK> = DOCKED.with_borrow_mut(|docked| docked.extract_if(.., |(window, _)| *window == h).map(|(_, hook)| hook).collect());
    for hook in hooks {
        // SAFETY: a hook `watch_clicks` installed on this thread, taken out of the list, so removed once.
        unsafe { UnhookWindowsHookEx(hook) };
    }
}

/// Gives SoundCraft's window the keyboard back for a click on what is around a docked editor: Windows leaves it with the
/// editor there, and the rows' text fields without.
unsafe extern "system" fn hand_back_keyboard(code: i32, removed: WPARAM, message: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && removed == PM_REMOVE as usize {
        // SAFETY: for `WH_GETMESSAGE`, `message` points to the message being returned.
        let msg = unsafe { &*(message as *const MSG) };
        if matches!(msg.message, WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN) && around_docked(msg.hwnd) {
            // SAFETY: a live window of this thread.
            unsafe { SetFocus(msg.hwnd) };
        }
    }
    // SAFETY: passes on what the hook was called with.
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, removed, message) }
}

/// Whether `h` is SoundCraft's window around a docked editor that has the keyboard.
fn around_docked(h: HWND) -> bool {
    // SAFETY: only asks which window of this thread has the keyboard.
    let focus = unsafe { GetFocus() };
    !focus.is_null() && in_docked(focus) && top_level(focus) == h
}

fn in_docked(h: HWND) -> bool {
    // SAFETY: `IsChild` accepts any value.
    DOCKED.with_borrow(|docked| docked.iter().any(|(window, _)| *window == h || unsafe { IsChild(*window, h) } != 0))
}

/// Shows all of a docked window but what is `covered`, or everything.
fn cut_out(h: HWND, w: i32, height: i32, covered: &[[i32; 4]]) {
    // SAFETY: a live window of this thread; every region is created here and freed, except the one
    // `SetWindowRgn` took, which belongs to the system from then on.
    unsafe {
        if covered.is_empty() {
            SetWindowRgn(h, std::ptr::null_mut(), 1);
            return;
        }
        let shown = CreateRectRgn(0, 0, w, height);
        for &[left, top, right, bottom] in covered {
            let part = CreateRectRgn(left, top, right, bottom);
            CombineRgn(shown, shown, part, RGN_DIFF);
            DeleteObject(part);
        }
        if SetWindowRgn(h, shown, 1) == 0 {
            DeleteObject(shown);
        }
    }
}

/// The app window: the last of a window's owners. An editor opened while another one was active
/// belongs to that one.
fn app_window(h: HWND) -> Option<HWND> {
    // SAFETY: only walks the owners of a live window of this thread, up to a null end.
    let owner = |h: &HWND| Some(unsafe { GetWindow(*h, GW_OWNER) }).filter(|o| !o.is_null());
    std::iter::successors(owner(&top_level(h)), owner).last()
}

/// Whether the app window is minimized.
fn app_minimized(h: HWND) -> bool {
    // SAFETY: the app window is a live window of this thread.
    app_window(h).is_some_and(|app| unsafe { IsIconic(app) } != 0)
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_CLOSE => {
            // The editor is closed from now on, though the link tears it down only at its next
            // `idle`: no resize reaches the view meanwhile (deferred when this close runs inside
            // a call into the view).
            if let Some(s) = window_sizer(hwnd) {
                drop(s.take_view());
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
        // Live user resizes: keep the dragged edges at a size the view accepts.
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
        // Every completed resize: settle on the constrained size and tell the view.
        WM_SIZE if wparam != SIZE_MINIMIZED as usize => {
            if let Some(s) = window_sizer(hwnd) {
                let (w, h) = (f64::from((lparam & 0xFFFF) as u16), f64::from(((lparam >> 16) & 0xFFFF) as u16));
                // The user placed the window: a resize they drag never moves it.
                s.user_resized(w, h, |cw, ch| resize_without_moving(hwnd, cw, ch));
            }
        }
        // The plugin made a window inside: it may take the keyboard before the next frame.
        WM_PARENTNOTIFY if wparam as u32 & 0xFFFF == WM_CREATE => guard_window(lparam as HWND),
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
            let name = wide(CLASS_NAME);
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
            return Err("not on the main thread".into());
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
        install_key_hook();
        Ok(HostWindow { hwnd, state })
    }

    /// The window handle (for the plug frame's resizes).
    pub fn raw(&self) -> *mut c_void {
        self.hwnd
    }

    /// Routes the window's resizes through `sizer` (the window procedure reads it from the
    /// window's state). Once per window.
    pub fn set_sizer(&mut self, sizer: &Arc<ViewSizer>) {
        let _ = self.state.sizer.set(sizer.clone());
    }

    /// Gives the window a sizing border (the view said `canResize`), or takes it away,
    /// keeping the client size.
    pub fn set_resizable(&self, resizable: bool) {
        // A docked one is resized by the window it is in.
        let Some(h) = self.live().filter(|h| !is_docked(*h)) else { return };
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

    /// The `HWND` the plugin view creates its child window in.
    pub fn parent(&self) -> *mut c_void {
        self.live().unwrap_or(std::ptr::null_mut())
    }

    /// Shows the window and brings it forward. One the user closed stays closed: its plugin is
    /// off resizes already, and the editor link frees it and makes a new one.
    pub fn raise(&self) {
        if let Some(h) = self.live().filter(|_| self.is_open()) {
            mark_aside(h, false);
            guard_text_input(h);
            // SAFETY: a live window of this thread.
            unsafe {
                ShowWindow(h, SW_SHOW);
                SetForegroundWindow(top_level(h));
            }
        }
    }

    pub fn set_title(&self, title: &str) {
        if let Some(h) = self.live() {
            // SAFETY: a live window of this thread; a NUL-terminated string that outlives the call.
            unsafe { SetWindowTextW(h, wide(title).as_ptr()) };
        }
    }

    /// The window exists and the user has not closed it (it may be hidden with its
    /// minimized owner).
    pub fn is_open(&self) -> bool {
        self.live().is_some() && !self.state.closed.load(Ordering::Relaxed)
    }

    /// Hides the window while SoundCraft asks something, or shows it again without activating it.
    /// Windows keeps an owned window above its owner, so it would cover the question. The app
    /// window becomes the active one, which gives the question the keyboard. Hiding the window does
    /// that by itself only while SoundCraft is in front.
    /// It comes back above its owner, and not while that is minimized.
    pub fn set_aside(&self, aside: bool) {
        let Some(h) = self.live() else { return };
        // A docked one goes with the window it is in.
        let top = top_level(h);
        // SAFETY: a live window of this thread, here and below.
        if aside && unsafe { IsWindowVisible(h) } != 0 {
            mark_aside(h, true);
            // SAFETY: as above; the app window is one of this thread too.
            unsafe {
                if GetActiveWindow() == top
                    && let Some(app) = app_window(h)
                {
                    SetActiveWindow(app);
                }
                ShowWindow(top, SW_HIDE);
            }
        } else if !aside && is_aside(h) && !app_minimized(h) {
            mark_aside(h, false);
            // SAFETY: as above.
            unsafe { ShowWindow(top, SW_SHOWNA) };
        }
    }

    /// Puts the window inside a window of SoundCraft's, without a frame of its own, or moves it there.
    /// Its client size stays. False when that window is gone.
    pub fn dock(&self, dock: &Dock) -> bool {
        let parent = dock.window as HWND;
        // SAFETY: `IsWindow` accepts any value.
        let Some(h) = self.live().filter(|_| unsafe { IsWindow(parent) } != 0) else { return false };
        let mut c = RECT::default();
        // SAFETY: a live window of this thread; `c` is writable.
        unsafe { GetClientRect(h, &mut c) };
        let first = !is_docked(h);
        if first {
            const FRAME: u32 = WS_CAPTION | WS_SYSMENU | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_POPUP;
            // SAFETY: two live windows, `h` of this thread. A window becomes a child by its style first,
            // then by its parent. An owner keeps `parent` in front of the app's main window.
            unsafe {
                if IsWindow(dock.owner as HWND) != 0 && top_level(parent) == parent {
                    SetWindowLongPtrW(parent, GWLP_HWNDPARENT, dock.owner as _);
                    // Windows keeps an owned window in front from the next change of order on.
                    SetWindowPos(parent, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                }
                let style = GetWindowLongPtrW(h, GWL_STYLE) as u32;
                SetWindowLongPtrW(h, GWL_STYLE, ((style & !FRAME) | WS_CHILD) as _);
                SetParent(h, parent);
            }
            watch_clicks(h);
        }
        let flags = if first { SWP_FRAMECHANGED | SWP_NOACTIVATE } else { SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE };
        // SAFETY: as above.
        unsafe { SetWindowPos(h, HWND_TOP, dock.x, dock.y, c.right, c.bottom, flags) };
        cut_out(h, c.right, c.bottom, &dock.covered);
        true
    }

    /// The docked window's size.
    pub fn docked(&self) -> Option<(u32, u32)> {
        let h = self.live().filter(|h| is_docked(*h))?;
        let mut c = RECT::default();
        // SAFETY: a live window of this thread; `c` is writable.
        unsafe { GetClientRect(h, &mut c) };
        Some((c.right.max(0) as u32, c.bottom.max(0) as u32))
    }

    /// Takes a docked window out again, hidden: the window it is in may go away before the plugin let go
    /// of this one, and would take it along.
    pub fn undock(&self) {
        let Some(h) = self.live().filter(|h| is_docked(*h)) else { return };
        stop_watching(h);
        // SAFETY: a live window of this thread, hidden before it becomes a top-level one.
        unsafe {
            ShowWindow(h, SW_HIDE);
            SetParent(h, std::ptr::null_mut());
            let style = GetWindowLongPtrW(h, GWL_STYLE) as u32;
            SetWindowLongPtrW(h, GWL_STYLE, ((style & !WS_CHILD) | STYLE) as _);
        }
    }

    pub fn close(self) {
        if let Some(h) = self.live() {
            stop_watching(h);
            // SAFETY: our own live window; the view was detached before (see `teardown`).
            unsafe { DestroyWindow(h) };
        }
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

/// Regular service on the main thread (#1447): while the transport plays eframe always keeps a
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
    // Also those the plugin made elsewhere and moved in.
    guard_text_input(window);
    pump_timers();
    // One of the timers may have closed the window.
    // SAFETY: `IsWindow` accepts any value.
    if window.is_null() || unsafe { IsWindow(window) } == 0 {
        return;
    }
    // SAFETY: a live window of this thread; ALLCHILDREN reaches the plugin's child windows.
    unsafe { RedrawWindow(window, std::ptr::null(), std::ptr::null_mut(), RDW_UPDATENOW | RDW_ALLCHILDREN) };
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

/// The outer size and current outer rectangle for a host window resize, or `None` when the
/// handle is not a live window of the main thread.
fn resize_geometry(window: *mut c_void, w: f64, h: f64) -> Option<(i32, i32, RECT)> {
    // SAFETY: `IsWindow` accepts any value.
    if !on_main_thread() || window.is_null() || unsafe { IsWindow(window) } == 0 {
        return None;
    }
    let (ow, oh) = outer_for(window, w, h);
    let mut rect = RECT::default();
    // SAFETY: a live window of this thread; `rect` is valid, writable memory.
    if unsafe { GetWindowRect(window, &mut rect) } == 0 {
        return None;
    }
    Some((ow, oh, rect))
}

/// Where the resized window should go, or its current position when no correction is needed.
fn corrected_position(work: RECT, ow: i32, oh: i32, rect: RECT) -> (i32, i32) {
    let candidate = rect_at(rect.left, rect.top, ow, oh);
    resize_position(rect.left, rect.top, ow, oh, &work_areas_intersecting(candidate), work)
}

/// Resizes a host window's client area, optionally correcting its position in the same call.
fn resize_window(window: *mut c_void, w: f64, h: f64, correct_position: bool) {
    let Some((ow, oh, rect)) = resize_geometry(window, w, h) else { return };
    let (x, y) = if correct_position { corrected_position(work_area_of(window), ow, oh, rect) } else { (rect.left, rect.top) };
    // A docked window's place is in the window it is in, not on the screen.
    let stays = if is_docked(window) { SWP_NOMOVE } else { 0 };
    // SAFETY: a live window of this thread; the window keeps its negotiated size.
    unsafe { SetWindowPos(window, std::ptr::null_mut(), x, y, ow, oh, SWP_NOZORDER | SWP_NOACTIVATE | stays) };
}

/// Offers a docked host window another client size, as a drag of a window's border does: what `WM_SIZE`
/// settles on is what the plugin takes. Main thread only.
pub fn offer_size(window: *mut c_void, w: f64, h: f64) {
    // SAFETY: `IsWindow` accepts any value.
    if !on_main_thread() || window.is_null() || unsafe { IsWindow(window) } == 0 || !is_docked(window) {
        return;
    }
    // SAFETY: a live window of this thread; only its size changes.
    unsafe { SetWindowPos(window, std::ptr::null_mut(), 0, 0, w as i32, h as i32, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE) };
}

/// Resizes a host window's client area (`window` from [`HostWindow::raw`]); main thread only.
/// The negotiated size itself is kept; only the position is corrected when the resized window
/// would otherwise leave the visible monitor work areas (#1448).
pub fn resize(window: *mut c_void, w: f64, h: f64) {
    resize_window(window, w, h, true);
}

/// Resizes a host window's client area without moving it yet. Plugin-initiated VST3 resizes use
/// this until `onSize` accepts, so a refusal can restore the size without losing the position.
pub fn resize_without_moving(window: *mut c_void, w: f64, h: f64) {
    resize_window(window, w, h, false);
}

/// The work area of the monitor a host window is mostly on, read before the window changes size
/// (a grown window may be mostly on a neighbouring monitor); `None` when the handle is not a live
/// window of the main thread. Pass it to [`correct_resize_position`].
pub fn work_area(window: *mut c_void) -> Option<RECT> {
    // SAFETY: `IsWindow` accepts any value.
    if !on_main_thread() || window.is_null() || unsafe { IsWindow(window) } == 0 {
        return None;
    }
    Some(work_area_of(window))
}

/// Corrects the position of a host window whose client resize was accepted, leaving its size alone.
/// `work` is the work area read by [`work_area`] before the resize.
pub fn correct_resize_position(window: *mut c_void, w: f64, h: f64, work: RECT) {
    let Some((ow, oh, rect)) = resize_geometry(window, w, h) else { return };
    let (x, y) = corrected_position(work, ow, oh, rect);
    if is_docked(window) || (x, y) == (rect.left, rect.top) {
        return;
    }
    // SAFETY: a live window of this thread; only its position changes.
    unsafe { SetWindowPos(window, std::ptr::null_mut(), x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE) };
}

/// See [`crate::Repainter`].
#[derive(Clone, Copy)]
pub struct Repainter {
    /// Our own hidden window, which paints `target` when it gets [`WM_APP`].
    own: isize,
    target: isize,
}

/// When the paint that is still waiting was asked for, in ms since the first one, plus one; 0 for none.
static ASKED: AtomicU64 = AtomicU64::new(0);

/// Whether a paint may start now, see [`Repainter::allow`].
static ALLOWED: AtomicBool = AtomicBool::new(false);

impl Repainter {
    /// Main thread only (`None` elsewhere). The hidden window stays until the process ends.
    pub fn new(target: isize) -> Option<Repainter> {
        static OWN: OnceLock<Option<isize>> = OnceLock::new();
        if !on_main_thread() {
            return None;
        }
        let own = (*OWN.get_or_init(|| {
            let name = wide("SoundCraftRepaint");
            // SAFETY: null asks for this process's module handle.
            let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
            // SAFETY: an all-zero class description is valid; the fields needed are set below.
            let mut wc: WNDCLASSEXW = unsafe { std::mem::zeroed() };
            wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
            wc.lpfnWndProc = Some(repaint_proc);
            wc.hInstance = instance;
            wc.lpszClassName = name.as_ptr();
            // SAFETY: the class description and its name outlive both calls; a message-only window, never shown.
            let own = unsafe {
                RegisterClassExW(&wc);
                CreateWindowExW(0, name.as_ptr(), std::ptr::null(), 0, 0, 0, 0, 0, HWND_MESSAGE, std::ptr::null_mut(), instance, std::ptr::null())
            };
            (!own.is_null()).then_some(own as isize)
        }))?;
        Some(Repainter { own, target })
    }

    /// Whether a paint that was asked for may start, from now on (at first it may not). Turn it off while a frame runs
    /// and before the app ends: a plugin that hands out messages until none is left would be painted in there, where no
    /// frame can start. The app's event loop answers that with another paint, and so on without end. A paint that was
    /// asked for before and is still waiting then does nothing.
    pub fn allow(on: bool) {
        ALLOWED.store(on, Ordering::Relaxed);
    }

    /// Any thread. One paint waits at a time: a main thread that was busy for long doesn't paint for
    /// each time it was asked. After a second it is asked again, in case a plugin threw the message away.
    pub fn ask(&self) {
        static START: OnceLock<std::time::Instant> = OnceLock::new();
        let now = START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64 + 1;
        let asked = ASKED.load(Ordering::Relaxed);
        if asked != 0 && now.saturating_sub(asked) < 1000 {
            return;
        }
        // Another thread that asked in the meantime has posted it.
        if ASKED.compare_exchange(asked, now, Ordering::Relaxed, Ordering::Relaxed).is_err() {
            return;
        }
        // SAFETY: posting takes any window handle and fails for one that is gone; no pointers are passed.
        if unsafe { PostMessageW(self.own as HWND, WM_APP, 0, self.target) } == 0 {
            ASKED.store(0, Ordering::Relaxed);
        }
    }
}

unsafe extern "system" fn repaint_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_APP {
        if ASKED.swap(0, Ordering::Relaxed) != 0 && ALLOWED.load(Ordering::Relaxed) {
            // SAFETY: `RedrawWindow` accepts any value and fails when it names no window; no pointers are passed.
            unsafe { RedrawWindow(lparam as HWND, std::ptr::null(), std::ptr::null_mut(), RDW_INTERNALPAINT | RDW_UPDATENOW) };
        }
        return 0;
    }
    // SAFETY: default handling of a message for the window it was sent to.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Marks a plugin's inner window that has [`in_front`] before its own procedure, which the property holds.
const OWN_PROCEDURE: PCWSTR = w!("SoundCraftVst3OwnProcedure");

/// A text input message on its way through [`in_front`]: the window, the message and its two arguments.
type Input = (HWND, u32, WPARAM, LPARAM);
thread_local! {
    /// The ones this thread's guarded windows are answering just now, the innermost last.
    static ANSWERING: RefCell<Vec<Input>> = const { RefCell::new(Vec::new()) };
}

/// Keeps a plugin's inner windows from ending the app when they get the keyboard or text is typed in them. Windows then
/// sends them messages meant for text input (`WM_IME_SETCONTEXT`, `WM_IME_COMPOSITION` and others), and one that hands them
/// to `ImmIsUIMessageW` with itself as the input window gets them again from there, without end, until the stack is full.
/// [`in_front`] answers the second one. Windows that have it, and those of other threads, stay as they are.
fn guard_text_input(window: HWND) {
    unsafe extern "system" fn each(h: HWND, _: LPARAM) -> i32 {
        guard_window(h);
        1
    }
    // SAFETY: walks the windows inside a live window of this thread; `each` keeps nothing.
    unsafe { EnumChildWindows(window, Some(each), 0) };
}

/// Puts [`in_front`] before the procedure of one inner window. It stays there until the window goes: the plugin may
/// have put a procedure of its own before it meanwhile.
fn guard_window(h: HWND) {
    // SAFETY: these only read, and accept a handle whose window is gone.
    let ours = unsafe { GetWindowThreadProcessId(h, std::ptr::null_mut()) == GetCurrentThreadId() && GetPropW(h, OWN_PROCEDURE).is_null() };
    if !ours || is_windows_own(h) {
        return;
    }
    // SAFETY: a live window of this thread. Its procedure is replaced by one that hands it every message, asked for and
    // set in the window's own kind (Unicode or not), so that its text messages stay as they are. The property is there
    // before the first message comes.
    unsafe {
        let unicode = IsWindowUnicode(h) != 0;
        let own = if unicode { GetWindowLongPtrW(h, GWLP_WNDPROC) } else { GetWindowLongPtrA(h, GWLP_WNDPROC) };
        if own == 0 || SetPropW(h, OWN_PROCEDURE, own as HANDLE) == 0 {
            return;
        }
        let front = in_front as *const () as isize;
        let was = if unicode { SetWindowLongPtrW(h, GWLP_WNDPROC, front) } else { SetWindowLongPtrA(h, GWLP_WNDPROC, front) };
        if was == 0 {
            RemovePropW(h, OWN_PROCEDURE);
        }
    }
}

/// Whether a window is one of Windows' own controls, such as a text field. Plugins put procedures of their own before
/// those, and often keep the one they found in a single place for all their fields. That has to stay Windows' own.
fn is_windows_own(h: HWND) -> bool {
    let mut name = [0u16; 64];
    // SAFETY: an all-zero class description is valid; its size is set below.
    let mut class: WNDCLASSEXW = unsafe { std::mem::zeroed() };
    class.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
    // SAFETY: both only read, and write to the buffers given. No module is named, so a class a plugin keeps to itself isn't found.
    let found = unsafe {
        GetClassNameW(h, name.as_mut_ptr(), name.len() as i32) != 0 && GetClassInfoExW(std::ptr::null_mut(), name.as_ptr(), &mut class) != 0
    };
    // A plugin can offer a class of its own to the whole app, and that one is found as well.
    // Its procedure is asked for in both kinds: only the kind the class was made in gets the address, the other one a handle.
    // The window's own kind doesn't tell which, as a procedure put before it can change that.
    // SAFETY: these only read, and accept a handle whose window is gone.
    let procedures = || unsafe { [GetClassLongPtrW(h, GCLP_WNDPROC), GetClassLongPtrA(h, GCLP_WNDPROC)] };
    found && (class.style & CS_GLOBALCLASS == 0 || procedures().into_iter().any(comes_with_windows))
}

/// The procedure of a window's class, in the window's own kind (Unicode or not). 0 for a window that is gone.
fn class_procedure(h: HWND) -> usize {
    // SAFETY: these only read, and accept a handle whose window is gone.
    unsafe { if IsWindowUnicode(h) != 0 { GetClassLongPtrW(h, GCLP_WNDPROC) } else { GetClassLongPtrA(h, GCLP_WNDPROC) } }
}

/// Whether the code at `address` is in a file inside Windows' folder. Of the libraries with controls, some are in its
/// system folder and some in others.
fn comes_with_windows(address: usize) -> bool {
    let folders = |module: HMODULE| {
        let mut path = [0u16; 512];
        // SAFETY: a module of this process, and a buffer of the length given.
        let length = unsafe { GetModuleFileNameW(module, path.as_mut_ptr(), path.len() as u32) } as usize;
        String::from_utf16_lossy(&path[..length.min(path.len())]).to_lowercase()
    };
    let mut module: HMODULE = std::ptr::null_mut();
    let flags = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
    // SAFETY: only looks the address up, and writes the module to `module`. The library's name lives on.
    let (known, user32) = unsafe { (GetModuleHandleExW(flags, address as PCWSTR, &mut module) != 0, GetModuleHandleW(w!("user32.dll"))) };
    // `C:\Windows\System32\user32.dll`, without its last two parts.
    let user32 = folders(user32);
    let windows = user32.rsplitn(3, '\\').nth(2).unwrap_or_default();
    known && !windows.is_empty() && folders(module).strip_prefix(windows).is_some_and(|rest| rest.starts_with('\\'))
}

/// A message `ImmIsUIMessageW` sends on as well (seen on Windows 11), which Microsoft doesn't document.
const WM_IME_UNDOCUMENTED: u32 = 0x287;

/// How often a window may be answering the same `WM_IME_NOTIFY` at once. A plugin that switches the input method off when
/// told it came on is told again meanwhile, and has to hear that one: it says that it's off now. The same goes for
/// [`WM_IME_UNDOCUMENTED`]: what it means isn't known, so a plugin gets the repeats a change made while answering brings.
const NOTICES: usize = 4;

/// Notes that a window starts to answer `input`, and says how many this thread was answering before. `None` when the
/// window is answering the same one already, for a notice [`NOTICES`] times.
fn start_answering(input: Input) -> Option<usize> {
    let start = |answering: &RefCell<Vec<Input>>| {
        let mut answering = answering.borrow_mut();
        let before = answering.len();
        let most = if matches!(input.1, WM_IME_NOTIFY | WM_IME_UNDOCUMENTED) { NOTICES } else { 1 };
        (answering.iter().filter(|same| **same == input).count() < most).then(|| {
            answering.push(input);
            before
        })
    };
    // Without the list, which goes when the thread ends, the plugin gets everything.
    ANSWERING.try_with(start).unwrap_or(Some(0))
}

/// Hands a message to the procedure of the window's class. A plugin that kept [`in_front`] from one of its windows may call
/// it for another one of the same class, which doesn't have it.
fn for_its_class(h: HWND, unicode: bool, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: the window and arguments `in_front` was called with. The class holds a procedure, or nothing for a window
    // that is gone, which is `None`; it's asked for and called in the window's own kind.
    unsafe {
        match (std::mem::transmute::<usize, WNDPROC>(class_procedure(h)), unicode) {
            (None, true) => DefWindowProcW(h, msg, w, l),
            (None, false) => DefWindowProcA(h, msg, w, l),
            (class, true) => CallWindowProcW(class, h, msg, w, l),
            (class, false) => CallWindowProcA(class, h, msg, w, l),
        }
    }
}

/// Hands a plugin's inner window its messages. Only a text input message that comes while the window still answers the
/// same one gets Windows' ordinary answer instead (see [`guard_text_input`]).
unsafe extern "system" fn in_front(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: the window this procedure was called for, here and below. The property holds the procedure
    // `guard_window` read from it, or nothing, which is `None`.
    let (own, unicode) = unsafe { (std::mem::transmute::<HANDLE, WNDPROC>(GetPropW(h, OWN_PROCEDURE)), IsWindowUnicode(h) != 0) };
    // SAFETY: the arguments this procedure was called with, in the window's own kind.
    let ordinary = || unsafe { if unicode { DefWindowProcW(h, msg, w, l) } else { DefWindowProcA(h, msg, w, l) } };
    // SAFETY: the arguments this procedure was called with, for the window's own procedure.
    let pass_on = || unsafe {
        match (own, unicode) {
            (Some(_), true) => CallWindowProcW(own, h, msg, w, l),
            (Some(_), false) => CallWindowProcA(own, h, msg, w, l),
            (None, _) => for_its_class(h, unicode, msg, w, l),
        }
    };
    match msg {
        // The ones `ImmIsUIMessageW` sends on.
        WM_IME_SETCONTEXT
        | WM_IME_STARTCOMPOSITION
        | WM_IME_COMPOSITION
        | WM_IME_ENDCOMPOSITION
        | WM_IME_NOTIFY
        | WM_IME_COMPOSITIONFULL
        | WM_IME_SELECT
        | WM_IME_UNDOCUMENTED => {
            // The keyboard's coming, or its going, is one message whatever it asks to be shown.
            let input = if msg == WM_IME_SETCONTEXT { (h, msg, usize::from(w != 0), 0) } else { (h, msg, w, l) };
            let Some(before) = start_answering(input) else { return ordinary() };
            let answer = pass_on();
            _ = ANSWERING.try_with(|answering| answering.borrow_mut().truncate(before));
            answer
        }
        WM_NCDESTROY => {
            let answer = pass_on();
            // SAFETY: the window's last message: the property has to go before it does.
            unsafe { RemovePropW(h, OWN_PROCEDURE) };
            answer
        }
        WM_PARENTNOTIFY if w as u32 & 0xFFFF == WM_CREATE => {
            guard_window(l as HWND);
            pass_on()
        }
        _ => pass_on(),
    }
}

/// Hands the plugin whose code holds `code` the messages waiting for its own hidden windows on this
/// thread. Plugins post themselves work there to finish on the main thread, through one window for
/// all their instances. Call it before an instance goes: a message for it that arrives later finds
/// it freed, and the plugin crashes. Messages of the app and of other plugins stay where they are, and
/// so do those for windows a plugin gets from another library, unless they sit inside one of its own.
pub fn deliver_waiting(code: *const c_void) {
    // A window that keeps sending itself messages must not hold the app up, nor use up the time
    // of the ones after it: each gets what a plugin leaves waiting for one, whatever the time.
    deliver(code, &windows_of_thread(), 16, DELIVER_FOR);
}

/// The same between two blocks of an offline render, where no message loop runs: some instruments
/// load their sounds through these messages and stay silent without them. A render calls it for every
/// plugin after every block, so it looks for new windows only every [`LOOK_AGAIN`], and hands messages
/// out for [`DELIVER_BETWEEN_BLOCKS`]; what is left waits for the next block. Each window gets one
/// whatever the time, or a slow one could keep those after it from ever getting any.
pub fn deliver_between_blocks(code: *const c_void) {
    thread_local! {
        static KNOWN: RefCell<Option<(std::time::Instant, Vec<HWND>)>> = const { RefCell::new(None) };
    }
    // Taken out for the time a plugin runs, which may get back here through a message loop of its own.
    let known = KNOWN.take().filter(|(looked, _)| looked.elapsed() < LOOK_AGAIN);
    let (looked, windows) = known.unwrap_or_else(|| (std::time::Instant::now(), windows_of_thread()));
    deliver(code, &windows, 1, DELIVER_BETWEEN_BLOCKS);
    KNOWN.set(Some((looked, windows)));
}

/// This thread's top-level and message-only windows. Goes through the message-only windows of all
/// programs, some hundreds, which takes about a quarter of a millisecond.
fn windows_of_thread() -> Vec<HWND> {
    unsafe extern "system" fn collect(h: HWND, out: LPARAM) -> i32 {
        // SAFETY: `out` is the vector passed to `EnumThreadWindows` below, which outlives the call.
        unsafe { (*(out as *mut Vec<HWND>)).push(h) };
        1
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
        // SAFETY: accepts any handle, also one of a window that is gone by now.
        if unsafe { GetWindowThreadProcessId(h, std::ptr::null_mut()) } == thread {
            windows.push(h);
        }
    }
    windows
}

/// Hands the plugin whose code holds `code` the messages waiting for those of `windows` that are its
/// own and hidden: `always` of them for each window, and more until `time` is up.
fn deliver(code: *const c_void, windows: &[HWND], always: usize, time: std::time::Duration) {
    let mut module = std::ptr::null_mut();
    let flags = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
    // SAFETY: with `FROM_ADDRESS` the second argument is an address, only looked up; `module` is writable.
    if unsafe { GetModuleHandleExW(flags, code.cast(), &mut module) } == 0 {
        return;
    }
    // SAFETY: takes no arguments and cannot fail.
    let thread = unsafe { GetCurrentThreadId() };
    let started = std::time::Instant::now();
    for &h in windows {
        // SAFETY: these accept any handle, also one of a window that is gone by now.
        let own = unsafe {
            GetWindowThreadProcessId(h, std::ptr::null_mut()) == thread
                && GetWindowLongPtrW(h, GWLP_HINSTANCE) == module as isize
                && IsWindowVisible(h) == 0
        };
        let mut done = 0;
        while own && done < 1000 && (done < always || started.elapsed() < time) && dispatch(h, 0, 1) {
            done += 1;
        }
    }
}

/// The longest [`deliver_waiting`] keeps handing out messages.
const DELIVER_FOR: std::time::Duration = std::time::Duration::from_millis(100);

/// The longest [`deliver_between_blocks`] goes on to a next message: a plugin that never stops sending
/// itself some must not make a render take many times as long.
const DELIVER_BETWEEN_BLOCKS: std::time::Duration = std::time::Duration::from_millis(2);

/// How long [`deliver_between_blocks`] goes by the windows it found.
const LOOK_AGAIN: std::time::Duration = std::time::Duration::from_millis(50);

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

/// How many times this process has read from files and devices, on any thread. `None` when Windows doesn't say.
pub fn reads_of_process() -> Option<u64> {
    let mut counters = IO_COUNTERS::default();
    // SAFETY: the handle stands for this process and needs no closing; `counters` is writable.
    (unsafe { GetProcessIoCounters(GetCurrentProcess(), &mut counters) } != 0).then_some(counters.ReadOperationCount)
}

/// The longest [`pump_timers`] goes on to a next timer.
const PUMP_FOR: std::time::Duration = std::time::Duration::from_millis(5);

/// Dispatches the `WM_TIMER`s pending on this thread (main thread only), up to 32 and only for
/// [`PUMP_FOR`]. Timers that re-arm while the others run are always pending again, and would hold the
/// frame up for as long as they are served; leftovers are served next tick.
fn pump_timers() {
    let started = std::time::Instant::now();
    for _ in 0..32 {
        if !dispatch(std::ptr::null_mut(), WM_TIMER, 1) || started.elapsed() >= PUMP_FOR {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicIsize, AtomicU32, AtomicUsize, Ordering};
    use windows_sys::Win32::Foundation::HINSTANCE;
    use windows_sys::Win32::Graphics::Gdi::{GetUpdateRect, InvalidateRect};
    use windows_sys::Win32::System::LibraryLoader::LoadLibraryW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{KillTimer, PM_NOREMOVE, SendMessageW, SetTimer};

    /// An editor window that Windows hides along with its minimized owner (the app window) stays
    /// open and comes back with it. Only the user's close (`WM_CLOSE`) closes it, for good.
    #[test]
    fn host_window_is_closed_only_by_the_user() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{GW_OWNER, GetWindow, IsWindowVisible, SW_MINIMIZE, SW_RESTORE};
        // Host windows live on the app's registered UI thread, which this test thread stands in for.
        let t = std::thread::Builder::new().name("main".into()).spawn(|| {
            let _ui = crate::ffi::claim_test_ui_thread();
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

    /// Space typed in an editor is noted once, with its modifiers left to the key state. A docked editor doesn't get the
    /// key, so nothing in it can hand it to SoundCraft again; an editor in a window of its own does. A text field of the
    /// plugin keeps it in both.
    #[test]
    fn an_editors_space_is_noted_once_and_kept_from_a_docked_editor() {
        use windows_sys::Win32::UI::WindowsAndMessaging::WS_VISIBLE;
        let t = std::thread::Builder::new().name("main".into()).spawn(|| {
            let _ui = crate::ffi::claim_test_ui_thread();
            let _keys = crate::editor_keys::tests::alone();
            let app = HostWindow::new("App", 300.0, 200.0).expect("app window");
            let editor = HostWindow::new("Editor", 200.0, 100.0).expect("window");
            editor.raise();
            let child = |class: PCWSTR| {
                // SAFETY: a system class; the child goes with our live window.
                unsafe {
                    CreateWindowExW(
                        0,
                        class,
                        w!(""),
                        WS_CHILD | WS_VISIBLE,
                        0,
                        0,
                        50,
                        20,
                        editor.raw() as HWND,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null(),
                    )
                }
            };
            let (view, text) = (child(w!("STATIC")), child(w!("EDIT")));
            // Whether the press was noted, and whether the hook kept it from the plugin.
            let press = |at: HWND, flags: u32| {
                crate::editor_keys::take();
                // SAFETY: a live window of this thread; the hook only reads its arguments and the focus.
                let kept = unsafe {
                    SetFocus(at);
                    assert_eq!(GetFocus(), at, "the window has the keyboard");
                    key_hook(HC_ACTION as i32, usize::from(VK_SPACE), flags as LPARAM)
                };
                (crate::editor_keys::take().is_some(), kept != 0)
            };
            const HELD: u32 = 1 << 30;
            const RELEASED: u32 = 1 << 31;
            assert_eq!(press(view, 0), (true, false), "in a window of its own");
            assert_eq!(press(view, HELD), (false, false));
            assert_eq!(press(text, 0), (false, false), "a text field");
            let dock = Dock { window: app.raw() as _, owner: 0, x: 0, y: 0, covered: Vec::new() };
            assert!(editor.dock(&dock));
            assert_eq!(press(view, 0), (true, true), "docked");
            assert_eq!(press(view, HELD), (false, true), "held down, it neither plays again nor reaches the plugin");
            assert_eq!(press(view, RELEASED), (false, false));
            assert_eq!(press(text, 0), (false, false), "a text field in a docked editor");
            editor.undock();
            editor.close();
            app.close();
        });
        assert!(t.expect("spawn").join().is_ok());
    }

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
                let _ui = crate::ffi::claim_test_ui_thread();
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

    fn client(h: HWND) -> (i32, i32) {
        let mut c = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        // SAFETY: a live window of this thread; `c` is writable.
        unsafe { GetClientRect(h, &mut c) };
        (c.right, c.bottom)
    }

    /// The resize border keeps the view's client size, and the reference to the sizer the
    /// window keeps in its user data is released when the window goes.
    #[test]
    fn the_resize_border_keeps_the_view_size_and_the_window_releases_its_sizer() {
        std::thread::Builder::new()
            .name("main".into())
            .spawn(|| {
                let _ui = crate::ffi::claim_test_ui_thread();
                let mut window = HostWindow::new("resize test", 320.0, 240.0).expect("host window");
                let h = window.raw() as HWND;
                assert_eq!(client(h), (320, 240), "the client area has the view's size");
                let sizer = Arc::new(ViewSizer::new(320.0, 240.0));
                window.set_sizer(&sizer);
                window.set_sizer(&sizer);
                assert_eq!(Arc::strong_count(&sizer), 2, "the window holds one reference, once");
                window.set_resizable(true);
                // SAFETY: a live window of this thread; the style is only read.
                assert_ne!(unsafe { GetWindowLongPtrW(h, GWL_STYLE) } as u32 & WS_THICKFRAME, 0, "a resize border");
                assert_eq!(client(h), (320, 240), "the border did not take room from the view");
                window.set_resizable(false);
                // SAFETY: as above.
                assert_eq!(unsafe { GetWindowLongPtrW(h, GWL_STYLE) } as u32 & WS_THICKFRAME, 0);
                assert_eq!(client(h), (320, 240));
                window.close();
                assert_eq!(Arc::strong_count(&sizer), 1, "WM_NCDESTROY released the window's reference");
            })
            .expect("spawn")
            .join()
            .expect("join");
    }

    /// The message a control below is asked about and its first argument. Windows sends others by itself meanwhile, such as
    /// notices when a composition starts.
    static ASKED: (AtomicU32, AtomicUsize) = (AtomicU32::new(0), AtomicUsize::new(0));
    /// How deep the control is in answering text input messages, and the one it's asked about, the deepest that one got,
    /// and how often it came.
    static INSIDE: AtomicUsize = AtomicUsize::new(0);
    static SAME: AtomicUsize = AtomicUsize::new(0);
    static DEEPEST: AtomicUsize = AtomicUsize::new(0);
    static CAME: AtomicUsize = AtomicUsize::new(0);

    /// The messages a control gets for the keyboard and for text, all of which `ImmIsUIMessageW` sends on.
    const TEXT_INPUT: [u32; 8] = [
        WM_IME_SETCONTEXT,
        WM_IME_STARTCOMPOSITION,
        WM_IME_COMPOSITION,
        WM_IME_ENDCOMPOSITION,
        WM_IME_NOTIFY,
        WM_IME_COMPOSITIONFULL,
        WM_IME_SELECT,
        WM_IME_UNDOCUMENTED,
    ];

    /// A control that sends the message to itself, as `ImmIsUIMessageW` does when it is given the control as the input
    /// window. It stops after 50, where a real one goes on until the stack is full.
    unsafe extern "system" fn sends_to_itself(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if TEXT_INPUT.contains(&msg) {
            let asked = usize::from(msg == ASKED.0.load(Ordering::Relaxed) && w == ASKED.1.load(Ordering::Relaxed));
            CAME.fetch_add(asked, Ordering::Relaxed);
            DEEPEST.fetch_max(SAME.fetch_add(asked, Ordering::Relaxed) + asked, Ordering::Relaxed);
            if INSIDE.fetch_add(1, Ordering::Relaxed) + 1 < 50 {
                // SAFETY: the window and arguments this procedure was called with.
                unsafe { SendMessageW(h, msg, w, l) };
            }
            INSIDE.fetch_sub(1, Ordering::Relaxed);
            SAME.fetch_sub(asked, Ordering::Relaxed);
        }
        // SAFETY: the arguments this procedure was called with.
        unsafe { DefWindowProcW(h, msg, w, l) }
    }

    /// A plugin's control that answers the keyboard's coming by sending itself the same message can't fill the stack: not
    /// one that was there when the editor opened, nor one made later, inside another, or moved in from elsewhere.
    #[test]
    fn a_control_that_sends_itself_the_text_input_message_gets_it_once() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExA, RegisterClassExA, SetParent, WNDCLASSEXA, WS_CHILD};
        use windows_sys::core::s;
        std::thread::Builder::new()
            .name("main".into())
            .spawn(|| {
                let _ui = crate::ffi::claim_test_ui_thread();
                let class = wide("sc-sends-to-itself");
                // One the plugin offers to the whole app.
                let offered = wide("sc-sends-to-itself-offered");
                let of_class = |class: &[u16], parent: HWND| {
                    let style = if parent.is_null() { 0 } else { WS_CHILD };
                    // SAFETY: the class name outlives the call; the parent is null or a live window of this thread.
                    unsafe {
                        let instance = GetModuleHandleW(std::ptr::null());
                        CreateWindowExW(
                            0,
                            class.as_ptr(),
                            std::ptr::null(),
                            style,
                            0,
                            0,
                            9,
                            9,
                            parent,
                            std::ptr::null_mut(),
                            instance,
                            std::ptr::null(),
                        )
                    }
                };
                let control = |parent: HWND| of_class(&class, parent);
                // SAFETY: the class names outlive the calls, the procedure lives as long as the test binary.
                unsafe {
                    let mut c: WNDCLASSEXW = std::mem::zeroed();
                    c.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
                    c.lpfnWndProc = Some(sends_to_itself);
                    c.hInstance = GetModuleHandleW(std::ptr::null());
                    c.lpszClassName = class.as_ptr();
                    assert_ne!(RegisterClassExW(&c), 0, "a window class");
                    c.style = CS_GLOBALCLASS;
                    c.lpszClassName = offered.as_ptr();
                    assert_ne!(RegisterClassExW(&c), 0, "a window class for the whole app");
                }
                // How deep a message gets, and how many come.
                let answer = |h: HWND, msg: u32, w: WPARAM| {
                    ASKED.0.store(msg, Ordering::Relaxed);
                    ASKED.1.store(w, Ordering::Relaxed);
                    DEEPEST.store(0, Ordering::Relaxed);
                    CAME.store(0, Ordering::Relaxed);
                    // SAFETY: a live window of this thread.
                    unsafe { SendMessageW(h, msg, w, 0) };
                    (DEEPEST.load(Ordering::Relaxed), CAME.load(Ordering::Relaxed))
                };
                // For the keyboard's coming and its going.
                let answers = |h: HWND| [1, 0].map(|coming| answer(h, WM_IME_SETCONTEXT, coming));
                let window = HostWindow::new("Editor", 200.0, 100.0).expect("window");
                let there = control(window.raw());
                let moved = control(std::ptr::null_mut());
                assert_eq!(answers(moved)[0].0, 50, "outside the editor nothing stops it");
                let early = control(std::ptr::null_mut());
                // SAFETY: both are live windows of this thread.
                unsafe { SetParent(early, window.raw()) };
                window.raise();
                assert_eq!(answers(early), [(1, 1); 2], "moved in before the editor is shown, which gives it the keyboard");
                let later = control(window.raw());
                let inside = control(later);
                // SAFETY: both are live windows of this thread.
                unsafe { SetParent(moved, window.raw()) };
                service(window.raw());
                service(window.raw());
                for (h, which) in [(there, "there"), (later, "later"), (inside, "inside"), (moved, "moved")] {
                    assert_eq!(answers(h), [(1, 1); 2], "{which}");
                    assert_eq!(answers(h), [(1, 1); 2], "{which}, the next time");
                }
                for msg in TEXT_INPUT {
                    let times = if matches!(msg, WM_IME_NOTIFY | WM_IME_UNDOCUMENTED) { NOTICES } else { 1 };
                    assert_eq!(answer(there, msg, 0), (times, times), "message {msg:#x}");
                }
                let new = control(window.raw());
                for h in [new, control(new), of_class(&offered, window.raw())] {
                    assert_eq!(answers(h), [(1, 1); 2], "one that takes the keyboard as soon as it is made");
                }
                // SAFETY: the class name lives on, the procedure lives as long as the test binary; the parent is a live window.
                let ansi = unsafe {
                    let instance = GetModuleHandleW(std::ptr::null());
                    let mut c: WNDCLASSEXA = std::mem::zeroed();
                    c.cbSize = std::mem::size_of::<WNDCLASSEXA>() as u32;
                    c.lpfnWndProc = Some(DefWindowProcA);
                    c.hInstance = instance;
                    c.lpszClassName = s!("sc-ansi");
                    assert_ne!(RegisterClassExA(&c), 0, "a window class");
                    let (none, nobody) = (std::ptr::null(), std::ptr::null_mut());
                    CreateWindowExA(0, s!("sc-ansi"), none, WS_CHILD, 0, 0, 9, 9, window.raw(), nobody, instance, std::ptr::null())
                };
                // SAFETY: only reads.
                assert!(unsafe { !GetPropW(ansi, OWN_PROCEDURE).is_null() && IsWindowUnicode(ansi) == 0 }, "text still comes to it as before");
                window.close();
                // SAFETY: `IsWindow` accepts any value.
                assert_eq!(unsafe { IsWindow(moved) }, 0, "all went with the editor");
            })
            .expect("spawn")
            .join()
            .expect("join");
    }

    /// How deep the procedure below is in calling itself, and the deepest it got.
    static NESTED: AtomicUsize = AtomicUsize::new(0);
    static MOST_NESTED: AtomicUsize = AtomicUsize::new(0);
    /// The one procedure a plugin kept from before its own, for all its text fields.
    static KEPT: AtomicIsize = AtomicIsize::new(0);

    /// A plugin's procedure before its text fields. It stops after 50, where a real one goes on until the stack is full.
    unsafe extern "system" fn plugin_field(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        let depth = NESTED.fetch_add(1, Ordering::Relaxed) + 1;
        MOST_NESTED.fetch_max(depth, Ordering::Relaxed);
        let answer = if depth < 50 {
            // SAFETY: `KEPT` holds what Windows gave for a field of the same class, or null; the arguments are this procedure's.
            unsafe {
                let kept = std::mem::transmute::<isize, WNDPROC>(KEPT.load(Ordering::Relaxed));
                if IsWindowUnicode(h) != 0 { CallWindowProcW(kept, h, msg, w, l) } else { CallWindowProcA(kept, h, msg, w, l) }
            }
        } else {
            0
        };
        NESTED.fetch_sub(1, Ordering::Relaxed);
        answer
    }

    /// Has this thread make Windows' newer controls from here on, as a program or plugin with a manifest for them does.
    fn newer_controls() {
        #[repr(C)]
        struct Context {
            size: u32,
            flags: u32,
            source: PCWSTR,
            processor: u16,
            language: u16,
            folder: PCWSTR,
            resource: PCWSTR,
            application: PCWSTR,
            module: HMODULE,
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn CreateActCtxW(context: *const Context) -> HANDLE;
            fn ActivateActCtx(context: HANDLE, cookie: *mut usize) -> i32;
        }
        let none = std::ptr::null();
        // Windows' own file with such a manifest, its resource 124. The flags say that folder and resource are given.
        let context = Context {
            size: std::mem::size_of::<Context>() as u32,
            flags: 4 | 8,
            source: w!("shell32.dll"),
            processor: 0,
            language: 0,
            folder: w!("C:\\Windows\\System32"),
            resource: 124 as PCWSTR,
            application: none,
            module: std::ptr::null_mut(),
        };
        // SAFETY: the names outlive the call, and the cookie is written before it returns.
        assert_ne!(unsafe { ActivateActCtx(CreateActCtxW(&context), &mut 0) }, 0, "the newer controls");
    }

    /// Text fields keep working in a plugin that puts its procedure before all of them and keeps the one it found in a
    /// single place, as Windows' documentation shows: in the editor, in a dialog of its own, and when it puts it back.
    #[test]
    fn a_plugin_that_keeps_one_procedure_for_all_its_text_fields_can_still_use_them() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowTextLengthW, WM_CHAR, WS_CHILD, WS_EX_NOPARENTNOTIFY, WS_POPUP};
        std::thread::Builder::new()
            .name("main".into())
            .spawn(|| {
                let _ui = crate::ffi::claim_test_ui_thread();
                // A field of the plugin's own class, made from Windows' one.
                let of_plugin = wide("sc-plugin-field");
                // SAFETY: the names outlive the calls, and the class description is written before it is read.
                unsafe {
                    let mut c: WNDCLASSEXW = std::mem::zeroed();
                    c.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
                    assert_ne!(GetClassInfoExW(std::ptr::null_mut(), w!("EDIT"), &mut c), 0, "Windows' text field");
                    c.style &= !CS_GLOBALCLASS;
                    c.hInstance = GetModuleHandleW(std::ptr::null());
                    c.lpszClassName = of_plugin.as_ptr();
                    assert_ne!(RegisterClassExW(&c), 0, "a window class");
                }
                let field = |class: PCWSTR, parent: HWND, quiet: bool| {
                    let style = if parent.is_null() { WS_POPUP } else { WS_CHILD };
                    let extended = if quiet { WS_EX_NOPARENTNOTIFY } else { 0 };
                    let (none, nobody) = (std::ptr::null(), std::ptr::null_mut());
                    // SAFETY: the class name outlives the call; the parent is null or a live window of this thread.
                    let h = unsafe {
                        CreateWindowExW(extended, class, none, style, 0, 0, 90, 20, parent, nobody, GetModuleHandleW(none), std::ptr::null())
                    };
                    assert!(!h.is_null(), "a text field");
                    h
                };
                // The plugin puts its procedure before a field and keeps the one it found.
                let take = |h: HWND| {
                    // SAFETY: a live window of this thread; the procedure lives as long as the test binary.
                    let found = unsafe { SetWindowLongPtrW(h, GWLP_WNDPROC, plugin_field as *const () as isize) };
                    KEPT.store(found, Ordering::Relaxed);
                };
                // How deep the plugin's procedure gets for one letter, and how many letters the field then holds.
                let typed = |h: HWND| {
                    MOST_NESTED.store(0, Ordering::Relaxed);
                    // SAFETY: a live window of this thread.
                    unsafe { SendMessageW(h, WM_CHAR, usize::from(b'a'), 1) };
                    // Read first: asking for the length goes through the procedure too.
                    let deep = MOST_NESTED.load(Ordering::Relaxed);
                    // SAFETY: as above.
                    (deep, unsafe { GetWindowTextLengthW(h) })
                };
                let window = HostWindow::new("Editor", 200.0, 100.0).expect("window");
                for (class, which) in [(w!("EDIT"), "Windows' own field"), (of_plugin.as_ptr(), "the plugin's own field")] {
                    let inside = field(class, window.raw(), false);
                    take(inside);
                    let dialog = field(class, std::ptr::null_mut(), false);
                    // SAFETY: a live window of this thread; the procedure lives as long as the test binary.
                    unsafe { SetWindowLongPtrW(dialog, GWLP_WNDPROC, plugin_field as *const () as isize) };
                    assert_eq!((typed(dialog), typed(inside)), ((1, 1), (1, 1)), "{which} in a dialog outside the editor");
                    // SAFETY: a live window of this thread.
                    unsafe { DestroyWindow(dialog) };
                }
                // From a dialog template: it doesn't tell the editor that it was made, so a frame finds it later.
                let quiet = field(w!("EDIT"), window.raw(), true);
                take(quiet);
                service(window.raw());
                take(field(w!("EDIT"), window.raw(), false));
                assert_eq!(typed(quiet), (1, 1), "a field the editor learns about later, once there is another one");
                // A plugin that looks whether its procedure is still the first, and puts it back if not.
                let checked = field(w!("EDIT"), window.raw(), true);
                take(checked);
                service(window.raw());
                // SAFETY: a live window of this thread; only reads.
                if unsafe { GetWindowLongPtrW(checked, GWLP_WNDPROC) } != plugin_field as *const () as isize {
                    take(checked);
                }
                assert_eq!(typed(checked), (1, 1), "a field whose procedure the plugin puts back");
                window.close();
                // The same with calls of the other kind (Unicode or not) than the field's class, which its window then has:
                // Windows' newer text field, and rich text fields of both kinds. They come from other libraries.
                newer_controls();
                for (which, library, class, unicode) in [
                    ("the newer text field", std::ptr::null(), w!("EDIT"), false),
                    ("a rich text field", w!("msftedit.dll"), w!("RICHEDIT50W"), false),
                    ("an older rich text field", w!("riched20.dll"), w!("RichEdit20A"), true),
                ] {
                    // SAFETY: loads one of Windows' own libraries, whose name outlives the call.
                    assert!(library.is_null() || !unsafe { LoadLibraryW(library) }.is_null(), "a library of Windows");
                    let window = HostWindow::new("Editor", 200.0, 100.0).expect("window");
                    let other = field(class, window.raw(), true);
                    let first = plugin_field as *const () as isize;
                    let put = || {
                        // SAFETY: a live window of this thread; the procedure lives as long as the test binary.
                        unsafe { if unicode { SetWindowLongPtrW(other, GWLP_WNDPROC, first) } else { SetWindowLongPtrA(other, GWLP_WNDPROC, first) } }
                    };
                    KEPT.store(put(), Ordering::Relaxed);
                    service(window.raw());
                    // SAFETY: as above; only reads.
                    let now = unsafe { if unicode { GetWindowLongPtrW(other, GWLP_WNDPROC) } else { GetWindowLongPtrA(other, GWLP_WNDPROC) } };
                    if now != first {
                        KEPT.store(put(), Ordering::Relaxed);
                    }
                    assert_eq!(typed(other), (1, 1), "{which}, whose procedure the plugin puts back with calls of the other kind");
                    window.close();
                }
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
        // windows are created and served on the app's registered UI thread, which this test thread stands in for.
        std::thread::Builder::new()
            .name("main".into())
            .spawn(|| {
                let _ui = crate::ffi::claim_test_ui_thread();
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
                // SAFETY: `SetTimer` created timer 1 for this still-live window on this thread.
                unsafe { KillTimer(h, 1) };
                window.close();
            })
            .expect("spawn")
            .join()
            .expect("join");
    }

    /// Windows holds a paint back while messages wait, and a plugin can post them without end.
    #[test]
    fn a_window_is_painted_between_messages_that_never_stop() {
        std::thread::Builder::new()
            .name("main".into())
            .spawn(|| {
                let _ui = crate::ffi::claim_test_ui_thread();
                let window = HostWindow::new("busy", 120.0, 80.0).expect("host window");
                window.raise();
                let h = window.raw() as HWND;
                // SAFETY: a live window of this thread, here and below; no pointers are kept.
                unsafe { InvalidateRect(h, std::ptr::null(), 1) };
                // SAFETY: as above; false means nothing is left to paint.
                let painted = || unsafe { GetUpdateRect(h, std::ptr::null_mut(), 0) } == 0;
                let painter = Repainter::new(h as isize).expect("main thread");
                let ask = move || std::thread::spawn(move || painter.ask()).join().expect("ask");
                // As while the app ends: a plugin hands out all that waits, and the paint asked for before doesn't start.
                Repainter::allow(true);
                ask();
                Repainter::allow(false);
                // SAFETY: as above; the paint Windows sends by itself is left where it is.
                unsafe {
                    let mut msg = std::mem::zeroed();
                    while PeekMessageW(&mut msg, painter.own as HWND, 0, 0, PM_REMOVE) != 0 {
                        DispatchMessageW(&msg);
                    }
                }
                assert!(!painted(), "painted while no paint may start");
                Repainter::allow(true);
                ask();
                // A plugin that looks for messages sent by other threads, in the middle of its own work,
                // must not find itself inside a frame of SoundCraft.
                // SAFETY: as above; only looks, and takes nothing out.
                unsafe { PeekMessageW(&mut std::mem::zeroed(), h, WM_CLOSE, WM_CLOSE, PM_NOREMOVE) };
                assert!(!painted(), "painted inside another call");
                let started = std::time::Instant::now();
                while !painted() && started.elapsed().as_secs() < 30 {
                    // SAFETY: as above.
                    unsafe { PostMessageW(h, WM_APP, 0, 0) };
                    dispatch(std::ptr::null_mut(), 0, 1);
                }
                assert!(painted(), "the paint never came");
                window.close();
            })
            .expect("spawn")
            .join()
            .expect("join");
    }

    unsafe extern "system" fn on_slow_timer(_hwnd: HWND, _msg: u32, _id: usize, _time: u32) {
        SLOW.fetch_add(1, Ordering::Relaxed);
        std::thread::sleep(PUMP_FOR);
    }
    static SLOW: AtomicUsize = AtomicUsize::new(0);

    /// Timers whose handlers take longer than their period are due again at once: serving them until
    /// none is left would hold up the app for good.
    #[test]
    fn slow_timers_leave_the_app_its_time() {
        std::thread::Builder::new()
            .name("main".into())
            .spawn(|| {
                let _ui = crate::ffi::claim_test_ui_thread();
                let window = HostWindow::new("slow timers", 120.0, 80.0).expect("host window");
                let h = window.raw() as HWND;
                for id in 1..=4 {
                    // SAFETY: live window of this thread; proc outlives the timers (killed below).
                    unsafe { SetTimer(h, id, 10, Some(on_slow_timer)) };
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
                service(window.raw());
                let served = SLOW.load(Ordering::Relaxed);
                assert!(served > 0 && served < 4, "served {served} of 4 slow timers at once");
                for id in 1..=4 {
                    // SAFETY: as above.
                    unsafe { KillTimer(h, id) };
                }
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
                let _ui = crate::ffi::claim_test_ui_thread();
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
                let _ui = crate::ffi::claim_test_ui_thread();
                let window = HostWindow::new("capture test", 160.0, 100.0).expect("host window");
                window.raise();
                let class = wide("SoundCraftVst3CaptureTest");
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
                let _ui = crate::ffi::claim_test_ui_thread();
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

/// Hides every top-level window of the calling thread: the app's own window and any plugin editor
/// windows. Used at exit, so the windows vanish at once while plugins are still being unloaded.
pub(crate) fn hide_thread_windows() {
    unsafe extern "system" fn hide(hwnd: HWND, _: LPARAM) -> i32 {
        // SAFETY: `hwnd` is a window handle Windows just handed to this callback.
        unsafe { ShowWindow(hwnd, SW_HIDE) };
        1
    }
    // SAFETY: the callback only hides the windows it is given and does not outlive the call.
    unsafe { EnumThreadWindows(GetCurrentThreadId(), Some(hide), 0) };
}
