//! The camera button in the title bar of a plugin's window: a small window of its own over the bar, beside the close
//! button, because Windows leaves no room in the bar for other buttons. The CLAP host has the same file.

use std::sync::OnceLock;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Dwm::{DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
use windows_sys::Win32::Graphics::Gdi::{
    BITMAPINFO, BITMAPINFOHEADER, BeginPaint, ClientToScreen, DIB_RGB_COLORS, EndPaint, InvalidateRect, PAINTSTRUCT, SetDIBitsToDevice,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GW_OWNER, GWLP_USERDATA, GetClientRect, GetWindow, GetWindowLongPtrW, GetWindowRect, IDC_HAND, IsIconic,
    IsWindowVisible, LoadCursorW, MA_NOACTIVATE, PostMessageW, RegisterClassExW, SW_HIDE, SWP_NOACTIVATE, SWP_NOZORDER, SWP_SHOWWINDOW, SendMessageW,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, TITLEBARINFOEX, WM_APP, WM_ERASEBKGND, WM_GETTITLEBARINFOEX, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_PAINT, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows_sys::core::w;

/// What the plugin's window gets when the button is pressed.
pub const PRESSED: u32 = WM_APP + 0x51;
/// The mouse left the button (`WM_MOUSELEAVE`).
const LEFT: u32 = 0x02A3;

/// The title bar's colour, as the app's own windows have it, and what is written on it.
const BAR: [u8; 3] = [0x26, 0x27, 0x2A];
const INK: [u8; 3] = [0xD8, 0xDA, 0xDE];
const OVER: [u8; 3] = [0x45, 0x48, 0x4E];
const DOWN: [u8; 3] = [0x2F, 0x7F, 0xB5];

/// Makes the bar of `window` dark, where Windows can.
pub fn darken(window: HWND) {
    let color = |c: [u8; 3]| u32::from_le_bytes([c[0], c[1], c[2], 0]);
    for (what, value) in [(DWMWA_USE_IMMERSIVE_DARK_MODE, 1), (DWMWA_CAPTION_COLOR, color(BAR)), (DWMWA_TEXT_COLOR, color(INK))] {
        // SAFETY: a window of this thread, and a 4-byte value read during the call. An older Windows refuses what it doesn't know.
        unsafe { DwmSetWindowAttribute(window, what as u32, (&raw const value).cast(), 4) };
    }
}

/// How much of the pixel at `x`, `y` the camera covers, 0 to 1; it is 16 wide and 13 high about the middle of a `w`×`h`
/// button, times `scale`.
fn coverage(x: i32, y: i32, (w, h): (i32, i32), scale: f32) -> f32 {
    const FINE: i32 = 4;
    let inside = |x: f32, y: f32| {
        let rounded = |x: f32, y: f32, half: (f32, f32), r: f32| {
            let (dx, dy) = ((x.abs() - half.0 + r).max(0.0), (y.abs() - half.1 + r).max(0.0));
            x.abs() <= half.0 && y.abs() <= half.1 && dx.hypot(dy) <= r
        };
        let body = rounded(x, y - 1.0, (8.0, 5.5), 1.5) || rounded(x, y + 5.0, (3.2, 1.8), 0.8);
        let lens = x.hypot(y - 1.0);
        body && !(2.2..=3.6).contains(&lens)
    };
    let mut hit = 0;
    for i in 0..FINE * FINE {
        let at = |p: i32, sub: i32, all: i32| (p as f32 + (sub as f32 + 0.5) / FINE as f32 - all as f32 / 2.0) / scale;
        hit += i32::from(inside(at(x, i % FINE, w), at(y, i / FINE, h)));
    }
    hit as f32 / (FINE * FINE) as f32
}

/// The button's pixels, blue, green, red and an unused byte, by rows from the top.
fn pixels((w, h): (i32, i32), back: [u8; 3]) -> Vec<u8> {
    let scale = h as f32 / 24.0;
    (0..h)
        .flat_map(|y| (0..w).map(move |x| (x, y)))
        .flat_map(|(x, y)| {
            let c = coverage(x, y, (w, h), scale);
            let mix = |i: usize| (f32::from(back[i]) + (f32::from(INK[i]) - f32::from(back[i])) * c).round() as u8;
            [mix(2), mix(1), mix(0), 255]
        })
        .collect()
}

fn paint(button: HWND) {
    // SAFETY: called for the button's own WM_PAINT: the context is valid between Begin and End, `pixels` holds `h` rows of
    // `w` 4-byte pixels, and the header describes just that.
    unsafe {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let dc = BeginPaint(button, &mut ps);
        let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        GetClientRect(button, &mut r);
        let back = match GetWindowLongPtrW(button, GWLP_USERDATA) {
            0 => BAR,
            1 => OVER,
            _ => DOWN,
        };
        if r.right > 0 && r.bottom > 0 {
            let data = pixels((r.right, r.bottom), back);
            let mut info: BITMAPINFO = std::mem::zeroed();
            info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            (info.bmiHeader.biWidth, info.bmiHeader.biHeight) = (r.right, -r.bottom);
            (info.bmiHeader.biPlanes, info.bmiHeader.biBitCount) = (1, 32);
            let (w, h) = (r.right as u32, r.bottom as u32);
            SetDIBitsToDevice(dc, 0, 0, w, h, 0, 0, 0, h, data.as_ptr().cast(), &info, DIB_RGB_COLORS);
        }
        EndPaint(button, &ps);
    }
}

/// How the button looks: 0 at rest, 1 under the mouse, 2 pressed.
fn look(button: HWND, how: isize) {
    // SAFETY: the button's own user data, a plain number; the whole of it is painted anew.
    unsafe {
        if SetWindowLongPtrW(button, GWLP_USERDATA, how as _) as isize != how {
            InvalidateRect(button, std::ptr::null(), 0);
        }
    }
}

unsafe extern "system" fn button_proc(button: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            paint(button);
            return 0;
        }
        WM_ERASEBKGND => return 1,
        // The plugin keeps the keyboard.
        WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,
        WM_MOUSEMOVE => {
            if wparam & 1 == 0 {
                look(button, 1);
            }
            let mut track =
                TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: button, dwHoverTime: 0 };
            // SAFETY: a complete request about this window.
            unsafe { TrackMouseEvent(&mut track) };
            return 0;
        }
        LEFT => {
            look(button, 0);
            return 0;
        }
        WM_LBUTTONDOWN => {
            look(button, 2);
            return 0;
        }
        WM_LBUTTONUP => {
            // SAFETY: the button's owner is the plugin's window; the message carries nothing.
            unsafe {
                if GetWindowLongPtrW(button, GWLP_USERDATA) == 2 {
                    PostMessageW(GetWindow(button, GW_OWNER), PRESSED, 0, 0);
                }
            }
            look(button, 1);
            return 0;
        }
        _ => {}
    }
    // SAFETY: default handling of a message for the window it was sent to.
    unsafe { DefWindowProcW(button, msg, wparam, lparam) }
}

/// Makes the button of the plugin's window `owner`, null when Windows refuses. It goes with its owner.
pub fn attach(owner: HWND) -> HWND {
    static CLASS: OnceLock<bool> = OnceLock::new();
    let class = w!("OrionStudioPluginCamera");
    // SAFETY: null asks for this process's module handle.
    let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
    let known = CLASS.get_or_init(|| {
        // SAFETY: an all-zero description is valid; the fields that count are set below.
        let mut wc: WNDCLASSEXW = unsafe { std::mem::zeroed() };
        wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        wc.lpfnWndProc = Some(button_proc);
        wc.hInstance = instance;
        // SAFETY: a system cursor (null instance + predefined id).
        wc.hCursor = unsafe { LoadCursorW(std::ptr::null_mut(), IDC_HAND) };
        wc.lpszClassName = class;
        // SAFETY: a complete description whose name lives as long as the process. The other plugin host may have
        // registered the same class already, which will do.
        unsafe { RegisterClassExW(&wc) != 0 || windows_sys::Win32::Foundation::GetLastError() == 1410 }
    });
    if !known {
        return std::ptr::null_mut();
    }
    // SAFETY: a registered class, static strings, and a live owner of this thread.
    unsafe {
        let extended = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        CreateWindowExW(extended, class, w!("Photo"), WS_POPUP, 0, 0, 1, 1, owner, std::ptr::null_mut(), instance, std::ptr::null())
    }
}

/// Where the button goes, for the title bar and the close button in it.
fn place(bar: RECT, close: RECT) -> (i32, i32, i32, i32) {
    let height = (bar.bottom - bar.top).clamp(16, 200);
    let (side, high) = (height * 5 / 4, height - height / 6);
    (close.left - side - height / 8, bar.top + (height - high) / 2, side, high)
}

/// Puts the button where the title bar of its owner is now, or away with it.
pub fn follow(owner: HWND, button: HWND) {
    if button.is_null() {
        return;
    }
    // SAFETY: both are live windows of this thread, asked for their places; the structures are writable and their sizes set.
    unsafe {
        if IsWindowVisible(owner) == 0 || IsIconic(owner) != 0 {
            ShowWindow(button, SW_HIDE);
            return;
        }
        let mut info: TITLEBARINFOEX = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<TITLEBARINFOEX>() as u32;
        SendMessageW(owner, WM_GETTITLEBARINFOEX, 0, (&raw mut info) as LPARAM);
        // The bar is all that is above the inside of the window, with the top of its frame.
        let (mut outer, mut inside) = (std::mem::zeroed::<RECT>(), POINT { x: 0, y: 0 });
        GetWindowRect(owner, &mut outer);
        ClientToScreen(owner, &mut inside);
        let mut bar = info.rcTitleBar;
        if bar.bottom <= bar.top {
            bar = RECT { bottom: inside.y, ..outer };
        }
        let mut close = info.rgrect[5];
        if close.right <= close.left {
            let height = bar.bottom - bar.top;
            close = RECT { left: outer.right - height * 3 / 2, right: outer.right, ..bar };
        }
        let (x, y, w, h) = place(bar, close);
        // Not over the title of a very small window.
        if x < outer.left + 40 {
            ShowWindow(button, SW_HIDE);
            return;
        }
        SetWindowPos(button, std::ptr::null_mut(), x, y, w, h, SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_camera_is_drawn_in_the_middle_beside_the_close_button() {
        let (w, h) = (30, 24);
        let p = pixels((w, h), BAR);
        assert_eq!(p.len(), (w * h * 4) as usize);
        let at = |x: i32, y: i32| p[((y * w + x) * 4) as usize];
        assert_eq!((at(0, 0), at(9, 17)), (BAR[2], INK[2]), "bar around it, camera inside");
        let bar = RECT { left: 0, top: 10, right: 400, bottom: 40 };
        let (x, y, bw, bh) = place(bar, RECT { left: 355, right: 400, ..bar });
        assert!(x + bw <= 355 && y >= 10 && y + bh <= 40);
    }
}
