use super::events::ostream_write;
use super::host::{GUI_CLOSED, GUI_DESTROYED, HostState};
use super::sizer::{GuiSizer, SizeTarget};
use super::{
    Arc, CStr, CString, Mutex, Ordering, PoisonError, c_char, c_void, clap_ostream, clap_plugin, clap_plugin_audio_ports, clap_plugin_gui,
    clap_plugin_latency, clap_plugin_params, clap_plugin_state, clap_plugin_track_info, clap_window, hostwin, read_name,
};
#[cfg(all(unix, not(target_os = "macos")))]
use super::{clap_plugin_posix_fd_support, clap_plugin_timer_support};
use soundcraft_dsp::plugin_activity::{Action, note};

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

/// A window size negotiation with the plugin, held back until the editor lock is released.
pub(super) type Deferred = Box<dyn FnOnce()>;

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
    /// `clap.params`, so the editor handle can read and parse values on the main thread while the
    /// instance renders. Null when the plugin has no params extension.
    pub(super) params: *const clap_plugin_params,
    pub(super) state: *const clap_plugin_state,
    /// `clap.audio-ports` and `clap.latency` (null without them), for a restart while playing.
    pub(super) ports: *const clap_plugin_audio_ports,
    pub(super) latency: *const clap_plugin_latency,
    /// The plugin's `clap.track-info` (null without it).
    pub(super) track_info: *const clap_plugin_track_info,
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
    /// The plugin's name, for the note that its editor is being freed.
    pub(super) name: String,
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
                params: std::ptr::null(),
                state: std::ptr::null(),
                ports: std::ptr::null(),
                latency: std::ptr::null(),
                track_info: std::ptr::null(),
                alive: false,
                created: false,
                visible: false,
                window: None,
                sizer: None,
                closing: false,
                name: String::new(),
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
    pub(super) fn lock(&self) -> std::sync::MutexGuard<'_, GuiInner> {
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

    /// Opens (creates and shows) the plugin's floating editor window. `plugin` is the plugin's own name,
    /// for the crash note: `title` can name a track, which that note may not keep.
    pub fn open(&self, plugin: &str, title: &str) -> Result<(), String> {
        if !on_main_thread() {
            return Err("plugin editors must be opened on the main thread".into());
        }
        let mut g = self.lock();
        if !g.alive {
            return Err("the plugin instance is gone".into());
        }
        g.name = plugin.to_owned();
        if g.closing {
            GuiLink::close_gui(&mut g);
            if g.closing {
                return Err("the editor is still closing".into());
            }
        }
        let vt = GuiLink::vt(&g).ok_or_else(|| "this plugin has no editor".to_string())?;
        // The user closed the editor (its host window, or the plugin's floating window) since the
        // last `idle`: free it and open a fresh one rather than reviving a closed window.
        if g.created && (g.window.as_ref().is_some_and(|w| !w.is_open()) || self.host.gui_closed.swap(0, Ordering::Relaxed) != 0) {
            self.host.gui_closed.store(0, Ordering::Relaxed);
            GuiLink::close_gui(&mut g);
            if g.closing {
                return Err("the editor is still closing".into());
            }
        }
        if g.created {
            if self.bring_forward(&mut g, vt) {
                return if g.visible { Ok(()) } else { Err("the plugin could not show its editor".into()) };
            }
            // The plugin declined to be hidden, so it can't be raised, and it can't be told whether
            // it is on screen: a fresh editor is in front either way, and `show` is still called
            // once on each.
            GuiLink::close_gui(&mut g);
            if g.closing {
                return Err("the editor is still closing".into());
            }
        }
        let api = window_api().ok_or_else(|| "plugin editors are not supported on this platform".to_string())?;
        let (Some(supported), Some(create)) = (vt.is_api_supported, vt.create) else { return Err("incomplete clap.gui extension".into()) };
        // SAFETY: live plugin; `api` is a static NUL-terminated string; main thread.
        if !unsafe { supported(g.plugin, api.as_ptr(), true) } {
            // SAFETY: as above.
            if hostwin::SUPPORTED && unsafe { supported(g.plugin, api.as_ptr(), false) } {
                let settle = self.open_embedded(&mut g, vt, api, title)?;
                if let Some(settle) = settle {
                    // Whatever the window needs from the plugin goes through, with the editor
                    // published and the lock released.
                    drop(self.settle_unlocked(g, settle));
                }
                return Ok(());
            }
            return Err("this plugin offers only an embedded editor, which SoundCraft hosts on macOS, Windows and X11 (Linux, BSDs) only".into());
        }
        self.host.gui_closed.store(0, Ordering::Relaxed);
        self.host.gui_hide.store(false, Ordering::Relaxed);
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
        self.host.gui_show.store(false, Ordering::Relaxed); // asked for from inside `show`
        g.visible = true;
        Ok(())
    }

    /// Shows a created editor that is hidden, or brings one that is on screen to the front. `show` is
    /// never called twice in a row: some plugins start their editor's thread in it, and then crash when
    /// the editor closes because only one of the two is stopped. A floating window belongs to the
    /// plugin, so hiding it first is the only way to raise it. Returns `false`, having done nothing
    /// more, when a floating editor declined to be hidden: it may be on screen, or it may have hidden
    /// itself and have nothing left to hide, and `show` would be a second call in the first case.
    /// Also when the plugin lost its GUI, over `hide` or before: `show` is never called on it.
    /// Main thread only.
    fn bring_forward(&self, g: &mut GuiInner, vt: clap_plugin_gui) -> bool {
        if g.visible
            && g.window.is_none()
            && let Some(hide) = vt.hide
        {
            // SAFETY: live plugin with a created GUI; main thread.
            let hidden = unsafe { hide(g.plugin) };
            // What the plugin asks for or reports from inside `hide` is this very hide.
            self.host.gui_hide.store(false, Ordering::Relaxed);
            if !hidden {
                return false;
            }
            // A reported close goes with the hide. A lost GUI, maybe told from another thread, stays for the
            // next idle, which frees it, unless the caller does.
            if self.host.gui_closed.compare_exchange(GUI_CLOSED, 0, Ordering::Relaxed, Ordering::Relaxed) == Err(GUI_DESTROYED) {
                return false;
            }
            g.visible = false;
        }
        if !g.visible {
            // A GUI the plugin said is gone, now or since the last idle, is only to be destroyed: no `show`.
            if self.host.gui_closed.load(Ordering::Relaxed) == GUI_DESTROYED {
                return false;
            }
            g.visible = match vt.show {
                // SAFETY: as above.
                Some(show) => unsafe { show(g.plugin) },
                None => true,
            };
            // A request from inside `show` is met; kept, it would hide and show the editor at every idle.
            self.host.gui_show.store(false, Ordering::Relaxed);
        }
        if let Some(w) = &g.window {
            w.raise();
        }
        true
    }

    /// What a host window has to negotiate with the plugin about its size (see
    /// [`GuiLink::settle_unlocked`]): `None` where the window system never changes a size the host
    /// applied.
    #[cfg(target_os = "macos")]
    fn settle_later(win: &hostwin::HostWindow, sizer: &Arc<GuiSizer>) -> Option<Deferred> {
        win.settle_later(sizer)
    }

    #[cfg(not(target_os = "macos"))]
    fn settle_later(_win: &hostwin::HostWindow, _sizer: &Arc<GuiSizer>) -> Option<Deferred> {
        None
    }

    /// Runs `settle` (a negotiation with the plugin about the window's size, which can pump a
    /// nested event loop that closes the editor or drops its instance) with the editor lock
    /// released, and takes the lock again. `None` when the editor is no longer there to go on with
    /// (the instance is gone, the editor was closed or is closing): the rest is for the next
    /// `idle`.
    pub(super) fn settle_unlocked<'a>(
        &'a self,
        g: std::sync::MutexGuard<'a, GuiInner>,
        settle: Deferred,
    ) -> Option<std::sync::MutexGuard<'a, GuiInner>> {
        drop(g);
        settle();
        let g = self.lock();
        (g.alive && g.created && !g.closing).then_some(g)
    }

    /// Embeds the editor in a host window of ours (plugins that offer no floating editor). Returns
    /// the window's size negotiation that is left to do, which must run without the lock held.
    fn open_embedded(&self, g: &mut GuiInner, vt: clap_plugin_gui, api: &CStr, title: &str) -> Result<Option<Deferred>, String> {
        let (Some(create), Some(set_parent)) = (vt.create, vt.set_parent) else { return Err("incomplete clap.gui extension".into()) };
        self.host.gui_closed.store(0, Ordering::Relaxed);
        self.host.gui_hide.store(false, Ordering::Relaxed);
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
        self.host.gui_show.store(false, Ordering::Relaxed); // asked for from inside `show`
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
        #[cfg(any(windows, target_os = "macos", test))]
        sizer.set_host(Arc::clone(&self.host));
        let mut settle = None;
        if let Some(win) = &mut g.window {
            win.set_sizer(&sizer);
            // The frame change of the new sizing border is not a user resize: the window gives
            // the client area back to the plugin's size, with nothing negotiated meanwhile, and
            // nor does showing the window (the lock is held: the plugin is not called into).
            let applying = sizer.applying();
            win.set_resizable(resizable);
            win.raise();
            drop(applying);
            // macOS shortens a resizable window that is taller than its screen as it shows it: the
            // plugin has to hear of that size, once the caller has released the lock.
            settle = GuiLink::settle_later(win, &sizer);
        }
        g.sizer = Some(sizer);
        g.visible = true;
        Ok(settle)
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
        let _activity = g.created.then(|| note(crate::FORMAT, &g.name, Action::CloseWindow));
        g.closing = false;
        // No more user resizes reach the plugin once its GUI is going.
        if let Some(s) = g.sizer.take() {
            s.set_target(None, false);
        }
        if g.created
            // SAFETY: `gui` is null or the plugin's static extension vtable. While a GUI is `created` the
            // plugin exists, also one that is no longer `alive` to its handles (`leave_for_main`).
            && let Some(f) = unsafe { g.gui.as_ref() }.and_then(|v| v.destroy)
        {
            // SAFETY: the plugin exists and has a created GUI; destroyed exactly once.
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

    /// Gives the plugin the name of its track (`clap.track-info`): kept for the plugin's `get`, and
    /// announced through its `changed` on the main thread (only kept elsewhere).
    pub fn set_track_name(&self, name: &str) {
        *self.host.track_name.lock().unwrap_or_else(PoisonError::into_inner) = Some(name.to_string());
        if !on_main_thread() {
            return;
        }
        let g = self.lock();
        // SAFETY: `track_info` is null or the plugin's static extension vtable, valid while `alive`.
        let changed = if g.alive { unsafe { g.track_info.as_ref() }.and_then(|t| t.changed) } else { None };
        if let Some(f) = changed {
            // SAFETY: live plugin (under the lock), main thread; it may call `get` back, which
            // takes only the host state's own lock.
            unsafe { f(g.plugin) };
        }
    }

    /// Retitles the open editor: its host window, or a floating one through `suggest_title`. Main
    /// thread only (no-op elsewhere, or with no editor open).
    pub fn set_title(&self, title: &str) {
        if !on_main_thread() {
            return;
        }
        let g = self.lock();
        if !g.created || g.closing {
            return;
        }
        if let Some(w) = &g.window {
            w.set_title(title);
        } else if let (Some(f), Ok(t)) = (GuiLink::vt(&g).and_then(|v| v.suggest_title), CString::new(title)) {
            // SAFETY: live plugin with a created floating GUI, main thread; `t` outlives the call.
            unsafe { f(g.plugin, t.as_ptr()) };
        }
    }

    /// Closes (destroys) the editor.
    pub fn close(&self) {
        if !on_main_thread() {
            return;
        }
        let mut g = self.lock();
        // Once the instance is gone its GUI is the teardown's to destroy (see `kill`).
        if g.alive {
            GuiLink::close_gui(&mut g);
        }
    }

    pub fn is_open(&self) -> bool {
        let g = self.lock();
        g.alive && g.created && g.visible && !g.closing && g.window.as_ref().is_none_or(hostwin::HostWindow::is_open)
    }

    /// Hides the host window of an embedded editor while SoundCraft asks something, or shows it
    /// again. A floating editor's window is the plugin's own: nothing keeps it above SoundCraft's.
    /// Main thread only.
    pub fn set_aside(&self, aside: bool) {
        let g = self.lock();
        if !g.closing
            && let Some(w) = &g.window
        {
            w.set_aside(aside);
        }
    }

    /// A timer-driven editor's timers, and the paints they ask for, are starved while the transport
    /// keeps the message queue busy (#1447). Main thread only.
    pub fn service_window(&self) {
        let g = self.lock();
        if g.alive
            && g.created
            && !g.closing
            && let Some(w) = &g.window
        {
            w.service();
        }
    }

    /// Main-thread housekeeping: runs a requested `on_main_thread`, restarts a plugin that asked
    /// for it (its new latency counts from there), follows the plugin's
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
        // SAFETY: live plugin (`alive`, under the lock) with its own extensions and host state, on
        // the main thread.
        unsafe { super::activation::service_restart(g.plugin, g.ports, g.latency, &self.host) };
        #[cfg(all(unix, not(target_os = "macos")))]
        self.dispatch(&g);
        if g.closing {
            GuiLink::close_gui(&mut g);
        } else if g.created {
            let resize = self.host.gui_resize.swap(0, Ordering::Relaxed);
            let mut settle = None;
            // An editor whose window the user closed is freed below: it is not told a size any more.
            if resize != 0
                && let Some(win) = g.window.as_ref().filter(|w| w.is_open())
            {
                let (w, h) = ((resize >> 32) as u32, resize as u32);
                // The window notifications this resize causes are not user resizes.
                let applying = g.sizer.as_ref().map(|s| s.applying());
                hostwin::resize(win.raw(), f64::from(w), f64::from(h));
                if let Some(s) = &g.sizer {
                    s.requested(w, h);
                }
                if let Some(f) = GuiLink::vt(&g).and_then(|v| v.set_size) {
                    // A request for this size (an echo from inside the call, or one that came
                    // in since this idle took the slot) is met by this resize and dropped, or each
                    // idle would apply it and ask again.
                    // SAFETY: live plugin with a created embedded GUI, main thread. The size is
                    // the plugin's own request, which it may already have applied and so decline
                    // here: its answer changes nothing.
                    self.host.tell_size(w, h, false, || unsafe { f(g.plugin, w, h) });
                }
                drop(applying);
                // macOS may have given the window less than the plugin asked for (it is kept on its
                // screen): the plugin follows the window, as after a user resize. That calls into
                // the plugin, so it waits until the lock is released.
                if let Some(s) = &g.sizer {
                    settle = GuiLink::settle_later(win, s);
                }
            }
            if let Some(settle) = settle {
                // A plugin that pumps a nested event loop there may close the editor or drop its
                // instance, which need the lock: the state is checked again once it is back.
                match self.settle_unlocked(g, settle) {
                    Some(back) => g = back,
                    None => return self.take_edits(),
                }
            }
            if g.window.as_ref().is_some_and(|w| !w.is_open()) {
                // The user closed the embedded editor's host window: free the editor.
                GuiLink::close_gui(&mut g);
            } else if self.host.gui_closed.swap(0, Ordering::Relaxed) != 0 {
                // The user closed the floating window (or the plugin lost its GUI): free it.
                GuiLink::close_gui(&mut g);
            } else if let Some(vt) = GuiLink::vt(&g) {
                // A floating editor on screen is where the plugin wants it: hidden and shown again, it would
                // blink for as long as a plugin asks each time its window comes up.
                if self.host.gui_show.swap(false, Ordering::Relaxed) && (!g.visible || g.window.is_some()) {
                    self.bring_forward(&mut g, vt);
                }
                if self.host.gui_hide.swap(false, Ordering::Relaxed)
                    && let Some(f) = vt.hide
                {
                    // SAFETY: as above. One that declines leaves the editor as it was: a hide
                    // never puts an editor on screen, so an already hidden one stays hidden.
                    g.visible &= !unsafe { f(g.plugin) };
                    // Asked for again from inside `hide`: kept, it would hide the editor the next click opens.
                    self.host.gui_hide.store(false, Ordering::Relaxed);
                }
            }
        }
        drop(g);
        self.take_edits()
    }

    /// The parameter edits reported since the last call.
    fn take_edits(&self) -> Vec<(u32, f64)> {
        let mut e = self.host.edits.lock().unwrap_or_else(PoisonError::into_inner);
        let out = e.clone();
        e.clear();
        out
    }

    /// The parameter's current value (`clap.params.get_value`). Main thread only (`None`
    /// elsewhere, and once the instance is gone).
    pub fn param_value(&self, id: u32) -> Option<f64> {
        if !on_main_thread() {
            return None;
        }
        let g = self.lock();
        if !g.alive || g.params.is_null() {
            return None;
        }
        // SAFETY: `params` is the plugin's static extension vtable, valid while `alive`.
        let get = unsafe { g.params.as_ref() }?.get_value?;
        let mut v = 0.0f64;
        // SAFETY: live plugin, main thread (checked); `v` is writable.
        (unsafe { get(g.plugin, id, &mut v) } && v.is_finite()).then_some(v)
    }

    /// The plugin's own text for a value (`value_to_text`). Main thread only.
    pub fn value_text(&self, id: u32, value: f64) -> Option<String> {
        if !on_main_thread() || !value.is_finite() {
            return None;
        }
        let g = self.lock();
        if !g.alive || g.params.is_null() {
            return None;
        }
        // SAFETY: `params` is the plugin's static extension vtable, valid while `alive`.
        let f = unsafe { g.params.as_ref() }?.value_to_text?;
        let mut buf = [0 as c_char; 128];
        // SAFETY: live plugin, main thread; we pass the buffer's true capacity.
        let ok = unsafe { f(g.plugin, id, value, buf.as_mut_ptr(), buf.len() as u32) };
        ok.then(|| read_name(&buf)).filter(|s| !s.is_empty())
    }

    /// Parses the plugin's own text (`text_to_value`). Main thread only; text longer than 256
    /// scalars is refused before it reaches the plugin.
    pub fn value_from_text(&self, id: u32, text: &str) -> Option<f64> {
        if !on_main_thread() || text.chars().count() > 256 {
            return None;
        }
        let g = self.lock();
        if !g.alive || g.params.is_null() {
            return None;
        }
        // SAFETY: `params` is the plugin's static extension vtable, valid while `alive`.
        let f = unsafe { g.params.as_ref() }?.text_to_value?;
        let text = CString::new(text).ok()?;
        let mut value = 0.0;
        // SAFETY: live plugin, main thread; `text` is NUL-terminated and `value` is writable.
        let ok = unsafe { f(g.plugin, id, text.as_ptr(), &mut value) };
        (ok && value.is_finite()).then_some(value)
    }

    /// The instance was dropped on another thread. Whether it must wait for the main thread to be
    /// destroyed: it was made there, or has its GUI there. If so, its handles find it gone from now on.
    pub(super) fn leave_for_main(&self, made_on_main: bool) -> bool {
        let mut g = self.lock();
        let wait = made_on_main || g.created;
        if wait {
            g.alive = false;
            g.closing = g.created;
            if let Some(s) = &g.sizer {
                s.revoke();
            }
        }
        wait
    }

    /// The instance was dropped on the main thread. Whether it must wait all the same: it was let go of from inside
    /// a call of its own (a plugin can run a nested event loop while it negotiates a user resize or destroys its
    /// GUI), and nothing of it may be destroyed until that call returned.
    pub(super) fn leave_if_busy(&self) -> bool {
        let mut g = match self.inner.try_lock() {
            Ok(g) => g,
            Err(std::sync::TryLockError::Poisoned(g)) => g.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return true,
        };
        let Some(s) = g.sizer.clone().filter(|s| s.negotiating_here()) else { return false };
        // Its handles find it gone from now on, and the resize it is in tells it nothing more.
        s.set_target(None, false);
        g.alive = false;
        g.closing = g.created;
        true
    }

    /// Whether a call into the plugin is still going, so it can't be destroyed yet: this thread negotiates
    /// a user resize with it, or its editor is in use (the plugin can run a nested event loop while its
    /// GUI is destroyed, and that can get here: waiting for the lock would never end).
    pub(super) fn busy(&self) -> bool {
        match self.inner.try_lock() {
            Ok(g) => g.sizer.as_ref().is_some_and(|s| s.negotiating_here()),
            Err(std::sync::TryLockError::Poisoned(g)) => g.into_inner().sizer.as_ref().is_some_and(|s| s.negotiating_here()),
            Err(std::sync::TryLockError::WouldBlock) => true,
        }
    }

    /// Called by the instance before it destroys the plugin.
    pub(super) fn kill(&self) {
        let mut g = self.lock();
        let mut cut_off = None;
        if g.created {
            if on_main_thread() {
                GuiLink::destroy(&mut g);
            } else {
                log::warn!("clap: editor still open while its plugin is destroyed off the main thread");
                g.created = false;
                // Window calls are main-thread only: leave the host window rather than crash, but
                // cut its resize handling off from the plugin.
                g.window = None;
                cut_off = g.sizer.take();
            }
        }
        g.alive = false;
        #[cfg(all(unix, not(target_os = "macos")))]
        self.host.run_loop.clear();
        drop(g);
        // Not under the link's lock: a user resize on the main thread holds the sizer's lock while
        // it calls the plugin, and a nested call into the link from there (`close`, `idle`) would
        // wait for ours. This waits for that call to return; the plugin is destroyed after.
        if let Some(s) = cut_off {
            s.set_target(None, false);
        }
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

    /// The link the fake `adjust_size` below calls into from a nested event loop, the drop it
    /// lets start, and the signal that the drop has reached the sizer's lock.
    static KILLED_LINK: Mutex<Option<KilledLink>> = Mutex::new(None);
    type KilledLink = (Arc<GuiLink>, std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>);

    unsafe extern "C" fn adjust_while_dropped(_p: *const clap_plugin, _w: *mut u32, _h: *mut u32) -> bool {
        let killed = KILLED_LINK.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some((link, start, reached)) = killed {
            // A failure here (the test gave up) only shows as the test's own timeout.
            let _ = start.send(());
            // The drop let go of the link's lock and waits for the sizer's, which this thread holds.
            let _ = reached.recv();
            link.close();
            let _ = link.idle();
        }
        true
    }

    /// An instance dropped off the main thread while a user resize runs in the plugin, whose
    /// nested event loop calls into the editor link, finishes without either thread waiting on
    /// the other for ever.
    #[test]
    fn an_off_thread_drop_during_a_user_resize_does_not_deadlock() {
        use std::sync::mpsc::channel;
        use std::time::Duration;
        let plugin = std::ptr::NonNull::<clap_plugin>::dangling().as_ptr().cast_const();
        let link = Arc::new(GuiLink::default());
        let sizer = Arc::new(GuiSizer::new(400, 300));
        sizer.set_target(Some(SizeTarget { plugin, adjust_size: Some(adjust_while_dropped), set_size: Some(accept_size) }), true);
        {
            let mut g = link.lock();
            g.plugin = plugin;
            g.alive = true;
            g.created = true;
            g.visible = true;
            g.sizer = Some(sizer.clone());
        }
        let (start_tx, start) = channel();
        let (reached_tx, reached) = channel();
        // Only the drop's wait for the sizer's lock sends this: a drop that skips that wait leaves
        // the resize waiting, and the test times out.
        *sizer.on_wait.lock().unwrap_or_else(PoisonError::into_inner) = Some(reached_tx);
        *KILLED_LINK.lock().unwrap_or_else(PoisonError::into_inner) = Some((link.clone(), start_tx, reached));
        let (done_tx, done) = channel::<&str>();
        let resize_done = done_tx.clone();
        // `clap.gui` calls are main-thread only, and the link checks: the resize runs on "main".
        std::thread::Builder::new()
            .name("main".into())
            .spawn(move || {
                sizer.user_resized(500.0, 350.0, |_, _| {});
                resize_done.send("resize").unwrap();
            })
            .expect("spawn");
        std::thread::spawn(move || {
            start.recv().unwrap();
            link.kill();
            done_tx.send("drop").unwrap();
        });
        let mut finished: Vec<&str> = (0..2).filter_map(|_| done.recv_timeout(Duration::from_secs(10)).ok()).collect();
        finished.sort_unstable();
        assert_eq!(finished, vec!["drop", "resize"], "the drop and the resize deadlocked, or the drop never waited for the sizer");
    }

    /// `gui.destroy` runs under the link's lock, and a nested event loop in it can ask whether the plugin may go.
    #[test]
    fn a_plugin_whose_editor_is_in_use_is_busy() {
        let link = Arc::new(GuiLink::default());
        assert!(!link.busy());
        let (tx, answer) = std::sync::mpsc::channel();
        let held = link.lock();
        let asked = link.clone();
        std::thread::spawn(move || tx.send(asked.busy()));
        assert_eq!(answer.recv_timeout(std::time::Duration::from_secs(10)), Ok(true), "it doesn't wait for the lock");
        drop(held);
        assert!(!link.busy());
    }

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

    static LET_GO: Mutex<Option<Arc<GuiLink>>> = Mutex::new(None);
    static ADJUSTS: AtomicUsize = AtomicUsize::new(0);

    /// Another thread lets go of the plugin while it is in here.
    unsafe extern "C" fn adjust_while_let_go(_p: *const clap_plugin, _w: *mut u32, _h: *mut u32) -> bool {
        ADJUSTS.fetch_add(1, Ordering::Relaxed);
        if let Some(link) = LET_GO.lock().unwrap_or_else(PoisonError::into_inner).take() {
            let other = Arc::clone(&link);
            let waits = std::thread::spawn(move || other.leave_for_main(true)).join();
            assert!(waits.is_ok_and(|w| w) && link.busy(), "it can't be destroyed in here");
        }
        true
    }

    /// A plugin let go while it negotiates a user resize waits until that call returned, and takes no resize after it.
    #[test]
    fn a_plugin_let_go_during_a_user_resize_waits_and_takes_no_more() {
        let plugin = std::ptr::NonNull::<clap_plugin>::dangling().as_ptr().cast_const();
        let link = Arc::new(GuiLink::default());
        let sizer = Arc::new(GuiSizer::new(400, 300));
        sizer.set_target(Some(SizeTarget { plugin, adjust_size: Some(adjust_while_let_go), set_size: Some(accept_size) }), true);
        link.lock().sizer = Some(Arc::clone(&sizer));
        *LET_GO.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&link));
        sizer.user_resized(500.0, 350.0, |_, _| {});
        assert!(!link.busy(), "the next pass takes it");
        sizer.user_resized(600.0, 450.0, |_, _| {});
        assert_eq!(ADJUSTS.load(Ordering::Relaxed), 1, "a resize still reaches it");
    }
}
