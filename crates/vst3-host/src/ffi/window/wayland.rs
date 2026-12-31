//! The Wayland host window (VST3 3.8, `kPlatformTypeWaylandSurfaceID`): an xdg toplevel on our
//! own connection to the compositor, whose `wl_surface` the plugin view puts its editor under as a
//! subsurface. The plugin draws on the same connection, which it gets from the host context's
//! `IWaylandHost::openWaylandConnection`, and reaches the window's objects through the frame's
//! `IWaylandFrame`. It reads the pointer from the connection's seat itself; keys typed in the
//! window are read here and passed to the view (`onKeyDown`/`onKeyUp`), as the VST3 SDK asks,
//! and a held key repeats at the rate the compositor gives (Wayland leaves repeating to clients).
//!
//! A compositor places a new subsurface only when its parent next commits, so the editor link
//! commits the window after `attached` and after every `onSize`. The close button only marks the
//! window closed; the editor link notices in `idle`, detaches the view, then destroys the window.
//! Everything runs on the main thread, as for X11: our queue is read whenever a window's
//! visibility is asked, which the UI does every frame while an editor is open.
//!
//! Waiting on the compositor (finding its globals, the first configure of a window) is bounded,
//! so one that stops answering cannot hang the UI; a wait that runs out is tried again by the
//! next editor. Once the connection fails (a read error, or a plugin's protocol error) Wayland
//! windows are off for the rest of the session: open windows report closed, so their editors are
//! torn down, and later editors open on X11. Plugins hold the connection we handed them, so it
//! is not replaced.

use super::x11::on_main_thread;
use std::cell::RefCell;
use std::ffi::c_void;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};
use wayland_client::backend::{ObjectId, WaylandError};
use wayland_client::protocol::{wl_buffer, wl_callback, wl_compositor, wl_keyboard, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::xdg::decoration::zv1::client::{zxdg_decoration_manager_v1 as deco_mgr, zxdg_toplevel_decoration_v1 as deco};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

/// How long finding the compositor's globals may take.
const CONNECT_WAIT: Duration = Duration::from_secs(3);
/// How long opening waits for the compositor to configure a new window.
const CONFIGURE_WAIT: Duration = Duration::from_secs(3);
/// Most keys kept between two frames (a stuck queue drops the rest).
const MAX_KEYS: usize = 256;

/// Set once the connection failed: Wayland windows are off for the rest of the session, and
/// plugins are handed no connection.
static OFF: AtomicBool = AtomicBool::new(false);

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
/// compositor, and once the connection failed.
pub fn display() -> *mut c_void {
    if OFF.load(Ordering::Relaxed) {
        return std::ptr::null_mut();
    }
    conn().map_or(std::ptr::null_mut(), |c| c.backend().display_ptr().cast::<c_void>())
}

/// Whether the compositor draws title bars for our windows (`xdg-decoration`), as far as we know:
/// it offers them, and has not given one of our windows none. Without them an editor window can't
/// be moved or closed by its frame, so views that can also use X11 do.
pub fn offers_title_bars() -> bool {
    on_main_thread() && with_shared(|sh| sh.globals.decorations.is_some() && !sh.globals.bare).unwrap_or(false)
}

/// The window's objects a view reaches through its frame (`IWaylandFrame`), as addresses: they
/// stay valid until the window is closed, after the view is detached.
#[derive(Clone, Copy, Default)]
pub struct Objects {
    pub surface: usize,
    pub xdg_surface: usize,
    pub toplevel: usize,
}

/// A Wayland window as the plug frame reaches it: its objects, and the resizes the view asks for
/// (a trait, so tests can stand in for a window without a compositor). Main thread only.
pub trait Parent: Send + Sync {
    fn objects(&self) -> Objects;
    /// Gives the window a buffer of `w`×`h`; on an error it keeps its size. Going back to the size
    /// before, until `commit`, needs no new buffer.
    fn resize(&self, w: f64, h: f64) -> Result<(), String>;
    /// Commits the window, which places (or moves) the plugin's subsurface, and settles its size.
    fn commit(&self);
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
    /// The compositor answered the decoration request (its first `configure`). Until then the
    /// window may not take a buffer.
    decorated: AtomicBool,
    /// The compositor left the window's title bar to us (client-side decorations): it has none.
    bare: AtomicBool,
}

/// The key held down in one of our windows, while it repeats.
struct Held {
    surface: ObjectId,
    code: u32,
    /// When it next repeats.
    next: Instant,
}

#[derive(Default)]
struct Globals {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm: Option<xdg_wm_base::XdgWmBase>,
    decorations: Option<deco_mgr::ZxdgDecorationManagerV1>,
    /// The compositor gave one of our windows no title bar, though it offers them.
    bare: bool,
    seat: Option<wl_seat::WlSeat>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    xkb: Option<Xkb>,
    /// The surfaces of our open windows. The connection is shared with plugins, which draw their
    /// own surfaces (menus, dialogs) on it: keys typed there are not for a view.
    windows: Vec<ObjectId>,
    /// The surface with keyboard focus, when it is one of our windows (the user types in an editor).
    focus: Option<ObjectId>,
    keys: Vec<(ObjectId, Key)>,
    /// The key codes sent to a view as pressed and not yet released, by window: the compositor
    /// sends no release for a key let go after the window lost focus.
    down: Vec<(ObjectId, u32)>,
    /// The delay before a held key repeats, then the time between repeats (`None`: no repeat).
    repeat: Option<(Duration, Duration)>,
    held: Option<Held>,
}

impl Globals {
    /// Repeats the held key when it is due.
    fn repeat_keys(&mut self, now: Instant) {
        let (Some((_, every)), Some(held), Some(x)) = (self.repeat, &mut self.held, &self.xkb) else { return };
        let (due, next) = next_repeat(held.next, now, every);
        held.next = next;
        if due
            && self.keys.len() < MAX_KEYS
            && let Some(k) = x.key(held.code, true)
        {
            self.keys.push((held.surface.clone(), k));
        }
    }

    /// Queues a key-up for every key still down in `surface` (every window when `None`) and
    /// forgets them: focus is leaving, so their real release will not come.
    fn release_keys(&mut self, surface: Option<&ObjectId>) {
        let (gone, kept) = std::mem::take(&mut self.down).into_iter().partition::<Vec<_>, _>(|(s, _)| surface.is_none_or(|id| s == id));
        self.down = kept;
        let Some(x) = &self.xkb else { return };
        // Bounded by the keys sent down, so not held to `MAX_KEYS`.
        self.keys.extend(gone.into_iter().filter_map(|(s, code)| x.key(code, false).map(|k| (s, k))));
    }
}

/// Whether a held key due at `next` repeats at `now`, and when it next does. At most one repeat
/// per frame, and a late frame starts the count again rather than sending the ones it missed.
fn next_repeat(next: Instant, now: Instant, every: Duration) -> (bool, Instant) {
    if now < next {
        return (false, next);
    }
    let after = next + every;
    (true, if after > now { after } else { now + every })
}

struct Shared {
    conn: Connection,
    queue: EventQueue<Globals>,
    globals: Globals,
    /// Why the connection failed, once it has.
    dead: Option<String>,
}

/// Why a wait for the compositor ended without its answer.
enum Waited {
    /// The deadline passed; the connection may still be fine.
    Late,
    /// The connection failed.
    Lost(String),
}

impl Waited {
    fn why(self) -> String {
        match self {
            Waited::Late => "the Wayland compositor stopped answering".into(),
            Waited::Lost(e) => e,
        }
    }
}

enum State {
    Unopened,
    /// Connected, but the compositor has not yet told us its globals in time: tried again on the
    /// next use.
    Starting(Box<Shared>),
    Open(Box<Shared>),
    /// The connection failed (or the compositor lacks what we need): why.
    Failed(String),
}

thread_local! {
    /// Our queue and globals: main thread only, like the windows.
    static SHARED: RefCell<State> = const { RefCell::new(State::Unopened) };
}

fn with_shared<R>(f: impl FnOnce(&mut Shared) -> R) -> Result<R, String> {
    SHARED.with(|s| {
        let mut s = s.try_borrow_mut().map_err(|_| "the Wayland editor windows are busy".to_string())?;
        if matches!(*s, State::Unopened) {
            let c = conn().ok_or("plugin editors need a Wayland compositor (WAYLAND_DISPLAY)")?;
            *s = State::Starting(Box::new(Shared::start(c.clone())));
        }
        if let State::Starting(sh) = &mut *s {
            match sh.finish(Instant::now() + CONNECT_WAIT) {
                Ok(()) => {
                    if let State::Starting(sh) = std::mem::replace(&mut *s, State::Unopened) {
                        *s = State::Open(sh);
                    }
                }
                // Slow, not broken: Wayland stays on, and the next editor waits again.
                Err(Waited::Late) => {
                    log::info!("vst3: the Wayland compositor did not answer in time; trying again with the next editor");
                    return Err(Waited::Late.why());
                }
                Err(Waited::Lost(e)) => *s = fail(e),
            }
        }
        let sh = match &mut *s {
            State::Open(sh) => sh,
            State::Failed(e) => return Err(e.clone()),
            State::Unopened | State::Starting(_) => return Err("no Wayland connection".into()),
        };
        let out = f(sh);
        if let Some(e) = sh.dead.take() {
            *s = fail(e);
            if let State::Failed(e) = &*s {
                return Err(e.clone());
            }
        }
        Ok(out)
    })
}

/// Turns Wayland windows off for the session.
fn fail(why: String) -> State {
    log::warn!("vst3: Wayland editor windows are off: {why}");
    OFF.store(true, Ordering::Relaxed);
    State::Failed(why)
}

fn wl_err(e: &dyn std::fmt::Display) -> String {
    format!("cannot create the editor window: {e}")
}

/// A read or write that would have waited: nothing failed.
fn would_block(e: &WaylandError) -> bool {
    matches!(e, WaylandError::Io(io) if io.kind() == std::io::ErrorKind::WouldBlock)
}

impl Shared {
    /// Asks the compositor for its globals; [`Shared::finish`] waits for them.
    fn start(conn: Connection) -> Shared {
        let queue = conn.new_event_queue();
        conn.display().get_registry(&queue.handle(), ());
        Shared { conn, queue, globals: Globals::default(), dead: None }
    }

    /// Waits, not past `until`, for the compositor's globals and the keyboard's keymap. After
    /// [`Waited::Late`] it may be called again.
    fn finish(&mut self, until: Instant) -> Result<(), Waited> {
        self.roundtrip(until)?;
        // The seat's capabilities, then its keyboard's keymap.
        self.roundtrip(until)?;
        if self.globals.compositor.is_none() || self.globals.shm.is_none() || self.globals.wm.is_none() {
            return Err(Waited::Lost("the Wayland compositor lacks xdg-shell windows".into()));
        }
        Ok(())
    }

    /// Sends what is queued and handles what was read.
    fn dispatch(&mut self) -> Result<(), String> {
        match self.queue.flush() {
            Err(e) if !would_block(&e) => return Err(wl_err(&e)),
            _ => {}
        }
        self.queue.dispatch_pending(&mut self.globals).map_err(|e| wl_err(&e))?;
        Ok(())
    }

    /// Reads what the compositor sent, waiting at most `wait` for something to arrive.
    fn read(&mut self, wait: Duration) -> Result<(), String> {
        let Some(guard) = self.queue.prepare_read() else { return Ok(()) };
        let mut pfd = libc::pollfd { fd: guard.connection_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 };
        // At least a millisecond while waiting at all, so a wait under one doesn't spin.
        let ms = if wait.is_zero() { 0 } else { i32::try_from(wait.as_millis()).unwrap_or(i32::MAX).max(1) };
        // SAFETY: one valid pollfd.
        if unsafe { libc::poll(&mut pfd, 1, ms) } > 0 {
            match guard.read() {
                Err(e) if !would_block(&e) => return Err(wl_err(&e)),
                _ => {}
            }
        }
        Ok(())
    }

    /// Waits until the compositor has handled everything sent so far, but not past `until`.
    fn roundtrip(&mut self, until: Instant) -> Result<(), Waited> {
        let done = Arc::new(AtomicBool::new(false));
        self.conn.display().sync(&self.queue.handle(), Arc::clone(&done));
        loop {
            self.dispatch().map_err(Waited::Lost)?;
            if done.load(Ordering::Relaxed) {
                return Ok(());
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(Waited::Late);
            }
            self.read(left).map_err(Waited::Lost)?;
        }
    }

    /// Reads and handles what the compositor sent, without waiting; a failure ends the
    /// connection (see [`with_shared`]).
    fn pump(&mut self) {
        if let Err(e) = self.dispatch().and_then(|()| self.read(Duration::ZERO)).and_then(|()| self.dispatch()) {
            self.dead = Some(e);
        }
        self.globals.repeat_keys(Instant::now());
    }

    /// Opens a window; when the view can also use X11 (`needs_title_bar`), one the compositor
    /// gives no title bar is closed again, so the editor opens on X11.
    fn open(&mut self, title: &str, width: i32, height: i32, needs_title_bar: bool) -> Result<HostWindow, String> {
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
            let d = m.get_toplevel_decoration(&top, &qh, Arc::clone(&flags));
            d.set_mode(deco::Mode::ServerSide);
            d
        });
        self.globals.windows.push(surface.id());
        let window = Window { surface, xdg, top, decoration, buffers: Mutex::default(), flags, shown: AtomicBool::new(false) };
        window.top.set_min_size(width, height);
        window.top.set_max_size(width, height);
        window.surface.commit();
        let until = Instant::now() + CONFIGURE_WAIT;
        // The window's configure, and the decoration's: xdg-decoration (v1) makes a buffer
        // attached before the decoration's first configure a protocol error.
        let ready = |w: &Window| w.flags.configured.load(Ordering::Relaxed) && (w.decoration.is_none() || w.flags.decorated.load(Ordering::Relaxed));
        let mut synced = false;
        while !ready(&window) {
            // The deadline holds even while the compositor keeps answering everything else.
            let left = until.saturating_duration_since(Instant::now());
            let waited = if left.is_zero() {
                Err(Waited::Late)
            } else if !synced {
                // One round trip, so that what the compositor sent for the window is read; then
                // wait for the configure itself, without sending a sync for every turn.
                self.roundtrip(until).map(|()| synced = true)
            } else {
                self.dispatch().and_then(|()| if ready(&window) { Ok(()) } else { self.read(left) }).map_err(Waited::Lost)
            };
            match waited {
                Ok(()) => {}
                // Only this window failed: the editors already open go on, and this view may
                // still open on X11.
                Err(Waited::Late) => {
                    self.destroy(&window);
                    return Err("the Wayland compositor did not show the editor window in time".into());
                }
                Err(Waited::Lost(e)) => {
                    self.destroy(&window);
                    self.dead = Some(e.clone());
                    return Err(e);
                }
            }
        }
        if needs_title_bar && window.flags.bare.load(Ordering::Relaxed) {
            self.destroy(&window);
            return Err("the Wayland compositor gives the editor window no title bar".into());
        }
        let painted = self.paint(&window, width, height);
        // A connection that failed while committing the first buffer: no editor in this window.
        let failed = painted.and_then(|()| self.dead.clone().map_or(Ok(()), Err));
        if let Err(e) = failed {
            self.destroy(&window);
            return Err(e);
        }
        Ok(HostWindow(Arc::new(window)))
    }

    /// Gives the window a buffer of the given size (black, under the plugin's subsurface) and
    /// fixes its size for the compositor (plugins resize through the frame), then commits. An
    /// error means nothing was committed and the window keeps its size. Once the commit has gone
    /// out it is `Ok`, even when sending or handling what followed failed: that failure is
    /// recorded in `dead` and ends the connection (see [`with_shared`]), and the size the window
    /// shows stays the size the caller records.
    fn paint(&mut self, w: &Window, width: i32, height: i32) -> Result<(), String> {
        let qh = self.queue.handle();
        let mut buffers = w.buffers.lock().unwrap_or_else(PoisonError::into_inner);
        // Going back to the size shown before reuses its buffer.
        let buffer = match buffers.spare.take() {
            Some((b, size)) if size == (width, height) => b,
            spare => {
                if let Some((b, _)) = spare {
                    b.destroy();
                }
                let shm = self.globals.shm.as_ref().ok_or("no Wayland shared memory")?;
                black_buffer(shm, width, height, &qh)?
            }
        };
        w.top.set_min_size(width, height);
        w.top.set_max_size(width, height);
        // Without it the window is the box around our surface and the plugin's subsurface,
        // which still has its old size when a plugin shrinks: the window would stay larger.
        w.xdg.set_window_geometry(0, 0, width, height);
        w.surface.attach(Some(&buffer), 0, 0);
        w.surface.damage(0, 0, width, height);
        w.surface.commit();
        // The old buffer is kept until the resize is settled (`commit`), or reused to go back.
        buffers.spare = buffers.shown.replace((buffer, (width, height)));
        drop(buffers);
        if let Err(e) = self.dispatch() {
            self.dead = Some(e);
        }
        Ok(())
    }

    fn destroy(&mut self, w: &Window) {
        let id = w.surface.id();
        w.destroy_objects();
        self.globals.windows.retain(|s| *s != id);
        self.globals.keys.retain(|(s, _)| *s != id);
        self.globals.down.retain(|(s, _)| *s != id);
        if self.globals.focus.as_ref() == Some(&id) {
            self.globals.focus = None;
        }
        if self.globals.held.as_ref().is_some_and(|h| h.surface == id) {
            self.globals.held = None;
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

/// A window's objects, shared by its [`HostWindow`] and the frame of the view in it.
/// A window's buffers and their sizes: the one it shows, and during a resize the one it showed
/// before, so that a view refusing the new size gets its window back without a new buffer (an
/// allocation that could fail and leave the window at the refused size).
#[derive(Default)]
struct Buffers {
    shown: Option<(wl_buffer::WlBuffer, (i32, i32))>,
    spare: Option<(wl_buffer::WlBuffer, (i32, i32))>,
}

impl Buffers {
    fn drop_spare(&mut self) {
        if let Some((b, _)) = self.spare.take() {
            b.destroy();
        }
    }
}

struct Window {
    surface: wl_surface::WlSurface,
    xdg: xdg_surface::XdgSurface,
    top: xdg_toplevel::XdgToplevel,
    decoration: Option<deco::ZxdgToplevelDecorationV1>,
    buffers: Mutex<Buffers>,
    flags: Arc<WindowFlags>,
    shown: AtomicBool,
}

impl Window {
    /// Asks the compositor to destroy the window's objects. Needs only the connection, which
    /// plugins keep open, not our queue: a window still goes once the queue has failed.
    fn destroy_objects(&self) {
        if let Some(d) = &self.decoration {
            d.destroy();
        }
        self.top.destroy();
        self.xdg.destroy();
        self.surface.destroy();
        let mut buffers = self.buffers.lock().unwrap_or_else(PoisonError::into_inner);
        buffers.drop_spare();
        if let Some((b, _)) = buffers.shown.take() {
            b.destroy();
        }
    }
}

impl Parent for Window {
    fn objects(&self) -> Objects {
        Objects {
            surface: self.surface.id().as_ptr() as usize,
            xdg_surface: self.xdg.id().as_ptr() as usize,
            toplevel: self.top.id().as_ptr() as usize,
        }
    }

    fn resize(&self, w: f64, h: f64) -> Result<(), String> {
        if !on_main_thread() {
            return Err("not on the main thread".into());
        }
        let (width, height) = dims(w, h);
        let mut committed = false;
        let result = with_shared(|sh| {
            let r = sh.paint(self, width, height);
            committed = r.is_ok();
            r
        });
        match result {
            Ok(r) => r,
            // The connection failed after the commit went out: the window shows the new size, so
            // it took it; the next `is_open` reports the loss.
            Err(_) if committed => Ok(()),
            Err(e) => Err(e),
        }
    }

    fn commit(&self) {
        if !on_main_thread() {
            return;
        }
        // The size is settled: the buffer of the one before is no longer needed.
        self.buffers.lock().unwrap_or_else(PoisonError::into_inner).drop_spare();
        self.commit_surface();
    }
}

impl Window {
    /// Commits the surface, which places the plugin's subsurface, without settling a resize: a
    /// raise while the view is still deciding on a size (a plugin pumping a nested event loop in
    /// `onSize`) keeps the buffer it may go back to.
    fn commit_surface(&self) {
        self.surface.commit();
        let _ = with_shared(|sh| {
            let _ = sh.queue.flush();
        });
    }
}

pub struct HostWindow(Arc<Window>);

impl HostWindow {
    /// A window of `w`×`h`; with `needs_title_bar`, an error where the compositor gives it none.
    pub fn new(title: &str, w: f64, h: f64, needs_title_bar: bool) -> Result<HostWindow, String> {
        if !on_main_thread() {
            return Err("not on the main thread".into());
        }
        let (width, height) = dims(w, h);
        with_shared(|sh| sh.open(title, width, height, needs_title_bar))?
    }

    /// The `wl_surface` the plugin view puts its subsurface under (`kPlatformTypeWaylandSurfaceID`).
    pub fn parent(&self) -> *mut c_void {
        self.0.surface.id().as_ptr().cast::<c_void>()
    }

    /// The window as the view's frame reaches it (`IWaylandFrame`, resizes).
    pub fn handle(&self) -> Arc<dyn Parent> {
        self.0.clone()
    }

    pub fn raise(&self) {
        if !on_main_thread() {
            return;
        }
        self.0.shown.store(true, Ordering::Relaxed);
        self.0.commit_surface();
    }

    /// Retitles the window.
    pub fn set_title(&self, title: &str) {
        if !on_main_thread() {
            return;
        }
        self.0.top.set_title(title.into());
        let _ = with_shared(|sh| {
            let _ = sh.queue.flush();
        });
    }

    /// Whether the window is still shown: not closed by the user, and its connection alive.
    pub fn is_open(&self) -> bool {
        if !on_main_thread() || with_shared(Shared::pump).is_err() {
            return false;
        }
        self.0.shown.load(Ordering::Relaxed) && !self.0.flags.closed.load(Ordering::Relaxed)
    }

    /// Keys typed in this window since the last call.
    pub fn take_keys(&self) -> Vec<Key> {
        if !on_main_thread() {
            return Vec::new();
        }
        let id = self.0.surface.id();
        with_shared(|sh| {
            let (mine, rest) = std::mem::take(&mut sh.globals.keys).into_iter().partition::<Vec<_>, _>(|(s, _)| *s == id);
            sh.globals.keys = rest;
            mine.into_iter().map(|(_, k)| k).collect()
        })
        .unwrap_or_default()
    }

    /// Destroys the window. After our queue failed (a compositor that answered too late, say)
    /// the window may still be shown, so its objects are destroyed all the same.
    pub fn close(self) {
        if !on_main_thread() {
            return;
        }
        SHARED.with(|s| {
            match s.try_borrow_mut() {
                Ok(mut s) => {
                    if let State::Open(sh) = &mut *s {
                        sh.destroy(&self.0);
                        return;
                    }
                }
                Err(_) => log::warn!("vst3: editor window closed while busy"),
            }
            self.0.destroy_objects();
            if let Some(c) = conn() {
                let _ = c.flush();
            }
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

impl Dispatch<wl_callback::WlCallback, Arc<AtomicBool>> for Globals {
    fn event(_: &mut Globals, _: &wl_callback::WlCallback, e: wl_callback::Event, done: &Arc<AtomicBool>, _: &Connection, _: &QueueHandle<Globals>) {
        if let wl_callback::Event::Done { .. } = e {
            done.store(true, Ordering::Relaxed);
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

impl Dispatch<deco::ZxdgToplevelDecorationV1, Arc<WindowFlags>> for Globals {
    fn event(g: &mut Globals, _: &deco::ZxdgToplevelDecorationV1, e: deco::Event, f: &Arc<WindowFlags>, _: &Connection, _: &QueueHandle<Globals>) {
        // `set_mode` is a request: the compositor may still leave the title bar to us. A change
        // after the window opened only reaches later editors: the open one keeps its window.
        if let deco::Event::Configure { mode } = e {
            let bare = mode == WEnum::Value(deco::Mode::ClientSide);
            f.bare.store(bare, Ordering::Relaxed);
            g.bare |= bare;
            f.decorated.store(true, Ordering::Relaxed);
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
                g.release_keys(None);
                g.focus = None;
                g.held = None;
            }
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for Globals {
    fn event(g: &mut Globals, _: &wl_keyboard::WlKeyboard, e: wl_keyboard::Event, _: &(), _: &Connection, _: &QueueHandle<Globals>) {
        match e {
            wl_keyboard::Event::Keymap { format: WEnum::Value(wl_keyboard::KeymapFormat::XkbV1), fd, size } => {
                g.xkb = Xkb::new(&fd, size as usize);
                g.held = None;
            }
            // Only our own windows take keys: plugins' surfaces on this connection get the same
            // events.
            wl_keyboard::Event::Enter { surface, .. } => {
                let id = surface.id();
                g.focus = g.windows.contains(&id).then_some(id);
            }
            wl_keyboard::Event::Leave { surface, .. } => {
                g.release_keys(Some(&surface.id()));
                g.focus = None;
                g.held = None;
            }
            wl_keyboard::Event::Modifiers { mods_depressed, mods_latched, mods_locked, group, .. } => {
                if let Some(x) = &g.xkb {
                    x.update(mods_depressed, mods_latched, mods_locked, group);
                }
            }
            wl_keyboard::Event::RepeatInfo { rate, delay } => {
                g.repeat = u32::try_from(rate)
                    .ok()
                    .filter(|&r| r > 0)
                    .map(|r| (Duration::from_millis(u64::try_from(delay).unwrap_or(0)), Duration::from_secs(1) / r));
                if g.repeat.is_none() {
                    g.held = None;
                }
            }
            wl_keyboard::Event::Key { key, state, .. } => {
                let down = matches!(state, WEnum::Value(wl_keyboard::KeyState::Pressed));
                // xkb key codes are evdev codes + 8.
                let code = key.saturating_add(8);
                let (Some(x), Some(focus)) = (&g.xkb, &g.focus) else { return };
                if down {
                    // A newly pressed key takes over repeating; keys that don't repeat (modifiers)
                    // leave the held one alone.
                    if let Some((delay, _)) = g.repeat.filter(|_| x.repeats(code)) {
                        g.held = Some(Held { surface: focus.clone(), code, next: Instant::now() + delay });
                    }
                } else if g.held.as_ref().is_some_and(|h| h.code == code) {
                    g.held = None;
                }
                let was_down = g.down.iter().any(|(s, c)| s == focus && *c == code);
                if !down {
                    g.down.retain(|(s, c)| !(s == focus && *c == code));
                }
                // A release of a key sent down is never dropped: the view would keep it held.
                if let Some(k) = x.key(code, down)
                    && (g.keys.len() < MAX_KEYS || (!down && was_down))
                {
                    if down && !was_down {
                        g.down.push((focus.clone(), code));
                    }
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

// ---- keys (xkbcommon, loaded at run time) -------------------------------------------------------

/// The keyboard's keymap and state.
struct Xkb {
    lib: &'static xkbcommon_dl::XkbCommon,
    keymap: *mut xkbcommon_dl::xkb_keymap,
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
        // NUL); the context is released once the keymap holds its own reference, and the keymap
        // and state are kept until `drop`.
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
            if state.is_null() {
                (lib.xkb_keymap_unref)(keymap);
                return None;
            }
            Some(Xkb { lib, keymap, state, shift, alt, ctrl })
        }
    }

    fn update(&self, depressed: u32, latched: u32, locked: u32, group: u32) {
        // SAFETY: our live state.
        unsafe { (self.lib.xkb_state_update_mask)(self.state, depressed, latched, locked, 0, 0, group) };
    }

    /// Whether the keymap repeats the key when held (modifiers don't).
    fn repeats(&self, code: u32) -> bool {
        // SAFETY: our live keymap; unknown key codes answer 0.
        unsafe { (self.lib.xkb_keymap_key_repeats)(self.keymap, code) != 0 }
    }

    /// A key as a view takes it; `None` for keys VST3 has no code for and that type nothing.
    fn key(&self, code: u32, down: bool) -> Option<Key> {
        use vst3::Steinberg::KeyModifier_::{kAlternateKey, kCommandKey, kShiftKey};
        use vst3::Steinberg::VirtualKeyCodes_::{
            KEY_ALT, KEY_BACK, KEY_CONTROL, KEY_DELETE, KEY_DOWN, KEY_END, KEY_ENTER, KEY_ESCAPE, KEY_F1, KEY_HOME, KEY_INSERT, KEY_LEFT,
            KEY_PAGEDOWN, KEY_PAGEUP, KEY_RETURN, KEY_RIGHT, KEY_SHIFT, KEY_TAB, KEY_UP,
        };
        // SAFETY: our live state; `code` is any key code (unknown ones give no symbol).
        let (sym, typed, held) = unsafe {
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
        // X keysyms of the keys that type no character: Tab is `ISO_Left_Tab` with Shift held, and
        // the keypad's navigation keys are `KP_*` with NumLock off.
        let code = match sym {
            0xff08 => KEY_BACK,
            0xff09 | 0xfe20 => KEY_TAB,
            0xff0d => KEY_RETURN,
            0xff8d => KEY_ENTER,
            0xff1b => KEY_ESCAPE,
            0xffff | 0xff9f => KEY_DELETE,
            0xff50 | 0xff95 => KEY_HOME,
            0xff57 | 0xff9c => KEY_END,
            0xff51 | 0xff96 => KEY_LEFT,
            0xff52 | 0xff97 => KEY_UP,
            0xff53 | 0xff98 => KEY_RIGHT,
            0xff54 | 0xff99 => KEY_DOWN,
            0xff55 | 0xff9a => KEY_PAGEUP,
            0xff56 | 0xff9b => KEY_PAGEDOWN,
            0xff63 | 0xff9e => KEY_INSERT,
            0xffe1 | 0xffe2 => KEY_SHIFT,
            0xffe3 | 0xffe4 => KEY_CONTROL,
            0xffe9 | 0xffea => KEY_ALT,
            _ => function_key(sym).map_or(0, |n| KEY_F1 + n),
        } as i16;
        let ch = if code == 0 {
            // SAFETY: a pure lookup of the keysym's own character.
            typed_char(typed, unsafe { (self.lib.xkb_keysym_to_utf32)(sym) })
        } else {
            0
        };
        (code != 0 || ch != 0).then_some(Key { ch, code, modifiers, down })
    }
}

/// Which function key an X keysym is, counted from F1 = 0 (VST3 codes stop at F12).
fn function_key(sym: u32) -> Option<u32> {
    const F1: u32 = 0xffbe;
    sym.checked_sub(F1).filter(|&n| n < 12)
}

/// The character a view gets for a key: what the key typed, or, when Control made that a control
/// character (Ctrl+C types 0x03), the key's own character (`plain`), so shortcuts reach the view
/// with the Control modifier. 0 for keys that type nothing printable.
fn typed_char(typed: u32, plain: u32) -> u16 {
    let printable = |c: u32| u16::try_from(c).ok().filter(|&c| c >= 0x20 && c != 0x7f);
    printable(typed).or_else(|| printable(plain)).unwrap_or(0)
}

impl Drop for Xkb {
    fn drop(&mut self) {
        // SAFETY: our own references to the state and keymap.
        unsafe {
            (self.lib.xkb_state_unref)(self.state);
            (self.lib.xkb_keymap_unref)(self.keymap);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ctrl+C types 0x03, which the view would never get; it gets `c` with the Control modifier.
    #[test]
    fn control_shortcuts_keep_their_character() {
        assert_eq!(typed_char(0x03, u32::from('c')), u16::from(b'c'));
        assert_eq!(typed_char(u32::from('C'), u32::from('c')), u16::from(b'C'), "a printable character stays what was typed");
        assert_eq!(typed_char(0x7f, 0xffff_ffff), 0, "nothing printable");
    }

    #[test]
    fn a_held_key_repeats_once_due_and_a_late_frame_sends_no_burst() {
        let every = Duration::from_millis(40);
        let t0 = Instant::now();
        let first = t0 + Duration::from_millis(500);
        let (due, next) = next_repeat(first, t0, every);
        assert!(!due && next == first, "not before the delay");
        let (due, next) = next_repeat(first, first, every);
        assert!(due && next > first, "due once the delay passed, and later after that");
        let late = next + every * 50;
        let (due, after) = next_repeat(next, late, every);
        assert!(due && after > late, "a frame late by many repeats sends one, then waits again");
    }

    /// A compositor that accepts the connection but never answers, or hangs up, makes connecting
    /// fail instead of waiting for ever, so the editor can open on X11 instead.
    #[test]
    fn a_silent_or_lost_compositor_fails_instead_of_hanging() {
        use std::os::unix::net::UnixStream;
        let (ours, silent) = UnixStream::pair().expect("socket pair");
        let c = Connection::from_socket(ours).expect("a connection over our socket");
        let mut sh = Shared::start(c);
        let soon = || Instant::now() + Duration::from_millis(50);
        assert!(matches!(sh.finish(soon()), Err(Waited::Late)), "a compositor that never answers is late, not lost");
        assert!(matches!(sh.finish(soon()), Err(Waited::Late)), "and can be waited on again");
        drop(silent);
        let (ours, gone) = UnixStream::pair().expect("socket pair");
        drop(gone);
        let c = Connection::from_socket(ours).expect("a connection over our socket");
        let until = Instant::now() + Duration::from_secs(60);
        assert!(matches!(Shared::start(c).finish(until), Err(Waited::Lost(_))), "a compositor that hung up is lost");
    }
}
