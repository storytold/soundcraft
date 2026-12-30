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
    /// GUI is destroyed once that call returns (by the next `idle`), or while a capture drew the
    /// window: then once the capture is done.
    pub(super) closing: bool,
    /// Captures of `window` in progress (on the main thread, without the lock, possibly nested).
    /// Meanwhile a close is deferred and a window let go of is kept in `retired`, so the handle
    /// the capture draws stays a live window of ours.
    pub(super) capturing: u32,
    /// Host windows destroyed while a capture ran: closed once the last capture is done.
    pub(super) retired: Vec<hostwin::HostWindow>,
    /// The instance, when it was dropped on the main thread from inside a capture (a plugin's
    /// nested event loop while it draws): dropped, destroying its GUI and the plugin, once the
    /// last capture is done, so the plugin's drawing never returns into a destroyed plugin.
    pub(super) dropped: Vec<Box<dyn Send>>,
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
    /// Signalled when the last capture is done (`capturing` back to 0): an off-thread `kill`
    /// waits for it, so a plugin is never destroyed while its window draws for a capture.
    pub(super) captured: Condvar,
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
                capturing: 0,
                retired: Vec::new(),
                dropped: Vec::new(),
                name: String::new(),
                #[cfg(all(unix, not(target_os = "macos")))]
                timer: std::ptr::null(),
                #[cfg(all(unix, not(target_os = "macos")))]
                fd: std::ptr::null(),
            }),
            host: Arc::new(HostState::default()),
            captured: Condvar::new(),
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

    /// Opens (creates and shows) the plugin's floating editor window. `plugin` is the plugin's own name,
    /// for the crash note: `title` can name a track, which that note may not keep.
    pub fn open(&self, plugin: &str, title: &str) -> Result<(), String> {
        if !on_main_thread() {
            return Err("plugin editors must be opened on the main thread".into());
        }
        let mut g = self.lock();
        g.name = plugin.to_owned();
        if g.closing {
            GuiLink::close_gui(&mut g);
            if g.closing {
                return Err("the editor is still closing".into());
            }
        }
        let vt = GuiLink::vt(&g).ok_or_else(|| "this plugin has no editor".to_string())?;
        // The user closed the editor's host window since the last `idle` (which took the plugin
        // off resizes): free it and open a fresh one rather than reviving a closed window.
        if g.created && g.window.as_ref().is_some_and(|w| !w.is_open()) {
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
                return self.open_embedded(&mut g, vt, api, title);
            }
            return Err("this plugin offers only an embedded editor, which SoundCraft hosts on Windows and X11 (Linux, BSDs) only".into());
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

    /// Embeds the editor in a host window of ours (plugins that offer no floating editor).
    fn open_embedded(&self, g: &mut GuiInner, vt: clap_plugin_gui, api: &CStr, title: &str) -> Result<(), String> {
        let (Some(create), Some(set_parent)) = (vt.create, vt.set_parent) else { return Err("incomplete clap.gui extension".into()) };
        self.host.gui_closed.store(0, Ordering::Relaxed);
        self.host.gui_hide.store(false, Ordering::Relaxed);
        self.host.gui_resize.store(0, Ordering::Relaxed);
        // SAFETY: live plugin; `api` is a static NUL-terminated string; main thread; no GUI yet.
        if !unsafe { create(g.plugin, api.as_ptr(), false) } {
            return Err("the plugin could not create its editor".into());
        }
        g.created = true;
        if let Some(f) = vt.set_scale {
            // SAFETY: live plugin with a created GUI.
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
            #[cfg(any(windows, test))]
            plugin: g.plugin,
            #[cfg(any(windows, test))]
            adjust_size: vt.adjust_size,
            #[cfg(any(windows, test))]
            set_size: vt.set_size,
        };
        sizer.set_target(Some(target), resizable);
        #[cfg(any(windows, test))]
        sizer.set_host(Arc::clone(&self.host));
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
    /// negotiating a user resize (a plugin pumping a nested event loop in `adjust_size`) or a
    /// capture is drawing the window (which runs the plugin's drawing, which may call back in),
    /// cuts the plugin off from resizes now and leaves the destroy to `idle` or the capture, once
    /// that call returned.
    fn close_gui(g: &mut GuiInner) {
        if g.capturing > 0 || g.sizer.as_ref().is_some_and(|s| s.negotiating_here()) {
            if let Some(s) = &g.sizer {
                s.set_target(None, false);
            }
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
        // The plugin's child window is gone; now its host window can go too, unless a capture is
        // still drawing it (the instance was dropped from inside the capture): then once it's done.
        if let Some(w) = g.window.take() {
            if g.capturing > 0 {
                g.retired.push(w);
            } else {
                w.close();
            }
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
        GuiLink::close_gui(&mut self.lock());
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
            g.capturing += 1;
            raw
        };
        // Not under the link's lock: drawing the window runs its window procedure and the plugin's
        // drawing synchronously, and a nested call into the link from there (`close`, `idle`) would
        // wait for ours. Meanwhile a close is deferred and the host window kept (`capturing`), so
        // `raw` stays our live window, and an off-thread `kill` waits.
        let shot = draw(raw);
        let mut g = self.lock();
        g.capturing -= 1;
        // Open as `is_open` sees it (a close from the title bar meanwhile only hid the window),
        // and the instance still kept.
        let open = GuiLink::shows(&g) && g.dropped.is_empty();
        let mut dropped = Vec::new();
        if g.capturing == 0 {
            for w in std::mem::take(&mut g.retired) {
                w.close();
            }
            if g.closing {
                GuiLink::close_gui(&mut g);
            }
            dropped = std::mem::take(&mut g.dropped);
            self.captured.notify_all();
        }
        drop(g);
        // Not under the lock: dropping the instance kills this link.
        drop(dropped);
        if !open {
            return Err("the plugin's window was closed while it was captured".into());
        }
        shot
    }

    pub fn is_open(&self) -> bool {
        GuiLink::shows(&self.lock())
    }

    fn shows(g: &GuiInner) -> bool {
        g.alive && g.created && g.visible && !g.closing && g.window.as_ref().is_none_or(hostwin::HostWindow::is_open)
    }

    /// Takes `owned` (the instance of this link's plugin, being dropped) when the main thread is
    /// inside a capture of the editor's window, to drop it once the capture is done; gives it
    /// back otherwise, to drop now.
    pub(super) fn keep_while_capturing<T: Send + 'static>(&self, owned: T) -> Option<T> {
        if !on_main_thread() {
            return Some(owned);
        }
        let mut g = self.lock();
        if g.capturing == 0 {
            return Some(owned);
        }
        g.dropped.push(Box::new(owned));
        None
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
    /// `plugin` is the name a crash in it is noted under.
    pub fn idle(&self, plugin: &str) -> Vec<(u32, f64)> {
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
                let _activity = note(crate::FORMAT, plugin, Action::Callback);
                // SAFETY: live plugin, main thread, requested via `request_callback`.
                unsafe { f(g.plugin) };
            }
        }
        // SAFETY: live plugin (`alive`, under the lock) with its own extensions and host state, on
        // the main thread.
        unsafe { super::activation::service_restart(g.plugin, g.ports, g.latency, &self.host) };
        #[cfg(all(unix, not(target_os = "macos")))]
        self.dispatch(&g, plugin);
        if g.closing {
            GuiLink::close_gui(&mut g);
        } else if g.created {
            let resize = self.host.gui_resize.swap(0, Ordering::Relaxed);
            // An editor whose window the user closed is freed below: it is not told a size any more.
            if resize != 0
                && let Some(win) = g.window.as_ref().filter(|w| w.is_open())
            {
                let (w, h) = ((resize >> 32) as u32, resize as u32);
                // The window notifications this resize causes are not user resizes.
                let _applying = g.sizer.as_ref().map(|s| s.applying());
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

    /// Whether a call into the plugin is still going, so it can't be destroyed yet: this thread negotiates
    /// a user resize with it, or its editor is in use (the plugin can run a nested event loop while its
    /// GUI is destroyed, and that can get here: waiting for the lock would never end). So it is while a
    /// capture draws its window.
    pub(super) fn busy(&self) -> bool {
        let in_use = |g: &GuiInner| g.capturing > 0 || g.sizer.as_ref().is_some_and(|s| s.negotiating_here());
        match self.inner.try_lock() {
            Ok(g) => in_use(&g),
            Err(std::sync::TryLockError::Poisoned(g)) => in_use(&g.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => true,
        }
    }

    /// Called by the instance before it destroys the plugin.
    pub(super) fn kill(&self) {
        let mut g = self.lock();
        // A capture draws the window (and so runs the plugin's drawing) on the main thread without
        // the lock: the plugin is not destroyed under it. (On the main thread a kill can only come
        // from inside the capture, which `destroy` allows for.)
        if !on_main_thread() {
            while g.capturing > 0 {
                g = self.captured.wait(g).unwrap_or_else(PoisonError::into_inner);
            }
        }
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
    fn dispatch(&self, g: &GuiInner, plugin: &str) {
        if !g.alive {
            return;
        }
        let rl = &self.host.run_loop;
        // With its window open these mostly drive the window, which opens only when somebody opens it.
        let activity = |due: bool| (due && !g.created).then(|| note(crate::FORMAT, plugin, Action::Callback));
        // SAFETY: null or the plugin's static extension vtables, valid while `alive`.
        let (timer, fd) = unsafe { (g.timer.as_ref().and_then(|t| t.on_timer), g.fd.as_ref().and_then(|f| f.on_fd)) };
        if let Some(on_fd) = fd {
            let ready = rl.ready();
            let _activity = activity(!ready.is_empty());
            for (d, flags) in ready {
                if rl.has_fd(d) {
                    // SAFETY: live plugin, main thread, a descriptor it registered.
                    unsafe { on_fd(g.plugin, d, flags) };
                }
            }
        }
        if let Some(on_timer) = timer {
            let due = rl.due(std::time::Instant::now());
            let _activity = activity(!due.is_empty());
            for id in due {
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
            return Err("the capture deadlocked with a nested call into the editor link");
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
            let link = open_link(&PORTABLE_GUI, hostwin::HostWindow::stand_in());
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
    static KEPT_DROPS: AtomicUsize = AtomicUsize::new(0);

    /// Stands in for the plugin's instance: dropping it kills the link, as `Instance::drop` does
    /// before it destroys the plugin.
    struct Dropped(Arc<GuiLink>);

    impl Drop for Dropped {
        fn drop(&mut self) {
            KEPT_DROPS.fetch_add(1, Ordering::Relaxed);
            self.0.kill();
        }
    }

    /// The instance dropped from inside a capture (the plugin's nested event loop while it draws)
    /// is kept, with its GUI and plugin, until the capture is done: the drawing never returns
    /// into a destroyed plugin. Outside a capture it is dropped at once.
    #[test]
    fn an_instance_dropped_inside_a_capture_goes_after_it() {
        on_main_within(|| {
            let link = open_link(&KEPT_GUI, hostwin::HostWindow::stand_in());
            let shot = link.capture_with(|_| {
                assert!(link.keep_while_capturing(Dropped(link.clone())).is_none(), "the instance was dropped inside the capture");
                assert_eq!(KEPT_DROPS.load(Ordering::Relaxed), 0, "the instance was dropped inside the capture");
                assert_eq!(KEPT_DESTROYS.load(Ordering::Relaxed), 0, "the GUI was destroyed inside the capture");
                Ok((1, 1, vec![0; 4]))
            });
            assert!(shot.is_err(), "a capture of a dropped plugin returned a picture");
            assert_eq!(KEPT_DROPS.load(Ordering::Relaxed), 1, "the kept instance was never dropped");
            assert_eq!(KEPT_DESTROYS.load(Ordering::Relaxed), 1, "the kept instance's GUI was never destroyed");
            assert!(!link.lock().alive, "the kept instance never killed its link");
            assert!(link.keep_while_capturing(()).is_some(), "an instance dropped outside a capture was kept");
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
            let link = open_link(&AWAITED_GUI, hostwin::HostWindow::stand_in());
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
                link.idle("Fake");
                assert_eq!(DESTROYS.load(Ordering::Relaxed), 1, "the deferred close never destroyed the GUI");
                link.idle("Fake");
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
