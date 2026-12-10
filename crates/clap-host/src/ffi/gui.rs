use super::events::ostream_write;
use super::host::HostState;
use super::sizer::{GuiSizer, SizeTarget};
use super::{
    Arc, CStr, CString, Mutex, Ordering, PoisonError, c_void, clap_ostream, clap_plugin, clap_plugin_gui, clap_plugin_state, clap_window, hostwin,
};
#[cfg(all(unix, not(target_os = "macos")))]
use super::{clap_plugin_posix_fd_support, clap_plugin_timer_support};

// ---- editor (clap.gui) ---------------------------------------------------------------------

/// True on the process's main thread (AppKit requires GUI calls there).
#[cfg(target_os = "macos")]
pub(crate) fn on_main_thread() -> bool {
    unsafe extern "C" {
        fn pthread_main_np() -> std::ffi::c_int;
    }
    // SAFETY: a libSystem function without arguments or preconditions.
    unsafe { pthread_main_np() == 1 }
}

/// True on the process's main thread: Rust names it "main", and the app runs its UI there (the
/// rule `hostwin` and the VST3 host use). CLAP makes `clap.gui` main-thread only on every platform.
#[cfg(not(target_os = "macos"))]
pub(crate) fn on_main_thread() -> bool {
    std::thread::current().name() == Some("main")
}

/// The windowing API of this platform.
fn window_api() -> Option<&'static CStr> {
    if cfg!(target_os = "macos") {
        Some(clap_sys::ext::gui::CLAP_WINDOW_API_COCOA)
    } else if cfg!(windows) {
        Some(clap_sys::ext::gui::CLAP_WINDOW_API_WIN32)
    } else if cfg!(all(unix, not(target_os = "android"))) {
        Some(clap_sys::ext::gui::CLAP_WINDOW_API_X11)
    } else {
        None
    }
}

pub(super) struct GuiInner {
    pub(super) plugin: *const clap_plugin,
    pub(super) gui: *const clap_plugin_gui,
    pub(super) state: *const clap_plugin_state,
    /// The plugin instance exists (cleared by `Instance::drop` before it destroys the plugin).
    pub(super) alive: bool,
    pub(super) created: bool,
    pub(super) visible: bool,
    /// The host window of an embedded editor (`None` for floating editors).
    pub(super) window: Option<hostwin::HostWindow>,
    /// Negotiates user resizes of `window` (`None` for floating editors).
    pub(super) sizer: Option<Arc<GuiSizer>>,
    /// The editor was closed while the plugin was inside a call negotiating a user resize: its
    /// GUI is destroyed once that call returns (by the next `idle`).
    pub(super) closing: bool,
    /// The plugin's `clap.timer-support` and `clap.posix-fd-support` (null without them).
    #[cfg(all(unix, not(target_os = "macos")))]
    pub(super) timer: *const clap_plugin_timer_support,
    #[cfg(all(unix, not(target_os = "macos")))]
    pub(super) fd: *const clap_plugin_posix_fd_support,
}

/// The link between an instance and its editor and state handles. The instance may process on
/// the audio thread while the editor is driven and the state saved from the main thread: CLAP
/// allows `clap.gui` and `clap.state` (main-thread) calls concurrently with audio-thread calls.
/// Every such call happens under this lock, and the instance clears `alive` (destroying any GUI)
/// under the same lock before it destroys the plugin, so a handle can never call into a destroyed
/// plugin.
pub(crate) struct GuiLink {
    pub(super) inner: Mutex<GuiInner>,
    pub(super) host: Arc<HostState>,
}

impl Default for GuiLink {
    fn default() -> Self {
        GuiLink {
            inner: Mutex::new(GuiInner {
                plugin: std::ptr::null(),
                gui: std::ptr::null(),
                state: std::ptr::null(),
                alive: false,
                created: false,
                visible: false,
                window: None,
                sizer: None,
                closing: false,
                #[cfg(all(unix, not(target_os = "macos")))]
                timer: std::ptr::null(),
                #[cfg(all(unix, not(target_os = "macos")))]
                fd: std::ptr::null(),
            }),
            host: Arc::new(HostState::default()),
        }
    }
}

// SAFETY: the raw pointers are only dereferenced under the mutex, while `alive` guarantees the
// plugin exists; CLAP's threading rules (main-thread GUI calls) are checked at each call.
unsafe impl Send for GuiInner {}

impl GuiLink {
    fn lock(&self) -> std::sync::MutexGuard<'_, GuiInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn available(&self) -> bool {
        let g = self.lock();
        g.alive && !g.gui.is_null()
    }

    pub fn host(&self) -> &HostState {
        &self.host
    }

    fn vt(g: &GuiInner) -> Option<clap_plugin_gui> {
        // SAFETY: `gui` is null or the plugin's static extension vtable, valid while `alive`.
        (g.alive).then(|| unsafe { g.gui.as_ref() }.copied()).flatten()
    }

    /// Opens (creates and shows) the plugin's floating editor window.
    pub fn open(&self, title: &str) -> Result<(), String> {
        if !on_main_thread() {
            return Err("plugin editors must be opened on the main thread".into());
        }
        let mut g = self.lock();
        if g.closing {
            GuiLink::close_gui(&mut g);
            if g.closing {
                return Err("the editor is still closing".into());
            }
        }
        let vt = GuiLink::vt(&g).ok_or_else(|| "this plugin has no editor".to_string())?;
        // The user closed the editor (its host window, or the plugin's floating window) since the
        // last `idle`: free it and open a fresh one rather than reviving a closed window.
        if g.created && (g.window.as_ref().is_some_and(|w| !w.is_visible()) || self.host.gui_closed.swap(false, Ordering::Relaxed)) {
            self.host.gui_destroyed.store(false, Ordering::Relaxed);
            GuiLink::close_gui(&mut g);
            if g.closing {
                return Err("the editor is still closing".into());
            }
        }
        if g.created {
            if let Some(show) = vt.show {
                // SAFETY: live plugin with a created GUI; main thread (checked).
                unsafe { show(g.plugin) };
            }
            if let Some(w) = &g.window {
                w.raise();
            }
            g.visible = true;
            return Ok(());
        }
        let api = window_api().ok_or_else(|| "plugin editors are not supported on this platform".to_string())?;
        let (Some(supported), Some(create)) = (vt.is_api_supported, vt.create) else { return Err("incomplete clap.gui extension".into()) };
        // SAFETY: live plugin; `api` is a static NUL-terminated string; main thread.
        if !unsafe { supported(g.plugin, api.as_ptr(), true) } {
            // SAFETY: as above.
            if hostwin::SUPPORTED && unsafe { supported(g.plugin, api.as_ptr(), false) } {
                return self.open_embedded(&mut g, vt, api, title);
            }
            return Err("this plugin offers only an embedded editor, which SoundCraft hosts on macOS, Windows and X11 (Linux, BSDs) only".into());
        }
        self.host.gui_closed.store(false, Ordering::Relaxed);
        self.host.gui_destroyed.store(false, Ordering::Relaxed);
        // SAFETY: as above; no GUI exists yet.
        if !unsafe { create(g.plugin, api.as_ptr(), true) } {
            return Err("the plugin could not create its editor".into());
        }
        g.created = true;
        if !cfg!(target_os = "macos")
            && let Some(f) = vt.set_scale
        {
            // SAFETY: live plugin with a created GUI. (Cocoa uses logical pixels: not called.)
            unsafe { f(g.plugin, 1.0) };
        }
        if let (Some(f), Ok(t)) = (vt.suggest_title, CString::new(title)) {
            // SAFETY: live plugin with a created floating GUI; `t` outlives the call.
            unsafe { f(g.plugin, t.as_ptr()) };
        }
        let shown = match vt.show {
            // SAFETY: as above.
            Some(f) => unsafe { f(g.plugin) },
            None => false,
        };
        if !shown {
            GuiLink::destroy(&mut g);
            return Err("the plugin could not show its editor".into());
        }
        g.visible = true;
        Ok(())
    }

    /// Embeds the editor in a host window of ours (plugins that offer no floating editor).
    fn open_embedded(&self, g: &mut GuiInner, vt: clap_plugin_gui, api: &CStr, title: &str) -> Result<(), String> {
        let (Some(create), Some(set_parent)) = (vt.create, vt.set_parent) else { return Err("incomplete clap.gui extension".into()) };
        self.host.gui_closed.store(false, Ordering::Relaxed);
        self.host.gui_destroyed.store(false, Ordering::Relaxed);
        self.host.gui_resize.store(0, Ordering::Relaxed);
        // SAFETY: live plugin; `api` is a static NUL-terminated string; main thread; no GUI yet.
        if !unsafe { create(g.plugin, api.as_ptr(), false) } {
            return Err("the plugin could not create its editor".into());
        }
        g.created = true;
        if !cfg!(target_os = "macos")
            && let Some(f) = vt.set_scale
        {
            // SAFETY: live plugin with a created GUI. (Cocoa uses logical pixels: not called.)
            unsafe { f(g.plugin, 1.0) };
        }
        let (mut w, mut h) = (640u32, 480u32);
        if let Some(f) = vt.get_size {
            let (mut a, mut b) = (0u32, 0u32);
            // SAFETY: live plugin with a created GUI; both out-pointers are valid locals.
            if unsafe { f(g.plugin, &mut a, &mut b) } && a > 0 && b > 0 {
                (w, h) = (a.min(16_384), b.min(16_384));
            }
        }
        let win = match hostwin::HostWindow::new(title, f64::from(w), f64::from(h)) {
            Ok(win) => win,
            Err(e) => {
                GuiLink::destroy(g);
                return Err(e);
            }
        };
        let parent = clap_window { api: api.as_ptr(), specific: win.handle() };
        // SAFETY: live plugin with a created embedded GUI; `parent` names our live window and
        // outlives the call.
        if !unsafe { set_parent(g.plugin, &parent) } {
            win.close();
            GuiLink::destroy(g);
            return Err("the editor could not attach to its window".into());
        }
        g.window = Some(win);
        let shown = match vt.show {
            // SAFETY: live plugin with a created, parented GUI.
            Some(f) => unsafe { f(g.plugin) },
            None => true,
        };
        if !shown {
            GuiLink::destroy(g);
            return Err("the plugin could not show its editor".into());
        }
        // The window follows `can_resize`: a sizing border, with user resizes negotiated through
        // `adjust_size` and `set_size`.
        // SAFETY: live plugin with a created, parented GUI; main thread.
        let resizable = vt.can_resize.is_some_and(|f| unsafe { f(g.plugin) });
        let sizer = Arc::new(GuiSizer::new(w, h));
        let target = SizeTarget {
            #[cfg(any(windows, target_os = "macos", test))]
            plugin: g.plugin,
            #[cfg(any(windows, target_os = "macos", test))]
            adjust_size: vt.adjust_size,
            #[cfg(any(windows, target_os = "macos", test))]
            set_size: vt.set_size,
        };
        sizer.set_target(Some(target), resizable);
        if let Some(win) = &mut g.window {
            win.set_sizer(&sizer);
            // The frame change of the new sizing border is not a user resize: the window gives
            // the client area back to the plugin's size, with nothing negotiated meanwhile.
            let _applying = sizer.applying();
            win.set_resizable(resizable);
            win.raise();
        }
        g.sizer = Some(sizer);
        g.visible = true;
        Ok(())
    }

    /// Closes the editor: destroys its GUI, or, when this thread is inside a call into the plugin
    /// negotiating a user resize (a plugin pumping a nested event loop in `adjust_size`), cuts
    /// the plugin off from resizes now and leaves the destroy to `idle`, once that call returned.
    fn close_gui(g: &mut GuiInner) {
        if let Some(s) = g.sizer.as_ref().filter(|s| s.negotiating_here()) {
            s.set_target(None, false);
            g.closing = true;
            g.visible = false;
            return;
        }
        GuiLink::destroy(g);
    }

    fn destroy(g: &mut GuiInner) {
        g.closing = false;
        // No more user resizes reach the plugin once its GUI is going.
        if let Some(s) = g.sizer.take() {
            s.set_target(None, false);
        }
        if g.created
            && let Some(f) = GuiLink::vt(g).and_then(|v| v.destroy)
        {
            // SAFETY: live plugin with a created GUI; destroyed exactly once.
            unsafe { f(g.plugin) };
        }
        g.created = false;
        g.visible = false;
        // The plugin's child window is gone; now its host window can go too.
        if let Some(w) = g.window.take() {
            w.close();
        }
    }

    /// `clap_plugin_state.save` into memory (`None` without the extension, on failure, or once the
    /// plugin is gone).
    pub fn save_state(&self) -> Option<Vec<u8>> {
        let g = self.lock();
        if !g.alive {
            return None;
        }
        // SAFETY: `state` is null or the plugin's static extension vtable, valid while `alive`.
        let save = unsafe { g.state.as_ref() }?.save?;
        let mut out: Vec<u8> = Vec::new();
        let stream = clap_ostream { ctx: (&mut out as *mut Vec<u8>).cast::<c_void>(), write: Some(ostream_write) };
        // SAFETY: live plugin (`alive`, under the lock); the stream and its context live on this
        // frame for the call.
        unsafe { save(g.plugin, &stream) }.then_some(out)
    }

    /// Closes (destroys) the editor.
    pub fn close(&self) {
        if !on_main_thread() {
            return;
        }
        GuiLink::close_gui(&mut self.lock());
    }

    pub fn is_open(&self) -> bool {
        let g = self.lock();
        g.alive && g.created && g.visible && !g.closing && g.window.as_ref().is_none_or(hostwin::HostWindow::is_visible)
    }

    /// Main-thread housekeeping: runs a requested `on_main_thread`, follows the plugin's
    /// show/hide/closed requests, and returns the parameter edits reported since the last call.
    pub fn idle(&self) -> Vec<(u32, f64)> {
        if !on_main_thread() {
            return Vec::new();
        }
        let mut g = self.lock();
        if !g.alive {
            return Vec::new();
        }
        if self.host.callback.swap(false, Ordering::Relaxed) {
            // SAFETY: `plugin` is valid while `alive`; we copy its vtable struct.
            if let Some(f) = unsafe { (*g.plugin).on_main_thread } {
                // SAFETY: live plugin, main thread, requested via `request_callback`.
                unsafe { f(g.plugin) };
            }
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        self.dispatch(&g);
        if g.closing {
            GuiLink::close_gui(&mut g);
        } else if g.created {
            // a timer-driven editor's WM_TIMERs and the paints they invalidate are starved while
            // the transport keeps the queue busy (#1447)
            if let Some(w) = &g.window {
                w.service();
            }
            let resize = self.host.gui_resize.swap(0, Ordering::Relaxed);
            if resize != 0
                && let Some(win) = &g.window
            {
                let (w, h) = ((resize >> 32) as u32, resize as u32);
                // The window notifications this resize causes are not user resizes.
                let _applying = g.sizer.as_ref().map(|s| s.applying());
                hostwin::resize(win.raw(), f64::from(w), f64::from(h));
                if let Some(s) = &g.sizer {
                    s.set_last(w, h);
                }
                if let Some(f) = GuiLink::vt(&g).and_then(|v| v.set_size) {
                    // SAFETY: live plugin with a created embedded GUI, main thread.
                    unsafe { f(g.plugin, w, h) };
                }
            }
            if g.window.as_ref().is_some_and(|w| !w.is_visible()) {
                // The user closed the embedded editor's host window: free the editor.
                GuiLink::close_gui(&mut g);
            } else if self.host.gui_closed.swap(false, Ordering::Relaxed) {
                // The user closed the floating window (or the plugin lost its GUI): free it.
                self.host.gui_destroyed.store(false, Ordering::Relaxed);
                GuiLink::close_gui(&mut g);
            } else if let Some(vt) = GuiLink::vt(&g) {
                if self.host.gui_show.swap(false, Ordering::Relaxed)
                    && let Some(f) = vt.show
                {
                    // SAFETY: live plugin with a created GUI, main thread.
                    g.visible = unsafe { f(g.plugin) };
                }
                if self.host.gui_hide.swap(false, Ordering::Relaxed)
                    && let Some(f) = vt.hide
                {
                    // SAFETY: as above.
                    unsafe { f(g.plugin) };
                    g.visible = false;
                }
            }
        }
        drop(g);
        let mut e = self.host.edits.lock().unwrap_or_else(PoisonError::into_inner);
        let out = e.clone();
        e.clear();
        out
    }

    /// Called by the instance before it destroys the plugin. Returns the sizer when this thread is
    /// inside a call into the plugin negotiating a user resize (the instance dropped from a nested
    /// event loop the plugin pumps in `adjust_size`): nothing may be destroyed until that call
    /// returns, so the instance hands its teardown to the sizer, which calls `finish_kill` first.
    pub(super) fn kill(&self) -> Option<Arc<GuiSizer>> {
        let mut g = self.lock();
        if g.created
            && on_main_thread()
            && let Some(s) = g.sizer.clone().filter(|s| s.negotiating_here())
        {
            // Cut off from resizes now (applied when the call returns); handles refuse from here.
            s.set_target(None, false);
            g.visible = false;
            g.alive = false;
            return Some(s);
        }
        if g.created {
            if on_main_thread() {
                GuiLink::destroy(&mut g);
            } else {
                log::warn!("clap: editor still open while its plugin is destroyed off the main thread");
                g.created = false;
                // Window calls are main-thread only: hand the host window to the main thread to
                // close (Windows, macOS; X11 leaves it), and cut its resize handling off from the
                // plugin.
                if let Some(w) = g.window.take() {
                    w.close_later();
                }
                if let Some(s) = g.sizer.take() {
                    s.set_target(None, false);
                }
            }
        }
        g.alive = false;
        #[cfg(all(unix, not(target_os = "macos")))]
        self.host.run_loop.clear();
        None
    }

    /// The rest of a `kill` that had to wait (see there): destroys the GUI, then its window.
    /// Main thread, plugin still alive (the instance destroys it right after).
    pub(super) fn finish_kill(&self) {
        let mut g = self.lock();
        // `vt` reads the plugin only while `alive`: the plugin is, until the caller destroys it.
        g.alive = true;
        GuiLink::destroy(&mut g);
        g.alive = false;
    }

    /// Calls the plugin back for its ready descriptors and due timers (main thread, under the
    /// lock, plugin alive). One unregistered earlier in the same pass is skipped.
    #[cfg(all(unix, not(target_os = "macos")))]
    fn dispatch(&self, g: &GuiInner) {
        if !g.alive {
            return;
        }
        let rl = &self.host.run_loop;
        // SAFETY: null or the plugin's static extension vtables, valid while `alive`.
        let (timer, fd) = unsafe { (g.timer.as_ref().and_then(|t| t.on_timer), g.fd.as_ref().and_then(|f| f.on_fd)) };
        if let Some(on_fd) = fd {
            for (d, flags) in rl.ready() {
                if rl.has_fd(d) {
                    // SAFETY: live plugin, main thread, a descriptor it registered.
                    unsafe { on_fd(g.plugin, d, flags) };
                }
            }
        }
        if let Some(on_timer) = timer {
            for id in rl.due(std::time::Instant::now()) {
                if rl.has_timer(id) {
                    // SAFETY: live plugin, main thread, a timer it registered.
                    unsafe { on_timer(g.plugin, id) };
                }
            }
        }
    }
}

// Not on macOS: there the link's main-thread check is the process's real main thread, which a
// unit test never runs on (libtest's harness owns it), so `close` and `idle` would return at once.
// The deferral is the same code on every platform; the sizer tests run everywhere.
#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    use super::super::clap_plugin_gui;
    use super::*;
    use std::sync::atomic::AtomicUsize;

    /// The editor link the fake plugin closes from inside `adjust_size`.
    static LINK: Mutex<Option<Arc<GuiLink>>> = Mutex::new(None);
    static DESTROYS: AtomicUsize = AtomicUsize::new(0);
    /// `DESTROYS` as `adjust_size` returns.
    static DESTROYS_IN_ADJUST: AtomicUsize = AtomicUsize::new(usize::MAX);

    /// A plugin that pumps a nested event loop in `adjust_size`, in which the user closes the
    /// editor.
    unsafe extern "C" fn closing_adjust(_p: *const clap_plugin, _w: *mut u32, _h: *mut u32) -> bool {
        if let Some(link) = LINK.lock().unwrap_or_else(PoisonError::into_inner).take() {
            link.close();
        }
        DESTROYS_IN_ADJUST.store(DESTROYS.load(Ordering::Relaxed), Ordering::Relaxed);
        true
    }

    unsafe extern "C" fn accept_size(_p: *const clap_plugin, _w: u32, _h: u32) -> bool {
        true
    }

    unsafe extern "C" fn count_destroy(_p: *const clap_plugin) {
        DESTROYS.fetch_add(1, Ordering::Relaxed);
    }

    static GUI: clap_plugin_gui = clap_plugin_gui {
        is_api_supported: None,
        get_preferred_api: None,
        create: None,
        destroy: Some(count_destroy),
        set_scale: None,
        get_size: None,
        can_resize: None,
        get_resize_hints: None,
        adjust_size: Some(closing_adjust),
        set_size: Some(accept_size),
        set_parent: None,
        set_transient: None,
        suggest_title: None,
        show: None,
        hide: None,
    };

    #[test]
    fn a_close_during_adjust_size_waits_for_it_to_return() {
        // `clap.gui` calls are main-thread only, and the link checks.
        std::thread::Builder::new()
            .name("main".into())
            .spawn(|| {
                let plugin = std::ptr::NonNull::<clap_plugin>::dangling().as_ptr().cast_const();
                let link = Arc::new(GuiLink::default());
                let sizer = Arc::new(GuiSizer::new(400, 300));
                let target = SizeTarget { plugin, adjust_size: GUI.adjust_size, set_size: GUI.set_size };
                sizer.set_target(Some(target), true);
                {
                    let mut g = link.lock();
                    g.plugin = plugin;
                    g.gui = &GUI;
                    g.alive = true;
                    g.created = true;
                    g.visible = true;
                    g.sizer = Some(sizer.clone());
                }
                *LINK.lock().unwrap_or_else(PoisonError::into_inner) = Some(link.clone());
                sizer.user_resized(500.0, 350.0, |_, _| {});
                assert_eq!(DESTROYS_IN_ADJUST.load(Ordering::Relaxed), 0, "the GUI was destroyed under adjust_size");
                assert!(!link.is_open(), "a closed editor still reads as open");
                link.idle();
                assert_eq!(DESTROYS.load(Ordering::Relaxed), 1, "the deferred close never destroyed the GUI");
                link.idle();
                assert_eq!(DESTROYS.load(Ordering::Relaxed), 1, "the GUI was destroyed twice");
            })
            .expect("spawn")
            .join()
            .expect("test thread");
    }

    /// What the second fake plugin saw, in order: "gui destroyed", "plugin destroyed", and
    /// "adjust_size returned".
    static EVENTS: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
    /// The editor link whose instance the second fake plugin drops from inside `adjust_size`.
    static DROPPED: Mutex<Option<Arc<GuiLink>>> = Mutex::new(None);

    fn event(e: &'static str) {
        EVENTS.lock().unwrap_or_else(PoisonError::into_inner).push(e);
    }

    /// A plugin that pumps a nested event loop in `adjust_size`, in which its instance is dropped
    /// (what `Instance::drop` does with the link: `kill`, then the plugin's destroy).
    unsafe extern "C" fn dropping_adjust(_p: *const clap_plugin, _w: *mut u32, _h: *mut u32) -> bool {
        if let Some(link) = DROPPED.lock().unwrap_or_else(PoisonError::into_inner).take() {
            match link.kill() {
                Some(sizer) => {
                    assert!(!link.is_open(), "a dropped instance's editor still reads as open");
                    let l = link.clone();
                    sizer.after_negotiation(Box::new(move || {
                        l.finish_kill();
                        event("plugin destroyed");
                    }));
                }
                None => event("plugin destroyed"),
            }
        }
        event("adjust_size returned");
        true
    }

    unsafe extern "C" fn record_destroy(_p: *const clap_plugin) {
        event("gui destroyed");
    }

    static DROPPING_GUI: clap_plugin_gui = clap_plugin_gui {
        is_api_supported: None,
        get_preferred_api: None,
        create: None,
        destroy: Some(record_destroy),
        set_scale: None,
        get_size: None,
        can_resize: None,
        get_resize_hints: None,
        adjust_size: Some(dropping_adjust),
        set_size: Some(accept_size),
        set_parent: None,
        set_transient: None,
        suggest_title: None,
        show: None,
        hide: None,
    };

    #[test]
    fn an_instance_dropped_during_adjust_size_goes_after_it_returns() {
        std::thread::Builder::new()
            .name("main".into())
            .spawn(|| {
                let plugin = std::ptr::NonNull::<clap_plugin>::dangling().as_ptr().cast_const();
                let link = Arc::new(GuiLink::default());
                let sizer = Arc::new(GuiSizer::new(400, 300));
                let target = SizeTarget { plugin, adjust_size: DROPPING_GUI.adjust_size, set_size: DROPPING_GUI.set_size };
                sizer.set_target(Some(target), true);
                {
                    let mut g = link.lock();
                    g.plugin = plugin;
                    g.gui = &DROPPING_GUI;
                    g.alive = true;
                    g.created = true;
                    g.visible = true;
                    g.sizer = Some(sizer.clone());
                }
                *DROPPED.lock().unwrap_or_else(PoisonError::into_inner) = Some(link.clone());
                sizer.user_resized(500.0, 350.0, |_, _| {});
                let events = EVENTS.lock().unwrap_or_else(PoisonError::into_inner).clone();
                assert_eq!(events, ["adjust_size returned", "gui destroyed", "plugin destroyed"], "torn down under adjust_size");
                assert!(!link.is_open());
                assert!(link.open("Editor").is_err(), "a dropped instance's editor reopened");
            })
            .expect("spawn")
            .join()
            .expect("test thread");
    }

    /// An instance dropped off the main thread with its embedded editor open hands the host
    /// window to the main thread, which destroys it, rather than leaving it on screen.
    #[cfg(windows)]
    #[test]
    fn a_kill_off_the_main_thread_hands_the_window_to_the_main_thread() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{DispatchMessageW, IsWindow, MSG, PM_REMOVE, PeekMessageW};
        std::thread::Builder::new()
            .name("main".into())
            .spawn(|| {
                let link = Arc::new(GuiLink::default());
                let win = hostwin::HostWindow::new("Editor", 200.0, 100.0).expect("window");
                let h = win.raw();
                {
                    let mut g = link.lock();
                    g.alive = true;
                    g.created = true;
                    g.visible = true;
                    g.window = Some(win);
                }
                let l = link.clone();
                std::thread::Builder::new().name("audio".into()).spawn(move || l.kill()).expect("spawn").join().expect("no panic");
                // SAFETY: a zeroed `MSG` is a valid out-parameter.
                let mut msg: MSG = unsafe { std::mem::zeroed() };
                // SAFETY: reads and dispatches this thread's queued messages into a local.
                while unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) } != 0 {
                    // SAFETY: a message just read for this thread.
                    unsafe { DispatchMessageW(&msg) };
                }
                // SAFETY: `IsWindow` accepts any value.
                assert_eq!(unsafe { IsWindow(h) }, 0, "the host window outlived its instance");
            })
            .expect("spawn")
            .join()
            .expect("test thread");
    }
}
