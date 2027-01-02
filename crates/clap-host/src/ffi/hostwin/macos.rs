use super::sizer::GuiSizer;
use clap_sys::ext::gui::clap_window_handle;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send};
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSFloatingWindowLevel, NSWindow, NSWindowCollectionBehavior, NSWindowDelegate, NSWindowStyleMask,
};
use objc2_foundation::{NSNotification, NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString};
use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

pub const SUPPORTED: bool = true;

/// Whether a mouse button is down. No global mouse state is read on macOS, so this says no, as on
/// Linux: a control grabbed in a plugin's editor is taken as grabbed without the mouse, which
/// counts once it moves (see `soundcraft_dsp::GestureTracker::begin`). A value rescan the plugin
/// asks for before the grab has been through its first `GestureTracker::take` drops it, moved or
/// not, so the rest of that drag isn't recorded; reading the pressed button over the editor, as
/// Windows does, would close that gap.
pub fn mouse_down() -> bool {
    false
}

/// The delegate's state: the sizer, and whether the user closed the window.
struct Ivars {
    sizer: Arc<GuiSizer>,
    closed: Arc<AtomicBool>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and `ResizeDelegate` implements no
    // `Drop` (its ivars, two `Arc`s, are dropped by objc2 when the object is deallocated).
    // No `#[name]`: objc2 then generates a crate- and version-specific name and reuses an
    // already registered class of that name (e.g. a second copy of this crate in the process)
    // instead of panicking, and never collides with the VST3 host's delegate class.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Ivars]
    struct ResizeDelegate;

    // SAFETY: NSObjectProtocol has no safety requirements.
    unsafe impl NSObjectProtocol for ResizeDelegate {}

    // SAFETY: the methods below match the NSWindowDelegate selectors' signatures.
    unsafe impl NSWindowDelegate for ResizeDelegate {
        /// Live user resizes: the window only ever takes a size the plugin accepts.
        #[unsafe(method(windowWillResize:toSize:))]
        fn window_will_resize(&self, sender: &NSWindow, frame_size: NSSize) -> NSSize {
            // Our own reference: the sizer stays alive even if the plugin closes the editor
            // from a nested event loop during this call.
            let sizer = self.ivars().sizer.clone();
            constrained_frame(&sizer, sender, NSRect::new(NSPoint::new(0.0, 0.0), frame_size)).size
        }

        /// The zoom button: zoom to the largest size the plugin accepts within the default
        /// (screen) frame, keeping the window's top edge. An editor that needs more room than
        /// that is not zoomed (the window keeps its frame).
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

        /// Every completed resize (drags, zoom): settles on an adjusted size and tells the
        /// plugin (`set_size`). Resizes the host applies itself are ignored by the sizer.
        #[unsafe(method(windowDidResize:))]
        fn window_did_resize(&self, notification: &NSNotification) {
            let sizer = self.ivars().sizer.clone();
            let Some(window) = notification.object().and_then(|o| o.downcast::<NSWindow>().ok()) else { return };
            settle(&sizer, &window);
        }

        /// The user closed the window (the host's own `close` clears the delegate first).
        /// Tracked here rather than read from `isVisible`, which is also false while the app
        /// is inactive and AppKit has hidden the window (`hidesOnDeactivate`).
        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self, _notification: &NSNotification) {
            self.ivars().closed.store(true, Ordering::Relaxed);
        }
    }
);

/// `frame` with its content size adjusted by the plugin (unchanged when nothing is
/// negotiated); the origin stays.
fn constrained_frame(sizer: &GuiSizer, window: &NSWindow, frame: NSRect) -> NSRect {
    let content = window.contentRectForFrameRect(frame);
    match sizer.constrain(content.size.width, content.size.height) {
        Some((w, h)) => {
            let size = window.frameRectForContentRect(NSRect::new(content.origin, NSSize::new(w, h))).size;
            NSRect::new(frame.origin, size)
        }
        None => frame,
    }
}

/// Settles the window and the plugin on one size, starting from the window's content size.
fn settle(sizer: &GuiSizer, window: &NSWindow) {
    let Some(view) = window.contentView() else { return };
    let size = view.frame().size;
    sizer.user_resized(size.width, size.height, |w, h| window.setContentSize(NSSize::new(w, h)));
}

impl ResizeDelegate {
    fn new(mtm: MainThreadMarker, sizer: Arc<GuiSizer>, closed: Arc<AtomicBool>) -> Retained<ResizeDelegate> {
        let this = ResizeDelegate::alloc(mtm).set_ivars(Ivars { sizer, closed });
        // SAFETY: `init` of NSObject on a freshly allocated instance whose ivars are set.
        unsafe { msg_send![super(this), init] }
    }
}

/// An `NSWindow` (titled, closable, floating above the app's windows) whose content view is
/// the plugin GUI's parent. Holds one retain of the window; main thread only.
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
        let mtm = MainThreadMarker::new().ok_or_else(|| "plugin editors must be opened on the main thread".to_string())?;
        let _app = NSApplication::sharedApplication(mtm);
        let rect = NSRect::new(NSPoint::new(200.0, 200.0), NSSize::new(w, h));
        // Plugin editors are transient windows. In particular they must not be minimizable:
        // minimized NSWindows become persistent thumbnails in the macOS Dock.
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
        if window.contentView().is_none() {
            window.close();
            return Err("the editor window has no view to attach to".into());
        }
        Ok(HostWindow {
            window: Retained::into_raw(window),
            delegate: std::ptr::null_mut(),
            closed: Arc::new(AtomicBool::new(false)),
            aside: AtomicBool::new(false),
        })
    }

    /// The raw window pointer (for resizes).
    pub fn raw(&self) -> *mut c_void {
        self.window.cast()
    }

    /// Routes the window's resizes through `sizer` (an `NSWindowDelegate`). Once per window.
    pub fn set_sizer(&mut self, sizer: &Arc<GuiSizer>) {
        let (Some(mtm), Some(w)) = (MainThreadMarker::new(), self.get()) else { return };
        if !self.delegate.is_null() {
            return;
        }
        let delegate = ResizeDelegate::new(mtm, sizer.clone(), self.closed.clone());
        w.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
        self.delegate = Retained::into_raw(delegate);
    }

    /// Gives the window a resize handle (the plugin said `can_resize`), or takes it away,
    /// keeping the content size.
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
        // transient panel, and the sizer would fight a full-screen size the plugin refuses).
        if resizable {
            w.setCollectionBehavior(w.collectionBehavior() | NSWindowCollectionBehavior::FullScreenNone);
        }
        if let Some(size) = size {
            w.setContentSize(size);
        }
    }

    /// The negotiation of the size the window really has, to run once the editor lock is
    /// released (it calls into the plugin, which may pump a nested event loop). It tells the plugin
    /// only when that size is not the last one the plugin took, and looks for a size it accepts
    /// that fits the window (checking the content size the window ends at). It holds its own retain of the
    /// window and the sizer; `None` when the window or its view is unavailable. Main thread only.
    pub fn settle_later(&self, sizer: &Arc<GuiSizer>) -> Option<Box<dyn FnOnce()>> {
        let window = self.get()?.retain();
        let size = window.contentView()?.frame().size;
        let sizer = Arc::clone(sizer);
        Some(Box::new(move || {
            // The window may be kept on its screen again: the sizer is told the content size it
            // really ended at.
            sizer.settle(size.width, size.height, |w, h| {
                window.setContentSize(NSSize::new(w, h));
                window.contentView().map_or((w, h), |v| (v.frame().size.width, v.frame().size.height))
            });
        }))
    }

    /// The content view (`NSView*`) the plugin adds its view to; null when unavailable.
    pub fn parent(&self) -> *mut c_void {
        self.get().and_then(|w| w.contentView()).map_or(std::ptr::null_mut(), |v| Retained::as_ptr(&v).cast_mut().cast())
    }

    /// The window as the plugin's Cocoa parent.
    pub fn handle(&self) -> clap_window_handle {
        clap_window_handle { cocoa: self.parent() }
    }

    pub fn raise(&self) {
        if let Some(w) = self.get() {
            self.aside.store(false, Ordering::Relaxed);
            w.makeKeyAndOrderFront(None);
        }
    }

    /// Takes the window off screen because the plugin hid its editor: the window stays open (not
    /// closed by the user), and `raise` shows it again. Not `set_aside`: a window set aside for a
    /// question is brought back when that is answered, a hidden one is not.
    pub fn hide(&self) {
        if let Some(w) = self.get() {
            self.aside.store(false, Ordering::Relaxed);
            w.orderOut(None);
        }
    }

    pub fn set_title(&self, title: &str) {
        if let Some(w) = self.get() {
            w.setTitle(&NSString::from_str(title));
        }
    }

    /// The window is open: not closed by the user. (Before the delegate is set, the window's
    /// own visibility.)
    pub fn is_open(&self) -> bool {
        self.get().is_some_and(|w| if self.delegate.is_null() { w.isVisible() } else { !self.closed.load(Ordering::Relaxed) })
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

    /// Only Windows and X11 put one window inside another here.
    pub fn dock(&self, _dock: &soundcraft_dsp::Dock) -> bool {
        false
    }
    pub fn docked(&self) -> Option<(u32, u32)> {
        None
    }
    pub fn undock(&self) {}

    pub fn close(self) {
        if let Some(w) = self.get() {
            w.setDelegate(None);
            w.orderOut(None);
            w.close();
        }
        if MainThreadMarker::new().is_some() {
            // SAFETY: balances the retain taken in `new`; nothing uses the pointer after this.
            if let Some(w) = unsafe { Retained::from_raw(self.window) } {
                // Released when the autorelease pool drains, as the delegate below: `close` may
                // run inside one of this window's delegate calls (from a plugin's nested loop).
                let _ = Retained::autorelease_ptr(w);
            }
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

/// Only a docked window is offered a size this way, and none is docked on this system: the sizer
/// follows the window's own resizes.
pub fn offer_size(_window: *mut c_void, _w: f64, _h: f64) {}

/// Per-frame service (#1447): only Windows starves editor timers/paints while repaints run.
pub fn service(_window: *mut c_void) {}

/// Capturing a host window (`window` from [`HostWindow::raw`]) isn't built on this system yet
/// (see `PluginEditor::capture`).
pub fn capture(_window: *mut c_void) -> Result<(u32, u32, Vec<u8>), String> {
    Err(soundcraft_dsp::CAPTURE_UNSUPPORTED.into())
}

/// Resizes a host window's content (`window` from [`HostWindow::raw`]); main thread only.
pub fn resize(window: *mut c_void, w: f64, h: f64) {
    if MainThreadMarker::new().is_none() {
        return;
    }
    // SAFETY: null or a window the editor link keeps retained while the GUI is embedded.
    if let Some(win) = unsafe { window.cast::<NSWindow>().as_ref() } {
        win.setContentSize(NSSize::new(w, h));
    }
}
