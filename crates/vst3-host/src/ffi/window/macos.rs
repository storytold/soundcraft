use super::sizer::ViewSizer;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSFloatingWindowLevel, NSWindow, NSWindowCollectionBehavior, NSWindowDelegate, NSWindowStyleMask,
};
use objc2_core_foundation::{CFRunLoop, CFRunLoopRunResult, kCFRunLoopDefaultMode};
use objc2_foundation::{NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString};
use std::ffi::{c_char, c_void};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// The delegate's state: the sizer, and whether the user closed the window.
struct Ivars {
    sizer: Arc<ViewSizer>,
    closed: Arc<AtomicBool>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and `ResizeDelegate` implements no
    // `Drop` (its ivars, two `Arc`s, are dropped by objc2 when the object is deallocated).
    // No `#[name]`: objc2 then generates a crate- and version-specific name and reuses an
    // already registered class of that name (e.g. a second copy of this crate in the process)
    // instead of panicking.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Ivars]
    struct ResizeDelegate;

    // SAFETY: NSObjectProtocol has no safety requirements.
    unsafe impl NSObjectProtocol for ResizeDelegate {}

    // SAFETY: the methods below match the NSWindowDelegate selectors' signatures.
    unsafe impl NSWindowDelegate for ResizeDelegate {
        /// Live user resizes: the window only ever takes a size the view accepts.
        #[unsafe(method(windowWillResize:toSize:))]
        fn window_will_resize(&self, sender: &NSWindow, frame_size: NSSize) -> NSSize {
            // Our own reference: the sizer stays alive even if the plugin closes the editor
            // from a nested event loop during this call.
            let sizer = self.ivars().sizer.clone();
            constrained_frame(&sizer, sender, NSRect::new(NSPoint::new(0.0, 0.0), frame_size)).size
        }

        /// The zoom button: zoom to the largest size the view accepts within the default
        /// (screen) frame, keeping the window's top edge. A view that needs more room than that
        /// is not zoomed (the window keeps its frame).
        #[unsafe(method(windowWillUseStandardFrame:defaultFrame:))]
        fn window_standard_frame(&self, window: &NSWindow, default_frame: NSRect) -> NSRect {
            let sizer = self.ivars().sizer.clone();
            let mut frame = constrained_frame(&sizer, window, default_frame);
            if frame.size.width > default_frame.size.width || frame.size.height > default_frame.size.height {
                return window.frame();
            }
            frame.origin.y = default_frame.origin.y + default_frame.size.height - frame.size.height;
            frame
        }

        /// The user closed the window (the host's own `close` clears the delegate first); the
        /// editor link tears it down at its next `idle`. Tracked here rather than read from
        /// `isVisible`, which is also false while the app is inactive and AppKit has hidden the
        /// window (`hidesOnDeactivate`): switching to another app must not close the editors.
        /// No resize reaches the view from now on, even while a call into it is still running
        /// (the removal is then applied once that call returns).
        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self, _notification: &NSNotification) {
            self.ivars().closed.store(true, Ordering::Relaxed);
            drop(self.ivars().sizer.take_view());
        }

        /// Every completed resize (drags, zoom): settles on a constrained size and tells the
        /// view. Resizes the host applies itself are ignored by the sizer.
        #[unsafe(method(windowDidResize:))]
        fn window_did_resize(&self, notification: &NSNotification) {
            let sizer = self.ivars().sizer.clone();
            let Some(window) = notification.object().and_then(|o| o.downcast::<NSWindow>().ok()) else { return };
            let Some(view) = window.contentView() else { return };
            let size = view.frame().size;
            sizer.user_resized(size.width, size.height, |w, h| window.setContentSize(NSSize::new(w, h)));
        }
    }
);

/// `frame` with its content size constrained by the view (unchanged when nothing is
/// negotiated); the origin stays.
fn constrained_frame(sizer: &ViewSizer, window: &NSWindow, frame: NSRect) -> NSRect {
    let content = window.contentRectForFrameRect(frame);
    match sizer.constrain(content.size.width, content.size.height) {
        Some((w, h)) => {
            let size = window.frameRectForContentRect(NSRect::new(content.origin, NSSize::new(w, h))).size;
            NSRect::new(frame.origin, size)
        }
        None => frame,
    }
}

impl ResizeDelegate {
    fn new(mtm: MainThreadMarker, sizer: Arc<ViewSizer>, closed: Arc<AtomicBool>) -> Retained<ResizeDelegate> {
        let this = ResizeDelegate::alloc(mtm).set_ivars(Ivars { sizer, closed });
        // SAFETY: `init` of NSObject on a freshly allocated instance whose ivars are set.
        unsafe { msg_send![super(this), init] }
    }
}

pub const PLATFORM_TYPE: Option<*const c_char> = Some(vst3::Steinberg::kPlatformTypeNSView);

pub fn on_main_thread() -> bool {
    MainThreadMarker::new().is_some()
}

/// An `NSWindow` (titled, closable, floating above the app's windows) whose content view is
/// the plugin view's parent. Holds one retain of the window; main thread only.
pub struct HostWindow {
    window: *mut NSWindow,
    /// The window's delegate (one retain; the window only keeps a weak reference), or null.
    delegate: *mut ResizeDelegate,
    /// Set by the delegate when the user closes the window.
    closed: Arc<AtomicBool>,
    /// Hidden by `set_aside`, to be shown again.
    aside: AtomicBool,
}

// SAFETY: the pointers are only dereferenced on the main thread (every method checks
// `MainThreadMarker`); the struct merely carries the retains between threads' locks.
unsafe impl Send for HostWindow {}

impl HostWindow {
    fn get(&self) -> Option<&NSWindow> {
        MainThreadMarker::new()?;
        // SAFETY: we hold a retain of this window (from `new`) until `close`.
        unsafe { self.window.as_ref() }
    }

    pub fn new(title: &str, w: f64, h: f64) -> Result<HostWindow, String> {
        let mtm = MainThreadMarker::new().ok_or_else(|| "not on the main thread".to_string())?;
        let _app = NSApplication::sharedApplication(mtm);
        let rect = NSRect::new(NSPoint::new(200.0, 200.0), NSSize::new(w, h));
        // Plugin editors are transient windows. In particular they must not be
        // minimizable: minimized NSWindows become persistent thumbnails in the macOS Dock,
        // which made every editor visited in a session look like another running app.
        let style = NSWindowStyleMask::Titled | NSWindowStyleMask::Closable;
        // SAFETY: a freshly allocated window on the main thread; valid rect and style.
        let window =
            unsafe { NSWindow::initWithContentRect_styleMask_backing_defer(NSWindow::alloc(mtm), rect, style, NSBackingStoreType::Buffered, false) };
        // SAFETY: we keep our own retain and release it in `close`, so AppKit must not
        // release the window when the user closes it.
        unsafe { window.setReleasedWhenClosed(false) };
        window.setTitle(&NSString::from_str(title));
        window.setLevel(NSFloatingWindowLevel);
        window.setHidesOnDeactivate(true);
        window.setExcludedFromWindowsMenu(true);
        window.setCollectionBehavior(NSWindowCollectionBehavior::Transient | NSWindowCollectionBehavior::IgnoresCycle);
        window.center();
        Ok(HostWindow {
            window: Retained::into_raw(window),
            delegate: std::ptr::null_mut(),
            closed: Arc::new(AtomicBool::new(false)),
            aside: AtomicBool::new(false),
        })
    }

    /// Routes the window's resizes through `sizer` (an `NSWindowDelegate`). Once per window.
    pub fn set_sizer(&mut self, sizer: &Arc<ViewSizer>) {
        let (Some(mtm), Some(w)) = (MainThreadMarker::new(), self.get()) else { return };
        if !self.delegate.is_null() {
            return;
        }
        let delegate = ResizeDelegate::new(mtm, sizer.clone(), self.closed.clone());
        w.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        self.delegate = Retained::into_raw(delegate);
    }

    /// Gives the window a resize handle (the view said `canResize`), or takes it away.
    pub fn set_resizable(&self, resizable: bool) {
        let Some(w) = self.get() else { return };
        let style = w.styleMask();
        let style = if resizable { style | NSWindowStyleMask::Resizable } else { style & !NSWindowStyleMask::Resizable };
        if style == w.styleMask() {
            return;
        }
        let size = w.contentView().map(|v| v.frame().size);
        w.setStyleMask(style);
        // A resizable window gets a zoom button; keep it out of full screen (the editor is a
        // transient panel, and the sizer would fight a full-screen size the view refuses).
        if resizable {
            w.setCollectionBehavior(w.collectionBehavior() | NSWindowCollectionBehavior::FullScreenNone);
        }
        if let Some(size) = size {
            w.setContentSize(size);
        }
    }

    /// The raw window pointer (for the plug frame's resizes).
    pub fn raw(&self) -> *mut c_void {
        self.window.cast()
    }

    /// The content view (`NSView*`) the plugin view attaches to; null when unavailable.
    pub fn parent(&self) -> *mut c_void {
        self.get().and_then(|w| w.contentView()).map_or(std::ptr::null_mut(), |v| Retained::as_ptr(&v).cast_mut().cast())
    }

    pub fn raise(&self) {
        if let Some(w) = self.get() {
            self.aside.store(false, Ordering::Relaxed);
            w.makeKeyAndOrderFront(None);
        }
    }

    pub fn set_title(&self, title: &str) {
        if let Some(w) = self.get() {
            w.setTitle(&NSString::from_str(title));
        }
    }

    /// The window exists and the user has not closed it (AppKit may have hidden it while the
    /// app is inactive). Before the delegate is set, the window's own visibility.
    pub fn is_open(&self) -> bool {
        self.get().is_some_and(|w| {
            if self.delegate.is_null() { self.aside.load(Ordering::Relaxed) || w.isVisible() } else { !self.closed.load(Ordering::Relaxed) }
        })
    }

    /// Hides the window while SoundCraft asks something, or shows it again without making it key:
    /// it floats above SoundCraft's windows, so it would cover the question. While the app is
    /// inactive AppKit hides it anyway, so it comes back once the app is active.
    pub fn set_aside(&self, aside: bool) {
        let (Some(mtm), Some(w)) = (MainThreadMarker::new(), self.get()) else { return };
        if aside && w.isVisible() {
            self.aside.store(true, Ordering::Relaxed);
            w.orderOut(None);
        } else if !aside && self.aside.load(Ordering::Relaxed) && NSApplication::sharedApplication(mtm).isActive() {
            self.aside.store(false, Ordering::Relaxed);
            w.orderFront(None);
        }
    }

    pub fn close(self) {
        if let Some(w) = self.get() {
            w.setDelegate(None);
            w.orderOut(None);
            w.close();
        }
        if MainThreadMarker::new().is_some() {
            // SAFETY: balances the retain taken in `new`; nothing uses the pointer after this.
            drop(unsafe { Retained::from_raw(self.window) });
            // SAFETY: null, or balances the retain taken in `set_sizer`; the window no longer
            // refers to it (delegate cleared above).
            if let Some(d) = unsafe { Retained::from_raw(self.delegate) } {
                // Released when the event loop's autorelease pool drains, not now: `close` may
                // run inside one of the delegate's own methods (a plugin pumping a nested loop).
                let _ = Retained::autorelease_ptr(d);
            }
        }
    }
}

/// Per-frame service (#1447): only Windows starves editor timers/paints while repaints run.
pub fn service(_window: *mut c_void) {}

/// Resizes a host window's content (`window` from [`HostWindow::raw`]); main thread only.
pub fn resize(window: *mut c_void, w: f64, h: f64) {
    if MainThreadMarker::new().is_none() {
        return;
    }
    // SAFETY: null or a window the editor link keeps retained while the frame is attached.
    if let Some(win) = unsafe { window.cast::<NSWindow>().as_ref() } {
        win.setContentSize(NSSize::new(w, h));
    }
}

/// What the system says this process has used so far.
fn usage() -> Option<libc::rusage_info_v4> {
    // SAFETY: a plain C struct of integers, for which all zeros is a value.
    let mut usage: libc::rusage_info_v4 = unsafe { std::mem::zeroed() };
    // SAFETY: `usage` is writable and of the type that `RUSAGE_INFO_V4` names.
    let failed = unsafe { libc::proc_pid_rusage(libc::getpid(), libc::RUSAGE_INFO_V4, (&raw mut usage).cast()) };
    (failed == 0).then_some(usage)
}

/// How many bytes this process has read from disks, on any thread. What the system still had in memory isn't counted.
pub fn reads_of_process() -> Option<u64> {
    usage().map(|usage| usage.ri_diskio_bytesread)
}

/// How many bytes of memory this process takes up now.
pub fn memory_of_process() -> Option<u64> {
    usage().map(|usage| usage.ri_phys_footprint)
}

/// The longest [`run_main_loop`] goes on to a next piece of work.
const RUN_FOR: std::time::Duration = std::time::Duration::from_millis(2);

/// Whether this is the main thread, and nothing runs its loop: in a program without a window.
pub fn main_loop_stands_still() -> bool {
    on_main_thread() && CFRunLoop::main().is_some_and(|main| main.current_mode().is_none())
}

/// Runs what waits for the main thread's run loop. Only where nothing else does: the app's own events come through
/// it, and one handled here would be inside of whatever called this.
pub fn run_main_loop() {
    if !main_loop_stands_still() {
        return;
    }
    // SAFETY: a constant of the system.
    let mode = unsafe { kCFRunLoopDefaultMode };
    let started = std::time::Instant::now();
    while CFRunLoop::run_in_mode(mode, 0.0, true) == CFRunLoopRunResult::HandledSource && started.elapsed() < RUN_FOR {}
}

/// Capturing a host window (`window` from [`HostWindow::raw`]) isn't built on this system yet
/// (see `PluginEditor::capture`).
pub fn capture(_window: *mut c_void) -> Result<(u32, u32, Vec<u8>), String> {
    Err(soundcraft_dsp::CAPTURE_UNSUPPORTED.into())
}
