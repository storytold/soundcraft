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

/// An editor that was built: the attached view, its frame, its host window, and whether that window is still open.
type BuiltEditor = (ComPtr<sb::IPlugView>, ComWrapper<PlugFrame>, window::HostWindow, bool);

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
    /// The place in a window of SoundCraft's the next editor opens in (see `PluginEditor::dock`).
    pub(super) dock: Option<soundcraft_dsp::Dock>,
    /// Queued `component ↔ controller` messages (`IConnectionPoint` proxies, drained per frame
    /// on the main thread so a sender never runs its peer's `notify` on its own thread — #1358).
    pub(super) conn: Option<(ComWrapper<ConnProxy>, ComWrapper<ConnProxy>)>,
    /// The editor is closed, but its view is still there, or on its way out: it was closed from
    /// inside a call into the plugin (see `calls`, `ViewSizer::negotiating_here`), and is torn down
    /// once that returned, or it is being torn down right now.
    pub(super) closing: bool,
    /// `close` was called since the last teardown began: from inside that, `closing` doesn't tell.
    pub(super) close_asked: bool,
    /// The controller gave no view when the editor was last asked to open: the plugin has none.
    pub(super) viewless: bool,
    /// Calls into the plugin that run on the main thread without the lock, possibly nested: opening
    /// the editor, what `idle` serves, queued messages, a capture drawing the window, the view's `removed`. Meanwhile
    /// a close is deferred, a dropped instance waits ([`EditorLink::busy`]) and a window let go of is
    /// kept in `retired`, so the plugin, its view and the window's handle stay valid for them.
    pub(super) calls: u32,
    /// `open` is building the editor, which isn't in `view`, `frame` and `window` yet: a close
    /// meanwhile is noted in `closing`, and nothing opens a second one.
    pub(super) opening: bool,
    /// `idle` is serving the plugin: one from inside that does nothing.
    pub(super) idling: bool,
    /// Queued messages are being delivered: a delivery from inside that leaves them queued, or the
    /// newer ones would overtake those not delivered yet.
    pub(super) delivering: bool,
    /// Host windows let go of during such a call: closed once the last one returned.
    pub(super) retired: Vec<window::HostWindow>,
    /// The plugin's name, for the note that its view is being taken away.
    pub(super) name: String,
}

/// The link between an instance and its editor and state handles. The instance may process on
/// the audio thread while the editor (the edit controller's `IPlugView`) is driven and the state
/// read from the main thread, which is VST3's own threading model (controller, views and
/// `getState` on the UI thread). All such calls happen under this lock or are counted in `calls`,
/// and the instance closes the view and drops its references to the plugin under the same lock, with no such call going on, before it terminates, so a handle never calls into a dead
/// plugin. Calls in which a plugin may run an event loop of its own (a dialog it opens, say) are
/// counted rather than made under the lock: that loop can get back here on the same thread, which
/// would then wait for itself for ever.
#[derive(Default)]
pub(crate) struct EditorLink {
    pub(super) inner: Mutex<EditorInner>,
    /// Signalled when the last call without the lock returned (`calls` back to 0).
    pub(super) returned: std::sync::Condvar,
    /// See [`EditorLink::has_no_state`].
    pub(super) stateless: std::sync::atomic::AtomicBool,
}

/// Whether a controller that answered `getState` with `answer`, and wrote `state`, has no state of its own. One that
/// refused or failed may have one.
fn keeps_none(state: Option<&[u8]>, answer: sb::tresult) -> bool {
    state.map_or(answer == sb::kNotImplemented, <[u8]>::is_empty)
}

impl EditorLink {
    fn lock(&self) -> std::sync::MutexGuard<'_, EditorInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The lock, once no call into the plugin is going on without it: for other threads, whose own
    /// calls must not run beside those. The main thread is inside such a call when there is one.
    fn lock_between_calls(&self) -> std::sync::MutexGuard<'_, EditorInner> {
        let mut g = self.lock();
        if !window::on_main_thread() {
            while g.calls > 0 {
                g = self.returned.wait(g).unwrap_or_else(PoisonError::into_inner);
            }
        }
        g
    }

    /// Ends a call counted in `calls`: after the last one, what had to wait for it is done.
    fn call_returned<'a>(&'a self, mut g: std::sync::MutexGuard<'a, EditorInner>) {
        g.calls -= 1;
        if g.calls > 0 {
            return;
        }
        let retired = std::mem::take(&mut g.retired);
        if g.closing {
            // (tears it down now, unless this is also inside a user resize)
            g = self.close_view(g);
        }
        drop(g);
        for w in retired {
            w.close();
        }
        self.returned.notify_all();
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

    /// Opens (or raises) the editor in a host window. `name` is the plugin's own name, for the crash
    /// note: `title` can name a track, which that note may not keep. Main thread only.
    ///
    /// The plugin builds its editor without the lock: it may run a nested event loop meanwhile (a
    /// licence dialog, say) that closes the editor, drops the instance or serves the link.
    pub fn open(&self, name: &str, title: &str) -> Result<(), String> {
        if !window::on_main_thread() {
            return Err("plugin editors must be opened on the main thread".into());
        }
        let mut g = self.lock();
        if g.opening {
            return Err("the editor is still opening".into());
        }
        g.name = name.to_owned();
        if g.window.as_ref().is_some_and(|w| w.is_open()) && !g.closing {
            if let Some(w) = &g.window {
                w.raise();
            }
            return Ok(());
        }
        // A close still pending, or the user closed the window: start over.
        if g.closing || g.window.is_some() {
            g = self.close_view(g);
            // (`opening`: the close may have run an event loop that got here)
            if g.closing || g.opening || g.window.is_some() {
                return Err("the editor is still closing".into());
            }
            if g.close_asked {
                return Err("the editor was closed while it opened".into());
            }
        }
        let controller = g.controller.clone();
        g.opening = true;
        g.calls += 1;
        drop(g);
        let built = self.build(controller.as_ref(), title);
        drop(controller);
        let mut g = self.lock();
        g.opening = false;
        let result = match built {
            Ok((view, frame, win, opened)) => {
                // Closed or dropped while it opened: torn down now, the plugin's calls having returned.
                if !opened || g.controller.is_none() {
                    g.closing = true;
                }
                if g.closing {
                    frame.sizer.set_view(None, false);
                }
                g.view = Some(view);
                g.frame = Some(frame);
                g.window = Some(win);
                if g.closing { Err("the editor was closed while it opened".into()) } else { Ok(()) }
            }
            Err(e) => {
                // There is nothing to close.
                g.closing = false;
                Err(e)
            }
        };
        self.call_returned(g);
        result
    }

    /// Creates the view and attaches it to a new host window, which it shows: of the first type the
    /// view attaches to, in the order `platform_types` gives. Part of `open`, which counts it in `calls`.
    fn build(&self, controller: Option<&ComPtr<sv::IEditController>>, title: &str) -> Result<BuiltEditor, String> {
        let view = EditorLink::create_view(controller);
        {
            let mut g = self.lock();
            g.viewless = view.is_err() && g.controller.is_some();
        }
        let view = view?;
        let platforms = EditorLink::supported_platforms(&view, true)?;
        let mut built = None;
        first_attached(
            &platforms,
            view,
            |p| {
                let v = EditorLink::create_view(controller)?;
                // SAFETY: valid view; `p` is a static NUL-terminated string.
                if unsafe { v.isPlatformTypeSupported(p) } != sb::kResultTrue {
                    return Err("the editor does not support this platform's windows".into());
                }
                Ok(v)
            },
            // Another type to try after this one: a Wayland window without a title bar gives way.
            |view, p| match self.attach(view, p, title, platforms.last().is_some_and(|&l| l != p), &mut built) {
                // Closed or dropped while the plugin refused: no other window for it.
                Attempt::Refused(_) if self.lock().closing => Attempt::Stop("the editor was closed while it opened".into()),
                a => a,
            },
        )?;
        built.ok_or_else(|| "the editor could not attach to its window".into())
    }

    /// Opens a host window of type `platform`, at the size `view` asks for, and attaches `view`
    /// to it. The size is read from each view, since a fresh one may want another.
    /// `fallback`: another window type follows, so a window without a title bar is refused.
    /// The editor goes to `built`. Its last value tells whether the window is still open: the user may
    /// have closed it while `attached` ran (a plugin pumping a nested event loop), and then the view
    /// stays away from resizes.
    fn attach(
        &self,
        view: ComPtr<sb::IPlugView>,
        platform: *const std::ffi::c_char,
        title: &str,
        fallback: bool,
        built: &mut Option<BuiltEditor>,
    ) -> Attempt<ComPtr<sb::IPlugView>> {
        let mut r = sb::ViewRect { left: 0, top: 0, right: 400, bottom: 300 };
        // SAFETY: valid view; `r` is writable. On failure the default size stays.
        unsafe { view.getSize(&mut r) };
        let (w, h) = rect_size(&r);
        let mut win = match host_window(platform, title, w, h, fallback) {
            Ok(win) => win,
            Err(e) => return Attempt::NoWindow(e, view),
        };
        // A view on Wayland can't go in, and opens in a window of its own.
        if let Some(dock) = self.lock().dock.clone() {
            win.dock(&dock);
        }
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
        let opened = sizer.attach_view(view.clone(), resizable);
        // Shows the window; on Wayland, its commit places the view's new subsurface.
        if opened && !self.lock().closing {
            win.raise();
        }
        *built = Some((view, frame, win, opened));
        Attempt::Open
    }

    /// Closes the editor: tears the view down, or, when this thread is inside a call into the plugin
    /// (a plugin running a nested event loop there), takes the view away from resizes now and leaves
    /// `removed` until that call returned: to `call_returned`, or after a user resize to `idle`.
    fn close_view<'a>(&'a self, mut g: std::sync::MutexGuard<'a, EditorInner>) -> std::sync::MutexGuard<'a, EditorInner> {
        if g.calls > 0 || g.frame.as_ref().is_some_and(|f| f.sizer.negotiating_here()) {
            if let Some(f) = &g.frame {
                f.sizer.set_view(None, false);
            }
            if let Some(w) = &g.window {
                w.undock();
            }
            g.closing = true;
            return g;
        }
        self.teardown(g)
    }

    /// Removes the view and closes its host window, without the lock (see `EditorInner::calls`).
    /// Until that is done the editor counts as closing, so nothing opens another one meanwhile.
    fn teardown<'a>(&'a self, mut g: std::sync::MutexGuard<'a, EditorInner>) -> std::sync::MutexGuard<'a, EditorInner> {
        let _activity = g.view.is_some().then(|| note(crate::FORMAT, &g.name, Action::CloseWindow));
        let (view, frame, window) = (g.view.take(), g.frame.take(), g.window.take());
        g.closing = true;
        g.close_asked = false;
        let in_use = g.calls > 0;
        g.calls += 1;
        drop(g);
        // No more user resizes reach the view once it is being removed.
        if let Some(f) = &frame {
            f.sizer.set_view(None, false);
        }
        if let Some(view) = view {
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
        if let Some(f) = &frame {
            f.run_loop.clear();
            #[cfg(target_os = "linux")]
            f.set_wayland(None, (0, 0));
        }
        drop(frame);
        // Unless a call that is still going on uses the window: then it goes once that returned.
        let mut kept = None;
        if let Some(w) = window {
            if in_use {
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

    /// Hands a host-set value to the controller before a state save (`setParamNormalized`,
    /// under the lock like [`EditorLink::save_state`]). No-op once the instance is gone.
    pub fn sync_param(&self, id: u32, n: f64) {
        if !n.is_finite() {
            return;
        }
        let g = self.lock_between_calls();
        if let Some(c) = &g.controller {
            // SAFETY: valid controller (the instance clears it under this lock before it terminates).
            unsafe { c.setParamNormalized(id, n.clamp(0.0, 1.0)) };
        }
    }

    /// The component state plus the controller state, in SoundCraft's container (see
    /// `STATE_MAGIC`). `None` when the component refuses `getState` or the instance is gone.
    pub fn save_state(&self) -> Option<Vec<u8>> {
        let g = self.lock_between_calls();
        self.stateless.store(false, Ordering::Relaxed);
        let component = g.component.as_ref()?;
        let mut answer = sb::kResultOk;
        let comp = Instance::read_state(|s| {
            // SAFETY: valid component (the instance clears it under this lock before it terminates);
            // the stream lives in `read_state` for the whole call.
            answer = unsafe { component.getState(s) };
            answer
        });
        let mut ctrl_answer = sb::kNotImplemented;
        let ctrl = g.controller.as_ref().and_then(|c| {
            Instance::read_state(|s| {
                // SAFETY: valid controller; as above.
                ctrl_answer = unsafe { c.getState(s) };
                ctrl_answer
            })
        });
        self.stateless.store(comp.is_none() && answer == sb::kNotImplemented && keeps_none(ctrl.as_deref(), ctrl_answer), Ordering::Relaxed);
        let ctrl = ctrl.unwrap_or_default();
        let comp = comp?;
        let mut out = Vec::with_capacity(12 + comp.len() + ctrl.len());
        out.extend_from_slice(STATE_MAGIC);
        out.extend_from_slice(&u32::try_from(comp.len()).ok()?.to_le_bytes());
        out.extend_from_slice(&comp);
        out.extend_from_slice(&u32::try_from(ctrl.len()).ok()?.to_le_bytes());
        out.extend_from_slice(&ctrl);
        Some(out)
    }

    /// Whether the last [`Self::save_state`] gave nothing because the plugin keeps no state: its component doesn't
    /// implement `getState`, and its controller has nothing either. Not when it refused or failed.
    pub fn has_no_state(&self) -> bool {
        self.stateless.load(Ordering::Relaxed)
    }

    /// Closes the editor. Main thread only (no-op elsewhere).
    pub fn close(&self) {
        if window::on_main_thread() {
            let mut g = self.lock();
            g.viewless = false;
            g.close_asked = true;
            drop(self.close_view(g));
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

    /// The open editor window's pixels (RGBA, top row first). Main thread only.
    pub fn capture(&self) -> Result<(u32, u32, Vec<u8>), String> {
        self.capture_with(window::capture)
    }

    /// [`EditorLink::capture`], drawing the window's handle with `draw`.
    fn capture_with(&self, draw: impl FnOnce(*mut c_void) -> Result<(u32, u32, Vec<u8>), String>) -> Result<(u32, u32, Vec<u8>), String> {
        if !window::on_main_thread() {
            return Err("plugin windows are captured on the main thread".into());
        }
        let raw = {
            let mut g = self.lock();
            let Some(raw) = g.window.as_ref().filter(|w| !g.closing && w.is_open()).map(window::HostWindow::raw) else {
                return Err("the plugin's window is not open".into());
            };
            g.calls += 1;
            raw
        };
        // Not under the link's lock: drawing the window runs its window procedure and the view's
        // drawing synchronously, and a nested call into the link from there (`close`, `idle`)
        // would wait for ours. Meanwhile a close is deferred and the host window kept
        // (`calls`), so `raw` stays our live window, and the plugin isn't terminated.
        let shot = draw(raw);
        let g = self.lock();
        // Open as `is_open` sees it (a close from the title bar meanwhile only hid the window),
        // with the view attached.
        let open = !g.closing && g.view.is_some() && g.window.as_ref().is_some_and(window::HostWindow::is_open);
        self.call_returned(g);
        if !open {
            return Err("the plugin's window was closed while it was captured".into());
        }
        shot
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
        Some(soundcraft_dsp::Docked { width, height, resizable: g.frame.as_ref().is_some_and(|f| f.sizer.resizable()) && cfg!(windows) })
    }

    /// Offers the docked editor another size: its window settles on one the plugin takes, as for a drag
    /// of a window's border. The plugin is called without the lock.
    pub fn resize_docked(&self, width: u32, height: u32) {
        let raw = {
            let mut g = self.lock();
            let Some(raw) = g.window.as_ref().filter(|w| !g.closing && w.docked().is_some()).map(window::HostWindow::raw) else { return };
            g.calls += 1;
            raw
        };
        window::offer_size(raw, f64::from(width), f64::from(height));
        self.call_returned(self.lock());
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
    ///
    /// The plugin is called without the lock, and may run a nested event loop (a dialog it opens)
    /// that closes the editor, drops the instance or gets here again: the first two wait until this
    /// returns, and a nested `idle` does nothing.
    pub fn idle(&self) {
        if !window::on_main_thread() {
            return;
        }
        {
            let mut g = self.lock();
            if g.idling {
                return;
            }
            g.idling = true;
            g.calls += 1;
        }
        self.deliver_conn();
        self.serve();
        let mut g = self.lock();
        g.idling = false;
        self.call_returned(g);
    }

    /// Serves the open editor, or closes one whose window the user closed. Part of `idle`, which
    /// counts it in `calls`.
    fn serve(&self) {
        let g = self.lock();
        if g.closing || g.window.as_ref().is_some_and(|w| !w.is_open()) {
            drop(self.close_view(g));
            return;
        }
        let frame = g.frame.clone();
        drop(g);
        if let Some(f) = frame {
            f.dispatch();
        }
        #[cfg(target_os = "linux")]
        self.wayland_turn();
    }

    /// A Wayland window's share of `idle`: passes on keys typed in the window (and the repeats of
    /// a held one).
    #[cfg(target_os = "linux")]
    fn wayland_turn(&self) {
        // Taken under the lock, but handed over without it: a key can open a dialog of the plugin's.
        let (keys, view) = {
            let g = self.lock();
            let (Some(win), Some(view)) = (&g.window, g.view.clone().filter(|_| !g.closing)) else { return };
            (win.take_keys(), view)
        };
        for k in keys {
            // (one before it may have closed the editor)
            if self.lock().closing {
                return;
            }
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
    ///
    /// Like `idle` without the lock: what is served runs the plugin's code. One from inside `idle`, or
    /// from inside itself, does nothing.
    pub fn service_window(&self) {
        self.service_window_with(window::service);
    }

    /// [`EditorLink::service_window`], serving the window's handle with `service`.
    fn service_window_with(&self, service: impl FnOnce(*mut c_void)) {
        if !window::on_main_thread() {
            return;
        }
        let raw = {
            let mut g = self.lock();
            let Some(raw) = g.window.as_ref().filter(|_| !g.closing && !g.idling).map(window::HostWindow::raw) else { return };
            g.idling = true;
            g.calls += 1;
            raw
        };
        service(raw);
        let mut g = self.lock();
        g.idling = false;
        self.call_returned(g);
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
        let Some((to_ctrl, to_comp)) = ({
            let mut g = self.lock();
            let conn = if g.delivering { None } else { g.conn.clone() };
            if conn.is_some() {
                g.delivering = true;
                g.calls += 1;
            }
            conn
        }) else {
            return;
        };
        // Not under the lock: `notify` is plugin code, like all that `idle` serves.
        EditorLink::deliver_conn_pair(&to_ctrl, &to_comp);
        let mut g = self.lock();
        g.delivering = false;
        self.call_returned(g);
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
        let g = self.lock_between_calls();
        let c = g.controller.as_ref()?;
        // SAFETY: valid controller.
        let v = unsafe { c.normalizedParamToPlain(id, n.clamp(0.0, 1.0)) };
        v.is_finite().then_some(v)
    }

    /// Plain → normalized through the controller (main thread).
    pub fn to_normalized(&self, id: u32, plain: f64) -> Option<f64> {
        let g = self.lock_between_calls();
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

    /// The instance was dropped on another thread. Whether it must wait for the UI thread to be
    /// terminated: it was made there, or has its editor there. Either way its handles find it gone
    /// from now on, so nothing opens an editor of one that is about to be terminated off the UI thread.
    pub(super) fn leave_for_main(&self, made_on_ui: bool) -> bool {
        let mut g = self.lock();
        let open = g.opening || g.view.is_some() || g.window.is_some();
        let wait = made_on_ui || open;
        g.component = None;
        g.processor = None;
        g.controller = None;
        if wait {
            g.closing = open;
            if let Some(f) = &g.frame {
                f.sizer.revoke();
            }
        }
        wait
    }

    /// The instance was dropped on the main thread. Whether it must wait to be terminated, as the
    /// drop came from inside a call into the plugin. If so, its handles find it gone from now on.
    pub(super) fn leave_until_returned(&self) -> bool {
        // One called under the lock is only found gone once that call returned: marking it now would
        // wait for that.
        let locked = matches!(self.inner.try_lock(), Err(std::sync::TryLockError::WouldBlock));
        locked || (self.busy() && self.leave_for_main(true))
    }

    /// Whether a call into the plugin is still going, so it can't be terminated yet: one counted in
    /// `calls`, this thread negotiating a resize with its view, or one under the lock (the plugin can
    /// run a nested event loop there, and that can get here: waiting for the lock would never end).
    pub(super) fn busy(&self) -> bool {
        let in_use = |g: &EditorInner| g.calls > 0 || g.frame.as_ref().is_some_and(|f| f.sizer.negotiating_here());
        match self.inner.try_lock() {
            Ok(g) => in_use(&g),
            Err(std::sync::TryLockError::Poisoned(g)) => in_use(&g.into_inner()),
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
        // Not under a call into the plugin. (On the main thread such an instance waits: `busy`.)
        let mut g = self.lock_between_calls();
        let mut leaked = false;
        let mut cut_off = None;
        if g.view.is_some() || g.window.is_some() {
            if window::on_main_thread() {
                g = self.teardown(g);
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

/// The plugin runs an event loop of its own (a dialog, say) in a call from the host, which gets back
/// into the editor link. Not on macOS, where a unit test never runs on the main thread.
#[cfg(all(test, not(target_os = "macos")))]
mod nested_tests {
    use super::super::{IConnectionPointTrait, IEditControllerTrait};
    use super::super::{Interface, host::HostContext, tests::create};
    use super::*;
    use std::sync::atomic::AtomicUsize;

    /// What a plugin does in one of its calls: one step of a nested event loop, once.
    #[derive(Default)]
    pub(super) struct Nested(Mutex<Option<Box<dyn FnOnce() + Send>>>);

    impl Nested {
        fn set(&self, f: impl FnOnce() + Send + 'static) {
            *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(Box::new(f));
        }
        fn run(&self) {
            let f = self.0.lock().unwrap_or_else(PoisonError::into_inner).take();
            if let Some(f) = f {
                f();
            }
        }
    }

    /// A plugin view that counts its `removed` calls.
    #[derive(Default)]
    pub(super) struct CountingView {
        pub(super) removed: AtomicUsize,
        in_attached: Nested,
        in_removed: Nested,
        in_check: Nested,
    }

    impl Class for CountingView {
        type Interfaces = (sb::IPlugView,);
    }

    impl IPlugViewTrait for CountingView {
        unsafe fn isPlatformTypeSupported(&self, _t: sb::FIDString) -> sb::tresult {
            sb::kResultTrue
        }
        unsafe fn attached(&self, _p: *mut c_void, _t: sb::FIDString) -> sb::tresult {
            self.in_attached.run();
            sb::kResultOk
        }
        unsafe fn removed(&self) -> sb::tresult {
            self.removed.fetch_add(1, Ordering::Relaxed);
            self.in_removed.run();
            sb::kResultOk
        }
        unsafe fn onWheel(&self, _d: f32) -> sb::tresult {
            sb::kResultFalse
        }
        unsafe fn onKeyDown(&self, _k: sb::char16, _c: i16, _m: i16) -> sb::tresult {
            sb::kResultFalse
        }
        unsafe fn onKeyUp(&self, _k: sb::char16, _c: i16, _m: i16) -> sb::tresult {
            sb::kResultFalse
        }
        unsafe fn getSize(&self, _s: *mut sb::ViewRect) -> sb::tresult {
            sb::kResultOk
        }
        unsafe fn onSize(&self, _s: *mut sb::ViewRect) -> sb::tresult {
            sb::kResultOk
        }
        unsafe fn onFocus(&self, _s: sb::TBool) -> sb::tresult {
            sb::kResultOk
        }
        unsafe fn setFrame(&self, _f: *mut sb::IPlugFrame) -> sb::tresult {
            sb::kResultOk
        }
        unsafe fn canResize(&self) -> sb::tresult {
            sb::kResultFalse
        }
        unsafe fn checkSizeConstraint(&self, _r: *mut sb::ViewRect) -> sb::tresult {
            self.in_check.run();
            sb::kResultOk
        }
    }

    /// Runs `f` on a thread named "main" (editor calls are main-thread only, and the link
    /// checks): `Err` if it doesn't finish in time, rather than hanging the run; a panic in it
    /// (a failed assertion) carries on as this thread's.
    pub(super) fn on_main_within(f: impl FnOnce() + Send + 'static) -> Result<(), &'static str> {
        let (done_tx, done) = std::sync::mpsc::channel();
        let t = std::thread::Builder::new().name("main".into()).spawn(move || {
            let _ui = crate::ffi::claim_test_ui_thread();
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

    /// A plugin object that runs a nested event loop when it gets a message or its timer.
    #[derive(Default)]
    struct Peer {
        nested: Nested,
        got: AtomicUsize,
    }

    #[cfg(windows)]
    impl Class for Peer {
        type Interfaces = (sv::IConnectionPoint,);
    }

    #[cfg(not(windows))]
    impl Class for Peer {
        type Interfaces = (sv::IConnectionPoint, sb::Linux::ITimerHandler);
    }

    #[cfg(not(windows))]
    impl sb::Linux::ITimerHandlerTrait for Peer {
        unsafe fn onTimer(&self) {
            self.nested.run();
        }
    }

    impl IConnectionPointTrait for Peer {
        unsafe fn connect(&self, _other: *mut sv::IConnectionPoint) -> sb::tresult {
            sb::kResultOk
        }
        unsafe fn disconnect(&self, _other: *mut sv::IConnectionPoint) -> sb::tresult {
            sb::kResultOk
        }
        unsafe fn notify(&self, _message: *mut sv::IMessage) -> sb::tresult {
            self.nested.run();
            self.got.fetch_add(1, Ordering::Relaxed);
            sb::kResultOk
        }
    }

    /// A link whose view is attached, with a frame but no window (which the tests that need one
    /// have for real, on Windows).
    fn link_with(view: &ComWrapper<CountingView>) -> Arc<EditorLink> {
        let link = Arc::new(EditorLink::default());
        let sizer = Arc::new(ViewSizer::new(400.0, 300.0));
        sizer.set_view(view.to_com_ptr::<sb::IPlugView>(), true);
        {
            let mut g = link.lock();
            g.view = view.to_com_ptr::<sb::IPlugView>();
            g.frame = Some(ComWrapper::new(PlugFrame::new(std::ptr::null_mut(), sizer)));
        }
        link
    }

    /// Closes the editor, serves the link and drops the instance, as a nested event loop may.
    /// Answers whether the instance waits, and the view's `removed` calls until then.
    fn close_and_drop(link: &EditorLink, view: &CountingView) -> (bool, usize) {
        link.close();
        link.idle();
        link.deliver_conn();
        (link.leave_until_returned() && link.busy(), view.removed.load(Ordering::Relaxed))
    }

    type Found = Arc<Mutex<Option<(bool, usize)>>>;

    fn found(f: &Found) -> Option<(bool, usize)> {
        *f.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The step above, for a plugin object to run.
    fn step(link: &Arc<EditorLink>, view: &ComWrapper<CountingView>) -> (Found, impl FnOnce() + Send + 'static) {
        let seen = Found::default();
        let (link, view, seeing) = (link.clone(), view.clone(), seen.clone());
        (seen, move || {
            let now = close_and_drop(&link, &view);
            *seeing.lock().unwrap_or_else(PoisonError::into_inner) = Some(now);
        })
    }

    /// The editor is gone, its view removed once, and the instance can go.
    fn assert_gone(link: &EditorLink, view: &CountingView) {
        assert!(link.lock().view.is_none() && !link.busy(), "the editor isn't gone");
        link.kill();
        assert_eq!(view.removed.load(Ordering::Relaxed), 1, "the view wasn't removed exactly once");
    }

    /// A message between the plugin's two halves may open a dialog: nothing in there waits for the
    /// delivery, the view goes once it returned, and the messages still arrive one after the other.
    #[test]
    fn a_delivered_message_may_close_and_drop_the_plugin() {
        on_main_within(|| {
            let view = ComWrapper::new(CountingView::default());
            let link = link_with(&view);
            let (to_ctrl, to_comp) = (ComWrapper::new(ConnProxy::default()), ComWrapper::new(ConnProxy::default()));
            let peer = ComWrapper::new(Peer::default());
            let host = ComWrapper::new(HostContext::default());
            let msg = create::<sv::IMessage>(&host, sv::IMessage::IID).expect("IMessage");
            let to = to_ctrl.to_com_ptr::<sv::IConnectionPoint>().expect("proxy");
            let end = peer.to_com_ptr::<sv::IConnectionPoint>().expect("peer");
            // SAFETY: both connection points and the message are valid for the rest of the test.
            unsafe {
                assert_eq!(to.connect(end.as_ptr()), sb::kResultOk);
                assert_eq!(to.notify(msg.as_ptr()), sb::kResultOk);
                assert_eq!(to.notify(msg.as_ptr()), sb::kResultOk);
            }
            link.lock().conn = Some((to_ctrl, to_comp));
            let (seen, nested) = step(&link, &view);
            let (during, receiver) = (Arc::new(AtomicUsize::new(usize::MAX)), peer.clone());
            let counted = during.clone();
            peer.nested.set(move || {
                // One sent meanwhile stays behind the second.
                // SAFETY: as above; the test keeps both.
                unsafe { to.notify(msg.as_ptr()) };
                nested();
                counted.store(receiver.got.load(Ordering::Relaxed), Ordering::Relaxed);
            });
            link.idle();
            assert_eq!(found(&seen), Some((true, 0)), "(the instance waits, views removed meanwhile)");
            assert_eq!(during.load(Ordering::Relaxed), 0, "a nested delivery overtook the first message");
            assert_eq!(peer.got.load(Ordering::Relaxed), 3, "messages were lost");
            // SAFETY: as above.
            unsafe { end.disconnect(std::ptr::null_mut()) };
            assert_gone(&link, &view);
        })
        .unwrap();
    }

    /// The same from a timer of the view.
    #[cfg(not(windows))]
    #[test]
    fn a_timer_may_close_and_drop_the_plugin() {
        on_main_within(|| {
            let view = ComWrapper::new(CountingView::default());
            let link = link_with(&view);
            let peer = ComWrapper::new(Peer::default());
            let frame = link.lock().frame.clone().expect("frame");
            assert!(frame.run_loop.add_timer(peer.to_com_ptr::<sb::Linux::ITimerHandler>().expect("timer"), 1));
            std::thread::sleep(std::time::Duration::from_millis(20));
            let (seen, nested) = step(&link, &view);
            peer.nested.set(nested);
            link.idle();
            assert_eq!(found(&seen), Some((true, 0)), "(the instance waits, views removed meanwhile)");
            assert_gone(&link, &view);
        })
        .unwrap();
    }

    /// The same from the view's own `removed`, which isn't called again.
    #[test]
    fn a_view_being_removed_may_close_and_drop_the_plugin() {
        on_main_within(|| {
            let view = ComWrapper::new(CountingView::default());
            let link = link_with(&view);
            let (seen, nested) = step(&link, &view);
            view.in_removed.set(nested);
            link.close();
            assert_eq!(found(&seen), Some((true, 1)), "(the instance waits, `removed` calls)");
            assert_gone(&link, &view);
        })
        .unwrap();
    }

    /// An edit controller that only makes a view.
    struct ViewMaker {
        view: ComWrapper<CountingView>,
        made: AtomicUsize,
        in_create: Nested,
    }

    impl Class for ViewMaker {
        type Interfaces = (sv::IEditController,);
    }

    impl sb::IPluginBaseTrait for ViewMaker {
        unsafe fn initialize(&self, _c: *mut sb::FUnknown) -> sb::tresult {
            sb::kResultOk
        }
        unsafe fn terminate(&self) -> sb::tresult {
            sb::kResultOk
        }
    }

    impl IEditControllerTrait for ViewMaker {
        unsafe fn setComponentState(&self, _s: *mut sb::IBStream) -> sb::tresult {
            sb::kNotImplemented
        }
        unsafe fn setState(&self, _s: *mut sb::IBStream) -> sb::tresult {
            sb::kNotImplemented
        }
        unsafe fn getState(&self, _s: *mut sb::IBStream) -> sb::tresult {
            sb::kNotImplemented
        }
        unsafe fn getParameterCount(&self) -> sb::int32 {
            0
        }
        unsafe fn getParameterInfo(&self, _i: sb::int32, _info: *mut sv::ParameterInfo) -> sb::tresult {
            sb::kInvalidArgument
        }
        unsafe fn getParamStringByValue(&self, _id: sv::ParamID, _v: sv::ParamValue, _s: *mut sv::String128) -> sb::tresult {
            sb::kNotImplemented
        }
        unsafe fn getParamValueByString(&self, _id: sv::ParamID, _s: *mut sv::TChar, _v: *mut sv::ParamValue) -> sb::tresult {
            sb::kNotImplemented
        }
        unsafe fn normalizedParamToPlain(&self, _id: sv::ParamID, v: sv::ParamValue) -> sv::ParamValue {
            v
        }
        unsafe fn plainParamToNormalized(&self, _id: sv::ParamID, v: sv::ParamValue) -> sv::ParamValue {
            v
        }
        unsafe fn getParamNormalized(&self, _id: sv::ParamID) -> sv::ParamValue {
            0.0
        }
        unsafe fn setParamNormalized(&self, _id: sv::ParamID, _v: sv::ParamValue) -> sb::tresult {
            sb::kResultOk
        }
        unsafe fn setComponentHandler(&self, _h: *mut sv::IComponentHandler) -> sb::tresult {
            sb::kResultOk
        }
        unsafe fn createView(&self, _name: sb::FIDString) -> *mut sb::IPlugView {
            self.made.fetch_add(1, Ordering::Relaxed);
            self.in_create.run();
            self.view.to_com_ptr::<sb::IPlugView>().map_or(std::ptr::null_mut(), ComPtr::into_raw)
        }
    }

    #[test]
    fn a_controller_that_fails_to_give_its_state_is_not_one_without() {
        assert!(keeps_none(None, sb::kNotImplemented) && keeps_none(Some(&[]), sb::kResultOk));
        assert!(!keeps_none(None, sb::kResultFalse) && !keeps_none(None, sb::kInternalError) && !keeps_none(Some(&[1]), sb::kResultOk));
    }

    /// A plugin may show a dialog while its editor opens, whose event loop closes the editor, serves
    /// the link, opens it again and drops the instance. None of it waits, no second view is made, and
    /// one that was attached is removed once, after `open`'s calls returned. (`attached` is only
    /// reached where the test has a display.)
    #[test]
    fn opening_may_close_and_drop_the_plugin() {
        on_main_within(|| {
            for while_attaching in [false, true] {
                let view = ComWrapper::new(CountingView::default());
                let maker = ComWrapper::new(ViewMaker { view: view.clone(), made: AtomicUsize::new(0), in_create: Nested::default() });
                let link = Arc::new(EditorLink::default());
                link.lock().controller = maker.to_com_ptr::<sv::IEditController>();
                let (seen, nested) = step(&link, &view);
                let (again, inner) = (Arc::new(AtomicUsize::new(usize::MAX)), link.clone());
                let opened_again = again.clone();
                let nested = move || {
                    opened_again.store(usize::from(inner.open("plugin", "again").is_ok()), Ordering::Relaxed);
                    nested();
                };
                if while_attaching {
                    view.in_attached.set(nested)
                } else {
                    maker.in_create.set(nested)
                }
                assert!(link.open("plugin", "editor").is_err(), "a closed editor says it opened");
                if !while_attaching || found(&seen).is_some() {
                    assert_eq!(found(&seen), Some((true, 0)), "(the instance waits, views removed meanwhile)");
                    assert_eq!(again.load(Ordering::Relaxed), 0, "a second editor opened inside the first");
                }
                assert_eq!(maker.made.load(Ordering::Relaxed), 1, "views made");
                let removed = view.removed.load(Ordering::Relaxed);
                if while_attaching && found(&seen).is_some() {
                    assert_eq!(removed, 1, "`removed` calls of an attached view");
                } else {
                    assert!(removed <= 1, "the view was removed {removed} times");
                }
                let g = link.lock();
                assert!(g.view.is_none() && g.window.is_none() && !g.closing && !g.opening && g.calls == 0, "the editor isn't gone");
                drop(g);
                link.kill();
                assert_eq!(view.removed.load(Ordering::Relaxed), removed, "removed again");
            }
        })
        .unwrap();
    }

    /// `open` may have to remove the old view first: closed from an event loop inside that, no new one is made.
    #[test]
    fn a_close_while_the_old_editor_goes_is_not_lost() {
        on_main_within(|| {
            for close in [true, false] {
                let view = ComWrapper::new(CountingView::default());
                let maker = ComWrapper::new(ViewMaker { view: view.clone(), made: AtomicUsize::new(0), in_create: Nested::default() });
                let link = link_with(&view);
                {
                    let mut g = link.lock();
                    g.controller = maker.to_com_ptr::<sv::IEditController>();
                    g.closing = true;
                }
                let nested = link.clone();
                view.in_removed.set(move || {
                    if close {
                        nested.close();
                    }
                });
                let opened = link.open("plugin", "editor").is_ok();
                assert!(!(close && opened), "a closed editor says it opened");
                assert_eq!(maker.made.load(Ordering::Relaxed), usize::from(!close), "views made, closed meanwhile {close}");
                link.close();
                link.kill();
            }
        })
        .unwrap();
    }

    /// An instance another thread is letting go of, without an editor, opens none any more: it would
    /// be left behind when the plugin is terminated there.
    #[test]
    fn a_plugin_dropped_on_another_thread_opens_no_editor() {
        on_main_within(|| {
            let view = ComWrapper::new(CountingView::default());
            let maker = ComWrapper::new(ViewMaker { view, made: AtomicUsize::new(0), in_create: Nested::default() });
            let link = Arc::new(EditorLink::default());
            link.lock().controller = maker.to_com_ptr::<sv::IEditController>();
            let other = link.clone();
            let waits = std::thread::spawn(move || other.leave_for_main(false)).join();
            assert!(matches!(waits, Ok(false)), "an instance without an editor waits for the UI thread");
            assert!(link.open("plugin", "editor").is_err(), "a dropped plugin's editor opened");
            assert_eq!(maker.made.load(Ordering::Relaxed), 0, "views made");
        })
        .unwrap();
    }

    /// Closing and dropping while the view negotiates a user resize, which holds no link call of its own.
    #[test]
    fn a_user_resize_may_close_and_drop_the_plugin() {
        on_main_within(|| {
            let view = ComWrapper::new(CountingView::default());
            let link = link_with(&view);
            let sizer = link.lock().frame.as_ref().map(|f| f.sizer.clone()).expect("frame");
            let (seen, nested) = step(&link, &view);
            view.in_check.set(nested);
            sizer.user_resized(500.0, 350.0, |_, _| {});
            assert_eq!(found(&seen), Some((true, 0)), "(the instance waits, views removed meanwhile)");
            assert!(!link.busy(), "the instance still waits after the resize");
            link.kill();
            assert_gone(&link, &view);
        })
        .unwrap();
    }
}

/// The capture's lock handling (Windows: the host window here is a real one, whose visibility
/// the capture checks).
#[cfg(all(test, windows))]
mod capture_tests {
    use super::nested_tests::{CountingView, on_main_within};
    use super::*;
    use windows_sys::Win32::UI::WindowsAndMessaging::IsWindow;

    /// A link with an open editor: `view` attached in a shown host window. (The first
    /// `ShowWindow` of a process may follow how its launcher started it, hidden: shown twice.)
    /// Main thread only.
    fn open_link(view: &ComWrapper<CountingView>) -> Result<Arc<EditorLink>, String> {
        let window = window::HostWindow::new("capture test", 160.0, 100.0)?;
        window.raise();
        window.raise();
        let link = Arc::new(EditorLink::default());
        {
            let mut g = link.lock();
            g.view = Some(view.to_com_ptr::<sb::IPlugView>().ok_or("no view interface")?);
            g.window = Some(window);
        }
        if !link.is_open() {
            return Err("the editor isn't open to start with".into());
        }
        Ok(link)
    }

    fn picture(_raw: *mut c_void) -> Result<(u32, u32, Vec<u8>), String> {
        Ok((1, 1, vec![0; 4]))
    }

    /// A capture draws the window without the link's lock: the view's drawing may run a nested
    /// event loop in which the editor is closed and the link served. Neither waits for the
    /// capture, the view and window outlive the drawing and go once the capture is done, and the
    /// capture says the editor closed rather than handing back its picture.
    #[test]
    fn a_close_from_inside_a_capture_is_finished_after_it() {
        on_main_within(|| {
            let view = ComWrapper::new(CountingView::default());
            let link = open_link(&view).unwrap();
            let host = link.lock().window.as_ref().map(window::HostWindow::raw).unwrap();
            assert!(link.capture_with(picture).is_ok(), "an open editor's picture was refused");
            let shot = link.capture_with(|raw| {
                assert!(link.busy(), "a plugin let go of on another thread would be destroyed while its window is drawn");
                link.close();
                link.idle();
                assert!(!link.is_open(), "a closed editor still reads as open");
                assert_eq!(view.removed.load(Ordering::Relaxed), 0, "the view was removed while it was drawn");
                // SAFETY: `IsWindow` accepts any value.
                assert_ne!(unsafe { IsWindow(raw) }, 0, "the window was destroyed while it was drawn");
                picture(raw)
            });
            assert!(shot.is_err(), "a capture of an editor closed meanwhile returned a picture");
            assert_eq!(view.removed.load(Ordering::Relaxed), 1, "the deferred close never removed the view");
            assert!(link.lock().window.is_none(), "the deferred close never tore the editor down");
            // SAFETY: as above.
            assert_eq!(unsafe { IsWindow(host) }, 0, "the host window outlived the close");
        })
        .unwrap();
    }

    /// The instance dropped from inside a capture (the view's nested event loop while it draws)
    /// waits, with its view and plugin, until the capture is done: the drawing never returns into a
    /// dead plugin. Outside a capture it doesn't wait.
    #[test]
    fn an_instance_dropped_inside_a_capture_goes_after_it() {
        on_main_within(|| {
            let view = ComWrapper::new(CountingView::default());
            let link = open_link(&view).unwrap();
            assert!(!link.leave_until_returned(), "an instance dropped outside a capture was kept");
            let shot = link.capture_with(|raw| {
                assert!(link.leave_until_returned() && link.busy(), "the instance was dropped inside the capture");
                assert_eq!(view.removed.load(Ordering::Relaxed), 0, "the view was removed inside the capture");
                picture(raw)
            });
            assert!(shot.is_err(), "a capture of a dropped plugin returned a picture");
            assert!(!link.busy(), "the instance still waits after the capture");
            link.kill();
            assert_eq!(view.removed.load(Ordering::Relaxed), 1, "the kept instance's view wasn't removed exactly once");
        })
        .unwrap();
    }

    /// Serving the window's messages may close the editor and drop the instance, as a dialog the
    /// plugin opens from a timer lets the app do: neither waits for `idle`, and both come after it.
    #[test]
    fn the_windows_messages_may_close_and_drop_the_plugin() {
        on_main_within(|| {
            let view = ComWrapper::new(CountingView::default());
            let link = open_link(&view).unwrap();
            let host = link.lock().window.as_ref().map(window::HostWindow::raw).unwrap();
            let mut served = false;
            link.service_window_with(|raw| {
                served = true;
                link.close();
                link.idle();
                assert!(link.leave_until_returned(), "the instance was dropped while it was served");
                assert_eq!(view.removed.load(Ordering::Relaxed), 0, "the view was removed while it was served");
                // SAFETY: `IsWindow` accepts any value.
                assert_ne!(unsafe { IsWindow(raw) }, 0, "the window was destroyed while it was served");
            });
            assert!(served, "the open window wasn't served");
            assert_eq!(view.removed.load(Ordering::Relaxed), 1, "the deferred close never removed the view");
            // SAFETY: as above.
            assert_eq!(unsafe { IsWindow(host) }, 0, "the host window outlived the close");
            assert!(!link.busy());
        })
        .unwrap();
    }

    /// The instance dropped off the main thread while a capture draws the editor (closed from
    /// inside the drawing) waits for the capture: the plugin is cut off only after the drawing
    /// returned, and the view and window are torn down once, on the main thread, by the capture's
    /// deferred close, with nothing left for the drop to leak.
    #[test]
    fn an_off_thread_drop_during_a_capture_waits_for_it() {
        use std::sync::mpsc::channel;
        use std::time::Duration;
        on_main_within(|| {
            let view = ComWrapper::new(CountingView::default());
            let link = open_link(&view).unwrap();
            let host = link.lock().window.as_ref().map(window::HostWindow::raw).unwrap();
            let order = Arc::new(Mutex::new(Vec::new()));
            let (entering_tx, entering) = channel();
            let (killed_tx, killed) = channel();
            let mut worker = None;
            // Nothing in the drawing panics: a capture left running would leave a waiting kill
            // blocked for ever. What it saw is checked once the capture is done.
            let mut entered = false;
            let mut killed_early = false;
            let mut attached_while_drawn = false;
            let shot = link.capture_with(|raw| {
                link.close();
                let (dying, log) = (link.clone(), order.clone());
                worker = Some(std::thread::spawn(move || {
                    let _ = entering_tx.send(());
                    let leaked = dying.kill();
                    log.lock().unwrap_or_else(PoisonError::into_inner).push("killed");
                    let _ = killed_tx.send(leaked);
                }));
                // The drop is under way while the window is still drawn...
                entered = entering.recv_timeout(Duration::from_secs(4)).is_ok();
                // ...and given time to finish, which a kill that doesn't wait would.
                killed_early = killed.recv_timeout(Duration::from_millis(250)).is_ok();
                attached_while_drawn = link.lock().view.is_some();
                order.lock().unwrap_or_else(PoisonError::into_inner).push("released");
                picture(raw)
            });
            assert!(entered, "the drop never started while the window was drawn");
            assert!(!killed_early && attached_while_drawn, "the view was taken while it was drawn");
            assert!(shot.is_err(), "a capture of an editor closed meanwhile returned a picture");
            // A kill still waiting once the capture is done (never woken) fails here, not hangs.
            let leaked = killed.recv_timeout(Duration::from_secs(4));
            assert!(leaked.is_ok(), "the drop was never woken after the capture");
            if let Some(w) = worker {
                w.join().expect("drop thread");
            }
            assert_eq!(
                *order.lock().unwrap_or_else(PoisonError::into_inner),
                ["released", "killed"],
                "the off-thread drop didn't wait for the capture"
            );
            assert_eq!(leaked, Ok(false), "the drop leaked an editor the capture had torn down");
            assert_eq!(view.removed.load(Ordering::Relaxed), 1, "the view wasn't removed exactly once");
            // SAFETY: `IsWindow` accepts any value.
            assert_eq!(unsafe { IsWindow(host) }, 0, "the host window outlived the close");
        })
        .unwrap();
    }

    /// A close from the title bar handled inside a capture (a nested event loop), with no `idle`
    /// after it, hides the window: the capture reports the closed editor, as `is_open` does,
    /// rather than its picture.
    #[test]
    fn a_title_bar_close_inside_a_capture_is_reported() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{SendMessageW, WM_CLOSE};
        on_main_within(|| {
            let view = ComWrapper::new(CountingView::default());
            let link = open_link(&view).unwrap();
            let shot = link.capture_with(|raw| {
                // SAFETY: WM_CLOSE to our own live window, on its thread.
                unsafe { SendMessageW(raw, WM_CLOSE, 0, 0) };
                picture(raw)
            });
            assert!(!link.is_open(), "the title-bar close didn't close the editor");
            assert!(shot.is_err(), "a capture of an editor closed meanwhile returned a picture");
            link.close();
        })
        .unwrap();
    }
}
