//! The Wayland host window (VST3 3.8, `kPlatformTypeWaylandSurfaceID`): an xdg toplevel on our
//! own connection to the compositor, whose `wl_surface` the plugin view puts its editor under as a
//! subsurface. The plugin draws on the same connection, which it gets from the host context's
//! `IWaylandHost::openWaylandConnection`, and reaches the window's objects through the frame's
//! `IWaylandFrame`. It reads the pointer from the connection's seat itself; keys typed in the
//! window are read here and passed to the view (`onKeyDown`/`onKeyUp`), as the VST3 SDK asks.
//!
//! A compositor places a new subsurface only when its parent next commits, so the editor link
//! commits the window after `attached` and after every `onSize`. The close button only marks the
//! window closed; the editor link notices in `idle`, detaches the view, then destroys the window.
//! Everything runs on the main thread, as for X11: our queue is read whenever a window's
//! visibility is asked, which the UI does every frame while an editor is open.

use super::x11::on_main_thread;
use std::cell::RefCell;
use std::ffi::c_void;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};
use wayland_client::backend::ObjectId;
use wayland_client::protocol::{wl_buffer, wl_compositor, wl_keyboard, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::xdg::decoration::zv1::client::{zxdg_decoration_manager_v1 as deco_mgr, zxdg_toplevel_decoration_v1 as deco};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

/// How long opening waits for the compositor to configure a new window.
const CONFIGURE_WAIT: Duration = Duration::from_secs(3);
/// Most keys kept between two frames (a stuck queue drops the rest).
const MAX_KEYS: usize = 256;

/// The process-wide connection, opened on first use (`None` without a compositor). Plugins draw
/// on it too.
fn conn() -> Option<&'static Connection> {
    static CONN: OnceLock<Option<Connection>> = OnceLock::new();
    CONN.get_or_init(|| match Connection::connect_to_env() {
        Ok(c) => Some(c),
        Err(e) => {
            log::info!("vst3: no Wayland compositor for plugin editors: {e}");
            None
        }
    })
    .as_ref()
}

/// The `wl_display` handed to plugins (`IWaylandHost::openWaylandConnection`); null without a
/// compositor.
pub fn display() -> *mut c_void {
    conn().map_or(std::ptr::null_mut(), |c| c.backend().display_ptr().cast::<c_void>())
}

/// The window's objects a view reaches through its frame (`IWaylandFrame`), as addresses: they
/// stay valid until the window is closed, after the view is detached.
#[derive(Clone, Copy, Default)]
pub struct Parent {
    pub surface: usize,
    pub xdg_surface: usize,
    pub toplevel: usize,
}

/// A key typed in an editor window, as a view takes it (`IPlugView::onKeyDown`/`onKeyUp`): the
/// character (0 for keys without one), the VST3 virtual key code (0 for characters) and the
/// modifiers held.
#[derive(Clone, Copy, Debug)]
pub struct Key {
    pub ch: u16,
    pub code: i16,
    pub modifiers: i16,
    pub down: bool,
}

#[derive(Default)]
struct WindowFlags {
    configured: AtomicBool,
    closed: AtomicBool,
}

#[derive(Default)]
struct Globals {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm: Option<xdg_wm_base::XdgWmBase>,
    decorations: Option<deco_mgr::ZxdgDecorationManagerV1>,
    seat: Option<wl_seat::WlSeat>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    xkb: Option<Xkb>,
    /// The surface with keyboard focus (one of our windows when the user types in an editor).
    focus: Option<ObjectId>,
    keys: Vec<(ObjectId, Key)>,
}

struct Shared {
    queue: EventQueue<Globals>,
    globals: Globals,
}

thread_local! {
    /// Our queue and globals: main thread only, like the windows.
    static SHARED: RefCell<Option<Shared>> = const { RefCell::new(None) };
}

fn with_shared<R>(f: impl FnOnce(&mut Shared) -> R) -> Result<R, String> {
    SHARED.with(|s| {
        let mut s = s.try_borrow_mut().map_err(|_| "the Wayland editor windows are busy".to_string())?;
        if s.is_none() {
            *s = Some(Shared::connect()?);
        }
        s.as_mut().map(f).ok_or_else(|| "no Wayland connection".to_string())
    })
}

fn wl_err(e: &dyn std::fmt::Display) -> String {
    format!("cannot create the editor window: {e}")
}

impl Shared {
    fn connect() -> Result<Shared, String> {
        let c = conn().ok_or("plugin editors need a Wayland compositor (WAYLAND_DISPLAY)")?;
        let mut queue = c.new_event_queue();
        let qh = queue.handle();
        c.display().get_registry(&qh, ());
        let mut globals = Globals::default();
        queue.roundtrip(&mut globals).map_err(|e| wl_err(&e))?;
        // The seat's capabilities, then its keyboard's keymap.
        queue.roundtrip(&mut globals).map_err(|e| wl_err(&e))?;
        if globals.compositor.is_none() || globals.shm.is_none() || globals.wm.is_none() {
            return Err("the Wayland compositor lacks xdg-shell windows".into());
        }
        Ok(Shared { queue, globals })
    }

    /// Reads and handles what the compositor sent, without waiting.
    fn pump(&mut self) {
        let _ = self.queue.flush();
        let _ = self.queue.dispatch_pending(&mut self.globals);
        if let Some(guard) = self.queue.prepare_read() {
            let mut pfd = libc::pollfd { fd: guard.connection_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 };
            // SAFETY: one valid pollfd, no timeout.
            if unsafe { libc::poll(&mut pfd, 1, 0) } > 0 {
                let _ = guard.read();
            }
        }
        let _ = self.queue.dispatch_pending(&mut self.globals);
    }

    fn open(&mut self, title: &str, width: i32, height: i32) -> Result<HostWindow, String> {
        let qh = self.queue.handle();
        let (Some(compositor), Some(wm)) = (self.globals.compositor.clone(), self.globals.wm.clone()) else {
            return Err("no Wayland compositor".into());
        };
        let flags = Arc::new(WindowFlags::default());
        let surface = compositor.create_surface(&qh, ());
        let xdg = wm.get_xdg_surface(&surface, &qh, Arc::clone(&flags));
        let top = xdg.get_toplevel(&qh, Arc::clone(&flags));
        top.set_title(title.into());
        top.set_app_id("soundcraft".into());
        // A title bar with a close button, from the desktop (where it offers them).
        let decoration = self.globals.decorations.as_ref().map(|m| {
            let d = m.get_toplevel_decoration(&top, &qh, ());
            d.set_mode(deco::Mode::ServerSide);
            d
        });
        let window = HostWindow { surface, xdg, top, decoration, buffer: Mutex::new(None), flags, shown: AtomicBool::new(false) };
        window.top.set_min_size(width, height);
        window.top.set_max_size(width, height);
        window.surface.commit();
        let until = Instant::now() + CONFIGURE_WAIT;
        while !window.flags.configured.load(Ordering::Relaxed) && Instant::now() < until {
            if let Err(e) = self.queue.roundtrip(&mut self.globals) {
                self.destroy(window);
                return Err(wl_err(&e));
            }
        }
        if !window.flags.configured.load(Ordering::Relaxed) {
            self.destroy(window);
            return Err("the Wayland compositor did not configure the editor window".into());
        }
        if let Err(e) = self.paint(&window, width, height) {
            self.destroy(window);
            return Err(e);
        }
        Ok(window)
    }

    /// Gives the window a buffer of the given size (black, under the plugin's subsurface) and
    /// fixes its size for the compositor (plugins resize through the frame), then commits.
    fn paint(&mut self, w: &HostWindow, width: i32, height: i32) -> Result<(), String> {
        let qh = self.queue.handle();
        let shm = self.globals.shm.as_ref().ok_or("no Wayland shared memory")?;
        let buffer = black_buffer(shm, width, height, &qh)?;
        w.top.set_min_size(width, height);
        w.top.set_max_size(width, height);
        w.surface.attach(Some(&buffer), 0, 0);
        w.surface.damage(0, 0, width, height);
        w.surface.commit();
        // The old buffer is released once the new one is committed.
        if let Some(old) = w.buffer.lock().unwrap_or_else(PoisonError::into_inner).replace(buffer) {
            old.destroy();
        }
        let _ = self.queue.flush();
        Ok(())
    }

    fn destroy(&mut self, w: HostWindow) {
        if let Some(d) = &w.decoration {
            d.destroy();
        }
        w.top.destroy();
        w.xdg.destroy();
        let id = w.surface.id();
        w.surface.destroy();
        if let Some(b) = w.buffer.lock().unwrap_or_else(PoisonError::into_inner).take() {
            b.destroy();
        }
        self.globals.keys.retain(|(s, _)| *s != id);
        if self.globals.focus.as_ref() == Some(&id) {
            self.globals.focus = None;
        }
        let _ = self.queue.flush();
    }
}

/// A zero-filled shared-memory buffer: opaque black in XRGB8888.
fn black_buffer(shm: &wl_shm::WlShm, width: i32, height: i32, qh: &QueueHandle<Globals>) -> Result<wl_buffer::WlBuffer, String> {
    let stride = width.checked_mul(4).ok_or("editor too wide")?;
    let len = stride.checked_mul(height).ok_or("editor too large")?;
    // SAFETY: a static NUL-terminated name; the result is checked below.
    let fd = unsafe { libc::memfd_create(c"soundcraft-editor".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return Err(wl_err(&std::io::Error::last_os_error()));
    }
    // SAFETY: a fresh descriptor that nothing else owns.
    let file = std::fs::File::from(unsafe { OwnedFd::from_raw_fd(fd) });
    file.set_len(u64::try_from(len).unwrap_or(0)).map_err(|e| wl_err(&e))?;
    let pool = shm.create_pool(file.as_fd(), len, qh, ());
    let buffer = pool.create_buffer(0, width, height, stride, wl_shm::Format::Xrgb8888, qh, ());
    pool.destroy();
    Ok(buffer)
}

fn dims(w: f64, h: f64) -> (i32, i32) {
    (w.clamp(1.0, 16_384.0) as i32, h.clamp(1.0, 16_384.0) as i32)
}

pub struct HostWindow {
    surface: wl_surface::WlSurface,
    xdg: xdg_surface::XdgSurface,
    top: xdg_toplevel::XdgToplevel,
    decoration: Option<deco::ZxdgToplevelDecorationV1>,
    buffer: Mutex<Option<wl_buffer::WlBuffer>>,
    flags: Arc<WindowFlags>,
    shown: AtomicBool,
}

impl HostWindow {
    pub fn new(title: &str, w: f64, h: f64) -> Result<HostWindow, String> {
        if !on_main_thread() {
            return Err("not on the main thread".into());
        }
        let (width, height) = dims(w, h);
        with_shared(|sh| sh.open(title, width, height))?
    }

    /// The `wl_surface` the plugin view puts its subsurface under (`kPlatformTypeWaylandSurfaceID`).
    pub fn parent(&self) -> *mut c_void {
        self.surface.id().as_ptr().cast::<c_void>()
    }

    /// The window's objects, for the view's `IWaylandFrame`.
    pub fn objects(&self) -> Parent {
        Parent {
            surface: self.surface.id().as_ptr() as usize,
            xdg_surface: self.xdg.id().as_ptr() as usize,
            toplevel: self.top.id().as_ptr() as usize,
        }
    }

    /// Commits the window, which places (or moves) the plugin's subsurface.
    pub fn commit(&self) {
        if !on_main_thread() {
            return;
        }
        self.surface.commit();
        let _ = with_shared(|sh| {
            let _ = sh.queue.flush();
        });
    }

    pub fn raise(&self) {
        self.shown.store(true, Ordering::Relaxed);
        self.commit();
    }

    pub fn is_visible(&self) -> bool {
        if !on_main_thread() || with_shared(Shared::pump).is_err() {
            return false;
        }
        self.shown.load(Ordering::Relaxed) && !self.flags.closed.load(Ordering::Relaxed)
    }

    /// Resizes the window (the view hears `onSize` from the editor link, which commits after).
    pub fn resize(&self, w: f64, h: f64) {
        if !on_main_thread() {
            return;
        }
        let (width, height) = dims(w, h);
        if let Err(e) = with_shared(|sh| sh.paint(self, width, height)).and_then(|r| r) {
            log::warn!("vst3: editor resize: {e}");
        }
    }

    /// Keys typed in this window since the last call.
    pub fn take_keys(&self) -> Vec<Key> {
        if !on_main_thread() {
            return Vec::new();
        }
        let id = self.surface.id();
        with_shared(|sh| {
            let (mine, rest) = std::mem::take(&mut sh.globals.keys).into_iter().partition::<Vec<_>, _>(|(s, _)| *s == id);
            sh.globals.keys = rest;
            mine.into_iter().map(|(_, k)| k).collect()
        })
        .unwrap_or_default()
    }

    pub fn close(self) {
        if !on_main_thread() {
            return;
        }
        SHARED.with(|s| match s.try_borrow_mut() {
            Ok(mut s) => {
                if let Some(sh) = s.as_mut() {
                    sh.destroy(self);
                }
            }
            Err(_) => log::warn!("vst3: editor window closed while busy"),
        });
    }
}

// ---- events -----------------------------------------------------------------------------------

impl Dispatch<wl_registry::WlRegistry, ()> for Globals {
    fn event(g: &mut Globals, reg: &wl_registry::WlRegistry, e: wl_registry::Event, _: &(), _: &Connection, qh: &QueueHandle<Globals>) {
        if let wl_registry::Event::Global { name, interface, version } = e {
            match interface.as_str() {
                "wl_compositor" => g.compositor = Some(reg.bind(name, version.min(4), qh, ())),
                "wl_shm" => g.shm = Some(reg.bind(name, 1, qh, ())),
                "xdg_wm_base" => g.wm = Some(reg.bind(name, 1, qh, ())),
                "zxdg_decoration_manager_v1" => g.decorations = Some(reg.bind(name, 1, qh, ())),
                "wl_seat" if g.seat.is_none() => g.seat = Some(reg.bind(name, version.min(5), qh, ())),
                _ => {}
            }
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for Globals {
    fn event(_: &mut Globals, wm: &xdg_wm_base::XdgWmBase, e: xdg_wm_base::Event, _: &(), _: &Connection, _: &QueueHandle<Globals>) {
        if let xdg_wm_base::Event::Ping { serial } = e {
            wm.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, Arc<WindowFlags>> for Globals {
    fn event(_: &mut Globals, s: &xdg_surface::XdgSurface, e: xdg_surface::Event, f: &Arc<WindowFlags>, _: &Connection, _: &QueueHandle<Globals>) {
        if let xdg_surface::Event::Configure { serial } = e {
            s.ack_configure(serial);
            f.configured.store(true, Ordering::Relaxed);
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, Arc<WindowFlags>> for Globals {
    fn event(_: &mut Globals, _: &xdg_toplevel::XdgToplevel, e: xdg_toplevel::Event, f: &Arc<WindowFlags>, _: &Connection, _: &QueueHandle<Globals>) {
        if let xdg_toplevel::Event::Close = e {
            f.closed.store(true, Ordering::Relaxed);
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for Globals {
    fn event(g: &mut Globals, seat: &wl_seat::WlSeat, e: wl_seat::Event, _: &(), _: &Connection, qh: &QueueHandle<Globals>) {
        if let wl_seat::Event::Capabilities { capabilities: WEnum::Value(c) } = e {
            if c.contains(wl_seat::Capability::Keyboard) {
                if g.keyboard.is_none() {
                    g.keyboard = Some(seat.get_keyboard(qh, ()));
                }
            } else if let Some(k) = g.keyboard.take() {
                if k.version() >= 3 {
                    k.release();
                }
                g.focus = None;
            }
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for Globals {
    fn event(g: &mut Globals, _: &wl_keyboard::WlKeyboard, e: wl_keyboard::Event, _: &(), _: &Connection, _: &QueueHandle<Globals>) {
        match e {
            wl_keyboard::Event::Keymap { format: WEnum::Value(wl_keyboard::KeymapFormat::XkbV1), fd, size } => {
                g.xkb = Xkb::new(&fd, size as usize);
            }
            wl_keyboard::Event::Enter { surface, .. } => g.focus = Some(surface.id()),
            wl_keyboard::Event::Leave { .. } => g.focus = None,
            wl_keyboard::Event::Modifiers { mods_depressed, mods_latched, mods_locked, group, .. } => {
                if let Some(x) = &g.xkb {
                    x.update(mods_depressed, mods_latched, mods_locked, group);
                }
            }
            wl_keyboard::Event::Key { key, state, .. } => {
                let down = matches!(state, WEnum::Value(wl_keyboard::KeyState::Pressed));
                // xkb key codes are evdev codes + 8.
                if let (Some(x), Some(focus)) = (&g.xkb, &g.focus)
                    && let Some(k) = x.key(key.saturating_add(8), down)
                    && g.keys.len() < MAX_KEYS
                {
                    g.keys.push((focus.clone(), k));
                }
            }
            _ => {}
        }
    }
}

delegate_noop!(Globals: ignore wl_compositor::WlCompositor);
delegate_noop!(Globals: ignore wl_shm::WlShm);
delegate_noop!(Globals: ignore wl_shm_pool::WlShmPool);
delegate_noop!(Globals: ignore wl_buffer::WlBuffer);
delegate_noop!(Globals: ignore wl_surface::WlSurface);
delegate_noop!(Globals: ignore deco_mgr::ZxdgDecorationManagerV1);
delegate_noop!(Globals: ignore deco::ZxdgToplevelDecorationV1);

// ---- keys (xkbcommon, loaded at run time) -------------------------------------------------------

/// The keyboard's keymap and state.
struct Xkb {
    lib: &'static xkbcommon_dl::XkbCommon,
    state: *mut xkbcommon_dl::xkb_state,
    shift: u32,
    alt: u32,
    ctrl: u32,
}

impl Xkb {
    fn new(fd: &OwnedFd, size: usize) -> Option<Xkb> {
        use xkbcommon_dl::{xkb_context_flags, xkb_keymap_compile_flags, xkb_keymap_format};
        let lib = xkbcommon_dl::xkbcommon_option()?;
        if size == 0 {
            return None;
        }
        // SAFETY: maps the compositor's keymap (read-only, private); unmapped below.
        let map = unsafe { libc::mmap(std::ptr::null_mut(), size, libc::PROT_READ, libc::MAP_PRIVATE, fd.as_raw_fd(), 0) };
        if map == libc::MAP_FAILED {
            return None;
        }
        // SAFETY: calls into libxkbcommon with the mapped keymap text (`size` bytes, the last a
        // NUL); each object is released once the next holds its own reference.
        unsafe {
            let ctx = (lib.xkb_context_new)(xkb_context_flags::XKB_CONTEXT_NO_FLAGS);
            let keymap = if ctx.is_null() {
                std::ptr::null_mut()
            } else {
                (lib.xkb_keymap_new_from_buffer)(
                    ctx,
                    map.cast(),
                    size - 1,
                    xkb_keymap_format::XKB_KEYMAP_FORMAT_TEXT_V1,
                    xkb_keymap_compile_flags::XKB_KEYMAP_COMPILE_NO_FLAGS,
                )
            };
            libc::munmap(map, size);
            if !ctx.is_null() {
                (lib.xkb_context_unref)(ctx);
            }
            if keymap.is_null() {
                return None;
            }
            let mask = |name: &std::ffi::CStr| {
                let i = (lib.xkb_keymap_mod_get_index)(keymap, name.as_ptr());
                if i < 32 { 1u32 << i } else { 0 }
            };
            let (shift, alt, ctrl) = (mask(c"Shift"), mask(c"Mod1"), mask(c"Control"));
            let state = (lib.xkb_state_new)(keymap);
            (lib.xkb_keymap_unref)(keymap);
            (!state.is_null()).then_some(Xkb { lib, state, shift, alt, ctrl })
        }
    }

    fn update(&self, depressed: u32, latched: u32, locked: u32, group: u32) {
        // SAFETY: our live state.
        unsafe { (self.lib.xkb_state_update_mask)(self.state, depressed, latched, locked, 0, 0, group) };
    }

    /// A key as a view takes it; `None` for keys VST3 has no code for and that type nothing.
    fn key(&self, code: u32, down: bool) -> Option<Key> {
        use vst3::Steinberg::KeyModifier_::{kAlternateKey, kCommandKey, kShiftKey};
        use vst3::Steinberg::VirtualKeyCodes_::{
            KEY_ALT, KEY_BACK, KEY_CONTROL, KEY_DELETE, KEY_DOWN, KEY_END, KEY_ENTER, KEY_ESCAPE, KEY_HOME, KEY_INSERT, KEY_LEFT, KEY_PAGEDOWN,
            KEY_PAGEUP, KEY_RETURN, KEY_RIGHT, KEY_SHIFT, KEY_TAB, KEY_UP,
        };
        // SAFETY: our live state; `code` is any key code (unknown ones give no symbol).
        let (sym, ch, held) = unsafe {
            (
                (self.lib.xkb_state_key_get_one_sym)(self.state, code),
                (self.lib.xkb_state_key_get_utf32)(self.state, code),
                (self.lib.xkb_state_serialize_mods)(self.state, xkbcommon_dl::xkb_state_component::XKB_STATE_MODS_EFFECTIVE),
            )
        };
        let mut modifiers = 0;
        for (mask, m) in [(self.shift, kShiftKey), (self.alt, kAlternateKey), (self.ctrl, kCommandKey)] {
            if held & mask != 0 {
                modifiers |= m as i16;
            }
        }
        // X keysyms of the keys that type no character.
        let code = match sym {
            0xff08 => KEY_BACK,
            0xff09 => KEY_TAB,
            0xff0d => KEY_RETURN,
            0xff8d => KEY_ENTER,
            0xff1b => KEY_ESCAPE,
            0xffff => KEY_DELETE,
            0xff50 => KEY_HOME,
            0xff57 => KEY_END,
            0xff51 => KEY_LEFT,
            0xff52 => KEY_UP,
            0xff53 => KEY_RIGHT,
            0xff54 => KEY_DOWN,
            0xff55 => KEY_PAGEUP,
            0xff56 => KEY_PAGEDOWN,
            0xff63 => KEY_INSERT,
            0xffe1 | 0xffe2 => KEY_SHIFT,
            0xffe3 | 0xffe4 => KEY_CONTROL,
            0xffe9 | 0xffea => KEY_ALT,
            _ => 0,
        } as i16;
        let ch = if code == 0 { u16::try_from(ch).ok().filter(|&c| c >= 0x20 && c != 0x7f).unwrap_or(0) } else { 0 };
        (code != 0 || ch != 0).then_some(Key { ch, code, modifiers, down })
    }
}

impl Drop for Xkb {
    fn drop(&mut self) {
        // SAFETY: our own reference to the state.
        unsafe { (self.lib.xkb_state_unref)(self.state) };
    }
}
