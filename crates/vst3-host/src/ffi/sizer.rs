use super::{AtomicBool, AtomicU32, AtomicU64, ComPtr, IPlugViewTrait, Mutex, Ordering, PoisonError, sb};

// ---- editor resizes --------------------------------------------------------------------------

/// Width and height of a view rect, clamped to a sane window size.
pub(super) fn rect_size(r: &sb::ViewRect) -> (f64, f64) {
    let w = r.right.saturating_sub(r.left).clamp(1, 16_384);
    let h = r.bottom.saturating_sub(r.top).clamp(1, 16_384);
    (f64::from(w), f64::from(h))
}

/// A view rect of `w`×`h` at the origin (non-finite or out-of-range sizes are clamped).
fn size_rect(w: f64, h: f64) -> sb::ViewRect {
    let px = |v: f64| if v.is_finite() { v.round().clamp(1.0, 16_384.0) as i32 } else { 1 };
    sb::ViewRect { left: 0, top: 0, right: px(w), bottom: px(h) }
}

type ViewSlot = Option<ComPtr<sb::IPlugView>>;

/// Negotiates user resizes of a host window with its plugin view (VST3: the host asks
/// `checkSizeConstraint`, sizes the window to the answer, then calls `onSize`).
///
/// Shared by the plug frame (plugin-initiated `resizeView`) and the platform window's resize
/// handling (an `NSWindowDelegate` on macOS, the window procedure on Windows). Everything runs on
/// the main thread; the view lock only guards against the instance clearing the view from another
/// thread while a resize calls into it. Loops are cut in two places: while the host applies a
/// size (a plugin `resizeView`, or a user resize being constrained and handed to `onSize`), the
/// window notifications this causes are ignored rather than negotiated again (`applying`), and a
/// `resizeView` from inside another one is refused (`plugin_resizing`).
pub(crate) struct ViewSizer {
    view: Mutex<ViewSlot>,
    /// The thread inside a call into the view under `view`'s lock (see `with_view`).
    holder: Mutex<Option<std::thread::ThreadId>>,
    /// A view change requested re-entrantly by the holder thread, applied when its call returns.
    pending: Mutex<Option<ViewSlot>>,
    /// The attached view (identity only, never dereferenced): the one allowed to `resizeView`.
    attached: std::sync::atomic::AtomicPtr<sb::IPlugView>,
    /// The view said `canResize`: user resizes are negotiated (the window has a resize handle).
    resizable: AtomicBool,
    /// Nesting depth of resizes being applied by the host.
    applying: AtomicU32,
    /// A plugin `resizeView` is in progress.
    plugin_resizing: AtomicBool,
    /// A user resize is being negotiated with the view (`constrain`, `user_resized`).
    negotiating: AtomicBool,
    /// The size last given to the view (`width << 32 | height`), to skip repeated `onSize`.
    last: AtomicU64,
}

/// Ends an "applying" section of a [`ViewSizer`] when dropped.
pub(crate) struct Applying<'a>(&'a AtomicU32);

impl Drop for Applying<'_> {
    fn drop(&mut self) {
        // Paired with the increment in `ViewSizer::applying`: never below zero.
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Ends a plugin `resizeView` or a user resize negotiation of a [`ViewSizer`] when dropped.
pub(crate) struct Flag<'a>(&'a AtomicBool);

impl Drop for Flag<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

impl ViewSizer {
    pub fn new(w: f64, h: f64) -> ViewSizer {
        let s = ViewSizer {
            view: Mutex::new(None),
            holder: Mutex::new(None),
            pending: Mutex::new(None),
            attached: std::sync::atomic::AtomicPtr::new(std::ptr::null_mut()),
            resizable: AtomicBool::new(false),
            applying: AtomicU32::new(0),
            plugin_resizing: AtomicBool::new(false),
            negotiating: AtomicBool::new(false),
            last: AtomicU64::new(0),
        };
        s.set_last(w, h);
        s
    }

    fn holder(&self) -> std::sync::MutexGuard<'_, Option<std::thread::ThreadId>> {
        self.holder.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn pending(&self) -> std::sync::MutexGuard<'_, Option<ViewSlot>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs `f` on the view under its lock (`None` without a view). A view change requested from
    /// inside `f` on this thread (a plugin pumping a nested event loop that closes the editor) is
    /// deferred until `f` returns instead of deadlocking on the lock.
    fn with_view<R>(&self, f: impl FnOnce(&ComPtr<sb::IPlugView>) -> R) -> Option<R> {
        let mut g = self.view.lock().unwrap_or_else(PoisonError::into_inner);
        let outer = self.holder().replace(std::thread::current().id());
        let out = g.as_ref().map(f);
        *self.holder() = outer;
        // Inside `holding`, the change waits for that to return.
        if outer.is_none()
            && let Some(v) = self.pending().take()
        {
            *g = v;
        }
        out
    }

    /// Runs `f`, a call into the view outside `with_view` (a plugin `resizeView` sizing the window
    /// and calling `onSize`), the same way: under the view's lock, so an instance dropped on
    /// another thread waits for it to return before the plugin terminates; and a view change
    /// requested from inside it on this thread is deferred until it returns, with the editor link
    /// deferring its teardown meanwhile.
    pub(super) fn holding<R>(&self, f: impl FnOnce() -> R) -> R {
        if self.negotiating_here() {
            // Already inside a call holding the lock on this thread (which applies any change).
            return f();
        }
        let mut g = self.view.lock().unwrap_or_else(PoisonError::into_inner);
        *self.holder() = Some(std::thread::current().id());
        let out = f();
        *self.holder() = None;
        if let Some(v) = self.pending().take() {
            *g = v;
        }
        out
    }

    /// Whether the view was replaced (the editor closed, or closed and reopened) from inside the
    /// call running under `with_view`: the view that call holds is then stale, and may already
    /// be `removed`.
    #[cfg(any(target_os = "macos", windows, test))]
    fn view_replaced(&self) -> bool {
        self.pending().is_some()
    }

    /// Replaces the view, or defers that when this thread is inside `with_view` (see there).
    /// Returns the previous view when it was replaced right away.
    fn replace_view(&self, view: ViewSlot) -> ViewSlot {
        self.attached.store(view.as_ref().map_or(std::ptr::null_mut(), |v| v.as_ptr()), Ordering::Relaxed);
        if *self.holder() == Some(std::thread::current().id()) {
            *self.pending() = Some(view);
            return None;
        }
        let mut g = self.view.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::replace(&mut *g, view)
    }

    /// Names the view about to be attached: from now on it may `resizeView` (plugins often do
    /// from `attached`), before it is handed over with [`ViewSizer::set_view`].
    pub fn expect_view(&self, view: &ComPtr<sb::IPlugView>) {
        self.attached.store(view.as_ptr(), Ordering::Relaxed);
    }

    pub(super) fn attached(&self) -> *mut sb::IPlugView {
        self.attached.load(Ordering::Relaxed)
    }

    /// Hands the attached view over (or takes it away again: `None`).
    pub fn set_view(&self, view: ViewSlot, resizable: bool) {
        self.resizable.store(resizable && view.is_some(), Ordering::Relaxed);
        drop(self.replace_view(view));
    }

    /// Hands over the view named by [`ViewSizer::expect_view`] once it attached, unless the
    /// editor was closed meanwhile (the user closing the window while `attached` ran): then the
    /// view stays away from resizes and `false` says so.
    pub fn attach_view(&self, view: ComPtr<sb::IPlugView>, resizable: bool) -> bool {
        if self.attached() != view.as_ptr() {
            return false;
        }
        self.set_view(Some(view), resizable);
        true
    }

    /// Stops resizes reaching the view without waiting for a call into it to return: no more
    /// user resizes are negotiated and no `resizeView` is accepted. The view's reference stays
    /// until [`ViewSizer::take_view`].
    pub fn revoke(&self) {
        self.resizable.store(false, Ordering::Relaxed);
        self.attached.store(std::ptr::null_mut(), Ordering::Relaxed);
    }

    /// Takes the view away (stops negotiating) and hands its reference to the caller (`None`
    /// when the removal had to be deferred, see `with_view`).
    pub fn take_view(&self) -> ViewSlot {
        self.revoke();
        self.replace_view(None)
    }

    /// Whether this thread is inside a call into the view negotiating a resize (`with_view` or
    /// `holding`).
    pub(super) fn negotiating_here(&self) -> bool {
        *self.holder() == Some(std::thread::current().id())
    }

    pub fn resizable(&self) -> bool {
        self.resizable.load(Ordering::Relaxed)
    }

    /// Marks a host-applied resize; window notifications are ignored until the guard drops.
    pub fn applying(&self) -> Applying<'_> {
        self.applying.fetch_add(1, Ordering::Relaxed);
        Applying(&self.applying)
    }

    fn is_applying(&self) -> bool {
        self.applying.load(Ordering::Relaxed) > 0
    }

    /// Starts a plugin `resizeView`; `None` while one is already in progress. The guard is made
    /// only when this call took the flag: a refused request must not clear the flag the running
    /// one holds (dropping a guard clears it).
    pub(super) fn plugin_resize(&self) -> Option<Flag<'_>> {
        if self.plugin_resizing.swap(true, Ordering::Relaxed) { None } else { Some(Flag(&self.plugin_resizing)) }
    }

    /// Marks a user resize being negotiated with the view until the guard drops (never nested:
    /// `constrain` and `user_resized` return early while the host applies a resize).
    fn negotiate(&self) -> Flag<'_> {
        self.negotiating.store(true, Ordering::Relaxed);
        Flag(&self.negotiating)
    }

    /// Whether a user resize is being negotiated with the view: a `resizeView` from inside it
    /// (a plugin pumping a nested event loop in `checkSizeConstraint`) is refused, since the
    /// window is about to take the negotiated size instead. Not while the view takes the size
    /// in `onSize`: a resize it asks for there is its correction of that size.
    pub(super) fn user_negotiating(&self) -> bool {
        self.negotiating.load(Ordering::Relaxed)
    }

    pub(super) fn set_last(&self, w: f64, h: f64) {
        let r = size_rect(w, h);
        self.last.store((u64::from(r.right as u32) << 32) | u64::from(r.bottom as u32), Ordering::Relaxed);
    }

    /// The size last given to the view.
    pub(super) fn last(&self) -> (f64, f64) {
        let v = self.last.load(Ordering::Relaxed);
        (f64::from((v >> 32) as u32), f64::from(v as u32))
    }

    /// The size the view accepts instead of `w`×`h` (`checkSizeConstraint`), or `None` when no
    /// resize should be negotiated (the view can't resize, is gone, or a resize is being applied).
    pub fn constrain(&self, w: f64, h: f64) -> Option<(f64, f64)> {
        if !self.resizable() || self.is_applying() {
            return None;
        }
        let _guard = self.applying();
        let _negotiating = self.negotiate();
        self.with_view(|view| constrain_view(view, w, h))
    }

    /// The window's content was resized to `w`×`h` by the user (or the window manager): settles
    /// on the view's constrained size, makes the window follow it through `set_window` when it
    /// differs, and tells the view with `onSize`. A size the view refuses there puts the window
    /// back to the size the view last took (`set_window` again). Ignored while the host applies a
    /// resize itself.
    // Called by the macOS and Windows host windows only (and the tests).
    #[cfg(any(target_os = "macos", windows, test))]
    pub fn user_resized(&self, w: f64, h: f64, mut set_window: impl FnMut(f64, f64)) {
        if !self.resizable() || self.is_applying() {
            return;
        }
        let _guard = self.applying();
        let negotiating = self.negotiate();
        self.with_view(|view| {
            let (cw, ch) = constrain_view(view, w, h);
            // `checkSizeConstraint` may pump a nested event loop that closes the editor: the
            // view is removed (or replaced), so nothing more goes to it, and the window is left
            // to the close.
            if self.view_replaced() {
                return;
            }
            let want = size_rect(w, h);
            let mut r = size_rect(cw, ch);
            if (r.right, r.bottom) != (want.right, want.bottom) {
                set_window(cw, ch);
                // Resizing the window runs its procedure synchronously, which may close the
                // editor too.
                if self.view_replaced() {
                    return;
                }
            }
            if self.last() == (cw, ch) {
                return;
            }
            // The negotiation is over: a `resizeView` from inside `onSize` is the plugin
            // correcting its size to the one it was just given, and is served.
            drop(negotiating);
            let before = self.last();
            // The size is remembered only once the view took it: a refused size is offered again.
            // SAFETY: valid, attached view (the editor link takes it away before `removed`,
            // deferred to here when that happens inside this call); main thread; `r` is a
            // writable local rect.
            if unsafe { view.onSize(&mut r) } == sb::kResultOk {
                // A size the plugin set itself from inside `onSize` stays the view's size.
                if self.last() == before {
                    self.set_last(cw, ch);
                }
                return;
            }
            // Refused: the window goes back to the size the view last took, as for a plugin
            // resize, since the end of a drag may bring no further notification. An editor closed
            // from inside `onSize` leaves its window to the close.
            if !self.view_replaced() {
                let (pw, ph) = self.last();
                set_window(pw, ph);
            }
        });
    }
}

/// `checkSizeConstraint` for a proposed `w`×`h`: the plugin adjusts the rect in place to a size it
/// supports. A plugin that doesn't implement it leaves the rect alone (the proposal stands).
fn constrain_view(view: &ComPtr<sb::IPlugView>, w: f64, h: f64) -> (f64, f64) {
    let mut r = size_rect(w, h);
    // SAFETY: valid view; `r` is a writable local rect.
    unsafe { view.checkSizeConstraint(&mut r) };
    rect_size(&r)
}

/// The window rect while the user drags `edge` (a Windows `WMSZ_*` value): moves only the dragged
/// edges so the outer size becomes `w`×`h`. Pure, so it's testable on every platform.
#[cfg(any(windows, test))]
pub(super) fn sizing_rect(edge: usize, (left, top, right, bottom): (i32, i32, i32, i32), (w, h): (i32, i32)) -> (i32, i32, i32, i32) {
    // WMSZ_LEFT = 1, WMSZ_TOP = 3, WMSZ_TOPLEFT = 4, WMSZ_TOPRIGHT = 5, WMSZ_BOTTOMLEFT = 7.
    let (l, r) = if matches!(edge, 1 | 4 | 7) { (right.saturating_sub(w), right) } else { (left, left.saturating_add(w)) };
    let (t, b) = if matches!(edge, 3..=5) { (bottom.saturating_sub(h), bottom) } else { (top, top.saturating_add(h)) };
    (l, t, r, b)
}

#[cfg(test)]
mod tests {
    use super::super::editor::{EditorLink, PlugFrame};
    use super::super::{Class, ComWrapper, IPlugFrameTrait, c_void};
    use super::*;
    use std::sync::Arc;

    /// A plugin view that accepts 200..=800 × 100..=600 and records what the host tells it. With
    /// `nested`, it calls back into the sizer from `onSize`, the way a plugin calling
    /// `resizeView` from `onSize` makes the window notify the host again.
    struct SizedView {
        sizes: Mutex<Vec<(i32, i32)>>,
        nested: Mutex<Option<Arc<ViewSizer>>>,
        /// Closes the editor (takes the view away) from inside `onSize`, once.
        close_inside: Mutex<Option<Arc<ViewSizer>>>,
        /// Closes the editor from inside `checkSizeConstraint`, once, reopening it with the view
        /// given (none: it stays closed).
        close_in_check: Mutex<Option<(Arc<ViewSizer>, Option<ComPtr<sb::IPlugView>>)>>,
        /// Re-requests its size through this frame from inside `onSize` (as `view`, `retries`
        /// times, from the outermost `onSize` only), recording what the host answered.
        frame: Mutex<Option<(ComPtr<sb::IPlugFrame>, usize)>>,
        retries: std::sync::atomic::AtomicUsize,
        answers: Mutex<Vec<sb::tresult>>,
        /// How many `onSize` calls are running (nested ones included).
        depth: std::sync::atomic::AtomicUsize,
        /// Closes this editor link from inside `checkSizeConstraint`, once (the user closing the
        /// editor while the plugin pumps a nested event loop there).
        close_link: Mutex<Option<Arc<EditorLink>>>,
        /// `removed` calls, in all and as `checkSizeConstraint` returns.
        removed: std::sync::atomic::AtomicUsize,
        removed_in_check: std::sync::atomic::AtomicUsize,
        /// The same from inside `onSize`.
        close_link_in_size: Mutex<Option<Arc<EditorLink>>>,
        removed_in_size: std::sync::atomic::AtomicUsize,
        /// What `onSize` answers.
        size_answer: std::sync::atomic::AtomicI32,
        /// Requests 333×222 through this frame from inside `checkSizeConstraint` (as `view`),
        /// once, recording the answer in `answers`.
        resize_in_check: Mutex<Option<(ComPtr<sb::IPlugFrame>, usize)>>,
        /// Runs from inside `checkSizeConstraint`, once (a nested event loop's work).
        in_check: Mutex<Option<Box<dyn FnOnce() + Send>>>,
        /// The same from inside `onSize`.
        in_size: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    }

    impl SizedView {
        fn new() -> SizedView {
            SizedView {
                sizes: Mutex::new(Vec::new()),
                nested: Mutex::new(None),
                close_inside: Mutex::new(None),
                close_in_check: Mutex::new(None),
                frame: Mutex::new(None),
                retries: std::sync::atomic::AtomicUsize::new(1),
                answers: Mutex::new(Vec::new()),
                depth: std::sync::atomic::AtomicUsize::new(0),
                close_link: Mutex::new(None),
                removed: std::sync::atomic::AtomicUsize::new(0),
                removed_in_check: std::sync::atomic::AtomicUsize::new(0),
                close_link_in_size: Mutex::new(None),
                removed_in_size: std::sync::atomic::AtomicUsize::new(usize::MAX),
                size_answer: std::sync::atomic::AtomicI32::new(sb::kResultOk),
                resize_in_check: Mutex::new(None),
                in_check: Mutex::new(None),
                in_size: Mutex::new(None),
            }
        }
    }

    impl Class for SizedView {
        type Interfaces = (sb::IPlugView,);
    }

    impl IPlugViewTrait for SizedView {
        unsafe fn isPlatformTypeSupported(&self, _t: sb::FIDString) -> sb::tresult {
            sb::kResultTrue
        }
        unsafe fn attached(&self, _p: *mut c_void, _t: sb::FIDString) -> sb::tresult {
            sb::kResultOk
        }
        unsafe fn removed(&self) -> sb::tresult {
            self.removed.fetch_add(1, Ordering::Relaxed);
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
        unsafe fn onSize(&self, s: *mut sb::ViewRect) -> sb::tresult {
            // SAFETY: the host passes a valid rect.
            let r = unsafe { &*s };
            self.sizes.lock().unwrap().push((r.right - r.left, r.bottom - r.top));
            let work = self.in_size.lock().unwrap().take();
            if let Some(work) = work {
                work();
            }
            if let Some(sizer) = self.nested.lock().unwrap().clone() {
                sizer.user_resized(999.0, 999.0, |_, _| panic!("a nested notification is not negotiated"));
            }
            if let Some(sizer) = self.close_inside.lock().unwrap().take() {
                sizer.set_view(None, false);
            }
            let link = self.close_link_in_size.lock().unwrap().take();
            if let Some(link) = link {
                link.close();
                self.removed_in_size.store(self.removed.load(Ordering::Relaxed), Ordering::Relaxed);
            }
            let outermost = self.depth.fetch_add(1, Ordering::Relaxed) == 0;
            let frame = self.frame.lock().unwrap().clone();
            if let Some((f, me)) = frame.filter(|_| outermost) {
                for _ in 0..self.retries.load(Ordering::Relaxed) {
                    let mut r = sb::ViewRect { left: 0, top: 0, right: 333, bottom: 222 };
                    // SAFETY: our own frame, called with this view and a valid rect.
                    let answer = unsafe { f.resizeView(me as *mut sb::IPlugView, &mut r) };
                    self.answers.lock().unwrap().push(answer);
                }
            }
            self.depth.fetch_sub(1, Ordering::Relaxed);
            self.size_answer.load(Ordering::Relaxed)
        }
        unsafe fn onFocus(&self, _s: sb::TBool) -> sb::tresult {
            sb::kResultOk
        }
        unsafe fn setFrame(&self, _f: *mut sb::IPlugFrame) -> sb::tresult {
            sb::kResultOk
        }
        unsafe fn canResize(&self) -> sb::tresult {
            sb::kResultTrue
        }
        unsafe fn checkSizeConstraint(&self, r: *mut sb::ViewRect) -> sb::tresult {
            let close = self.close_in_check.lock().unwrap().take();
            if let Some((sizer, reopen)) = close {
                sizer.set_view(None, false);
                if reopen.is_some() {
                    sizer.set_view(reopen, true);
                }
            }
            let link = self.close_link.lock().unwrap().take();
            if let Some(link) = link {
                link.close();
            }
            self.removed_in_check.store(self.removed.load(Ordering::Relaxed), Ordering::Relaxed);
            let resize = self.resize_in_check.lock().unwrap().take();
            if let Some((f, me)) = resize {
                let mut r = sb::ViewRect { left: 0, top: 0, right: 333, bottom: 222 };
                // SAFETY: our own frame, called with this view and a valid rect.
                let answer = unsafe { f.resizeView(me as *mut sb::IPlugView, &mut r) };
                self.answers.lock().unwrap().push(answer);
            }
            let work = self.in_check.lock().unwrap().take();
            if let Some(work) = work {
                work();
            }
            // SAFETY: the host passes a valid, writable rect.
            let r = unsafe { &mut *r };
            r.right = r.left + (r.right - r.left).clamp(200, 800);
            r.bottom = r.top + (r.bottom - r.top).clamp(100, 600);
            sb::kResultTrue
        }
    }

    #[test]
    fn user_resizes_are_negotiated_with_the_view_without_loops() {
        let fake = ComWrapper::new(SizedView::new());
        let view = fake.to_com_ptr::<sb::IPlugView>().unwrap();
        let sizer = Arc::new(ViewSizer::new(320.0, 240.0));
        // Not resizable (yet): nothing is negotiated and the view isn't told.
        sizer.set_view(Some(view.clone()), false);
        assert_eq!(sizer.constrain(500.0, 400.0), None);
        sizer.user_resized(500.0, 400.0, |_, _| panic!("not resizable"));
        assert!(fake.sizes.lock().unwrap().is_empty());

        sizer.set_view(Some(view), true);
        assert_eq!(sizer.constrain(500.0, 400.0), Some((500.0, 400.0)));
        assert_eq!(sizer.constrain(50.0, 5000.0), Some((200.0, 600.0)), "checkSizeConstraint adjusts the drag");
        // A size the view refuses: the window is set back to the constrained size, then `onSize`.
        let mut set = None;
        sizer.user_resized(1000.0, 50.0, |w, h| set = Some((w, h)));
        assert_eq!(set, Some((800.0, 100.0)));
        assert_eq!(*fake.sizes.lock().unwrap(), vec![(800, 100)]);
        // An accepted size leaves the window alone; the same size again is not repeated.
        sizer.user_resized(640.0, 480.0, |_, _| panic!("accepted as is"));
        sizer.user_resized(640.0, 480.0, |_, _| panic!("accepted as is"));
        assert_eq!(*fake.sizes.lock().unwrap(), vec![(800, 100), (640, 480)]);

        // Notifications caused by a resize the host applies (a plugin `resizeView`) are ignored…
        {
            let _applying = sizer.applying();
            assert_eq!(sizer.constrain(300.0, 300.0), None);
            sizer.user_resized(300.0, 300.0, |_, _| panic!("ignored while applying"));
            sizer.set_last(300.0, 300.0);
        }
        assert_eq!(fake.sizes.lock().unwrap().len(), 2);
        // …and the plugin's new size is remembered: the window notification for it is a no-op.
        sizer.user_resized(300.0, 300.0, |_, _| panic!("accepted as is"));
        assert_eq!(fake.sizes.lock().unwrap().len(), 2);

        // A view that resizes itself from `onSize` doesn't start a loop (or deadlock).
        *fake.nested.lock().unwrap() = Some(sizer.clone());
        sizer.user_resized(400.0, 400.0, |_, _| panic!("accepted as is"));
        assert_eq!(fake.sizes.lock().unwrap().last(), Some(&(400, 400)));
        assert_eq!(fake.sizes.lock().unwrap().len(), 3, "the nested notification was not negotiated");
        *fake.nested.lock().unwrap() = None;

        // Closing the editor from inside `onSize` (a plugin pumping a nested event loop) neither
        // deadlocks nor leaves the view reachable: the removal is applied when the call returns.
        *fake.close_inside.lock().unwrap() = Some(sizer.clone());
        sizer.user_resized(450.0, 450.0, |_, _| panic!("accepted as is"));
        assert_eq!(fake.sizes.lock().unwrap().len(), 4);
        assert!(!sizer.resizable());
        assert!(sizer.view.lock().unwrap().is_none(), "removed once onSize returned");
        assert!(sizer.attached().is_null());
        sizer.set_view(fake.to_com_ptr::<sb::IPlugView>(), true);

        // Once the view is taken away (editor closing), nothing reaches it any more.
        assert!(sizer.take_view().is_some());
        assert_eq!(sizer.constrain(500.0, 500.0), None);
        sizer.user_resized(500.0, 500.0, |_, _| panic!("no view"));
        assert_eq!(fake.sizes.lock().unwrap().len(), 4);
    }

    #[test]
    fn plugin_resizes_come_from_the_attached_view_and_do_not_recurse() {
        let fake = ComWrapper::new(SizedView::new());
        let view = fake.to_com_ptr::<sb::IPlugView>().unwrap();
        let other = ComWrapper::new(SizedView::new());
        let other = other.to_com_ptr::<sb::IPlugView>().unwrap();
        let sizer = Arc::new(ViewSizer::new(320.0, 240.0));
        // No window (null): only the negotiation runs.
        let frame = ComWrapper::new(PlugFrame::new(std::ptr::null_mut(), sizer.clone()));
        let f = frame.to_com_ptr::<sb::IPlugFrame>().unwrap();
        let mut r = sb::ViewRect { left: 0, top: 0, right: 500, bottom: 400 };
        // SAFETY: calls through our own implementation with valid pointers (or null, handled).
        unsafe {
            assert_eq!(f.resizeView(view.as_ptr(), &mut r), sb::kInvalidArgument, "nothing attached yet");
            sizer.expect_view(&view);
            assert_eq!(f.resizeView(other.as_ptr(), &mut r), sb::kInvalidArgument, "not the attached view");
            assert_eq!(f.resizeView(std::ptr::null_mut(), &mut r), sb::kInvalidArgument);
            assert_eq!(f.resizeView(view.as_ptr(), std::ptr::null_mut()), sb::kInvalidArgument);
            // The attached view resizes; asking again from inside its `onSize` is refused instead
            // of recursing.
            *fake.frame.lock().unwrap() = Some((f.clone(), view.as_ptr() as usize));
            assert_eq!(f.resizeView(view.as_ptr(), &mut r), sb::kResultOk);
            assert_eq!(*fake.sizes.lock().unwrap(), vec![(500, 400)]);
            assert_eq!(*fake.answers.lock().unwrap(), vec![sb::kResultFalse]);
            assert_eq!(sizer.last(), (500.0, 400.0));
            *fake.frame.lock().unwrap() = None;
            // The guard is released: the next request goes through.
            let mut r = sb::ViewRect { left: 0, top: 0, right: 640, bottom: 480 };
            assert_eq!(f.resizeView(view.as_ptr(), &mut r), sb::kResultOk);
            assert_eq!(sizer.last(), (640.0, 480.0));
            // Detached: refused again.
            sizer.set_view(None, false);
            assert_eq!(f.resizeView(view.as_ptr(), &mut r), sb::kInvalidArgument);
        }
    }

    /// A view removed while `checkSizeConstraint` runs gets no `onSize` afterwards, and the window
    /// is left alone; the same when the editor is reopened inside the call.
    #[test]
    fn a_close_during_check_size_constraint_stops_the_resize() {
        let fake = ComWrapper::new(SizedView::new());
        let view = fake.to_com_ptr::<sb::IPlugView>().unwrap();
        for reopen in [None, Some(view.clone())] {
            let sizer = Arc::new(ViewSizer::new(320.0, 240.0));
            sizer.set_view(Some(view.clone()), true);
            *fake.close_in_check.lock().unwrap() = Some((sizer.clone(), reopen.clone()));
            // Outside the view's range, so both the window and `onSize` would follow.
            sizer.user_resized(1000.0, 50.0, |_, _| panic!("the window of a closed editor is not resized"));
            assert!(fake.sizes.lock().unwrap().is_empty(), "onSize reached a view removed during checkSizeConstraint");
            assert_eq!(sizer.last(), (320.0, 240.0), "the abandoned size is not remembered");
            assert_eq!(sizer.view.lock().unwrap().is_some(), reopen.is_some(), "the close (and reopen) took effect");
        }
        // Without a close, the same view is told its constrained size.
        let sizer = Arc::new(ViewSizer::new(320.0, 240.0));
        sizer.set_view(Some(view), true);
        sizer.user_resized(1000.0, 50.0, |_, _| {});
        assert_eq!(*fake.sizes.lock().unwrap(), vec![(800, 100)]);
    }

    /// A `set_window` that closes the editor (the window procedure running a close the resize
    /// caused) leaves the removed view without an `onSize`.
    #[test]
    fn a_close_while_the_window_follows_stops_the_resize() {
        let fake = ComWrapper::new(SizedView::new());
        let view = fake.to_com_ptr::<sb::IPlugView>().unwrap();
        let sizer = Arc::new(ViewSizer::new(320.0, 240.0));
        sizer.set_view(Some(view), true);
        let mut followed = false;
        // Outside the view's range, so the window follows the constrained size.
        sizer.user_resized(1000.0, 50.0, |_, _| {
            followed = true;
            sizer.set_view(None, false);
        });
        assert!(followed);
        assert!(fake.sizes.lock().unwrap().is_empty(), "onSize reached a view removed while the window followed");
        assert!(sizer.view.lock().unwrap().is_none(), "the close took effect");
    }

    /// The editor closed from inside `checkSizeConstraint` is not `removed` under that call: the
    /// link reads as closed at once and tears the view down at its next `idle`.
    // Not on macOS: there the link's main-thread check is the process's real main thread, which
    // a unit test never runs on (libtest's harness owns it), so `close` and `idle` would return
    // at once. The deferral is the same code on every platform; the sizer tests run everywhere.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_close_during_check_size_constraint_waits_for_it_to_return() {
        // Editor calls are main-thread only, and the link checks.
        std::thread::Builder::new()
            .name("main".into())
            .spawn(|| {
                let _ui = crate::ffi::claim_test_ui_thread();
                let fake = ComWrapper::new(SizedView::new());
                let view = fake.to_com_ptr::<sb::IPlugView>().unwrap();
                let link = Arc::new(EditorLink::default());
                let sizer = Arc::new(ViewSizer::new(320.0, 240.0));
                sizer.set_view(Some(view.clone()), true);
                {
                    let mut g = link.inner.lock().unwrap();
                    g.view = Some(view);
                    // No window (null): only the negotiation and the link run.
                    g.frame = Some(ComWrapper::new(PlugFrame::new(std::ptr::null_mut(), sizer.clone())));
                }
                *fake.close_link.lock().unwrap() = Some(link.clone());
                sizer.user_resized(500.0, 400.0, |_, _| panic!("accepted as is"));
                assert_eq!(fake.removed_in_check.load(Ordering::Relaxed), 0, "the view was removed under checkSizeConstraint");
                assert!(fake.sizes.lock().unwrap().is_empty(), "onSize reached a closed editor");
                assert!(!link.is_open(), "a closed editor still reads as open");
                link.idle();
                assert_eq!(fake.removed.load(Ordering::Relaxed), 1, "the deferred close never removed the view");
                link.idle();
                assert_eq!(fake.removed.load(Ordering::Relaxed), 1, "the view was removed twice");
            })
            .expect("spawn")
            .join()
            .expect("test thread");
    }

    /// The editor closed from inside the `onSize` of a plugin `resizeView` is not torn down under
    /// that call (its frame and window would go while the plugin still runs in them): the link
    /// reads as closed and tears the view down at its next `idle`.
    // Not on macOS: see `a_close_during_check_size_constraint_waits_for_it_to_return`.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_close_during_a_plugin_resize_waits_for_it_to_return() {
        std::thread::Builder::new()
            .name("main".into())
            .spawn(|| {
                let _ui = crate::ffi::claim_test_ui_thread();
                let fake = ComWrapper::new(SizedView::new());
                let view = fake.to_com_ptr::<sb::IPlugView>().unwrap();
                let link = Arc::new(EditorLink::default());
                let sizer = Arc::new(ViewSizer::new(320.0, 240.0));
                // No window (null): only the negotiation and the link run.
                let frame = ComWrapper::new(PlugFrame::new(std::ptr::null_mut(), sizer.clone()));
                let f = frame.to_com_ptr::<sb::IPlugFrame>().unwrap();
                sizer.set_view(Some(view.clone()), true);
                {
                    let mut g = link.inner.lock().unwrap();
                    g.view = Some(view.clone());
                    g.frame = Some(frame);
                }
                *fake.close_link_in_size.lock().unwrap() = Some(link.clone());
                let mut r = sb::ViewRect { left: 0, top: 0, right: 500, bottom: 400 };
                // SAFETY: our own frame, called with the attached view and a valid rect.
                unsafe { f.resizeView(view.as_ptr(), &mut r) };
                assert_eq!(fake.removed_in_size.load(Ordering::Relaxed), 0, "the view was removed under onSize");
                assert!(!link.is_open(), "a closed editor still reads as open");
                link.idle();
                assert_eq!(fake.removed.load(Ordering::Relaxed), 1, "the deferred close never removed the view");
            })
            .expect("spawn")
            .join()
            .expect("test thread");
    }

    /// The user closing the window (Windows only hides it until the link's next `idle`) takes the
    /// view away from resizes at once: a plugin `resizeView`, even one whose window resize ran
    /// that close, gets no `onSize` for the closed editor.
    #[cfg(windows)]
    #[test]
    fn a_user_closed_window_takes_the_view_away() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{SendMessageW, WM_CLOSE};
        // Windows are created on the app's registered UI thread, which this test thread stands in for.
        std::thread::Builder::new()
            .name("main".into())
            .spawn(|| {
                let _ui = crate::ffi::claim_test_ui_thread();
                let fake = ComWrapper::new(SizedView::new());
                let view = fake.to_com_ptr::<sb::IPlugView>().unwrap();
                let mut win = super::super::window::HostWindow::new("close test", 320.0, 240.0).expect("host window");
                let sizer = Arc::new(ViewSizer::new(320.0, 240.0));
                win.set_sizer(&sizer);
                let frame = ComWrapper::new(PlugFrame::new(win.raw(), sizer.clone()));
                let f = frame.to_com_ptr::<sb::IPlugFrame>().unwrap();
                sizer.set_view(Some(view.clone()), true);
                win.raise();
                assert!(win.is_open(), "the window is open before it is closed");
                // SAFETY: a live window of this thread.
                unsafe { SendMessageW(win.raw().cast(), WM_CLOSE, 0, 0) };
                assert!(!win.is_open(), "the close closed the window");
                assert!(!sizer.resizable(), "a closed editor still negotiates resizes");
                let mut r = sb::ViewRect { left: 0, top: 0, right: 500, bottom: 400 };
                // SAFETY: our own frame, called with the view and a valid rect.
                assert_ne!(unsafe { f.resizeView(view.as_ptr(), &mut r) }, sb::kResultOk);
                assert!(fake.sizes.lock().unwrap().is_empty(), "onSize reached the closed editor");
                win.close();
            })
            .expect("spawn")
            .join()
            .expect("test thread");
    }

    /// A plugin `resizeView` whose `onSize` refuses the size puts the window back at the full
    /// bounds it had before the request, rather than restoring only the size at a corrected position.
    #[cfg(windows)]
    #[test]
    fn a_plugin_resize_the_view_refuses_puts_the_window_back() {
        use windows_sys::Win32::Foundation::RECT;
        use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetClientRect, GetWindowRect, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos};
        // Windows are created on the app's registered UI thread, which this test thread stands in for.
        std::thread::Builder::new()
            .name("main".into())
            .spawn(|| {
                let _ui = crate::ffi::claim_test_ui_thread();
                let client = |h: *mut c_void| {
                    let mut c = RECT { left: 0, top: 0, right: 0, bottom: 0 };
                    // SAFETY: a live window of this thread; `c` is writable.
                    unsafe { GetClientRect(h.cast(), &mut c) };
                    (c.right, c.bottom)
                };
                let fake = ComWrapper::new(SizedView::new());
                let view = fake.to_com_ptr::<sb::IPlugView>().unwrap();
                let mut win = super::super::window::HostWindow::new("refuse test", 320.0, 240.0).expect("host window");
                let sizer = Arc::new(ViewSizer::new(320.0, 240.0));
                win.set_sizer(&sizer);
                let frame = ComWrapper::new(PlugFrame::new(win.raw(), sizer.clone()));
                let f = frame.to_com_ptr::<sb::IPlugFrame>().unwrap();
                sizer.set_view(Some(view.clone()), true);
                assert_eq!(client(win.raw()), (320, 240));
                let hwnd = win.raw().cast();
                // SAFETY: `hwnd` is a live window of this thread.
                let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
                // SAFETY: zero is a valid bit pattern for this plain Win32 struct before `cbSize` is set.
                let mut info: MONITORINFO = unsafe { std::mem::zeroed() };
                info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
                // SAFETY: `monitor` is valid for this window and `info` is valid, writable memory.
                assert_ne!(unsafe { GetMonitorInfoW(monitor, &mut info) }, 0);
                let work = info.rcWork;
                let mut before = RECT::default();
                // SAFETY: a live window of this thread; `before` is valid, writable memory.
                assert_ne!(unsafe { GetWindowRect(hwnd, &mut before) }, 0);
                let (width, height) = (before.right - before.left, before.bottom - before.top);
                let (x, y) = (work.right - width, work.bottom - height);
                // SAFETY: a live window of this thread; only its position changes.
                assert_ne!(unsafe { SetWindowPos(hwnd, std::ptr::null_mut(), x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE) }, 0);
                // SAFETY: as above.
                assert_ne!(unsafe { GetWindowRect(hwnd, &mut before) }, 0);
                assert_eq!((before.left, before.top, before.right, before.bottom), (x, y, x + width, y + height));
                fake.size_answer.store(sb::kResultFalse, Ordering::Relaxed);
                let mut r = sb::ViewRect { left: 0, top: 0, right: 640, bottom: 480 };
                // SAFETY: our own frame, called with the attached view and a valid rect.
                assert_ne!(unsafe { f.resizeView(view.as_ptr(), &mut r) }, sb::kResultOk);
                assert_eq!(*fake.sizes.lock().unwrap(), vec![(640, 480)], "the view was asked");
                assert_eq!(client(win.raw()), (320, 240), "the window kept a size the view refused");
                let mut after = RECT::default();
                // SAFETY: as above.
                assert_ne!(unsafe { GetWindowRect(hwnd, &mut after) }, 0);
                assert_eq!(
                    (after.left, after.top, after.right, after.bottom),
                    (before.left, before.top, before.right, before.bottom),
                    "a refused resize left the window moved"
                );
                // An accepted size still gets its position correction once the view has taken it.
                fake.size_answer.store(sb::kResultOk, Ordering::Relaxed);
                // SAFETY: as above.
                assert_eq!(unsafe { f.resizeView(view.as_ptr(), &mut r) }, sb::kResultOk);
                assert_eq!(client(win.raw()), (640, 480));
                // SAFETY: as above.
                assert_ne!(unsafe { GetWindowRect(hwnd, &mut after) }, 0);
                assert!(
                    after.left >= work.left && after.top >= work.top && after.right <= work.right && after.bottom <= work.bottom,
                    "an accepted resize was not corrected back inside the work area"
                );
                win.close();
            })
            .expect("spawn")
            .join()
            .expect("test thread");
    }

    /// A refused nested `resizeView` must leave the outer one's guard in place: every further
    /// request from inside the same `onSize` is refused too, not just the first.
    #[test]
    fn every_nested_plugin_resize_is_refused_while_one_is_in_progress() {
        let fake = ComWrapper::new(SizedView::new());
        let view = fake.to_com_ptr::<sb::IPlugView>().unwrap();
        let sizer = Arc::new(ViewSizer::new(320.0, 240.0));
        let frame = ComWrapper::new(PlugFrame::new(std::ptr::null_mut(), sizer.clone()));
        let f = frame.to_com_ptr::<sb::IPlugFrame>().unwrap();
        sizer.expect_view(&view);
        *fake.frame.lock().unwrap() = Some((f.clone(), view.as_ptr() as usize));
        fake.retries.store(3, Ordering::Relaxed);
        let mut r = sb::ViewRect { left: 0, top: 0, right: 500, bottom: 400 };
        // SAFETY: calls through our own implementation with valid pointers.
        assert_eq!(unsafe { f.resizeView(view.as_ptr(), &mut r) }, sb::kResultOk);
        assert_eq!(*fake.answers.lock().unwrap(), vec![sb::kResultFalse; 3], "each nested request is refused");
        assert_eq!(fake.sizes.lock().unwrap().len(), 1, "only the outer resize reached onSize");
        // Once the outer resize returns, the next request goes through.
        *fake.frame.lock().unwrap() = None;
        // SAFETY: as above.
        assert_eq!(unsafe { f.resizeView(view.as_ptr(), &mut r) }, sb::kResultOk);
        assert_eq!(fake.sizes.lock().unwrap().len(), 2);
    }

    /// A plugin `resizeView` from inside `checkSizeConstraint` (a nested event loop) is refused:
    /// the window takes the negotiated size next, and the view is told only that one.
    #[test]
    fn a_plugin_resize_during_a_user_resize_is_refused() {
        let fake = ComWrapper::new(SizedView::new());
        let view = fake.to_com_ptr::<sb::IPlugView>().unwrap();
        let sizer = Arc::new(ViewSizer::new(320.0, 240.0));
        // No window (null): only the negotiation runs.
        let frame = ComWrapper::new(PlugFrame::new(std::ptr::null_mut(), sizer.clone()));
        let f = frame.to_com_ptr::<sb::IPlugFrame>().unwrap();
        sizer.set_view(Some(view.clone()), true);
        *fake.resize_in_check.lock().unwrap() = Some((f.clone(), view.as_ptr() as usize));
        sizer.user_resized(500.0, 400.0, |_, _| panic!("accepted as is"));
        assert_eq!(*fake.answers.lock().unwrap(), vec![sb::kResultFalse], "the nested resizeView was accepted");
        assert_eq!(*fake.sizes.lock().unwrap(), vec![(500, 400)], "the view was told a size the window does not have");
        assert_eq!(sizer.last(), (500.0, 400.0));
        // Outside a user resize, the same request goes through.
        let mut r = sb::ViewRect { left: 0, top: 0, right: 333, bottom: 222 };
        // SAFETY: our own frame, called with the attached view and a valid rect.
        assert_eq!(unsafe { f.resizeView(view.as_ptr(), &mut r) }, sb::kResultOk);
    }

    /// A plugin `resizeView` from inside the `onSize` of a user resize (the view correcting the
    /// size it was just given) is served, and its size is the one the view keeps.
    #[test]
    fn a_plugin_resize_from_on_size_of_a_user_resize_is_served() {
        let fake = ComWrapper::new(SizedView::new());
        let view = fake.to_com_ptr::<sb::IPlugView>().unwrap();
        let sizer = Arc::new(ViewSizer::new(320.0, 240.0));
        // No window (null): only the negotiation runs.
        let frame = ComWrapper::new(PlugFrame::new(std::ptr::null_mut(), sizer.clone()));
        let f = frame.to_com_ptr::<sb::IPlugFrame>().unwrap();
        sizer.set_view(Some(view.clone()), true);
        *fake.frame.lock().unwrap() = Some((f.clone(), view.as_ptr() as usize));
        sizer.user_resized(500.0, 400.0, |_, _| panic!("accepted as is"));
        assert_eq!(*fake.answers.lock().unwrap(), vec![sb::kResultOk], "the view's own resize was refused");
        assert_eq!(*fake.sizes.lock().unwrap(), vec![(500, 400), (333, 222)]);
        assert_eq!(sizer.last(), (333.0, 222.0), "the size the view corrected to is the one it keeps");
    }

    /// A size the view refuses in `onSize` is not remembered as given, and the window goes back at
    /// once to the size the view last took (the end of a drag may bring no further notification);
    /// the next notification of the refused size is offered again.
    #[test]
    fn a_size_refused_in_on_size_is_offered_again() {
        let fake = ComWrapper::new(SizedView::new());
        let view = fake.to_com_ptr::<sb::IPlugView>().unwrap();
        let sizer = Arc::new(ViewSizer::new(640.0, 480.0));
        sizer.set_view(Some(view), true);
        fake.size_answer.store(sb::kResultFalse, Ordering::Relaxed);
        let mut set = Vec::new();
        sizer.user_resized(320.0, 240.0, |w, h| set.push((w, h)));
        assert_eq!(sizer.last(), (640.0, 480.0), "a refused size was remembered");
        assert_eq!(set, vec![(640.0, 480.0)], "the window kept a size the view refused");
        // A drag `checkSizeConstraint` adjusts and `onSize` then refuses: the window follows the
        // adjusted size, then goes back.
        set.clear();
        sizer.user_resized(1000.0, 50.0, |w, h| set.push((w, h)));
        assert_eq!(set, vec![(800.0, 100.0), (640.0, 480.0)]);
        fake.size_answer.store(sb::kResultOk, Ordering::Relaxed);
        sizer.user_resized(320.0, 240.0, |_, _| panic!("accepted as is"));
        assert_eq!(*fake.sizes.lock().unwrap(), vec![(320, 240), (800, 100), (320, 240)], "the refused size was not offered again");
        assert_eq!(sizer.last(), (320.0, 240.0));

        // An editor closed from inside the refusing `onSize` leaves its window to the close.
        fake.size_answer.store(sb::kResultFalse, Ordering::Relaxed);
        *fake.close_inside.lock().unwrap() = Some(sizer.clone());
        sizer.user_resized(500.0, 400.0, |_, _| panic!("the window of a closed editor is not resized"));
        assert!(sizer.view.lock().unwrap().is_none(), "the close took effect");
    }

    /// A view whose editor was closed while it attached (the window taken away from resizes) is
    /// not handed over; one that attached undisturbed is.
    #[test]
    fn a_view_closed_while_attaching_is_not_handed_over() {
        let fake = ComWrapper::new(SizedView::new());
        let view = fake.to_com_ptr::<sb::IPlugView>().unwrap();
        let sizer = ViewSizer::new(320.0, 240.0);
        sizer.expect_view(&view);
        // The user closes the window during `attached`.
        drop(sizer.take_view());
        assert!(!sizer.attach_view(view.clone(), true));
        assert!(sizer.attached().is_null() && !sizer.resizable(), "the closed editor was handed over");
        assert!(sizer.view.lock().unwrap().is_none());
        sizer.expect_view(&view);
        assert!(sizer.attach_view(view.clone(), true));
        assert_eq!(sizer.attached(), view.as_ptr());
        assert!(sizer.resizable());
    }

    /// An instance dropped off the main thread while a user resize runs in the view, whose
    /// nested event loop calls into the editor link, finishes without either thread waiting on
    /// the other for ever.
    #[test]
    fn an_off_thread_drop_during_a_user_resize_does_not_deadlock() {
        use std::sync::mpsc::channel;
        use std::time::Duration;
        let (done_tx, done) = channel::<&str>();
        let (link_tx, link_rx) = channel::<Arc<EditorLink>>();
        let (killing_tx, killing) = channel::<()>();
        let resize_done = done_tx.clone();
        // Editor calls are main-thread only, and the link checks: the resize runs on "main".
        std::thread::Builder::new()
            .name("main".into())
            .spawn(move || {
                let _ui = crate::ffi::claim_test_ui_thread();
                let fake = ComWrapper::new(SizedView::new());
                let view = fake.to_com_ptr::<sb::IPlugView>().unwrap();
                let link = Arc::new(EditorLink::default());
                let sizer = Arc::new(ViewSizer::new(320.0, 240.0));
                sizer.set_view(Some(view.clone()), true);
                {
                    let mut g = link.inner.lock().unwrap();
                    g.view = Some(view);
                    // No window (null): only the negotiation and the link run.
                    g.frame = Some(ComWrapper::new(PlugFrame::new(std::ptr::null_mut(), sizer.clone())));
                }
                let nested = link.clone();
                *fake.in_check.lock().unwrap() = Some(Box::new(move || {
                    link_tx.send(nested.clone()).unwrap();
                    killing.recv().unwrap();
                    // Gives the drop time to take the link's lock and reach the view's.
                    std::thread::sleep(Duration::from_millis(200));
                    let _ = nested.is_open();
                }));
                sizer.user_resized(500.0, 400.0, |_, _| {});
                resize_done.send("resize").unwrap();
            })
            .expect("spawn");
        std::thread::spawn(move || {
            let link = link_rx.recv().unwrap();
            killing_tx.send(()).unwrap();
            link.kill();
            done_tx.send("drop").unwrap();
        });
        let mut finished: Vec<&str> = (0..2).filter_map(|_| done.recv_timeout(Duration::from_secs(10)).ok()).collect();
        finished.sort_unstable();
        assert_eq!(finished, vec!["drop", "resize"], "the drop and the resize deadlocked");
    }

    /// A size the view refuses in the `onSize` of its own `resizeView` is answered as refused and
    /// not remembered: a user resize to it later still reaches `onSize`.
    #[test]
    fn a_size_refused_in_a_plugin_resize_is_offered_again() {
        let fake = ComWrapper::new(SizedView::new());
        let view = fake.to_com_ptr::<sb::IPlugView>().unwrap();
        let sizer = Arc::new(ViewSizer::new(320.0, 240.0));
        // No window (null): only the negotiation runs.
        let frame = ComWrapper::new(PlugFrame::new(std::ptr::null_mut(), sizer.clone()));
        let f = frame.to_com_ptr::<sb::IPlugFrame>().unwrap();
        sizer.set_view(Some(view.clone()), true);
        fake.size_answer.store(sb::kResultFalse, Ordering::Relaxed);
        let mut r = sb::ViewRect { left: 0, top: 0, right: 640, bottom: 480 };
        // SAFETY: our own frame, called with the attached view and a valid rect.
        assert_ne!(unsafe { f.resizeView(view.as_ptr(), &mut r) }, sb::kResultOk, "a size onSize refused was answered as applied");
        assert_eq!(sizer.last(), (320.0, 240.0), "a refused size was remembered");
        fake.size_answer.store(sb::kResultOk, Ordering::Relaxed);
        sizer.user_resized(640.0, 480.0, |_, _| panic!("accepted as is"));
        assert_eq!(*fake.sizes.lock().unwrap(), vec![(640, 480), (640, 480)], "the refused size was not offered again");
    }

    /// An instance dropped off the main thread while the view runs the `onSize` of its own
    /// `resizeView` waits for that call to return before the plugin can terminate.
    #[test]
    fn an_off_thread_drop_waits_for_a_plugin_resize_to_return() {
        use std::sync::atomic::AtomicBool;
        use std::sync::mpsc::channel;
        use std::time::Duration;
        let dropped = Arc::new(AtomicBool::new(false));
        let (link_tx, link_rx) = channel::<Arc<EditorLink>>();
        let (killing_tx, killing) = channel::<()>();
        let (done_tx, done) = channel::<bool>();
        let seen = dropped.clone();
        std::thread::Builder::new()
            .name("main".into())
            .spawn(move || {
                let _ui = crate::ffi::claim_test_ui_thread();
                let fake = ComWrapper::new(SizedView::new());
                let view = fake.to_com_ptr::<sb::IPlugView>().unwrap();
                let link = Arc::new(EditorLink::default());
                let sizer = Arc::new(ViewSizer::new(320.0, 240.0));
                // No window (null): only the negotiation and the link run.
                let frame = ComWrapper::new(PlugFrame::new(std::ptr::null_mut(), sizer.clone()));
                let f = frame.to_com_ptr::<sb::IPlugFrame>().unwrap();
                sizer.set_view(Some(view.clone()), true);
                {
                    let mut g = link.inner.lock().unwrap();
                    g.view = Some(view.clone());
                    g.frame = Some(frame);
                }
                let (in_size_tx, in_size) = channel::<bool>();
                *fake.in_size.lock().unwrap() = Some(Box::new(move || {
                    link_tx.send(link).unwrap();
                    killing.recv().unwrap();
                    // Gives the drop time to finish, were it not waiting for this call.
                    std::thread::sleep(Duration::from_millis(200));
                    in_size_tx.send(seen.load(Ordering::SeqCst)).unwrap();
                }));
                let mut r = sb::ViewRect { left: 0, top: 0, right: 500, bottom: 400 };
                // SAFETY: our own frame, called with the attached view and a valid rect.
                unsafe { f.resizeView(view.as_ptr(), &mut r) };
                done_tx.send(in_size.recv().unwrap()).unwrap();
            })
            .expect("spawn");
        let worker = std::thread::spawn(move || {
            let link = link_rx.recv().unwrap();
            killing_tx.send(()).unwrap();
            link.kill();
            dropped.store(true, Ordering::SeqCst);
        });
        let dropped_during_on_size = done.recv_timeout(Duration::from_secs(10)).expect("the resize finished");
        worker.join().expect("drop thread");
        assert!(!dropped_during_on_size, "the drop finished while onSize still ran");
    }

    /// A Wayland window standing in for one on a compositor: counts its commits, and keeps its
    /// size while `fail` is set (as when no new buffer could be made).
    #[cfg(target_os = "linux")]
    #[derive(Default)]
    struct TestWindow {
        fail: std::sync::atomic::AtomicBool,
        commits: std::sync::atomic::AtomicUsize,
    }

    #[cfg(target_os = "linux")]
    impl super::super::window::Parent for TestWindow {
        fn objects(&self) -> super::super::window::Objects {
            super::super::window::Objects::default()
        }
        fn resize(&self, _w: f64, _h: f64) -> Result<(), String> {
            if self.fail.load(Ordering::Relaxed) { Err("no buffer".into()) } else { Ok(()) }
        }
        fn commit(&self) {
            self.commits.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// A view in a Wayland window hears `onSize` before its `resizeView` returns, as the VST3 SDK
    /// asks, and the window is committed after that (the compositor moves the view's subsurface
    /// then). A size the window could not take is refused, and the view isn't told it.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_wayland_resize_reaches_on_size_within_the_call_and_only_once_applied() {
        use sb::IWaylandFrameTrait;
        let fake = ComWrapper::new(SizedView::new());
        let view = fake.to_com_ptr::<sb::IPlugView>().unwrap();
        let sizer = Arc::new(ViewSizer::new(320.0, 240.0));
        let frame = ComWrapper::new(PlugFrame::new(std::ptr::null_mut(), sizer.clone()));
        let win = Arc::new(TestWindow::default());
        frame.set_wayland(Some(win.clone()), (320, 240));
        let f = frame.to_com_ptr::<sb::IPlugFrame>().unwrap();
        sizer.set_view(Some(view.clone()), false);
        let (seen_tx, seen) = std::sync::mpsc::channel();
        let w = win.clone();
        *fake.in_size.lock().unwrap() = Some(Box::new(move || seen_tx.send(w.commits.load(Ordering::Relaxed)).unwrap()));
        let mut r = sb::ViewRect { left: 0, top: 0, right: 500, bottom: 400 };
        // SAFETY: our own frame, called with the attached view and a valid rect.
        assert_eq!(unsafe { f.resizeView(view.as_ptr(), &mut r) }, sb::kResultOk);
        assert_eq!(*fake.sizes.lock().unwrap(), vec![(500, 400)], "onSize came before resizeView returned");
        let during = seen.try_recv().expect("onSize ran");
        assert!(win.commits.load(Ordering::Relaxed) > during, "the window was committed after onSize");
        let wf = frame.as_com_ref::<sb::IWaylandFrame>().unwrap();
        let mut parent = sb::ViewRect { left: 0, top: 0, right: 0, bottom: 0 };
        // SAFETY: our own frame, with a valid out-pointer.
        unsafe { wf.getParentSurface(&mut parent, std::ptr::null_mut()) };
        assert_eq!((parent.right, parent.bottom), (500, 400), "the parent reports its new size");

        win.fail.store(true, Ordering::Relaxed);
        let mut r = sb::ViewRect { left: 0, top: 0, right: 640, bottom: 480 };
        // SAFETY: as above.
        assert_ne!(unsafe { f.resizeView(view.as_ptr(), &mut r) }, sb::kResultOk, "a size the window kept was answered as applied");
        assert_eq!(fake.sizes.lock().unwrap().len(), 1, "the view heard of a size the window never took");
        assert_eq!(sizer.last(), (500.0, 400.0));
        // SAFETY: as above.
        unsafe { wf.getParentSurface(&mut parent, std::ptr::null_mut()) };
        assert_eq!((parent.right, parent.bottom), (500, 400), "the parent still reports the size it has");
    }

    #[test]
    fn sizing_moves_only_the_dragged_edges() {
        let r = (100, 100, 500, 400);
        assert_eq!(sizing_rect(8, r, (300, 200)), (100, 100, 400, 300), "bottom-right");
        assert_eq!(sizing_rect(4, r, (300, 200)), (200, 200, 500, 400), "top-left");
        assert_eq!(sizing_rect(1, r, (300, 300)), (200, 100, 500, 400), "left (height follows the constraint downwards)");
        assert_eq!(sizing_rect(5, r, (300, 200)), (100, 200, 400, 400), "top-right");
        assert_eq!(sizing_rect(7, r, (300, 200)), (200, 100, 500, 300), "bottom-left");
        assert_eq!(sizing_rect(2, (i32::MAX - 1, 0, i32::MAX, 10), (100, 10)), (i32::MAX - 1, 0, i32::MAX, 10), "saturates");
    }
}
