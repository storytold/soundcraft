use super::host::{ConnProxy, HostAttributes};
use super::instance::Instance;
#[cfg(all(unix, not(target_os = "macos")))]
use super::run_loop;
use super::sizer::{ViewSizer, rect_size};
use super::{
    Arc, AtomicU32, Class, ComPtr, ComWrapper, IAudioProcessorTrait, IComponentTrait, IEditControllerTrait, IPlugFrameTrait, IPlugViewTrait, Mutex,
    Ordering, PoisonError, STATE_MAGIC, c_void, ok, param_text_fits, read_c16, sb, sv, window, write_c16,
};
use soundcraft_dsp::plugin_activity::{Action, note};

// ---- editor (IPlugView) --------------------------------------------------------------------

/// The `IPlugFrame` handed to a plugin view: `resizeView` resizes our host window. On X11 it is
/// also the view's `Linux::IRunLoop` (plugins query the frame for it), and on Linux its
/// `IWaylandFrame` as well.
pub(crate) struct PlugFrame {
    /// The host window (an `NSWindow*` on macOS, the X11 window id on Linux), not owned; null
    /// when there is none.
    window: std::sync::atomic::AtomicPtr<c_void>,
    /// Shared with the host window's resize handling (delegate / window procedure).
    pub(super) sizer: Arc<ViewSizer>,
    #[cfg(all(unix, not(target_os = "macos")))]
    run_loop: run_loop::RunLoop,
    #[cfg(target_os = "linux")]
    wayland: Mutex<WaylandFrame>,
}

/// The Wayland window a view is in, as its frame reaches it, and the window's size.
#[cfg(target_os = "linux")]
#[derive(Default)]
struct WaylandFrame {
    /// The window while the view is attached to a Wayland window.
    parent: Option<Arc<dyn window::Parent>>,
    size: (i32, i32),
}

impl PlugFrame {
    pub(super) fn new(window: *mut c_void, sizer: Arc<ViewSizer>) -> PlugFrame {
        PlugFrame {
            window: std::sync::atomic::AtomicPtr::new(window),
            sizer,
            #[cfg(all(unix, not(target_os = "macos")))]
            run_loop: run_loop::RunLoop::default(),
            #[cfg(target_os = "linux")]
            wayland: Mutex::new(WaylandFrame::default()),
        }
    }

    #[cfg(target_os = "linux")]
    fn wayland(&self) -> std::sync::MutexGuard<'_, WaylandFrame> {
        self.wayland.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Ties the frame to a Wayland window (`None`: none, or no longer).
    #[cfg(target_os = "linux")]
    pub(super) fn set_wayland(&self, parent: Option<Arc<dyn window::Parent>>, size: (i32, i32)) {
        *self.wayland() = WaylandFrame { parent, size };
    }

    /// The window's objects, while the frame is tied to a Wayland window.
    #[cfg(target_os = "linux")]
    fn wayland_objects(&self) -> Option<window::Objects> {
        self.wayland().parent.as_ref().map(|p| p.objects())
    }

    /// Sizes the host window to `w`×`h`; `false` when a Wayland window couldn't and kept its size.
    fn resize_window(&self, w: f64, h: f64) -> bool {
        #[cfg(target_os = "linux")]
        {
            // Not under the frame's lock: the plugin may ask the frame for the window meanwhile.
            let parent = self.wayland().parent.clone();
            if let Some(p) = parent {
                return match p.resize(w, h) {
                    Ok(()) => {
                        self.wayland().size = (w as i32, h as i32);
                        true
                    }
                    Err(e) => {
                        log::warn!("vst3: editor resize: {e}");
                        false
                    }
                };
            }
        }
        // Windows does not move the window here: its position is corrected once the view accepts.
        #[cfg(windows)]
        window::resize_without_moving(self.window.load(Ordering::Relaxed), w, h);
        #[cfg(not(windows))]
        window::resize(self.window.load(Ordering::Relaxed), w, h);
        true
    }

    /// Commits a Wayland window once its view took a new size: the compositor moves the plugin's
    /// subsurface on its parent's next commit. No-op otherwise.
    fn commit_window(&self) {
        #[cfg(target_os = "linux")]
        {
            let parent = self.wayland().parent.clone();
            if let Some(p) = parent {
                p.commit();
            }
        }
    }

    /// Services the view's run loop (X11 only): ready file descriptors and due timers.
    fn dispatch(&self) {
        #[cfg(all(unix, not(target_os = "macos")))]
        self.run_loop.dispatch(std::time::Instant::now());
    }
}

#[cfg(not(all(unix, not(target_os = "macos"))))]
impl Class for PlugFrame {
    type Interfaces = (sb::IPlugFrame,);
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "linux"))))]
impl Class for PlugFrame {
    type Interfaces = (sb::IPlugFrame, sb::Linux::IRunLoop);
}

#[cfg(target_os = "linux")]
impl Class for PlugFrame {
    type Interfaces = (sb::IPlugFrame, sb::Linux::IRunLoop, sb::IWaylandFrame);
}

/// The window a Wayland view lives in (null while it is in none): the plugin has the connection
/// from the host context's `IWaylandHost`.
#[cfg(target_os = "linux")]
impl sb::IWaylandFrameTrait for PlugFrame {
    unsafe fn getWaylandSurface(&self, _display: *mut vst3::wl_display) -> *mut vst3::wl_surface {
        self.wayland_objects().map_or(std::ptr::null_mut(), |o| o.surface as *mut vst3::wl_surface)
    }

    unsafe fn getParentSurface(&self, size: *mut sb::ViewRect, _display: *mut vst3::wl_display) -> *mut vst3::xdg_surface {
        let objects = self.wayland_objects();
        let (w, h) = self.wayland().size;
        // SAFETY: the plugin's out-pointer (or null, handled).
        if let (Some(r), Some(_)) = (unsafe { size.as_mut() }, objects) {
            *r = sb::ViewRect { left: 0, top: 0, right: w, bottom: h };
        }
        objects.map_or(std::ptr::null_mut(), |o| o.xdg_surface as *mut vst3::xdg_surface)
    }

    unsafe fn getParentToplevel(&self, _display: *mut vst3::wl_display) -> *mut vst3::xdg_toplevel {
        self.wayland_objects().map_or(std::ptr::null_mut(), |o| o.toplevel as *mut vst3::xdg_toplevel)
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
impl sb::Linux::IRunLoopTrait for PlugFrame {
    unsafe fn registerEventHandler(&self, handler: *mut sb::Linux::IEventHandler, fd: sb::Linux::FileDescriptor) -> sb::tresult {
        // SAFETY: in-pointer from the plugin (or null, handled); we take our own reference.
        match unsafe { vst3::ComRef::from_raw(handler) } {
            Some(h) if self.run_loop.add_fd(h.to_com_ptr(), fd) => sb::kResultOk,
            _ => sb::kInvalidArgument,
        }
    }

    unsafe fn unregisterEventHandler(&self, handler: *mut sb::Linux::IEventHandler) -> sb::tresult {
        if self.run_loop.remove_fd(handler) { sb::kResultOk } else { sb::kInvalidArgument }
    }

    unsafe fn registerTimer(&self, handler: *mut sb::Linux::ITimerHandler, milliseconds: sb::Linux::TimerInterval) -> sb::tresult {
        // SAFETY: as in `registerEventHandler`.
        match unsafe { vst3::ComRef::from_raw(handler) } {
            Some(h) if self.run_loop.add_timer(h.to_com_ptr(), milliseconds) => sb::kResultOk,
            _ => sb::kInvalidArgument,
        }
    }

    unsafe fn unregisterTimer(&self, handler: *mut sb::Linux::ITimerHandler) -> sb::tresult {
        if self.run_loop.remove_timer(handler) { sb::kResultOk } else { sb::kInvalidArgument }
    }
}

impl IPlugFrameTrait for PlugFrame {
    unsafe fn resizeView(&self, view: *mut sb::IPlugView, new_size: *mut sb::ViewRect) -> sb::tresult {
        // As the VST3 SDK's example host does: only the attached view may resize the window, and
        // not again from inside its own resize (a view that re-requests a size from `onSize`
        // would otherwise recurse until the stack overflows).
        if view.is_null() || view != self.sizer.attached() {
            return sb::kInvalidArgument;
        }
        // SAFETY: in-pointer from the plugin (or null, handled).
        let Some(r) = (unsafe { new_size.as_mut() }) else { return sb::kInvalidArgument };
        // A user resize is being negotiated (the plugin pumps a nested event loop in
        // `checkSizeConstraint`): the window takes the negotiated size next, so this one would
        // leave it out of step with the view.
        if self.sizer.user_negotiating() {
            return sb::kResultFalse;
        }
        let Some(_resizing) = self.sizer.plugin_resize() else { return sb::kResultFalse };
        let (w, h) = rect_size(r);
        // The window notifications this resize causes are not user resizes: don't negotiate them.
        let _guard = self.sizer.applying();
        // An editor closed meanwhile (a plugin pumping a nested event loop in `onSize`) is torn
        // down once this returns: its window and this frame stay while the plugin runs in them.
        self.sizer.holding(|| {
            let (pw, ph) = self.sizer.last();
            // The monitor the editor is on before it grows: the grown window may lie mostly on
            // a neighbouring one, which must not pull it over.
            #[cfg(windows)]
            let work = window::work_area(self.window.load(Ordering::Relaxed));
            // A window that kept its size (a Wayland window without a new buffer) leaves the view
            // at its size too.
            if !self.resize_window(w, h) {
                return sb::kResultFalse;
            }
            // Resizing the window runs its procedure synchronously, which may close the editor: a
            // view taken away meanwhile is not told the size.
            if self.sizer.attached() != view {
                return sb::kResultFalse;
            }
            // SAFETY: the plugin passes its own live view (checked against the attached one above).
            let Some(v) = (unsafe { vst3::ComRef::from_raw(view) }) else { return sb::kInvalidArgument };
            // SAFETY: valid view; `r` is the plugin's own writable rect.
            let answer = unsafe { v.onSize(r) };
            // Remembered only once the view took it (as for user resizes): a size it refused is
            // offered again by the next user resize to it.
            if answer != sb::kResultOk {
                // The window goes back to the size the view last took (Windows never moved it for
                // the refused proposal, so the whole bounds stay unchanged); a Wayland window then
                // settles, which frees the buffer of the size the view refused.
                if self.resize_window(pw, ph) {
                    self.commit_window();
                }
                return sb::kResultFalse;
            }
            #[cfg(windows)]
            if let Some(work) = work {
                window::correct_resize_position(self.window.load(Ordering::Relaxed), w, h, work);
            }
            self.sizer.set_last(w, h);
            // The view has laid itself out at the new size: show it there.
            self.commit_window();
            sb::kResultOk
        })
    }
}

/// The window types a view supports here (`supports`), most preferred first when `opening` (the
/// order may ask the compositor); in no particular order, asking nothing, otherwise.
#[cfg(target_os = "linux")]
fn platform_types(supports: impl Fn(*const std::ffi::c_char) -> bool, opening: bool) -> Vec<*const std::ffi::c_char> {
    if opening { window::platform_types(supports) } else { window::supported_types(supports) }
}

/// The window type a view may be attached with here, if it supports it (none where editors
/// aren't hosted).
#[cfg(not(target_os = "linux"))]
fn platform_types(supports: impl Fn(*const std::ffi::c_char) -> bool, _opening: bool) -> Vec<*const std::ffi::c_char> {
    window::PLATFORM_TYPE.into_iter().filter(|&p| supports(p)).collect()
}

/// Opens a host window for a view attached with `platform`; `fallback`: another window type
/// follows (see [`EditorLink::attach`]).
fn host_window(platform: *const std::ffi::c_char, title: &str, w: f64, h: f64, fallback: bool) -> Result<window::HostWindow, String> {
    #[cfg(target_os = "linux")]
    if window::is_wayland(platform) {
        return window::HostWindow::wayland(title, w, h, fallback);
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (platform, fallback);
    window::HostWindow::new(title, w, h)
}

/// How one window type went for a view (see [`first_attached`]).
enum Attempt<V> {
    /// The editor is open.
    Open,
    /// The window didn't open: the view, untouched, is given back for the next type.
    NoWindow(String, V),
    /// The view didn't attach: the next type needs a fresh one.
    Refused(String),
    /// Stop here (the editor was closed while it opened).
    Stop(String),
}

/// Tries `platforms` in order until a view attaches: the first view for as long as no window
/// took it, then a fresh one from `fresh` after a view refused to attach, since a plugin may keep
/// state from a failed `attached`. The last error when none attaches.
fn first_attached<P: Copy, V>(
    platforms: &[P],
    first: V,
    mut fresh: impl FnMut(P) -> Result<V, String>,
    mut attempt: impl FnMut(V, P) -> Attempt<V>,
) -> Result<(), String> {
    let mut spare = Some(first);
    let mut last = String::from("no window type to try");
    for &p in platforms {
        let view = match spare.take() {
            Some(v) => v,
            None => match fresh(p) {
                Ok(v) => v,
                Err(e) => {
                    last = e;
                    continue;
                }
            },
        };
        match attempt(view, p) {
            Attempt::Open => return Ok(()),
            Attempt::NoWindow(e, v) => {
                last = e;
                spare = Some(v);
            }
            Attempt::Refused(e) => last = e,
            Attempt::Stop(e) => return Err(e),
        }
    }
    Err(last)
}

#[derive(Default)]
pub(super) struct EditorInner {
    /// `None` once the instance is gone.
    pub(super) component: Option<ComPtr<sv::IComponent>>,
    /// `None` once the instance is gone, or without an edit controller.
    pub(super) controller: Option<ComPtr<sv::IEditController>>,
    /// `None` while the plugin isn't set up (its latency means nothing then), and once the
    /// instance is gone.
    pub(super) processor: Option<ComPtr<sv::IAudioProcessor>>,
    pub(super) view: Option<ComPtr<sb::IPlugView>>,
    pub(super) frame: Option<ComWrapper<PlugFrame>>,
    pub(super) window: Option<window::HostWindow>,
    /// Queued `component ↔ controller` messages (`IConnectionPoint` proxies, drained per frame
    /// on the main thread so a sender never runs its peer's `notify` on its own thread — #1358).
    pub(super) conn: Option<(ComWrapper<ConnProxy>, ComWrapper<ConnProxy>)>,
    /// The editor was closed while the view was inside a call negotiating a user resize: it is
    /// torn down once that call returns (by the next `idle`).
    pub(super) closing: bool,
    /// The controller gave no view when the editor was last asked to open: the plugin has none.
    pub(super) viewless: bool,
    /// The plugin's name, for the note that its view is being taken away.
    pub(super) name: String,
}

/// The link between an instance and its editor and state handles. The instance may process on
/// the audio thread while the editor (the edit controller's `IPlugView`) is driven and the state
/// read from the main thread, which is VST3's own threading model (controller, views and
/// `getState` on the UI thread). All such calls happen under this lock, and the instance closes
/// the view and drops its references to the plugin under the same lock before it
/// terminates, so a handle never calls into a dead plugin.
#[derive(Default)]
pub(crate) struct EditorLink {
    pub(super) inner: Mutex<EditorInner>,
}

impl EditorLink {
    fn lock(&self) -> std::sync::MutexGuard<'_, EditorInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn has_controller(&self) -> bool {
        self.lock().controller.is_some()
    }

    /// Whether opening the editor showed that the plugin has no view.
    pub fn viewless(&self) -> bool {
        self.lock().viewless
    }

    /// A new view from the controller (`None` once the instance is gone).
    fn create_view(controller: Option<&ComPtr<sv::IEditController>>) -> Result<ComPtr<sb::IPlugView>, String> {
        let c = controller.ok_or_else(|| "the plugin is gone".to_string())?;
        // SAFETY: valid controller; the name is a static NUL-terminated string.
        let raw = unsafe { c.createView(c"editor".as_ptr()) };
        // SAFETY: a non-null view comes with one reference owned by the caller.
        unsafe { ComPtr::from_raw(raw) }.ok_or_else(|| "this plugin has no editor".to_string())
    }

    /// The window types `view` supports here, most preferred first when `opening`.
    fn supported_platforms(view: &ComPtr<sb::IPlugView>, opening: bool) -> Result<Vec<*const std::ffi::c_char>, String> {
        if window::PLATFORM_TYPE.is_none() {
            return Err("VST3 editors are not hosted on this platform yet".into());
        }
        // SAFETY: valid view; each type is a static NUL-terminated string.
        let ok = platform_types(|p| unsafe { view.isPlatformTypeSupported(p) } == sb::kResultTrue, opening);
        if ok.is_empty() {
            return Err("the editor does not support this platform's windows".into());
        }
        Ok(ok)
    }

    /// Creates the view, checks it supports one of this platform's window types and reads its
    /// size, without attaching it anywhere. For diagnostics and tests.
    pub fn probe(&self) -> Result<(u32, u32), String> {
        let g = self.lock();
        let view = EditorLink::create_view(g.controller.as_ref())?;
        EditorLink::supported_platforms(&view, false)?;
        let mut r = sb::ViewRect { left: 0, top: 0, right: 0, bottom: 0 };
        // SAFETY: valid view; `r` is writable.
        if !ok(unsafe { view.getSize(&mut r) }) {
            return Err("the editor reports no size".into());
        }
        let (w, h) = rect_size(&r);
        Ok((w as u32, h as u32))
    }

    /// Creates the view and asks it how it would take a user resize to `w`×`h`, without
    /// attaching it: `None` when it can't resize (`canResize`), else the size `checkSizeConstraint`
    /// settles on. The same negotiation the host window runs, except that `canResize` and
    /// `checkSizeConstraint` are asked before `attached` (the window asks once attached), which
    /// some plugins answer differently. For diagnostics and tests. Main thread only, like
    /// `open`: a plugin may create its platform view in `createView`.
    pub fn probe_resize(&self, w: u32, h: u32) -> Result<Option<(u32, u32)>, String> {
        if !window::on_main_thread() {
            return Err("plugin editors must be probed for resizing on the main thread".into());
        }
        let g = self.lock();
        let view = EditorLink::create_view(g.controller.as_ref())?;
        // SAFETY: valid view.
        let resizable = unsafe { view.canResize() } == sb::kResultTrue;
        let sizer = ViewSizer::new(f64::from(w), f64::from(h));
        sizer.set_view(Some(view), resizable);
        let out = sizer.constrain(f64::from(w), f64::from(h)).map(|(a, b)| (a as u32, b as u32));
        sizer.set_view(None, false);
        Ok(out)
    }

    /// Opens (or raises) the editor in a host window. `plugin` is the plugin's own name, for the crash
    /// note: `title` can name a track, which that note may not keep. Main thread only.
    pub fn open(&self, plugin: &str, title: &str) -> Result<(), String> {
        if !window::on_main_thread() {
            return Err("plugin editors must be opened on the main thread".into());
        }
        let mut g = self.lock();
        g.name = plugin.to_owned();
        if g.window.as_ref().is_some_and(|w| w.is_open()) && !g.closing {
            if let Some(w) = &g.window {
                w.raise();
            }
            return Ok(());
        }
        // A close still pending, or the user closed the window: start over.
        if g.closing || g.window.is_some() {
            EditorLink::close_view(&mut g);
            if g.closing {
                return Err("the editor is still closing".into());
            }
        }
        let view = EditorLink::create_view(g.controller.as_ref());
        g.viewless = view.is_err() && g.controller.is_some();
        let view = view?;
        let platforms = EditorLink::supported_platforms(&view, true)?;
        let controller = g.controller.clone();
        let g = &mut *g;
        // The first window type the view attaches to, in the order `platform_types` gives.
        first_attached(
            &platforms,
            view,
            |p| {
                let v = EditorLink::create_view(controller.as_ref())?;
                // SAFETY: valid view; `p` is a static NUL-terminated string.
                if unsafe { v.isPlatformTypeSupported(p) } != sb::kResultTrue {
                    return Err("the editor does not support this platform's windows".into());
                }
                Ok(v)
            },
            // Another type to try after this one: a Wayland window without a title bar gives way.
            |view, p| EditorLink::attach(g, view, p, title, platforms.last().is_some_and(|&l| l != p)),
        )
    }

    /// Opens a host window of type `platform`, at the size `view` asks for, and attaches `view`
    /// to it. The size is read from each view, since a fresh one may want another.
    /// `fallback`: another window type follows, so a window without a title bar is refused.
    fn attach(
        g: &mut EditorInner,
        view: ComPtr<sb::IPlugView>,
        platform: *const std::ffi::c_char,
        title: &str,
        fallback: bool,
    ) -> Attempt<ComPtr<sb::IPlugView>> {
        let mut r = sb::ViewRect { left: 0, top: 0, right: 400, bottom: 300 };
        // SAFETY: valid view; `r` is writable. On failure the default size stays.
        unsafe { view.getSize(&mut r) };
        let (w, h) = rect_size(&r);
        let mut win = match host_window(platform, title, w, h, fallback) {
            Ok(win) => win,
            Err(e) => return Attempt::NoWindow(e, view),
        };
        let sizer = Arc::new(ViewSizer::new(w, h));
        win.set_sizer(&sizer);
        let frame = ComWrapper::new(PlugFrame::new(win.raw(), sizer.clone()));
        #[cfg(target_os = "linux")]
        frame.set_wayland(win.wayland_parent(), (w as i32, h as i32));
        if let Some(f) = frame.as_com_ref::<sb::IPlugFrame>() {
            // SAFETY: valid view; the frame outlives the view's attachment (kept in `g.frame`
            // and detached in `teardown`).
            unsafe { view.setFrame(f.as_ptr()) };
        }
        sizer.expect_view(&view);
        // SAFETY: valid view; the parent is the live content view of `win`, of the type named.
        if !ok(unsafe { view.attached(win.parent(), platform) }) {
            // No resize reaches a view that never attached, not even one it asks for while its
            // frame is taken away.
            sizer.revoke();
            // SAFETY: valid view; detach our frame again.
            unsafe { view.setFrame(std::ptr::null_mut()) };
            // Release anything it registered while attaching, as `teardown` does.
            #[cfg(all(unix, not(target_os = "macos")))]
            frame.run_loop.clear();
            #[cfg(target_os = "linux")]
            frame.set_wayland(None, (0, 0));
            win.close();
            // The next window type gets a fresh view (see `first_attached`).
            return Attempt::Refused("the editor could not attach to its window".into());
        }
        // Asked once attached: some plugins only know whether their editor resizes by then.
        // SAFETY: valid, attached view.
        let resizable = unsafe { view.canResize() } == sb::kResultTrue;
        // The resize border first: the frame change it causes is not a user resize (the sizer
        // negotiates only once it has the view).
        win.set_resizable(resizable);
        // The user may have closed the window while `attached` ran (a plugin pumping a nested
        // event loop): the view stays away from resizes and the editor is torn down now, the
        // plugin's call having returned.
        let opened = sizer.attach_view(view.clone(), resizable);
        g.view = Some(view);
        g.frame = Some(frame);
        g.window = Some(win);
        if !opened {
            EditorLink::teardown(g);
            return Attempt::Stop("the editor was closed while it opened".into());
        }
        // Shows the window; on Wayland, its commit places the view's new subsurface.
        if let Some(w) = &g.window {
            w.raise();
        }
        Attempt::Open
    }

    /// Closes the editor: tears the view down, or, when this thread is inside a call into the
    /// view negotiating a user resize (a plugin pumping a nested event loop in
    /// `checkSizeConstraint`), takes the view away from resizes now and leaves `removed` to
    /// `idle`, once that call returned.
    fn close_view(g: &mut EditorInner) {
        if let Some(f) = g.frame.as_ref().filter(|f| f.sizer.negotiating_here()) {
            f.sizer.set_view(None, false);
            g.closing = true;
            return;
        }
        EditorLink::teardown(g);
    }

    fn teardown(g: &mut EditorInner) {
        let _activity = g.view.is_some().then(|| note(crate::FORMAT, &g.name, Action::CloseWindow));
        g.closing = false;
        // No more user resizes reach the view once it is being removed.
        if let Some(f) = &g.frame {
            f.sizer.set_view(None, false);
        }
        if let Some(view) = g.view.take() {
            // SAFETY: valid, attached view; main thread (callers check). `removed` before the
            // window goes, and the frame is detached before it is released.
            unsafe {
                view.removed();
                view.setFrame(std::ptr::null_mut());
            }
        }
        // Release the view's run-loop handlers even if the plugin still holds the frame, and cut
        // it off from the window that goes next.
        #[cfg(all(unix, not(target_os = "macos")))]
        if let Some(f) = &g.frame {
            f.run_loop.clear();
            #[cfg(target_os = "linux")]
            f.set_wayland(None, (0, 0));
        }
        g.frame = None;
        if let Some(w) = g.window.take() {
            w.close();
        }
    }

    /// Hands a host-set value to the controller before a state save (`setParamNormalized`,
    /// under the lock like [`EditorLink::save_state`]). No-op once the instance is gone.
    pub fn sync_param(&self, id: u32, n: f64) {
        if !n.is_finite() {
            return;
        }
        let g = self.lock();
        if let Some(c) = &g.controller {
            // SAFETY: valid controller (the instance clears it under this lock before it terminates).
            unsafe { c.setParamNormalized(id, n.clamp(0.0, 1.0)) };
        }
    }

    /// The component state plus the controller state, in SoundCraft's container (see
    /// `STATE_MAGIC`). `None` when the component refuses `getState` or the instance is gone.
    pub fn save_state(&self) -> Option<Vec<u8>> {
        let g = self.lock();
        let component = g.component.as_ref()?;
        // SAFETY: valid component (the instance clears it under this lock before it terminates);
        // the stream lives in `read_state` for the whole call.
        let comp = Instance::read_state(|s| unsafe { component.getState(s) })?;
        let ctrl = match &g.controller {
            // SAFETY: valid controller; as above.
            Some(c) => Instance::read_state(|s| unsafe { c.getState(s) }).unwrap_or_default(),
            None => Vec::new(),
        };
        let mut out = Vec::with_capacity(12 + comp.len() + ctrl.len());
        out.extend_from_slice(STATE_MAGIC);
        out.extend_from_slice(&u32::try_from(comp.len()).ok()?.to_le_bytes());
        out.extend_from_slice(&comp);
        out.extend_from_slice(&u32::try_from(ctrl.len()).ok()?.to_le_bytes());
        out.extend_from_slice(&ctrl);
        Some(out)
    }

    /// Closes the editor. Main thread only (no-op elsewhere).
    pub fn close(&self) {
        if window::on_main_thread() {
            let mut g = self.lock();
            g.viewless = false;
            EditorLink::close_view(&mut g);
        }
    }

    pub fn is_open(&self) -> bool {
        let g = self.lock();
        if g.closing {
            return false;
        }
        match &g.window {
            Some(w) if window::on_main_thread() => w.is_open(),
            Some(_) => true,
            None => false,
        }
    }

    /// Hides the editor's window while SoundCraft asks something, or shows it again. Main thread only.
    pub fn set_aside(&self, aside: bool) {
        let g = self.lock();
        if !g.closing
            && let Some(w) = &g.window
        {
            w.set_aside(aside);
        }
    }

    /// Main-thread housekeeping: delivers queued `component ↔ controller` messages (#1358)
    /// and tears the view down when the user closed its window.
    pub fn idle(&self) {
        if !window::on_main_thread() {
            return;
        }
        self.deliver_conn();
        let mut g = self.lock();
        if g.closing || g.window.as_ref().is_some_and(|w| !w.is_open()) {
            EditorLink::close_view(&mut g);
        } else {
            if let Some(f) = &g.frame {
                f.dispatch();
            }
            #[cfg(target_os = "linux")]
            EditorLink::wayland_turn(&g);
        }
    }

    /// A Wayland window's share of `idle`: passes on keys typed in the window (and the repeats of
    /// a held one).
    #[cfg(target_os = "linux")]
    fn wayland_turn(g: &EditorInner) {
        let (Some(win), Some(view)) = (&g.window, &g.view) else { return };
        for k in win.take_keys() {
            // SAFETY: valid, attached view; main thread.
            unsafe {
                if k.down {
                    view.onKeyDown(k.ch, k.code, k.modifiers);
                } else {
                    view.onKeyUp(k.ch, k.code, k.modifiers);
                }
            }
        }
    }

    /// What Program Change drives on each MIDI channel, read again from the controller. `None`
    /// off the main thread and once the instance is gone.
    pub fn program_params(&self) -> Option<super::instance::ProgramParams> {
        if !window::on_main_thread() {
            return None;
        }
        let g = self.lock();
        // The instance clears the controller under this lock before it terminates.
        g.controller.as_ref().map(super::instance::program_params_of)
    }

    /// A timer-driven editor's timers, and the paints they ask for, are starved while the transport
    /// keeps the message queue busy (#1447). Main thread only.
    pub fn service_window(&self) {
        let g = self.lock();
        if !g.closing
            && let Some(w) = &g.window
        {
            w.service();
        }
    }

    /// Gives the handles the processor of a plugin that is set up, or takes it back.
    pub(super) fn set_processor(&self, p: Option<ComPtr<sv::IAudioProcessor>>) {
        self.lock().processor = p;
    }

    /// Asks a plugin that is set up for its latency, which the API allows on the main thread while
    /// the plugin processes. Does nothing on another thread, or once the plugin is gone.
    pub fn refresh_latency(&self, latency: &AtomicU32) {
        if !window::on_main_thread() {
            return;
        }
        // Stored under the lock, so an answer from before a new setup can't replace the one after.
        let g = self.lock();
        if let Some(p) = &g.processor {
            // SAFETY: valid processor, set up; the lock keeps it from being deactivated or terminated.
            latency.store(unsafe { p.getLatencySamples() }, Ordering::Relaxed);
        }
    }

    /// Delivers queued `component ↔ controller` messages (#1358), on the main thread only:
    /// `IConnectionPoint::notify` is a UI-thread call in the VST3 interface contract, offline
    /// rendering included. SoundCraft's offline renders are driven on the main thread, where
    /// this runs between blocks; called from any other thread the messages stay queued for the
    /// next main-thread `idle` rather than breaking the plugin's thread contract.
    pub fn deliver_conn(&self) {
        if !window::on_main_thread() {
            return;
        }
        let g = self.lock();
        if let Some((to_ctrl, to_comp)) = &g.conn {
            EditorLink::deliver_conn_pair(to_ctrl, to_comp);
        }
    }

    /// One delivery round over a pair of connection proxies.
    pub(super) fn deliver_conn_pair(to_ctrl: &ConnProxy, to_comp: &ConnProxy) {
        to_ctrl.deliver();
        to_comp.deliver();
        // Delivering to the component can make it answer the controller immediately; carry
        // that answer in the same idle rather than leaving it one frame (or, offline, the
        // rest of the render) behind.
        to_ctrl.deliver();
    }

    /// Normalized → plain through the controller (main thread).
    pub fn to_plain(&self, id: u32, n: f64) -> Option<f64> {
        let g = self.lock();
        let c = g.controller.as_ref()?;
        // SAFETY: valid controller.
        let v = unsafe { c.normalizedParamToPlain(id, n.clamp(0.0, 1.0)) };
        v.is_finite().then_some(v)
    }

    /// Plain → normalized through the controller (main thread).
    pub fn to_normalized(&self, id: u32, plain: f64) -> Option<f64> {
        let g = self.lock();
        let c = g.controller.as_ref()?;
        if !plain.is_finite() {
            return None;
        }
        // SAFETY: valid controller.
        let v = unsafe { c.plainParamToNormalized(id, plain) };
        v.is_finite().then(|| v.clamp(0.0, 1.0))
    }

    /// The controller's current normalized value. Main thread only (`None` elsewhere, and once the
    /// instance is gone).
    pub fn normalized_value(&self, id: u32) -> Option<f64> {
        if !window::on_main_thread() {
            return None;
        }
        let g = self.lock();
        let c = g.controller.as_ref()?;
        // SAFETY: valid controller (the instance clears it under this lock before it terminates),
        // main thread.
        let v = unsafe { c.getParamNormalized(id) };
        v.is_finite().then(|| v.clamp(0.0, 1.0))
    }

    /// The plugin's own text for a normalized value (`getParamStringByValue`). Main thread only
    /// (`None` elsewhere, and once the instance is gone).
    pub fn value_text(&self, id: u32, n: f64) -> Option<String> {
        if !window::on_main_thread() || !n.is_finite() {
            return None;
        }
        let g = self.lock();
        let c = g.controller.as_ref()?;
        let mut s: sv::String128 = [0; 128];
        // SAFETY: valid controller (the instance clears it under this lock before it terminates),
        // main thread; `s` is a writable String128.
        ok(unsafe { c.getParamStringByValue(id, n.clamp(0.0, 1.0), &mut s) }).then(|| read_c16(&s)).filter(|t| !t.is_empty())
    }

    /// Normalized value for the plugin's own text (`getParamValueByString`). Main thread only
    /// (`None` elsewhere, once the instance is gone, or when `text` does not fit a `String128`).
    pub fn value_from_text(&self, id: u32, text: &str) -> Option<f64> {
        if !window::on_main_thread() || !param_text_fits(text) {
            return None;
        }
        let g = self.lock();
        let c = g.controller.as_ref()?;
        let mut s: sv::String128 = [0; 128];
        // `param_text_fits` already rejected a NUL and anything [`write_c16`] would truncate.
        write_c16(text, &mut s);
        let mut value = 0.0;
        // SAFETY: valid controller (the instance clears it under this lock before it terminates),
        // main thread; `s` holds all of `text` plus its terminating NUL, and `value` is writable.
        let result = unsafe { c.getParamValueByString(id, s.as_mut_ptr(), &mut value) };
        (ok(result) && value.is_finite()).then(|| value.clamp(0.0, 1.0))
    }

    /// Shows a value change in the editor (`setParamNormalized`, main thread).
    pub fn set_normalized(&self, id: u32, n: f64) {
        if !window::on_main_thread() || !n.is_finite() {
            return;
        }
        let g = self.lock();
        if let Some(c) = &g.controller {
            // SAFETY: valid controller, main thread.
            unsafe { c.setParamNormalized(id, n.clamp(0.0, 1.0)) };
        }
    }

    /// Takes the connection proxies out so the instance can disconnect them: a `None` left
    /// behind keeps a later `idle` from delivering to dead plugin objects.
    pub(super) fn take_conn(&self) -> Option<(ComWrapper<ConnProxy>, ComWrapper<ConnProxy>)> {
        self.lock().conn.take()
    }

    /// Whether the editor has a view or a window now.
    pub(super) fn has_window(&self) -> bool {
        let g = self.lock();
        g.view.is_some() || g.window.is_some()
    }

    /// The instance was dropped, and may have to wait. Whether it must wait for the UI thread to be
    /// terminated: it was made there, or has its editor there. If so, its handles find it gone from
    /// now on.
    pub(super) fn leave_for_main(&self, made_on_ui: bool) -> bool {
        let mut g = self.lock();
        let open = g.view.is_some() || g.window.is_some();
        let wait = made_on_ui || open;
        if wait {
            g.component = None;
            g.processor = None;
            g.controller = None;
            g.closing = open;
            if let Some(f) = &g.frame {
                f.sizer.revoke();
            }
        }
        wait
    }

    /// Whether a call into the plugin is still going, so it can't be terminated yet: this thread negotiates
    /// a resize with its view, or its editor is in use (the plugin can run a nested event loop while its
    /// view is removed, and that can get here: waiting for the lock would never end).
    pub(super) fn busy(&self) -> bool {
        match self.inner.try_lock() {
            Ok(g) => g.frame.as_ref().is_some_and(|f| f.sizer.negotiating_here()),
            Err(std::sync::TryLockError::Poisoned(g)) => g.into_inner().frame.as_ref().is_some_and(|f| f.sizer.negotiating_here()),
            Err(std::sync::TryLockError::WouldBlock) => true,
        }
    }

    /// Tells the plugin the name of its track: `IInfoListener::setChannelContextInfos` on the
    /// controller (or else the component), with the name and its length. Main thread only; no-op
    /// when the plugin doesn't listen or is gone.
    pub fn set_channel_name(&self, name: &str) {
        use sv::ChannelContext::{IInfoListener, IInfoListenerTrait as _, kChannelNameKey, kChannelNameLengthKey};
        use sv::IAttributeListTrait as _;
        if !window::on_main_thread() {
            return;
        }
        let g = self.lock();
        let listener =
            g.controller.as_ref().and_then(|c| c.cast::<IInfoListener>()).or_else(|| g.component.as_ref().and_then(|c| c.cast::<IInfoListener>()));
        let (Some(listener), Some(list)) = (listener, ComWrapper::new(HostAttributes::default()).to_com_ptr::<sv::IAttributeList>()) else {
            return;
        };
        let text: Vec<u16> = name.encode_utf16().filter(|&c| c != 0).chain(Some(0)).collect();
        // SAFETY: our own attribute list, which copies the value; the keys are static NUL-terminated
        // strings and `text` is NUL-terminated UTF-16 that outlives the call.
        unsafe {
            list.setString(kChannelNameKey, text.as_ptr());
            list.setInt(kChannelNameLengthKey, i64::try_from(text.len().saturating_sub(1)).unwrap_or(0));
        }
        // SAFETY: valid listener (the instance clears the controller and component under this lock
        // before it terminates), main thread; the list is alive for the call and the plugin takes its
        // own reference if it keeps it.
        unsafe { listener.setChannelContextInfos(list.as_ptr()) };
    }

    /// Retitles the open editor's window. Main thread only (no-op elsewhere, or with no window).
    pub fn set_title(&self, title: &str) {
        if window::on_main_thread()
            && let Some(w) = &self.lock().window
        {
            w.set_title(title);
        }
    }

    /// Called by the instance before it terminates: closes the editor and cuts the handles off.
    /// Returns whether plugin objects had to be leaked.
    pub(super) fn kill(&self) -> bool {
        let mut g = self.lock();
        let mut leaked = false;
        let mut cut_off = None;
        if g.view.is_some() || g.window.is_some() {
            if window::on_main_thread() {
                EditorLink::teardown(&mut g);
            } else {
                // Window calls are main-thread only; leak the view and window rather than crash.
                log::warn!("vst3: editor still open while its plugin is destroyed off the main thread");
                if let Some(v) = g.view.take() {
                    std::mem::forget(v);
                    leaked = true;
                }
                // `HostWindow` has no destructor: dropping it leaks its retain on purpose. The
                // leaked window keeps its resize handling, so cut it off from the view first.
                g.window = None;
                if let Some(f) = g.frame.take() {
                    f.sizer.revoke();
                    cut_off = Some(f);
                }
            }
        }
        g.component = None;
        g.processor = None;
        g.controller = None;
        drop(g);
        // Not under the link's lock: a user resize on the main thread holds the view's lock while
        // it calls the plugin, and a nested call into the link from there (`is_open`, `close`)
        // would wait for ours. This waits for that call to return; the plugin terminates after.
        if let Some(f) = cut_off {
            std::mem::forget(f.sizer.take_view());
            std::mem::forget(f);
        }
        leaked
    }
}

/// The run loop is X11-only, and so are its tests.
#[cfg(all(test, unix, not(target_os = "macos")))]
mod tests {
    use super::*;

    /// A plugin-side handler for the run-loop test: counts its callbacks.
    #[derive(Default)]
    struct Ticks {
        timer: std::sync::atomic::AtomicU32,
        fd: std::sync::atomic::AtomicU32,
    }

    impl Class for Ticks {
        type Interfaces = (sb::Linux::ITimerHandler, sb::Linux::IEventHandler);
    }

    impl sb::Linux::ITimerHandlerTrait for Ticks {
        unsafe fn onTimer(&self) {
            self.timer.fetch_add(1, Ordering::Relaxed);
        }
    }

    impl sb::Linux::IEventHandlerTrait for Ticks {
        unsafe fn onFDIsSet(&self, _fd: sb::Linux::FileDescriptor) {
            self.fd.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn the_run_loop_fires_due_timers_and_ready_descriptors() {
        use sb::Linux::IRunLoopTrait;
        use std::time::{Duration, Instant};
        let frame = ComWrapper::new(PlugFrame::new(std::ptr::null_mut(), Arc::new(ViewSizer::new(1.0, 1.0))));
        let rl = frame.as_com_ref::<sb::Linux::IRunLoop>().expect("the frame is the view's run loop");
        let ticks = ComWrapper::new(Ticks::default());
        let timer = ticks.as_com_ref::<sb::Linux::ITimerHandler>().unwrap().as_ptr();
        let handler = ticks.as_com_ref::<sb::Linux::IEventHandler>().unwrap().as_ptr();
        // Before registering: every timer's first tick is then later than `t0`.
        let t0 = Instant::now();
        let mut fds = [0; 2];
        // SAFETY: `fds` holds the two descriptors `pipe` writes.
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        // SAFETY: test calls through our own implementation with live handler objects.
        unsafe {
            assert_eq!(rl.registerTimer(timer, 10), sb::kResultOk);
            assert_eq!(rl.registerEventHandler(handler, fds[0]), sb::kResultOk);
            assert_ne!(rl.registerEventHandler(handler, -1), sb::kResultOk);
            assert_ne!(rl.registerTimer(std::ptr::null_mut(), 10), sb::kResultOk);
        }
        frame.run_loop.dispatch(t0);
        assert_eq!(ticks.timer.load(Ordering::Relaxed), 0, "not due yet");
        assert_eq!(ticks.fd.load(Ordering::Relaxed), 0, "nothing to read");
        // SAFETY: a valid one-byte buffer written to our own pipe.
        assert_eq!(unsafe { libc::write(fds[1], b"x".as_ptr().cast(), 1) }, 1);
        frame.run_loop.dispatch(t0 + Duration::from_secs(1));
        assert_eq!(ticks.timer.load(Ordering::Relaxed), 1, "a late frame fires once, not once per missed period");
        assert_eq!(ticks.fd.load(Ordering::Relaxed), 1);
        // SAFETY: as above.
        unsafe {
            assert_eq!(rl.unregisterTimer(timer), sb::kResultOk);
            assert_ne!(rl.unregisterTimer(timer), sb::kResultOk, "already gone");
            assert_eq!(rl.unregisterEventHandler(handler), sb::kResultOk);
        }
        frame.run_loop.dispatch(t0 + Duration::from_secs(2));
        assert_eq!((ticks.timer.load(Ordering::Relaxed), ticks.fd.load(Ordering::Relaxed)), (1, 1), "unregistered handlers stay quiet");
        // SAFETY: as above.
        unsafe { assert_eq!(rl.registerTimer(timer, 10), sb::kResultOk) };
        frame.run_loop.clear();
        frame.run_loop.dispatch(t0 + Duration::from_secs(3));
        assert_eq!(ticks.timer.load(Ordering::Relaxed), 1, "cleared on teardown");
        // SAFETY: closing the pipe we opened.
        unsafe {
            libc::close(fds[0]);
            libc::close(fds[1]);
        }
    }

    /// A window with fixed objects that takes every size: no compositor needed.
    #[cfg(target_os = "linux")]
    struct StillWindow;

    #[cfg(target_os = "linux")]
    impl window::Parent for StillWindow {
        fn objects(&self) -> window::Objects {
            window::Objects { surface: 0x1000, xdg_surface: 0x2000, toplevel: 0x3000 }
        }
        fn resize(&self, _w: f64, _h: f64) -> Result<(), String> {
            Ok(())
        }
        fn commit(&self) {}
    }

    /// A view in a Wayland window finds the window and its size through its frame, only while the
    /// frame is tied to it.
    #[cfg(target_os = "linux")]
    #[test]
    fn wayland_frames_point_at_their_window_while_tied_to_it() {
        use sb::IWaylandFrameTrait;
        let frame = ComWrapper::new(PlugFrame::new(std::ptr::null_mut(), Arc::new(ViewSizer::new(1.0, 1.0))));
        let wf = frame.as_com_ref::<sb::IWaylandFrame>().expect("the frame is the view's IWaylandFrame");
        let display = std::ptr::null_mut();
        let mut r = sb::ViewRect { left: 0, top: 0, right: 0, bottom: 0 };
        // SAFETY: test calls through our own implementation with valid out-pointers.
        unsafe {
            assert!(wf.getWaylandSurface(display).is_null(), "no window yet");
            assert!(wf.getParentSurface(&mut r, display).is_null());
        }
        frame.set_wayland(Some(Arc::new(StillWindow)), (320, 240));
        // SAFETY: as above.
        unsafe {
            assert_eq!(wf.getWaylandSurface(display) as usize, 0x1000);
            assert_eq!(wf.getParentSurface(&mut r, display) as usize, 0x2000);
            assert_eq!(wf.getParentToplevel(display) as usize, 0x3000);
            assert!(!wf.getParentSurface(std::ptr::null_mut(), display).is_null(), "a null size is allowed");
        }
        assert_eq!((r.right - r.left, r.bottom - r.top), (320, 240), "the parent's size");
        frame.set_wayland(None, (0, 0));
        // SAFETY: as above.
        unsafe { assert!(wf.getWaylandSurface(display).is_null(), "cut off once the window goes") };
        let host = ComWrapper::new(super::super::HostContext::default());
        assert!(host.as_com_ref::<sb::IWaylandHost>().is_some(), "plugins find IWaylandHost on the host context");
    }

    /// A view that refuses to attach to one window type is tried on the next with a fresh view; a
    /// window that doesn't open leaves the view to the next type; a close while opening stops.
    #[test]
    fn opening_tries_the_next_window_type_until_a_view_attaches() {
        // Views are numbers; fresh ones count up from 1.
        let mut made = 0;
        let mut tried = Vec::new();
        let out = first_attached(
            &["wayland", "x11"],
            0,
            |_| {
                made += 1;
                Ok(made)
            },
            |v, p| {
                tried.push((p, v));
                if p == "wayland" { Attempt::Refused("refused".into()) } else { Attempt::Open }
            },
        );
        assert!(out.is_ok());
        assert_eq!(tried, vec![("wayland", 0), ("x11", 1)], "X11 got a fresh view after Wayland refused it");

        let mut tried = Vec::new();
        let out = first_attached(
            &["wayland", "x11"],
            0,
            |_| -> Result<i32, String> { panic!("no window took the first view") },
            |v, p| {
                tried.push((p, v));
                if p == "wayland" { Attempt::NoWindow("no compositor".into(), v) } else { Attempt::Open }
            },
        );
        assert!(out.is_ok());
        assert_eq!(tried, vec![("wayland", 0), ("x11", 0)], "the untouched view goes on to X11");

        let mut tried = 0;
        let out = first_attached(
            &["x11", "wayland"],
            0,
            |_| Ok(1),
            |_, _| {
                tried += 1;
                Attempt::Stop("closed".into())
            },
        );
        assert!(out.is_err() && tried == 1, "a close while opening stops there");

        let out = first_attached(&["wayland"], 0, |_| Ok(1), |_, _| Attempt::Refused("refused".into()));
        assert_eq!(out, Err("refused".into()), "a Wayland-only view reports its refusal");
    }

    /// A plugin-side handler that calls back into the run loop from its destructor, as a plugin's
    /// handler may when its last reference is released.
    struct Reentrant {
        run_loop: ComPtr<sb::Linux::IRunLoop>,
    }

    impl Class for Reentrant {
        type Interfaces = (sb::Linux::ITimerHandler, sb::Linux::IEventHandler);
    }

    impl sb::Linux::ITimerHandlerTrait for Reentrant {
        unsafe fn onTimer(&self) {}
    }

    impl sb::Linux::IEventHandlerTrait for Reentrant {
        unsafe fn onFDIsSet(&self, _fd: sb::Linux::FileDescriptor) {}
    }

    impl Drop for Reentrant {
        fn drop(&mut self) {
            use sb::Linux::IRunLoopTrait;
            // SAFETY: a call through our own run loop, which the handler keeps alive.
            unsafe { self.run_loop.unregisterTimer(std::ptr::null_mut()) };
        }
    }

    /// Unregistering or clearing releases the plugin's handler after the run loop's lock, so a
    /// handler whose destructor calls back into the run loop does not deadlock.
    #[test]
    fn releasing_a_handler_may_call_back_into_the_run_loop() {
        use sb::Linux::IRunLoopTrait;
        let frame = ComWrapper::new(PlugFrame::new(std::ptr::null_mut(), Arc::new(ViewSizer::new(1.0, 1.0))));
        let rl = frame.to_com_ptr::<sb::Linux::IRunLoop>().expect("the frame is the view's run loop");
        for case in 0..3 {
            let handler = ComWrapper::new(Reentrant { run_loop: rl.clone() });
            let timer = handler.as_com_ref::<sb::Linux::ITimerHandler>().unwrap().as_ptr();
            let events = handler.as_com_ref::<sb::Linux::IEventHandler>().unwrap().as_ptr();
            // SAFETY: test calls through our own implementation with a live handler object.
            unsafe {
                assert_eq!(rl.registerTimer(timer, 10), sb::kResultOk);
                assert_eq!(rl.registerEventHandler(events, 0), sb::kResultOk);
            }
            // From here on the run loop holds the only references.
            drop(handler);
            // SAFETY: as above; the handler stays alive until the run loop lets it go.
            unsafe {
                match case {
                    0 => {
                        assert_eq!(rl.unregisterTimer(timer), sb::kResultOk);
                        assert_eq!(rl.unregisterEventHandler(events), sb::kResultOk);
                    }
                    1 => {
                        assert_eq!(rl.unregisterEventHandler(events), sb::kResultOk);
                        assert_eq!(rl.unregisterTimer(timer), sb::kResultOk);
                    }
                    _ => frame.run_loop.clear(),
                }
            }
        }
    }
}
