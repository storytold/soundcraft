use super::events::ostream_write;
use super::host::{GUI_CLOSED, GUI_DESTROYED, HostState};
use super::sizer::{GuiSizer, SizeTarget};
use super::{
    Arc, CStr, CString, Condvar, Mutex, Ordering, PoisonError, c_char, c_void, clap_ostream, clap_plugin, clap_plugin_audio_ports, clap_plugin_gui,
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
    /// The plugin said, at its last `show` into a host window of ours, that it could not show its
    /// editor there (which every plugin made with nih-plug says, also when it does): the window may be empty.
    pub(super) unconfirmed: bool,
    /// The host window of an embedded editor (`None` for floating editors).
    pub(super) window: Option<hostwin::HostWindow>,
    /// The place in a window of SoundCraft's the next editor opens in (see `PluginEditor::dock`).
    pub(super) dock: Option<soundcraft_dsp::Dock>,
    /// Negotiates user resizes of `window` (`None` for floating editors).
    pub(super) sizer: Option<Arc<GuiSizer>>,
    /// The editor is closed, but its GUI is still there, or on its way out: it was closed from inside
    /// a call into the plugin (see `calls`, `GuiSizer::negotiating_here`), and is destroyed once that
    /// returned, or it is being destroyed right now.
    pub(super) closing: bool,
    /// `close` was called since the last `gui.destroy` began: from inside that, `closing` doesn't tell.
    pub(super) close_asked: bool,
    /// Calls into the plugin that run on the main thread without the lock, possibly nested: opening
    /// the GUI, what `idle` serves, a capture drawing the window, `gui.destroy`. Meanwhile a close is deferred, a
    /// dropped instance waits ([`GuiLink::busy`]) and a window let go of is kept in `retired`, so the
    /// plugin, its GUI and the window's handle stay valid for them.
    pub(super) calls: u32,
    /// `open` is building or showing the GUI, or `idle` is showing or hiding it. One being built isn't in `created`, `window` and
    /// `sizer` yet: a close meanwhile is noted in `closing`, and nothing opens a second one or shows this one again.
    pub(super) opening: bool,
    /// `idle` is serving the plugin: one from inside that calls nothing.
    pub(super) idling: bool,
    /// Host windows let go of during such a call: closed once the last one returned.
    pub(super) retired: Vec<hostwin::HostWindow>,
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
/// Every such call happens under this lock or is counted in `calls`, and the instance clears
/// `alive` (destroying any GUI) under the same lock, with no such call going on, before it destroys
/// the plugin, so a handle can never call into a destroyed plugin. Calls in which a plugin may run
/// an event loop of its own (a dialog it opens, say) are counted rather than made under the lock:
/// that loop can get back here on the same thread, which would then wait for itself for ever.
pub(crate) struct GuiLink {
    pub(super) inner: Mutex<GuiInner>,
    pub(super) host: Arc<HostState>,
    /// Signalled when the last call without the lock returned (`calls` back to 0).
    pub(super) returned: Condvar,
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
                unconfirmed: false,
                window: None,
                dock: None,
                sizer: None,
                closing: false,
                close_asked: false,
                calls: 0,
                opening: false,
                idling: false,
                retired: Vec::new(),
                name: String::new(),
                #[cfg(all(unix, not(target_os = "macos")))]
                timer: std::ptr::null(),
                #[cfg(all(unix, not(target_os = "macos")))]
                fd: std::ptr::null(),
            }),
            host: Arc::new(HostState::default()),
            returned: Condvar::new(),
        }
    }
}

// SAFETY: the raw pointers are only dereferenced under the mutex or during a call counted in
// `calls`, while the plugin exists (see `GuiLink`); CLAP's threading rules (main-thread GUI calls) are checked at each call.
unsafe impl Send for GuiInner {}

impl GuiInner {
    /// The handle of the open embedded editor's host window.
    fn open_window(&self) -> Option<*mut c_void> {
        self.window.as_ref().filter(|_| self.created && !self.closing).map(hostwin::HostWindow::raw)
    }
}

/// What `GuiLink::build` made of the GUI, also when it failed on the way.
#[derive(Default)]
struct Built {
    created: bool,
    window: Option<hostwin::HostWindow>,
    sizer: Option<Arc<GuiSizer>>,
}

impl GuiLink {
    pub(super) fn lock(&self) -> std::sync::MutexGuard<'_, GuiInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The lock, once no call into the plugin is going on without it: for other threads, whose own
    /// calls must not run beside those. The main thread is inside such a call when there is one.
    fn lock_between_calls(&self) -> std::sync::MutexGuard<'_, GuiInner> {
        let mut g = self.lock();
        if !on_main_thread() {
            while g.calls > 0 {
                g = self.returned.wait(g).unwrap_or_else(PoisonError::into_inner);
            }
        }
        g
    }

    /// Ends a call counted in `calls`: after the last one, what had to wait for it is done.
    fn call_returned<'a>(&'a self, mut g: std::sync::MutexGuard<'a, GuiInner>) {
        g.calls -= 1;
        if g.calls > 0 {
            return;
        }
        let retired = std::mem::take(&mut g.retired);
        if g.closing {
            // (destroys it now, unless this is also inside a user resize)
            g = self.close_gui(g);
        }
        drop(g);
        for w in retired {
            w.close();
        }
        self.returned.notify_all();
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

    /// Opens (creates and shows) the plugin's editor.
    /// `name` is the plugin's own name, for the crash note: `title` can name a track, which that note may not
    /// keep.
    ///
    /// The plugin is called without the lock: it may run a nested event loop meanwhile (a licence
    /// dialog, say) that closes the editor, drops the instance or serves the link.
    pub fn open(&self, name: &str, title: &str) -> Result<(), String> {
        if !on_main_thread() {
            return Err("plugin editors must be opened on the main thread".into());
        }
        let mut g = self.lock();
        if !g.alive {
            return Err("the plugin instance is gone".into());
        }
        if g.opening {
            return Err("the editor is still opening".into());
        }
        g.name = name.to_owned();
        // A close still pending, or the user closed the editor's host window since the last `idle`
        // (which took the plugin off resizes): free it and open a fresh one rather than reviving a
        // closed window.
        if g.closing || (g.created && g.window.as_ref().is_some_and(|w| !w.is_open())) {
            g = self.close_gui(g);
            // (`opening`: the close may have run an event loop that got here)
            if g.closing || g.opening || g.created {
                return Err("the editor is still closing".into());
            }
            if g.close_asked {
                return Err("the editor was closed while it opened".into());
            }
        }
        let vt = GuiLink::vt(&g).ok_or_else(|| "this plugin has no editor".to_string())?;
        let (plugin, created) = (g.plugin, g.created);
        g.opening = true;
        g.calls += 1;
        drop(g);
        let result = if created { self.show_again(plugin, vt, title) } else { self.create(plugin, vt, title) };
        let (result, settle) = match result {
            Ok(settle) => (Ok(()), settle),
            Err(e) => (Err(e), None),
        };
        let mut g = self.lock();
        // Whatever the window needs from the plugin goes through with the editor published and the
        // lock released (`opening` and the count in `calls` keep the rest out meanwhile). A plugin that
        // pumps a nested event loop there may close the editor or drop its instance: seen below.
        if let Some(settle) = settle.filter(|_| result.is_ok() && g.created && g.alive && !g.closing) {
            g = self.settle_unlocked(g, settle).unwrap_or_else(|| self.lock());
        }
        g.opening = false;
        // Closed or dropped meanwhile: destroyed now, the plugin's calls having returned.
        if g.created && !g.alive {
            g.closing = true;
        }
        let result = if g.closing && result.is_ok() { Err("the editor was closed while it opened".into()) } else { result };
        if !g.created {
            // There is nothing to close.
            g.closing = false;
        }
        self.call_returned(g);
        result
    }

    /// Shows a GUI that is there already, or brings it to the front. Part of `open`, which counts it in
    /// `calls`. The plugin may decline: then it gets a fresh editor.
    fn show_again(&self, plugin: *const clap_plugin, vt: clap_plugin_gui, title: &str) -> Result<Option<Deferred>, String> {
        if self.bring_forward(plugin, vt) {
            let g = self.lock();
            // (`open` tells of one closed meanwhile)
            return if g.visible || g.closing { Ok(None) } else { Err("the plugin could not show its editor".into()) };
        }
        // The plugin declined to be hidden, so it can't be raised, and it can't be told whether it is on
        // screen: a fresh editor is in front either way, and `show` is still called once on each.
        let mut g = self.lock();
        if g.closing || g.calls > 1 || g.sizer.as_ref().is_some_and(|s| s.negotiating_here()) {
            // From inside another call into the plugin its GUI can't go now.
            g.closing = true;
            return Err("the editor is still closing".into());
        }
        let g = self.destroy(g);
        if !g.alive {
            return Err("the plugin is gone".into());
        }
        if g.close_asked {
            return Err("the editor was closed while it opened".into());
        }
        drop(g);
        self.create(plugin, vt, title)
    }

    /// Shows a created editor that is hidden, or brings one that is on screen to the front. `show` is
    /// never called twice in a row: some plugins start their editor's thread in it, and then crash when
    /// the editor closes because only one of the two is stopped. A floating window belongs to the
    /// plugin, so hiding it first is the only way to raise it. Returns `false`, having done nothing
    /// more, when a floating editor declined to be hidden: it may be on screen, or it may have hidden
    /// itself and have nothing left to hide, and `show` would be a second call in the first case.
    /// Also when the plugin lost its GUI, over `hide` or before: `show` is never called on it.
    /// Main thread only, without the lock: the caller counts it in `calls`. An editor closed meanwhile
    /// is left alone.
    fn bring_forward(&self, plugin: *const clap_plugin, vt: clap_plugin_gui) -> bool {
        let (visible, floating) = {
            let g = self.lock();
            (g.visible, g.window.is_none())
        };
        if visible
            && floating
            && let Some(hide) = vt.hide
        {
            // SAFETY: live plugin with a created GUI (a close is deferred); main thread.
            let hidden = unsafe { hide(plugin) };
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
            self.lock().visible = false;
        }
        let (visible, closing) = {
            let g = self.lock();
            (g.visible, g.closing)
        };
        if closing {
            return true;
        }
        if !visible {
            // A GUI the plugin said is gone, now or since the last idle, is only to be destroyed: no `show`.
            if self.host.gui_closed.load(Ordering::Relaxed) == GUI_DESTROYED {
                return false;
            }
            let shown = self.show(plugin, vt, !floating);
            // A request from inside `show` is met; kept, it would hide and show the editor at every idle.
            self.host.gui_show.store(false, Ordering::Relaxed);
            let mut g = self.lock();
            if g.closing {
                return true;
            }
            g.visible = shown;
        }
        if let Some(w) = &self.lock().window {
            w.raise();
        }
        true
    }

    /// Calls `show` on a created GUI. Whether the editor is on screen now: as the plugin says for a
    /// floating one. An embedded one is in our window, which is open, so a "no" is only logged:
    /// every plugin made with nih-plug answers that, also when its editor shows (#4230). Unless the
    /// plugin told from inside `show` that it lost its GUI: that one is no editor in our window, and
    /// its "no" stays a "no". An embedded editor that said "no" is `unconfirmed` (see `shown_confirmed`).
    /// Main thread only, without the lock: the caller counts it in `calls`.
    fn show(&self, plugin: *const clap_plugin, vt: clap_plugin_gui, embedded: bool) -> bool {
        // SAFETY: live plugin with a created GUI, parented if it is embedded.
        let shown = vt.show.is_none_or(|show| unsafe { show(plugin) });
        if embedded {
            self.lock().unconfirmed = !shown;
        }
        if shown || !embedded || self.host.gui_closed.load(Ordering::Relaxed) == GUI_DESTROYED {
            return shown;
        }
        log::warn!("clap: the plugin says it could not show its editor in the host window; leaving it open");
        true
    }

    /// What a host window has to negotiate with the plugin about its size (see `open`): `None`
    /// where the window system never changes a size the host applied.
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

    /// Builds a GUI and hands it to the link, for `open`, which counts it in `calls`. One that
    /// failed on the way, or was closed meanwhile, is `closing`. Returns the window's size
    /// negotiation that is left to do, which `open` runs without the lock held.
    fn create(&self, plugin: *const clap_plugin, vt: clap_plugin_gui, title: &str) -> Result<Option<Deferred>, String> {
        let mut built = Built::default();
        let result = self.build(plugin, vt, title, &mut built);
        let mut g = self.lock();
        g.closing |= result.is_err();
        g.created = built.created;
        g.window = built.window;
        g.sizer = built.sizer;
        g.visible = !g.closing;
        if g.closing
            && let Some(s) = &g.sizer
        {
            s.set_target(None, false);
        }
        result
    }

    /// Creates and shows the plugin's floating editor, or an embedded one in a host window of ours
    /// for plugins that offer no floating editor.
    fn build(&self, plugin: *const clap_plugin, vt: clap_plugin_gui, title: &str, built: &mut Built) -> Result<Option<Deferred>, String> {
        let api = window_api().ok_or_else(|| "plugin editors are not supported on this platform".to_string())?;
        let (Some(supported), Some(create)) = (vt.is_api_supported, vt.create) else { return Err("incomplete clap.gui extension".into()) };
        // Only an embedded editor goes inside SoundCraft's window: where one is asked for, it comes first.
        let docks = hostwin::SUPPORTED && self.lock().dock.is_some();
        // SAFETY: live plugin (the call is counted); `api` is a static NUL-terminated string; main thread.
        if docks && unsafe { supported(plugin, api.as_ptr(), false) } {
            return self.build_embedded(plugin, vt, api, title, built);
        }
        // SAFETY: as above.
        if !unsafe { supported(plugin, api.as_ptr(), true) } {
            // SAFETY: as above.
            if hostwin::SUPPORTED && unsafe { supported(plugin, api.as_ptr(), false) } {
                return self.build_embedded(plugin, vt, api, title, built);
            }
            return Err("this plugin offers only an embedded editor, which SoundCraft hosts on macOS, Windows and X11 (Linux, BSDs) only".into());
        }
        self.host.gui_closed.store(0, Ordering::Relaxed);
        self.host.gui_hide.store(false, Ordering::Relaxed);
        // SAFETY: as above; no GUI exists yet.
        if !unsafe { create(plugin, api.as_ptr(), true) } {
            return Err("the plugin could not create its editor".into());
        }
        built.created = true;
        if !cfg!(target_os = "macos")
            && let Some(f) = vt.set_scale
        {
            // SAFETY: live plugin with a created GUI. (Cocoa uses logical pixels: not called.)
            unsafe { f(plugin, 1.0) };
        }
        if let (Some(f), Ok(t)) = (vt.suggest_title, CString::new(title)) {
            // SAFETY: live plugin with a created floating GUI; `t` outlives the call.
            unsafe { f(plugin, t.as_ptr()) };
        }
        let shown = match vt.show {
            // SAFETY: as above.
            Some(f) => unsafe { f(plugin) },
            None => false,
        };
        if !shown {
            return Err("the plugin could not show its editor".into());
        }
        self.host.gui_show.store(false, Ordering::Relaxed); // asked for from inside `show`
        Ok(None)
    }

    /// Embeds the editor in a host window of ours. Returns the window's size negotiation that is
    /// left to do.
    fn build_embedded(
        &self,
        plugin: *const clap_plugin,
        vt: clap_plugin_gui,
        api: &CStr,
        title: &str,
        built: &mut Built,
    ) -> Result<Option<Deferred>, String> {
        let (Some(create), Some(set_parent)) = (vt.create, vt.set_parent) else { return Err("incomplete clap.gui extension".into()) };
        self.host.gui_closed.store(0, Ordering::Relaxed);
        self.host.gui_hide.store(false, Ordering::Relaxed);
        self.host.gui_resize.store(0, Ordering::Relaxed);
        // SAFETY: live plugin; `api` is a static NUL-terminated string; main thread; no GUI yet.
        if !unsafe { create(plugin, api.as_ptr(), false) } {
            return Err("the plugin could not create its editor".into());
        }
        built.created = true;
        if !cfg!(target_os = "macos")
            && let Some(f) = vt.set_scale
        {
            // SAFETY: live plugin with a created GUI. (Cocoa uses logical pixels: not called.)
            unsafe { f(plugin, 1.0) };
        }
        let (mut w, mut h) = (640u32, 480u32);
        if let Some(f) = vt.get_size {
            let (mut a, mut b) = (0u32, 0u32);
            // SAFETY: live plugin with a created GUI; both out-pointers are valid locals.
            if unsafe { f(plugin, &mut a, &mut b) } && a > 0 && b > 0 {
                (w, h) = (a.min(16_384), b.min(16_384));
            }
        }
        let win = built.window.insert(hostwin::HostWindow::new(title, f64::from(w), f64::from(h))?);
        if let Some(dock) = self.lock().dock.clone() {
            win.dock(&dock);
        }
        let parent = clap_window { api: api.as_ptr(), specific: win.handle() };
        // SAFETY: live plugin with a created embedded GUI; `parent` names our live window and
        // outlives the call.
        if !unsafe { set_parent(plugin, &parent) } {
            return Err("the editor could not attach to its window".into());
        }
        if !self.show(plugin, vt, true) {
            return Err("the plugin could not show its editor".into());
        }
        self.host.gui_show.store(false, Ordering::Relaxed); // asked for from inside `show`
        // The window follows `can_resize`: a sizing border, with user resizes negotiated through
        // `adjust_size` and `set_size`.
        // SAFETY: live plugin with a created, parented GUI; main thread.
        let resizable = vt.can_resize.is_some_and(|f| unsafe { f(plugin) });
        let sizer = built.sizer.insert(Arc::new(GuiSizer::new(w, h)));
        #[cfg(not(target_os = "macos"))]
        let target = SizeTarget {
            #[cfg(any(windows, test))]
            plugin,
            #[cfg(any(windows, test))]
            adjust_size: vt.adjust_size,
            #[cfg(any(windows, target_os = "macos", test))]
            set_size: vt.set_size,
        };
        // macOS negotiates user resizes like Windows.
        #[cfg(target_os = "macos")]
        let target = SizeTarget {
            #[cfg(any(windows, target_os = "macos", test))]
            plugin,
            #[cfg(any(windows, target_os = "macos", test))]
            adjust_size: vt.adjust_size,
            #[cfg(any(windows, target_os = "macos", test))]
            set_size: vt.set_size,
        };
        sizer.set_target(Some(target), resizable);
        #[cfg(any(windows, target_os = "macos", test))]
        sizer.set_host(Arc::clone(&self.host));
        win.set_sizer(sizer);
        // The frame change of the new sizing border is not a user resize: the window gives
        // the client area back to the plugin's size, with nothing negotiated meanwhile.
        let applying = sizer.applying();
        win.set_resizable(resizable);
        if !self.lock().closing {
            win.raise();
        }
        drop(applying);
        // macOS shortens a resizable window that is taller than its screen as it shows it: the
        // plugin has to hear of that size, once `open` has published the editor and let go of the lock.
        Ok(GuiLink::settle_later(win, sizer))
    }

    /// Closes the editor: destroys its GUI, or, when this thread is inside a call into the plugin (a
    /// plugin running a nested event loop there), cuts the plugin off from resizes now and leaves
    /// the destroy until that call returned: to `call_returned`, or after a user resize to `idle`.
    fn close_gui<'a>(&'a self, mut g: std::sync::MutexGuard<'a, GuiInner>) -> std::sync::MutexGuard<'a, GuiInner> {
        if g.calls > 0 || g.sizer.as_ref().is_some_and(|s| s.negotiating_here()) {
            if let Some(s) = &g.sizer {
                s.set_target(None, false);
            }
            if let Some(w) = &g.window {
                w.undock();
            }
            g.closing = true;
            g.visible = false;
            return g;
        }
        self.destroy(g)
    }

    /// Destroys the GUI and closes its host window, without the lock (see `GuiInner::calls`).
    /// Until that is done the editor counts as closing, so nothing opens another one meanwhile.
    fn destroy<'a>(&'a self, mut g: std::sync::MutexGuard<'a, GuiInner>) -> std::sync::MutexGuard<'a, GuiInner> {
        let _activity = g.created.then(|| note(crate::FORMAT, &g.name, Action::CloseWindow));
        let (sizer, window, plugin) = (g.sizer.take(), g.window.take(), g.plugin);
        // SAFETY: `gui` is null or the plugin's static extension vtable. While a GUI is `created` the
        // plugin exists, also one that is no longer `alive` to its handles (`leave_for_main`).
        let destroy = if g.created { unsafe { g.gui.as_ref() }.and_then(|v| v.destroy) } else { None };
        g.created = false;
        g.visible = false;
        g.unconfirmed = false;
        g.closing = true;
        g.close_asked = false;
        let in_use = g.calls > 0;
        g.calls += 1;
        drop(g);
        // No more user resizes reach the plugin once its GUI is going.
        if let Some(s) = sizer {
            s.set_target(None, false);
        }
        if let Some(f) = destroy {
            // SAFETY: the plugin exists (a dropped instance waits for `calls`) and had a created GUI;
            // destroyed exactly once, as `created` was cleared first.
            unsafe { f(plugin) };
        }
        // The plugin's child window is gone; now its host window can go too, unless a call that is
        // still going on uses it: then once that returned.
        let mut kept = None;
        if let Some(w) = window {
            if in_use {
                w.undock();
                kept = Some(w);
            } else {
                w.close();
            }
        }
        let mut g = self.lock();
        g.retired.extend(kept);
        g.closing = false;
        g.calls -= 1;
        if g.calls == 0 {
            self.returned.notify_all();
        }
        g
    }

    /// `clap_plugin_state.save` into memory (`None` without the extension, on failure, or once the
    /// plugin is gone).
    pub fn save_state(&self) -> Option<Vec<u8>> {
        let g = self.lock_between_calls();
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
        g.close_asked = true;
        // Once the instance is gone its GUI is the teardown's to destroy (see `kill`).
        if g.alive {
            drop(self.close_gui(g));
        }
    }

    /// The open editor's pixels (RGBA, top row first). Main thread only. A floating editor
    /// (a window the plugin made itself) isn't captured: SoundCraft has no handle to it.
    pub fn capture(&self) -> Result<(u32, u32, Vec<u8>), String> {
        self.capture_with(hostwin::capture)
    }

    /// [`GuiLink::capture`], drawing the window's handle with `draw`.
    fn capture_with(&self, draw: impl FnOnce(*mut c_void) -> Result<(u32, u32, Vec<u8>), String>) -> Result<(u32, u32, Vec<u8>), String> {
        if !on_main_thread() {
            return Err("plugin windows are captured on the main thread".into());
        }
        let raw = {
            let mut g = self.lock();
            if !(g.alive && g.created && g.visible && !g.closing) {
                return Err("the plugin's window is not open".into());
            }
            let Some(raw) = g.window.as_ref().map(hostwin::HostWindow::raw) else {
                return Err("this plugin draws its own floating window, which SoundCraft can't capture".into());
            };
            g.calls += 1;
            raw
        };
        // Not under the link's lock: drawing the window runs its window procedure and the plugin's
        // drawing synchronously, and a nested call into the link from there (`close`, `idle`) would
        // wait for ours. Meanwhile a close is deferred and the host window kept (`calls`), so
        // `raw` stays our live window, and the plugin isn't destroyed.
        let shot = draw(raw);
        let g = self.lock();
        // Open as `is_open` sees it (a close from the title bar meanwhile only hid the window),
        // and the instance still there.
        let open = GuiLink::shows(&g);
        self.call_returned(g);
        if !open {
            return Err("the plugin's window was closed while it was captured".into());
        }
        shot
    }

    pub fn is_open(&self) -> bool {
        GuiLink::shows(&self.lock())
    }

    /// Whether the plugin said yes to its last `show` in our window, or has no embedded editor open: `false`
    /// when that window may be empty, as an editor that really failed to show leaves it.
    pub fn shown_confirmed(&self) -> bool {
        !self.lock().unconfirmed
    }

    fn shows(g: &GuiInner) -> bool {
        g.alive && g.created && g.visible && !g.closing && g.window.as_ref().is_none_or(hostwin::HostWindow::is_open)
    }

    /// Where the editor goes, see `PluginEditor::dock`. Main thread only.
    pub fn dock(&self, dock: Option<&soundcraft_dsp::Dock>) {
        let mut g = self.lock();
        if g.dock.as_ref() == dock {
            return;
        }
        g.dock = dock.cloned();
        if !g.closing
            && let (Some(w), Some(dock)) = (&g.window, &g.dock)
            && w.docked().is_some()
        {
            w.dock(dock);
        }
    }

    /// The size of the open editor's window inside SoundCraft's.
    pub fn docked(&self) -> Option<soundcraft_dsp::Docked> {
        let g = self.lock();
        let (width, height) = g.window.as_ref().filter(|_| !g.closing)?.docked()?;
        // Only the Windows host window takes user resizes.
        #[cfg(windows)]
        let resizable = g.sizer.as_ref().is_some_and(|s| s.resizable());
        #[cfg(not(windows))]
        let resizable = false;
        Some(soundcraft_dsp::Docked { width, height, resizable })
    }

    /// Offers the docked editor another size: its window settles on one the plugin takes, as for a drag
    /// of a window's border. The plugin is called without the lock.
    pub fn resize_docked(&self, width: u32, height: u32) {
        let raw = {
            let mut g = self.lock();
            let Some(raw) = g.window.as_ref().filter(|w| !g.closing && w.docked().is_some()).map(hostwin::HostWindow::raw) else { return };
            g.calls += 1;
            raw
        };
        hostwin::offer_size(raw, f64::from(width), f64::from(height));
        self.call_returned(self.lock());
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
    ///
    /// Like `idle` without the lock: what is served runs the plugin's code. One from inside `idle`, or
    /// from inside itself, does nothing.
    pub fn service_window(&self) {
        self.service_window_with(hostwin::service);
    }

    /// [`GuiLink::service_window`], serving the window's handle with `service`.
    fn service_window_with(&self, service: impl FnOnce(*mut c_void)) {
        if !on_main_thread() {
            return;
        }
        let raw = {
            let mut g = self.lock();
            let Some(raw) = g.open_window().filter(|_| g.alive && !g.idling) else { return };
            g.idling = true;
            g.calls += 1;
            raw
        };
        service(raw);
        let mut g = self.lock();
        g.idling = false;
        self.call_returned(g);
    }

    /// Main-thread housekeeping: runs a requested `on_main_thread`, restarts a plugin that asked
    /// for it (its new latency counts from there), follows the plugin's
    /// show/hide/closed requests, and returns what was reported about parameters since the last call.
    ///
    /// The plugin is called without the lock, and may run a nested event loop (a dialog it opens)
    /// that closes the editor, drops the instance or gets here again: the first two wait until this
    /// returns, and a nested `idle` only hands over the reports.
    ///
    /// `plugin` is the name a crash in it is noted under.
    pub fn idle(&self, plugin: &str) -> Vec<super::events::Report> {
        if !on_main_thread() {
            return Vec::new();
        }
        let mut g = self.lock();
        if !g.alive {
            return Vec::new();
        }
        if !g.idling {
            g.idling = true;
            g.calls += 1;
            drop(g);
            self.serve(plugin);
            let mut g = self.lock();
            g.idling = false;
            self.call_returned(g);
        } else {
            drop(g);
        }
        let mut e = self.host.edits.lock().unwrap_or_else(PoisonError::into_inner);
        let out = e.clone();
        e.clear();
        out
    }

    /// The calls of one `idle`, which counts them as one in `calls`. What each needs is read under
    /// the lock just before it, as the call before may have closed the editor or dropped the instance.
    /// A crash in one is noted under `name`.
    fn serve(&self, name: &str) {
        let (plugin, ports, latency) = {
            let g = self.lock();
            (g.plugin, g.ports, g.latency)
        };
        if self.host.callback.swap(false, Ordering::Relaxed) {
            // SAFETY: `plugin` is valid while the call is counted; we copy its vtable struct.
            if let Some(f) = unsafe { (*plugin).on_main_thread } {
                let _activity = note(crate::FORMAT, name, Action::Callback);
                // SAFETY: live plugin, main thread, requested via `request_callback`.
                unsafe { f(plugin) };
            }
        }
        if !self.alive() {
            return;
        }
        // SAFETY: live plugin (the call is counted) with its own extensions and host state, on the
        // main thread.
        unsafe { super::activation::service_restart(plugin, ports, latency, &self.host) };
        #[cfg(all(unix, not(target_os = "macos")))]
        self.dispatch(plugin, name);
        self.apply_requested_size(plugin);
        let mut g = self.lock();
        if !g.created || g.closing {
            return;
        }
        if g.window.as_ref().is_some_and(|w| !w.is_open()) {
            // The user closed the embedded editor's host window: free the editor.
            drop(self.close_gui(g));
            return;
        }
        if g.opening {
            // From inside the plugin's `show` or `hide`: what it asks for there waits until that returned.
            return;
        }
        if self.host.gui_closed.swap(0, Ordering::Relaxed) != 0 {
            // The user closed the floating window (or the plugin lost its GUI): free it.
            drop(self.close_gui(g));
            return;
        }
        let Some(vt) = GuiLink::vt(&g) else { return };
        // A floating editor on screen is where the plugin wants it: hidden and shown again, it would
        // blink for as long as a plugin asks each time its window comes up.
        let can_show = !g.visible || g.window.is_some();
        g.opening = true;
        drop(g);
        self.show_or_hide(plugin, vt, can_show);
        self.lock().opening = false;
    }

    /// Shows or hides the editor as the plugin asked. Part of `idle`, which marks it `opening` meanwhile.
    fn show_or_hide(&self, plugin: *const clap_plugin, vt: clap_plugin_gui, can_show: bool) {
        if self.host.gui_show.swap(false, Ordering::Relaxed) && can_show {
            self.bring_forward(plugin, vt);
            if self.lock().closing {
                return;
            }
        }
        if self.host.gui_hide.swap(false, Ordering::Relaxed)
            && let Some(f) = vt.hide
        {
            // SAFETY: live plugin with a created GUI (a close is deferred), main thread.
            let hidden = unsafe { f(plugin) };
            // One that declines leaves the editor as it was: a hide never puts an editor on screen, so
            // an already hidden one stays hidden.
            let mut g = self.lock();
            g.visible &= !hidden;
            // An embedded editor's host window goes off screen with it (the editor stays created: a
            // later show raises the window again). One closed meanwhile has no window left here.
            if hidden
                && !g.closing
                && let Some(w) = &g.window
            {
                w.hide();
            }
            drop(g);
            // Asked for again from inside `hide`: kept, it would hide the editor the next click opens.
            self.host.gui_hide.store(false, Ordering::Relaxed);
        }
    }

    /// Whether the instance is still there for its handles.
    fn alive(&self) -> bool {
        self.lock().alive
    }

    /// Gives the window the size the plugin asked for (`request_resize`), and tells the plugin.
    fn apply_requested_size(&self, plugin: *const clap_plugin) {
        // (One whose window the user closed is on its way out, and isn't told a size any more.)
        let shown = |g: &GuiInner| g.created && !g.closing && g.window.as_ref().is_none_or(hostwin::HostWindow::is_open);
        let (raw, sizer, set_size, resize) = {
            let g = self.lock();
            if !shown(&g) {
                return;
            }
            let resize = self.host.gui_resize.swap(0, Ordering::Relaxed);
            let Some(raw) = g.open_window().filter(|_| resize != 0) else { return };
            (raw, g.sizer.clone(), GuiLink::vt(&g).and_then(|v| v.set_size), resize)
        };
        let (w, h) = ((resize >> 32) as u32, resize as u32);
        // The window notifications this resize causes are not user resizes.
        let applying = sizer.as_ref().map(|s| s.applying());
        hostwin::resize(raw, f64::from(w), f64::from(h));
        if let Some(s) = &sizer {
            s.requested(w, h);
        }
        // Resizing the window runs its procedure, and the plugin's, which may have closed the editor.
        if !shown(&self.lock()) {
            return;
        }
        if let Some(f) = set_size {
            // A request for this size (an echo from inside the call, or one that came
            // in since this idle took the slot) is met by this resize and dropped, or each
            // idle would apply it and ask again.
            // SAFETY: live plugin with a created embedded GUI (a close is deferred), main thread.
            // The size is the plugin's own request, which it may already have applied and so
            // decline here: its answer changes nothing.
            self.host.tell_size(w, h, false, || unsafe { f(plugin, w, h) });
        }
        drop(applying);
        // macOS may have given the window less than the plugin asked for (it is kept on its screen):
        // the plugin follows the window, as after a user resize. Without the lock, like the calls
        // above; what it made of the editor is looked at once it is back (see `serve`).
        let settle = {
            let g = self.lock();
            if shown(&g) { g.window.as_ref().zip(g.sizer.as_ref()).and_then(|(w, s)| GuiLink::settle_later(w, s)) } else { None }
        };
        if let Some(settle) = settle {
            settle();
        }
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
    /// destroyed: it was made there, or has its GUI there. Either way its handles find it gone from
    /// now on, so nothing opens an editor of one that is about to be destroyed off the main thread.
    pub(super) fn leave_for_main(&self, made_on_main: bool) -> bool {
        let mut g = self.lock();
        let open = g.opening || g.created;
        let wait = made_on_main || open;
        g.alive = false;
        if wait {
            g.closing = open;
            if let Some(s) = &g.sizer {
                s.revoke();
                if s.negotiating_here() {
                    // The resize this thread is in tells the plugin nothing more.
                    s.set_target(None, false);
                }
            }
        }
        wait
    }

    /// The instance was dropped on the main thread. Whether it must wait to be destroyed, as the
    /// drop came from inside a call into the plugin. If so, its handles find it gone from now on.
    pub(super) fn leave_until_returned(&self) -> bool {
        // One called under the lock is only found gone once that call returned: marking it now would
        // wait for that.
        let locked = matches!(self.inner.try_lock(), Err(std::sync::TryLockError::WouldBlock));
        locked || (self.busy() && self.leave_for_main(true))
    }

    /// Whether a call into the plugin is still going, so it can't be destroyed yet: one counted in
    /// `calls`, this thread negotiating a user resize with it, or one under the lock (the plugin can
    /// run a nested event loop there, and that can get here: waiting for the lock would never end).
    pub(super) fn busy(&self) -> bool {
        let in_use = |g: &GuiInner| g.calls > 0 || g.sizer.as_ref().is_some_and(|s| s.negotiating_here());
        match self.inner.try_lock() {
            Ok(g) => in_use(&g),
            Err(std::sync::TryLockError::Poisoned(g)) => in_use(&g.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => true,
        }
    }

    /// Called by the instance before it destroys the plugin.
    pub(super) fn kill(&self) {
        // Not under a call into the plugin. (On the main thread such an instance waits: `busy`.)
        let mut g = self.lock_between_calls();
        let mut cut_off = None;
        if g.created {
            if on_main_thread() {
                g = self.destroy(g);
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

    /// Calls the plugin back for its ready descriptors and due timers (main thread, counted in
    /// `calls`). One unregistered earlier in the same pass is skipped, and so is the rest once the
    /// instance was dropped.
    #[cfg(all(unix, not(target_os = "macos")))]
    fn dispatch(&self, plugin: *const clap_plugin, name: &str) {
        let rl = &self.host.run_loop;
        let (timer, fd, created) = {
            let g = self.lock();
            // SAFETY: null or the plugin's static extension vtables, valid while the plugin exists.
            unsafe { (g.timer.as_ref().and_then(|t| t.on_timer), g.fd.as_ref().and_then(|f| f.on_fd), g.created) }
        };
        // With its window open these mostly drive the window, which opens only when somebody opens it.
        let activity = |due: bool| (due && !created).then(|| note(crate::FORMAT, name, Action::Callback));
        if let Some(on_fd) = fd {
            let ready = rl.ready();
            let _activity = activity(!ready.is_empty());
            for (d, flags) in ready {
                if rl.has_fd(d) && self.alive() {
                    // SAFETY: live plugin, main thread, a descriptor it registered.
                    unsafe { on_fd(plugin, d, flags) };
                }
            }
        }
        if let Some(on_timer) = timer {
            let due = rl.due(std::time::Instant::now());
            let _activity = activity(!due.is_empty());
            for id in due {
                if rl.has_timer(id) && self.alive() {
                    // SAFETY: live plugin, main thread, a timer it registered.
                    unsafe { on_timer(plugin, id) };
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
            let _ = link.idle("Fake");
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

    /// A fake plugin GUI whose `destroy` only counts.
    const fn counting_gui(destroy: unsafe extern "C" fn(*const clap_plugin)) -> clap_plugin_gui {
        clap_plugin_gui {
            is_api_supported: None,
            get_preferred_api: None,
            create: None,
            destroy: Some(destroy),
            set_scale: None,
            get_size: None,
            can_resize: None,
            get_resize_hints: None,
            adjust_size: None,
            set_size: None,
            set_parent: None,
            set_transient: None,
            suggest_title: None,
            show: None,
            hide: None,
        }
    }

    /// A link to a live fake plugin with an open embedded editor in `window`.
    fn open_link(gui: &'static clap_plugin_gui, window: hostwin::HostWindow) -> Arc<GuiLink> {
        let link = Arc::new(GuiLink::default());
        {
            let mut g = link.lock();
            g.plugin = std::ptr::NonNull::<clap_plugin>::dangling().as_ptr().cast_const();
            g.gui = gui;
            g.alive = true;
            g.created = true;
            g.visible = true;
            g.window = Some(window);
        }
        link
    }

    /// Runs `f` on a thread named "main" (`clap.gui` calls are main-thread only, and the link
    /// checks): `Err` if it doesn't finish in time, rather than hanging the run; a panic in it
    /// (a failed assertion) carries on as this thread's.
    fn on_main_within(f: impl FnOnce() + Send + 'static) -> Result<(), &'static str> {
        let (done_tx, done) = std::sync::mpsc::channel();
        let t = std::thread::Builder::new().name("main".into()).spawn(move || {
            f();
            let _ = done_tx.send(());
        });
        let Ok(t) = t else { return Err("no test thread") };
        if let Err(std::sync::mpsc::RecvTimeoutError::Timeout) = done.recv_timeout(std::time::Duration::from_secs(10)) {
            return Err("a call into the plugin deadlocked with a nested one into the editor link");
        }
        if let Err(panic) = t.join() {
            std::panic::resume_unwind(panic);
        }
        Ok(())
    }

    static PORTABLE_DESTROYS: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn count_portable_destroy(_p: *const clap_plugin) {
        PORTABLE_DESTROYS.fetch_add(1, Ordering::Relaxed);
    }
    static PORTABLE_GUI: clap_plugin_gui = counting_gui(count_portable_destroy);

    /// A capture draws the window without the link's lock: the plugin's drawing may run a nested
    /// event loop in which the editor is closed and the link served. Neither waits for the
    /// capture, the GUI is destroyed only once the capture is done, and the capture says the
    /// window closed rather than handing back its picture.
    #[test]
    fn a_close_from_inside_a_capture_is_finished_after_it() {
        on_main_within(|| {
            let link = open_link(&PORTABLE_GUI, hostwin::HostWindow::stand_in(true));
            let shot = link.capture_with(|_| {
                assert!(link.busy(), "a plugin let go of on another thread would be destroyed while its window is drawn");
                link.close();
                let _ = link.idle("Fake");
                assert!(!link.is_open(), "a closed editor still reads as open");
                assert_eq!(PORTABLE_DESTROYS.load(Ordering::Relaxed), 0, "the GUI was destroyed while its window was drawn");
                Ok((1, 1, vec![0; 4]))
            });
            assert!(shot.is_err(), "a capture of a window closed meanwhile returned a picture");
            assert_eq!(PORTABLE_DESTROYS.load(Ordering::Relaxed), 1, "the deferred close never destroyed the GUI");
            assert!(link.lock().window.is_none(), "the host window outlived the close");
            let _ = link.idle("Fake");
            assert_eq!(PORTABLE_DESTROYS.load(Ordering::Relaxed), 1, "the GUI was destroyed twice");
        })
        .unwrap();
    }

    static KEPT_DESTROYS: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn count_kept_destroy(_p: *const clap_plugin) {
        KEPT_DESTROYS.fetch_add(1, Ordering::Relaxed);
    }
    static KEPT_GUI: clap_plugin_gui = counting_gui(count_kept_destroy);

    /// The instance dropped from inside a capture (the plugin's nested event loop while it draws)
    /// waits, with its GUI and plugin, until the capture is done: the drawing never returns into a
    /// destroyed plugin. Its handles find it gone at once. Outside a capture it doesn't wait.
    #[test]
    fn an_instance_dropped_inside_a_capture_goes_after_it() {
        on_main_within(|| {
            let link = open_link(&KEPT_GUI, hostwin::HostWindow::stand_in(true));
            assert!(!link.leave_until_returned(), "an instance dropped outside a capture was kept");
            let shot = link.capture_with(|_| {
                assert!(link.leave_until_returned(), "the instance was dropped inside the capture");
                assert!(link.busy() && !link.lock().alive, "the dropped instance isn't both gone and waiting");
                assert_eq!(KEPT_DESTROYS.load(Ordering::Relaxed), 0, "the GUI was destroyed inside the capture");
                Ok((1, 1, vec![0; 4]))
            });
            assert!(shot.is_err(), "a capture of a dropped plugin returned a picture");
            assert!(!link.busy(), "the instance still waits after the capture");
            link.kill();
            assert_eq!(KEPT_DESTROYS.load(Ordering::Relaxed), 1, "the kept instance's GUI wasn't destroyed exactly once");
        })
        .unwrap();
    }

    thread_local! {
        /// What the fake plugin below does when it is called: one step of a nested event loop.
        static NESTED: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
        static NESTED_DESTROYS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    }

    fn run_nested() {
        // (Taken out first: the nested step may get here again.)
        let nested = NESTED.with(|n| n.borrow_mut().take());
        if let Some(f) = nested {
            f();
        }
    }

    unsafe extern "C" fn nest(_p: *const clap_plugin) {
        run_nested();
    }
    unsafe extern "C" fn nest_and_show(_p: *const clap_plugin) -> bool {
        run_nested();
        true
    }
    unsafe extern "C" fn nest_in_set_size(_p: *const clap_plugin, _w: u32, _h: u32) -> bool {
        run_nested();
        true
    }
    unsafe extern "C" fn nest_in_destroy(_p: *const clap_plugin) {
        NESTED_DESTROYS.set(NESTED_DESTROYS.get() + 1);
        run_nested();
    }
    #[cfg(not(windows))]
    unsafe extern "C" fn nest_in_timer(_p: *const clap_plugin, _id: u32) {
        run_nested();
    }

    static NESTING_GUI: clap_plugin_gui =
        clap_plugin_gui { set_size: Some(nest_in_set_size), show: Some(nest_and_show), hide: Some(nest_and_show), ..counting_gui(nest_in_destroy) };
    #[cfg(not(windows))]
    static NESTING_TIMER: super::super::clap_plugin_timer_support = super::super::clap_plugin_timer_support { on_timer: Some(nest_in_timer) };

    /// What a step of the plugin's nested event loop found.
    #[derive(Debug, Default, PartialEq)]
    struct Found {
        ran: bool,
        /// The GUI's `destroy` calls until the step was over.
        destroys: u32,
        open: bool,
        /// The dropped instance would have been destroyed there and then.
        destroyed: bool,
    }

    /// Everything `idle` calls the plugin for may open a dialog, whose event loop closes the
    /// editor, serves the link again and drops the instance: none of it waits for the call it came
    /// from, and the GUI is destroyed once, after that call returned.
    #[test]
    fn whatever_idle_calls_may_close_and_drop_the_plugin() {
        on_main_within(|| {
            // SAFETY: plain data and nullable function pointers; all-zero is a valid value.
            let mut plugin: clap_plugin = unsafe { std::mem::zeroed() };
            plugin.on_main_thread = Some(nest);
            let calls: &[(&str, bool, fn(&GuiLink))] = &[
                ("on_main_thread", true, |l| l.host.callback.store(true, Ordering::Relaxed)),
                #[cfg(not(windows))]
                ("on_timer", true, |l| {
                    assert!(l.host.run_loop.add_timer(1).is_some());
                    std::thread::sleep(std::time::Duration::from_millis(60));
                }),
                ("the window's messages", true, |_| {}),
                ("set_size", true, |l| l.host.gui_resize.store((200 << 32) | 100, Ordering::Relaxed)),
                ("show", false, |l| l.host.gui_show.store(true, Ordering::Relaxed)),
                ("hide", false, |l| l.host.gui_hide.store(true, Ordering::Relaxed)),
            ];
            for &(name, embedded, ask) in calls {
                NESTED_DESTROYS.set(0);
                let link = open_link(&NESTING_GUI, hostwin::HostWindow::stand_in(true));
                {
                    let mut g = link.lock();
                    g.plugin = &plugin;
                    if !embedded {
                        g.window = None;
                    }
                    // (one on screen is not shown again)
                    g.visible = name != "show";
                    #[cfg(not(windows))]
                    {
                        g.timer = &NESTING_TIMER;
                    }
                }
                ask(&link);
                let found = Arc::new(Mutex::new(Found::default()));
                let (nested, seen) = (link.clone(), found.clone());
                NESTED.set(Some(Box::new(move || {
                    nested.close();
                    let _ = nested.idle("Fake");
                    let waits = nested.leave_until_returned();
                    *seen.lock().unwrap_or_else(PoisonError::into_inner) =
                        Found { ran: true, destroys: NESTED_DESTROYS.get(), open: nested.is_open(), destroyed: !waits };
                })));
                let _ = link.idle("Fake");
                link.service_window_with(|_| {
                    if name == "the window's messages" {
                        run_nested();
                    }
                });
                NESTED.set(None);
                let expected = Found { ran: true, ..Found::default() };
                assert_eq!(*found.lock().unwrap_or_else(PoisonError::into_inner), expected, "inside {name}");
                assert_eq!(NESTED_DESTROYS.get(), 1, "{name}: the GUI wasn't destroyed once it returned");
                assert!(link.lock().window.is_none() && !link.busy(), "{name}: the editor isn't gone");
                link.kill();
                assert_eq!(NESTED_DESTROYS.get(), 1, "{name}: the GUI was destroyed twice");
            }
        })
        .unwrap();
    }

    /// A window the user closed is on its way out: its plugin gets no size it asked for before.
    #[test]
    fn a_closed_window_gets_no_requested_size() {
        on_main_within(|| {
            for open in [true, false] {
                let link = open_link(&NESTING_GUI, hostwin::HostWindow::stand_in(open));
                link.host.gui_resize.store((200 << 32) | 100, Ordering::Relaxed);
                let told = Arc::new(AtomicUsize::new(0));
                let telling = told.clone();
                NESTED.set(Some(Box::new(move || {
                    telling.fetch_add(1, Ordering::Relaxed);
                })));
                let plugin = link.lock().plugin;
                link.apply_requested_size(plugin);
                NESTED.set(None);
                assert_eq!(told.load(Ordering::Relaxed), usize::from(open), "set_size calls with the window open: {open}");
                link.kill();
            }
        })
        .unwrap();
    }

    /// `hide` and `show` calls of the fake plugin of the hide-and-show test.
    static HIDES: AtomicUsize = AtomicUsize::new(0);
    static SHOWS: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn counted_hide(_p: *const clap_plugin) -> bool {
        HIDES.fetch_add(1, Ordering::Relaxed);
        true
    }
    unsafe extern "C" fn counted_show(_p: *const clap_plugin) -> bool {
        SHOWS.fetch_add(1, Ordering::Relaxed);
        true
    }

    /// A plugin that accepts a hide request and reports no close: its embedded editor stays created
    /// and open (the user didn't close it), and a later show brings it back.
    #[test]
    fn a_hidden_embedded_editor_is_shown_again_without_a_close() {
        static GUI: clap_plugin_gui = clap_plugin_gui { show: Some(counted_show), hide: Some(counted_hide), ..counting_gui(nest_in_destroy) };
        on_main_within(|| {
            // SAFETY: plain data and nullable function pointers; all-zero is a valid value.
            let plugin: clap_plugin = unsafe { std::mem::zeroed() };
            NESTED_DESTROYS.set(0);
            let link = open_link(&GUI, hostwin::HostWindow::stand_in(true));
            link.lock().plugin = &plugin;
            link.host.gui_hide.store(true, Ordering::Relaxed);
            let _ = link.idle("Fake");
            assert_eq!(HIDES.load(Ordering::Relaxed), 1, "the plugin wasn't asked to hide");
            assert!(link.lock().window.is_some() && link.lock().created, "the editor went with the hide");
            assert!(!link.is_open(), "a hidden editor counts as on screen");
            assert_eq!(link.host.gui_closed.load(Ordering::Relaxed), 0);

            link.host.gui_show.store(true, Ordering::Relaxed);
            let _ = link.idle("Fake");
            assert_eq!(SHOWS.load(Ordering::Relaxed), 1, "the plugin wasn't asked to show");
            assert!(link.is_open(), "the editor isn't back");
            assert_eq!(NESTED_DESTROYS.get(), 0, "the GUI was destroyed");
            link.kill();
        })
        .unwrap();
    }

    unsafe extern "C" fn floating_only(_p: *const clap_plugin, _api: *const c_char, floating: bool) -> bool {
        floating
    }
    unsafe extern "C" fn nest_in_create(_p: *const clap_plugin, _api: *const c_char, _floating: bool) -> bool {
        run_nested();
        true
    }
    unsafe extern "C" fn nest_then_refuse(_p: *const clap_plugin, _api: *const c_char, _floating: bool) -> bool {
        run_nested();
        false
    }
    unsafe extern "C" fn show_quietly(_p: *const clap_plugin) -> bool {
        true
    }

    /// A plugin may show a dialog while its editor opens, whose event loop closes the editor,
    /// serves the link, opens it again and drops the instance. None of it waits, no second GUI is
    /// made, and the one there was is destroyed once, after `open`'s calls returned.
    #[test]
    fn opening_may_close_and_drop_the_plugin() {
        static IN_CREATE: clap_plugin_gui = clap_plugin_gui {
            is_api_supported: Some(floating_only),
            create: Some(nest_in_create),
            show: Some(show_quietly),
            ..counting_gui(nest_in_destroy)
        };
        static IN_SHOW: clap_plugin_gui = clap_plugin_gui {
            is_api_supported: Some(floating_only),
            create: Some(nest_in_create),
            show: Some(nest_and_show),
            ..counting_gui(nest_in_destroy)
        };
        static IN_HIDE: clap_plugin_gui = clap_plugin_gui {
            is_api_supported: Some(floating_only),
            create: Some(nest_in_create),
            show: Some(show_quietly),
            hide: Some(nest_and_show),
            ..counting_gui(nest_in_destroy)
        };
        static REFUSED: clap_plugin_gui =
            clap_plugin_gui { is_api_supported: Some(floating_only), create: Some(nest_then_refuse), ..counting_gui(nest_in_destroy) };
        on_main_within(|| {
            // SAFETY: plain data and nullable function pointers; all-zero is a valid value.
            let plugin: clap_plugin = unsafe { std::mem::zeroed() };
            // (name, extension, whether the GUI is there already, and on screen, how often it is destroyed)
            let cases: [(&str, &'static clap_plugin_gui, bool, bool, u32); 4] = [
                ("create", &IN_CREATE, false, false, 1),
                ("show", &IN_SHOW, true, false, 1),
                ("hide, to raise it", &IN_HIDE, true, true, 1),
                ("a refused create", &REFUSED, false, false, 0),
            ];
            for (name, gui, created, visible, destroys) in cases {
                NESTED_DESTROYS.set(0);
                let link = open_link(gui, hostwin::HostWindow::stand_in(true));
                {
                    let mut g = link.lock();
                    g.plugin = &plugin;
                    g.window = None;
                    (g.created, g.visible) = (created, visible);
                }
                let found = Arc::new(Mutex::new(None));
                let (nested, seen) = (link.clone(), found.clone());
                NESTED.set(Some(Box::new(move || {
                    let again = nested.open("plugin", "again").is_ok();
                    nested.close();
                    let _ = nested.idle("Fake");
                    let waits = nested.leave_until_returned() && nested.busy();
                    *seen.lock().unwrap_or_else(PoisonError::into_inner) = Some((again, nested.is_open(), waits, NESTED_DESTROYS.get()));
                })));
                assert!(link.open("plugin", "editor").is_err(), "{name}: a closed editor says it opened");
                NESTED.set(None);
                assert_eq!(
                    *found.lock().unwrap_or_else(PoisonError::into_inner),
                    Some((false, false, true, 0)),
                    "{name}: (opened again, open, waits, destroys)"
                );
                assert_eq!(NESTED_DESTROYS.get(), destroys, "{name}: the GUI's destroy calls");
                let g = link.lock();
                assert!(!g.created && !g.closing && !g.opening && g.calls == 0, "{name}: the editor isn't gone");
                drop(g);
                link.kill();
                assert_eq!(NESTED_DESTROYS.get(), destroys, "{name}: destroyed again");
            }
        })
        .unwrap();
    }

    thread_local! {
        /// `show` calls since the last `hide` that worked, and the most there were at once.
        static SHOWN: std::cell::Cell<(u32, u32)> = const { std::cell::Cell::new((0, 0)) };
    }
    unsafe extern "C" fn nest_in_counted_show(_p: *const clap_plugin) -> bool {
        let shown = SHOWN.get().0 + 1;
        SHOWN.set((shown, SHOWN.get().1.max(shown)));
        run_nested();
        true
    }
    unsafe extern "C" fn nest_in_counted_hide(_p: *const clap_plugin) -> bool {
        run_nested();
        SHOWN.set((0, SHOWN.get().1));
        true
    }

    /// A plugin may ask to be shown and run an event loop inside `show` or `hide`, in which the link is
    /// served and the editor opened again: it is never shown twice without a hide in between.
    #[test]
    fn an_editor_is_not_shown_again_while_it_is_shown_or_hidden() {
        static GUI: clap_plugin_gui = clap_plugin_gui {
            is_api_supported: Some(floating_only),
            create: Some(nest_in_create),
            show: Some(nest_in_counted_show),
            hide: Some(nest_in_counted_hide),
            ..counting_gui(nest_in_destroy)
        };
        on_main_within(|| {
            // SAFETY: plain data and nullable function pointers; all-zero is a valid value.
            let plugin: clap_plugin = unsafe { std::mem::zeroed() };
            let steps: [(&str, bool, fn(&GuiLink)); 4] = [
                ("open, hidden", false, |l| assert!(l.open("plugin", "editor").is_ok())),
                ("open, on screen", true, |l| assert!(l.open("plugin", "editor").is_ok())),
                ("a show it asked for", false, |l| {
                    l.host.gui_show.store(true, Ordering::Relaxed);
                    let _ = l.idle("Fake");
                }),
                ("a hide it asked for", true, |l| {
                    l.host.gui_hide.store(true, Ordering::Relaxed);
                    let _ = l.idle("Fake");
                }),
            ];
            for (name, visible, step) in steps {
                let link = open_link(&GUI, hostwin::HostWindow::stand_in(true));
                {
                    let mut g = link.lock();
                    g.plugin = &plugin;
                    g.window = None;
                    g.visible = visible;
                }
                SHOWN.set((u32::from(visible), u32::from(visible)));
                let ran = Arc::new(AtomicUsize::new(0));
                let (nested, seen) = (link.clone(), ran.clone());
                NESTED.set(Some(Box::new(move || {
                    nested.host.gui_show.store(true, Ordering::Relaxed);
                    let _ = nested.idle("Fake");
                    let _ = nested.open("plugin", "again");
                    seen.store(1, Ordering::Relaxed);
                })));
                step(&link);
                NESTED.set(None);
                assert_eq!(ran.load(Ordering::Relaxed), 1, "{name}: the plugin wasn't called");
                let _ = link.idle("Fake");
                assert_eq!(SHOWN.get().1, 1, "{name}: `show` calls at once");
                assert_eq!(link.is_open(), SHOWN.get().0 == 1, "{name}: whether it is on screen");
                assert!(!link.lock().opening && !link.busy(), "{name}: still opening");
                link.kill();
            }
        })
        .unwrap();
    }

    /// `open` may have to destroy the old GUI first: closed from an event loop inside that, no new one is made.
    #[test]
    fn a_close_while_the_old_editor_goes_is_not_lost() {
        static KEEPS_ON: clap_plugin_gui = clap_plugin_gui {
            is_api_supported: Some(floating_only),
            create: Some(nest_in_create),
            show: Some(show_quietly),
            hide: Some(decline),
            ..counting_gui(nest_in_destroy)
        };
        unsafe extern "C" fn decline(_p: *const clap_plugin) -> bool {
            false
        }
        on_main_within(|| {
            // SAFETY: plain data and nullable function pointers; all-zero is a valid value.
            let plugin: clap_plugin = unsafe { std::mem::zeroed() };
            for (name, closed_window) in [("it can't be raised", false), ("its window was closed", true)] {
                for close in [true, false] {
                    NESTED_DESTROYS.set(0);
                    let link = open_link(&KEEPS_ON, hostwin::HostWindow::stand_in(false));
                    {
                        let mut g = link.lock();
                        g.plugin = &plugin;
                        if !closed_window {
                            g.window = None;
                        }
                    }
                    let nested = link.clone();
                    NESTED.set(Some(Box::new(move || {
                        if close {
                            nested.close();
                        }
                    })));
                    let opened = link.open("plugin", "editor").is_ok();
                    NESTED.set(None);
                    assert_eq!(NESTED_DESTROYS.get(), 1, "{name}: the old GUI's destroy calls");
                    assert_eq!((opened, link.is_open()), (!close, !close), "{name}, closed meanwhile {close}: (opened, on screen)");
                    link.kill();
                }
            }
        })
        .unwrap();
    }

    /// An instance another thread is letting go of, without an editor, opens none any more: it would
    /// be left behind when the plugin is destroyed there.
    #[test]
    fn a_plugin_dropped_on_another_thread_opens_no_editor() {
        static GUI: clap_plugin_gui = clap_plugin_gui {
            is_api_supported: Some(floating_only),
            create: Some(nest_in_create),
            show: Some(show_quietly),
            ..counting_gui(nest_in_destroy)
        };
        on_main_within(|| {
            // SAFETY: plain data and nullable function pointers; all-zero is a valid value.
            let plugin: clap_plugin = unsafe { std::mem::zeroed() };
            let link = open_link(&GUI, hostwin::HostWindow::stand_in(true));
            {
                let mut g = link.lock();
                g.plugin = &plugin;
                g.window = None;
                (g.created, g.visible) = (false, false);
            }
            let other = link.clone();
            let waits = std::thread::spawn(move || other.leave_for_main(false)).join();
            assert!(matches!(waits, Ok(false)), "an instance without an editor waits for the main thread");
            assert!(link.open("plugin", "editor").is_err(), "a dropped plugin's editor opened");
            assert!(!link.lock().created, "a GUI was made");
        })
        .unwrap();
    }

    /// Closing and dropping from inside the GUI's own `destroy`, which also must not open another editor.
    #[test]
    fn a_nested_event_loop_in_destroy_neither_waits_nor_destroys_again() {
        on_main_within(|| {
            NESTED_DESTROYS.set(0);
            let link = open_link(&NESTING_GUI, hostwin::HostWindow::stand_in(true));
            let found = Arc::new(Mutex::new(None));
            let (nested, seen) = (link.clone(), found.clone());
            NESTED.set(Some(Box::new(move || {
                nested.close();
                let _ = nested.idle("Fake");
                let opened = nested.open("plugin", "again").is_ok();
                let waits = nested.leave_until_returned();
                *seen.lock().unwrap_or_else(PoisonError::into_inner) = Some((opened, waits));
            })));
            link.close();
            assert_eq!(*found.lock().unwrap_or_else(PoisonError::into_inner), Some((false, true)), "(opened again, waits)");
            assert_eq!(NESTED_DESTROYS.get(), 1, "the GUI was destroyed twice");
            assert!(link.lock().window.is_none() && !link.busy(), "the editor isn't gone");
        })
        .unwrap();
    }

    static AWAITED_DESTROYS: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn count_awaited_destroy(_p: *const clap_plugin) {
        AWAITED_DESTROYS.fetch_add(1, Ordering::Relaxed);
    }
    static AWAITED_GUI: clap_plugin_gui = counting_gui(count_awaited_destroy);

    /// The instance dropped off the main thread while a capture draws the editor (closed from
    /// inside the drawing) waits for the capture: the plugin is killed only after the drawing
    /// returned, and the GUI is destroyed once, on the main thread, by the capture's deferred close.
    #[test]
    fn an_off_thread_drop_during_a_capture_waits_for_it() {
        use std::sync::mpsc::channel;
        use std::time::Duration;
        on_main_within(|| {
            let link = open_link(&AWAITED_GUI, hostwin::HostWindow::stand_in(true));
            let order = Arc::new(Mutex::new(Vec::new()));
            let (entering_tx, entering) = channel();
            let (killed_tx, killed) = channel();
            let mut worker = None;
            // Nothing in the drawing panics: a capture left running would leave a waiting kill
            // blocked for ever. What it saw is checked once the capture is done.
            let mut entered = false;
            let mut killed_early = false;
            let mut alive_while_drawn = false;
            let shot = link.capture_with(|_| {
                link.close();
                let (dying, log) = (link.clone(), order.clone());
                worker = Some(std::thread::spawn(move || {
                    let _ = entering_tx.send(());
                    dying.kill();
                    log.lock().unwrap_or_else(PoisonError::into_inner).push("killed");
                    let _ = killed_tx.send(());
                }));
                // The drop is under way while the window is still drawn...
                entered = entering.recv_timeout(Duration::from_secs(4)).is_ok();
                // ...and given time to finish, which a kill that doesn't wait would.
                killed_early = killed.recv_timeout(Duration::from_millis(250)).is_ok();
                alive_while_drawn = link.lock().alive;
                order.lock().unwrap_or_else(PoisonError::into_inner).push("released");
                Ok((1, 1, vec![0; 4]))
            });
            assert!(entered, "the drop never started while the window was drawn");
            assert!(!killed_early && alive_while_drawn, "the plugin was killed while its window was drawn");
            assert!(shot.is_err(), "a capture of an editor closed meanwhile returned a picture");
            // A kill still waiting once the capture is done (never woken) fails here, not hangs.
            assert!(killed.recv_timeout(Duration::from_secs(4)).is_ok(), "the drop was never woken after the capture");
            if let Some(w) = worker {
                w.join().expect("drop thread");
            }
            assert_eq!(
                *order.lock().unwrap_or_else(PoisonError::into_inner),
                ["released", "killed"],
                "the off-thread drop didn't wait for the capture"
            );
            assert!(!link.lock().alive, "the drop never killed the link");
            assert!(link.lock().window.is_none(), "the host window outlived the close");
            let _ = link.idle("Fake");
            assert_eq!(AWAITED_DESTROYS.load(Ordering::Relaxed), 1, "the GUI wasn't destroyed exactly once");
        })
        .unwrap();
    }

    /// A shown host window, on the main thread. (The first `ShowWindow` of a process may follow
    /// how its launcher started it, hidden, instead: shown twice.)
    #[cfg(windows)]
    fn shown_window(title: &str) -> Result<hostwin::HostWindow, String> {
        let window = hostwin::HostWindow::new(title, 160.0, 100.0)?;
        window.raise();
        window.raise();
        Ok(window)
    }

    #[cfg(windows)]
    unsafe extern "C" fn no_destroy_count(_p: *const clap_plugin) {}
    #[cfg(windows)]
    static UNCOUNTED_GUI: clap_plugin_gui = counting_gui(no_destroy_count);

    /// A close from the title bar handled inside a capture (a nested event loop), with no `idle`
    /// after it, hides the window: the capture reports the closed editor, as `is_open` does,
    /// rather than its picture.
    #[cfg(windows)]
    #[test]
    fn a_title_bar_close_inside_a_capture_is_reported() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{SendMessageW, WM_CLOSE};
        on_main_within(|| {
            let link = open_link(&UNCOUNTED_GUI, shown_window("capture title bar test").unwrap());
            assert!(link.is_open(), "the editor isn't open to start with");
            assert!(link.capture_with(|_| Ok((1, 1, vec![0; 4]))).is_ok(), "an open editor's picture was refused");
            let shot = link.capture_with(|raw| {
                // SAFETY: WM_CLOSE to our own live window, on its thread.
                unsafe { SendMessageW(raw, WM_CLOSE, 0, 0) };
                Ok((1, 1, vec![0; 4]))
            });
            assert!(!link.is_open(), "the title-bar close didn't close the editor");
            assert!(shot.is_err(), "a capture of an editor closed meanwhile returned a picture");
            link.close();
        })
        .unwrap();
    }

    /// The editor link the native capture test's child window calls into while it is drawn.
    #[cfg(windows)]
    static DRAWN_LINK: Mutex<Option<Arc<GuiLink>>> = Mutex::new(None);
    #[cfg(windows)]
    static DRAWS: AtomicUsize = AtomicUsize::new(0);
    #[cfg(windows)]
    static NATIVE_DESTROYS: AtomicUsize = AtomicUsize::new(0);
    #[cfg(windows)]
    unsafe extern "C" fn count_native_destroy(_p: *const clap_plugin) {
        NATIVE_DESTROYS.fetch_add(1, Ordering::Relaxed);
    }
    #[cfg(windows)]
    static NATIVE_GUI: clap_plugin_gui = counting_gui(count_native_destroy);

    /// A plugin's child window that, asked to draw itself, closes the editor and serves the link
    /// (as a plugin pumping a nested event loop while it draws lets the app do).
    #[cfg(windows)]
    unsafe extern "system" fn closing_child(hwnd: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> isize {
        use windows_sys::Win32::UI::WindowsAndMessaging::{DefWindowProcW, WM_ERASEBKGND, WM_PAINT, WM_PRINT, WM_PRINTCLIENT};
        if matches!(msg, WM_PAINT | WM_PRINT | WM_PRINTCLIENT | WM_ERASEBKGND)
            && let Some(link) = DRAWN_LINK.lock().unwrap_or_else(PoisonError::into_inner).take()
        {
            DRAWS.fetch_add(1, Ordering::Relaxed);
            link.close();
            let _ = link.idle("Fake");
        }
        // SAFETY: default handling of a message for the window it was sent to.
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    /// The real capture (`PrintWindow`) of a real host window whose plugin child closes the
    /// editor while it draws: no deadlock, the GUI and then the host window go once the capture
    /// is done, and the capture reports the close.
    #[cfg(windows)]
    #[test]
    fn a_native_capture_survives_a_close_while_the_plugin_draws() {
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, IsWindow, RegisterClassExW, WNDCLASSEXW, WS_CHILD, WS_VISIBLE};
        on_main_within(|| {
            // Not shown: a window with no picture on screen (never shown, or hidden by the user's
            // close until the next `idle`) is drawn by `PrintWindow` sending its windows WM_PAINT
            // there and then, as plugins' own drawing. (A shown one is read from the compositor.)
            let window = hostwin::HostWindow::new("capture close test", 160.0, 100.0).expect("host window");
            let host = window.raw();
            let class: Vec<u16> = "SoundCraftClapCaptureCloseTest".encode_utf16().chain(Some(0)).collect();
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: 0,
                lpfnWndProc: Some(closing_child),
                cbClsExtra: 0,
                cbWndExtra: 0,
                // SAFETY: null asks for this process's module handle.
                hInstance: unsafe { GetModuleHandleW(std::ptr::null()) },
                hIcon: std::ptr::null_mut(),
                hCursor: std::ptr::null_mut(),
                hbrBackground: std::ptr::null_mut(),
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
                    100,
                    window.parent(),
                    std::ptr::null_mut(),
                    GetModuleHandleW(std::ptr::null()),
                    std::ptr::null(),
                )
            };
            assert!(!child.is_null(), "child window");
            let link = open_link(&NATIVE_GUI, window);
            *DRAWN_LINK.lock().unwrap_or_else(PoisonError::into_inner) = Some(link.clone());
            let shot = link.capture();
            assert_eq!(DRAWS.load(Ordering::Relaxed), 1, "the capture never had the plugin's window draw itself");
            assert!(shot.is_err(), "a capture of a window closed meanwhile returned a picture");
            assert_eq!(NATIVE_DESTROYS.load(Ordering::Relaxed), 1, "the deferred close never destroyed the GUI");
            // SAFETY: `IsWindow` accepts any value.
            assert_eq!(unsafe { IsWindow(host) }, 0, "the host window outlived the close");
        })
        .unwrap();
    }

    /// A plugin may run a nested event loop in a call made under the link's lock, which can ask whether the plugin may go.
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
                link.idle("Fake");
                assert_eq!(DESTROYS.load(Ordering::Relaxed), 1, "the deferred close never destroyed the GUI");
                link.idle("Fake");
                assert_eq!(DESTROYS.load(Ordering::Relaxed), 1, "the GUI was destroyed twice");
            })
            .expect("spawn")
            .join()
            .expect("test thread");
    }

    static DROPPED_IN_RESIZE: Mutex<Option<Arc<GuiLink>>> = Mutex::new(None);
    static WAITED: AtomicUsize = AtomicUsize::new(0);

    /// The app drops the plugin, and a capture of its window starts and ends, while it is in here.
    unsafe extern "C" fn adjust_while_dropped_here(_p: *const clap_plugin, _w: *mut u32, _h: *mut u32) -> bool {
        if let Some(link) = DROPPED_IN_RESIZE.lock().unwrap_or_else(PoisonError::into_inner).take() {
            let in_capture = AtomicUsize::new(0);
            let _ = link.capture_with(|_| {
                in_capture.store(usize::from(link.leave_until_returned()), Ordering::Relaxed);
                Ok((1, 1, vec![0; 4]))
            });
            let waits = in_capture.load(Ordering::Relaxed) == 1 && link.leave_until_returned() && link.busy();
            WAITED.store(usize::from(waits && RESIZE_DESTROYS.load(Ordering::Relaxed) == 0), Ordering::Relaxed);
        }
        true
    }

    static RESIZE_DESTROYS: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn count_resize_destroy(_p: *const clap_plugin) {
        RESIZE_DESTROYS.fetch_add(1, Ordering::Relaxed);
    }
    static RESIZE_GUI: clap_plugin_gui = counting_gui(count_resize_destroy);

    /// An instance dropped on the main thread while the plugin negotiates a user resize, also from
    /// a capture started in there, waits for that call to return.
    #[test]
    fn an_instance_dropped_inside_a_user_resize_goes_after_it() {
        on_main_within(|| {
            let link = open_link(&RESIZE_GUI, hostwin::HostWindow::stand_in(true));
            let sizer = Arc::new(GuiSizer::new(400, 300));
            {
                let mut g = link.lock();
                let target = SizeTarget { plugin: g.plugin, adjust_size: Some(adjust_while_dropped_here), set_size: Some(accept_size) };
                sizer.set_target(Some(target), true);
                g.sizer = Some(sizer.clone());
            }
            *DROPPED_IN_RESIZE.lock().unwrap_or_else(PoisonError::into_inner) = Some(link.clone());
            sizer.user_resized(500.0, 350.0, |_, _| {});
            assert_eq!(WAITED.load(Ordering::Relaxed), 1, "the instance didn't wait for adjust_size");
            assert!(!link.busy(), "the instance still waits after the resize");
            link.kill();
            assert_eq!(RESIZE_DESTROYS.load(Ordering::Relaxed), 1, "the GUI wasn't destroyed exactly once");
        })
        .unwrap();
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

    unsafe extern "C" fn only_embedded(_p: *const clap_plugin, _api: *const c_char, floating: bool) -> bool {
        !floating
    }

    unsafe extern "C" fn only_floating(_p: *const clap_plugin, _api: *const c_char, floating: bool) -> bool {
        floating
    }

    unsafe extern "C" fn created(_p: *const clap_plugin, _api: *const c_char, _floating: bool) -> bool {
        true
    }

    unsafe extern "C" fn takes_parent(_p: *const clap_plugin, _window: *const clap_window) -> bool {
        true
    }

    unsafe extern "C" fn says_no(_p: *const clap_plugin) -> bool {
        false
    }

    unsafe extern "C" fn says_yes(_p: *const clap_plugin) -> bool {
        true
    }

    unsafe extern "C" fn destroyed(_p: *const clap_plugin) {}

    /// Like the editor of a plugin made with nih-plug, whose `show` always says no (#4230).
    static NEVER_SHOWN: clap_plugin_gui = clap_plugin_gui {
        is_api_supported: Some(only_embedded),
        create: Some(created),
        destroy: Some(destroyed),
        adjust_size: None,
        set_size: None,
        set_parent: Some(takes_parent),
        show: Some(says_no),
        hide: Some(says_yes),
        ..GUI
    };
    static NEVER_SHOWN_FLOATING: clap_plugin_gui = clap_plugin_gui { is_api_supported: Some(only_floating), ..NEVER_SHOWN };

    /// An embedded editor is in our window, whatever its `show` answers. A floating one is only on screen when it says so.
    #[test]
    fn an_embedded_editor_that_says_it_was_not_shown_stays_open() {
        std::thread::Builder::new()
            .name("main".into())
            .spawn(|| {
                let link = |gui: &'static clap_plugin_gui| {
                    let link = GuiLink::default();
                    let mut g = link.lock();
                    g.plugin = std::ptr::NonNull::<clap_plugin>::dangling().as_ptr().cast_const();
                    g.gui = gui;
                    g.alive = true;
                    drop(g);
                    link
                };
                let floating = link(&NEVER_SHOWN_FLOATING);
                assert!(floating.open("Floating", "Floating").is_err());
                assert!(!floating.is_open());
                // The host window needs a screen, which a Linux machine may not have.
                if cfg!(unix) && std::env::var_os("DISPLAY").is_none() {
                    return;
                }
                let embedded = link(&NEVER_SHOWN);
                embedded.open("Embedded", "Embedded").expect("open");
                assert!(embedded.is_open());
                embedded.host.gui_hide.store(true, Ordering::Relaxed);
                embedded.idle("Fake");
                assert!(!embedded.is_open(), "hidden, as the plugin asked");
                embedded.open("Embedded", "Embedded").expect("shown again");
                assert!(embedded.is_open());
                embedded.close();
                assert!(!embedded.is_open());
            })
            .expect("spawn")
            .join()
            .expect("test thread");
    }

    /// Needs no screen: an embedded editor's "no" is only a warning, unless the plugin lost its GUI meanwhile.
    #[test]
    fn a_no_from_show_is_kept_for_a_floating_editor_and_an_embedded_one_that_lost_its_gui() {
        let link = GuiLink::default();
        let plugin = std::ptr::NonNull::<clap_plugin>::dangling().as_ptr().cast_const();
        assert!(link.shown_confirmed());
        assert!(link.show(plugin, NEVER_SHOWN, true), "an embedded editor stays in our window");
        assert!(!link.shown_confirmed(), "but the window may be empty");
        assert!(!link.show(plugin, NEVER_SHOWN, false), "a floating one is as the plugin says");
        assert!(link.show(plugin, clap_plugin_gui { show: Some(says_yes), ..NEVER_SHOWN }, true));
        assert!(link.shown_confirmed(), "a yes confirms it");
        link.host.gui_closed.store(GUI_CLOSED, Ordering::Relaxed);
        assert!(link.show(plugin, NEVER_SHOWN, true), "a closed window is the user's, not a lost GUI");
        link.host.gui_closed.store(GUI_DESTROYED, Ordering::Relaxed);
        assert!(!link.show(plugin, NEVER_SHOWN, true), "a GUI the plugin reported destroyed is not shown");
    }
}
