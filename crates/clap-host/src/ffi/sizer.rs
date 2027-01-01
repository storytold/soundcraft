#[cfg(any(windows, target_os = "macos", test))]
use super::host::HostState;
#[cfg(any(windows, target_os = "macos", test))]
use super::{Arc, clap_plugin};
use super::{AtomicBool, AtomicU32, AtomicU64, Mutex, Ordering, PoisonError};

// ---- editor resizes --------------------------------------------------------------------------

/// Negotiates user resizes of an embedded editor's host window with the plugin (CLAP: when
/// `can_resize`, the host asks `adjust_size`, sizes the window to the answer, then `set_size`).
///
/// Shared by the editor link and the host window's procedure. Everything runs on the main thread;
/// the lock only guards against the instance clearing the plugin from another thread while a
/// resize calls into it. Loops are cut by `applying`: while the host applies a size (a plugin's
/// `request_resize`, or a user resize being constrained and handed to `set_size`), the window
/// notifications that this causes are ignored rather than negotiated again.
///
/// User resizes come from the Windows and macOS host windows only; elsewhere only the plugin's
/// own `request_resize` goes through here.
pub(crate) struct GuiSizer {
    target: Mutex<Option<SizeTarget>>,
    /// The thread inside a call into the plugin under `target`'s lock (see `with_target`).
    holder: Mutex<Option<std::thread::ThreadId>>,
    /// A target change requested re-entrantly by the holder thread, applied when its call returns.
    pending: Mutex<Option<Option<SizeTarget>>>,
    /// The plugin said `can_resize`: user resizes are negotiated (the window has a sizing border).
    resizable: AtomicBool,
    /// Nesting depth of resizes being applied by the host.
    applying: AtomicU32,
    /// The size last given to the plugin (`width << 32 | height`), to skip repeated `set_size`.
    last: AtomicU64,
    /// The plugin's host state: a `request_resize` echoed from a user resize's `set_size` is
    /// dropped there (see `HostState::tell_size`).
    #[cfg(any(windows, target_os = "macos", test))]
    host: std::sync::OnceLock<Arc<HostState>>,
    /// Tests: told once when a `set_target` from another thread is about to wait for the lock.
    #[cfg(test)]
    pub(super) on_wait: Mutex<Option<std::sync::mpsc::Sender<()>>>,
}

/// The plugin and the two `clap.gui` calls a user resize needs (only where user resizes are
/// negotiated: see [`GuiSizer`]).
#[derive(Clone, Copy)]
pub(super) struct SizeTarget {
    #[cfg(any(windows, target_os = "macos", test))]
    pub(super) plugin: *const clap_plugin,
    #[cfg(any(windows, target_os = "macos", test))]
    pub(super) adjust_size: Option<unsafe extern "C" fn(*const clap_plugin, *mut u32, *mut u32) -> bool>,
    #[cfg(any(windows, target_os = "macos", test))]
    pub(super) set_size: Option<unsafe extern "C" fn(*const clap_plugin, u32, u32) -> bool>,
}

// SAFETY: the plugin pointer is only called through on the main thread (the window procedure),
// under the sizer's lock, and the editor link clears it under that lock (or, re-entrantly, right
// after the call holding it) before the GUI goes.
unsafe impl Send for SizeTarget {}

/// Ends an "applying" section of a [`GuiSizer`] when dropped.
pub(crate) struct Applying<'a>(&'a AtomicU32);

impl Drop for Applying<'_> {
    fn drop(&mut self) {
        // Paired with the increment in `GuiSizer::applying`: never below zero.
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// A host-window size in whole pixels (non-finite or out-of-range sizes are clamped).
#[cfg(any(windows, target_os = "macos", test))]
fn px(v: f64) -> u32 {
    if v.is_finite() { v.round().clamp(1.0, 16_384.0) as u32 } else { 1 }
}

impl GuiSizer {
    pub fn new(w: u32, h: u32) -> GuiSizer {
        let s = GuiSizer {
            target: Mutex::new(None),
            holder: Mutex::new(None),
            pending: Mutex::new(None),
            resizable: AtomicBool::new(false),
            applying: AtomicU32::new(0),
            last: AtomicU64::new(0),
            #[cfg(any(windows, target_os = "macos", test))]
            host: std::sync::OnceLock::new(),
            #[cfg(test)]
            on_wait: Mutex::new(None),
        };
        s.set_last(w, h);
        s
    }

    fn holder(&self) -> std::sync::MutexGuard<'_, Option<std::thread::ThreadId>> {
        self.holder.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn pending(&self) -> std::sync::MutexGuard<'_, Option<Option<SizeTarget>>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Names the plugin's host state, for dropping the echo of a `request_resize` made from
    /// inside a user resize's `set_size`.
    #[cfg(any(windows, target_os = "macos", test))]
    pub(super) fn set_host(&self, host: Arc<HostState>) {
        let _ = self.host.set(host);
    }

    /// Runs `f` on the plugin under the target lock (`None` without one). A target change
    /// requested from inside `f` on this thread (a plugin pumping a nested event loop that closes
    /// the editor) is deferred until `f` returns instead of deadlocking on the lock.
    #[cfg(any(windows, target_os = "macos", test))]
    fn with_target<R>(&self, f: impl FnOnce(&SizeTarget) -> R) -> Option<R> {
        let mut g = self.target.lock().unwrap_or_else(PoisonError::into_inner);
        *self.holder() = Some(std::thread::current().id());
        let out = g.as_ref().map(f);
        *self.holder() = None;
        if let Some(t) = self.pending().take() {
            *g = t;
        }
        out
    }

    /// Whether the target was replaced (the editor closed, or closed and reopened) from inside the
    /// call running under `with_target`: the target that call holds is then stale, and its GUI
    /// may already be destroyed.
    #[cfg(any(windows, target_os = "macos", test))]
    fn target_replaced(&self) -> bool {
        self.pending().is_some()
    }

    /// Hands the plugin over once its GUI is parented and shown (`can_resize` decides whether
    /// user resizes are negotiated); `None` takes it away again (before the GUI is destroyed).
    pub(super) fn set_target(&self, target: Option<SizeTarget>, resizable: bool) {
        self.resizable.store(resizable && target.is_some(), Ordering::Relaxed);
        if *self.holder() == Some(std::thread::current().id()) {
            *self.pending() = Some(target);
            return;
        }
        #[cfg(test)]
        if let Some(tx) = self.on_wait.lock().unwrap_or_else(PoisonError::into_inner).take() {
            let _ = tx.send(());
        }
        *self.target.lock().unwrap_or_else(PoisonError::into_inner) = target;
    }

    /// Stops user resizes from being negotiated, without waiting for a call into the plugin to
    /// return. The target stays until [`GuiSizer::set_target`] takes it away.
    pub(super) fn revoke(&self) {
        self.resizable.store(false, Ordering::Relaxed);
    }

    /// Whether this thread is inside a call into the plugin negotiating a user resize.
    pub(super) fn negotiating_here(&self) -> bool {
        *self.holder() == Some(std::thread::current().id())
    }

    #[cfg(any(windows, target_os = "macos", test))]
    pub fn resizable(&self) -> bool {
        self.resizable.load(Ordering::Relaxed)
    }

    /// Marks a host-applied resize; window notifications are ignored until the guard drops.
    pub fn applying(&self) -> Applying<'_> {
        self.applying.fetch_add(1, Ordering::Relaxed);
        Applying(&self.applying)
    }

    #[cfg(any(windows, target_os = "macos", test))]
    fn is_applying(&self) -> bool {
        self.applying.load(Ordering::Relaxed) > 0
    }

    fn set_last(&self, w: u32, h: u32) {
        self.last.store((u64::from(w) << 32) | u64::from(h), Ordering::Relaxed);
    }

    /// The plugin's own `request_resize` to `w`×`h` was accepted and applied to the window.
    /// The size is the plugin's from then on, whatever it answers to the `set_size` that
    /// follows: a plugin that applied it itself may decline that call as redundant.
    pub(super) fn requested(&self, w: u32, h: u32) {
        self.set_last(w, h);
    }

    #[cfg(any(windows, target_os = "macos", test))]
    fn last(&self) -> (u32, u32) {
        let v = self.last.load(Ordering::Relaxed);
        ((v >> 32) as u32, v as u32)
    }

    /// The size the plugin accepts instead of `w`×`h` (`adjust_size`), or `None` when no resize
    /// should be negotiated (it can't resize, is gone, or a resize is being applied).
    #[cfg(any(windows, target_os = "macos", test))]
    pub fn constrain(&self, w: f64, h: f64) -> Option<(f64, f64)> {
        if !self.resizable() || self.is_applying() {
            return None;
        }
        let _guard = self.applying();
        // Once the editor went during `adjust_size` (closed, or its instance dropped), the
        // answer is stale and the window is left to the teardown: no size is proposed.
        let (w, h) = self
            .with_target(|t| {
                let size = adjust(t, px(w), px(h));
                (!self.target_replaced()).then_some(size)
            })
            .flatten()?;
        Some((f64::from(w), f64::from(h)))
    }

    /// The host resized the window itself (a plugin's `request_resize`) and its client area ended
    /// at `w`×`h`, which the window system may have shortened to fit the screen. Does nothing
    /// when that is the size the plugin took last: the plugin asked for it, and its drag rules
    /// (`adjust_size`) don't apply to it.
    ///
    /// Otherwise the plugin is negotiated with like in [`GuiSizer::user_resized`], but for a size
    /// that fits the window: a plugin that rounds the proposal up to its last size (`adjust_size`)
    /// is asked for smaller ones (see `fit`), or the window would be set back to the size it was
    /// just shortened from and the plugin left taller than its parent. `set_window` sizes the
    /// window's client area and returns the size it really ended at, which is checked: a window
    /// that was shortened again is negotiated for once more, a few times at most.
    #[cfg(any(target_os = "macos", test))]
    pub fn settle(&self, w: f64, h: f64, mut set_window: impl FnMut(f64, f64) -> (f64, f64)) {
        if (px(w), px(h)) == self.last() {
            return;
        }
        if !self.resizable() || self.is_applying() {
            return;
        }
        let _guard = self.applying();
        self.with_target(|t| {
            let mut window = (px(w), px(h));
            for _ in 0..SETTLE_ROUNDS {
                let (aw, ah) = fit(t, window);
                // As in `user_resized`: the editor went during `adjust_size`.
                if self.target_replaced() {
                    return;
                }
                let last = self.last();
                let accepted = last == (aw, ah) || self.tell(t, aw, ah);
                if self.target_replaced() {
                    return;
                }
                if !accepted {
                    // The plugin refused the size: the window goes back to the last one it took.
                    set_window(f64::from(last.0), f64::from(last.1));
                    return;
                }
                self.set_last(aw, ah);
                if (aw, ah) == window {
                    return;
                }
                let (rw, rh) = set_window(f64::from(aw), f64::from(ah));
                let got = (px(rw), px(rh));
                // The window has the size the plugin took, or can't be made any different.
                if got == (aw, ah) || got == window {
                    return;
                }
                window = got;
            }
        });
    }

    /// Tells the plugin its size is `aw`×`ah` (`set_size`), whether it took it. Under
    /// `with_target`, in a call that checks `target_replaced` after it.
    #[cfg(any(windows, target_os = "macos", test))]
    fn tell(&self, t: &SizeTarget, aw: u32, ah: u32) -> bool {
        match t.set_size {
            Some(f) => {
                // SAFETY: live plugin with a created, parented GUI (the editor link takes the
                // target away before destroying it, deferred to the end of the call under
                // `with_target` when that happens inside it); main thread.
                let set_size = || unsafe { f(t.plugin, aw, ah) };
                // A request for this size from inside the call (the plugin echoing it) is
                // dropped, or the next `idle` would apply it and call `set_size` again;
                // `tell_size` runs the closure within this call.
                match self.host.get() {
                    Some(host) => host.tell_size(aw, ah, true, set_size),
                    None => set_size(),
                }
            }
            None => false,
        }
    }

    /// The window's client area was resized to `w`×`h` by the user (or the window manager):
    /// settles on the plugin's adjusted size, makes the window follow it through `set_window`
    /// when it differs, and tells the plugin with `set_size`. Ignored while the host applies a
    /// resize itself.
    #[cfg(any(windows, target_os = "macos", test))]
    pub fn user_resized(&self, w: f64, h: f64, set_window: impl FnOnce(f64, f64)) {
        if !self.resizable() || self.is_applying() {
            return;
        }
        let _guard = self.applying();
        self.with_target(|t| {
            let (w, h) = (px(w), px(h));
            let (aw, ah) = adjust(t, w, h);
            // `adjust_size` may pump a nested event loop that closes the editor: its GUI is gone
            // (or replaced), so nothing more goes to it, and the window is left to the close.
            if self.target_replaced() {
                return;
            }
            let last = self.last();
            let accepted = last == (aw, ah) || self.tell(t, aw, ah);
            // So may `set_size`: the window is then left to the close, and the size forgotten.
            if self.target_replaced() {
                return;
            }
            if accepted {
                self.set_last(aw, ah);
                if (aw, ah) != (w, h) {
                    set_window(f64::from(aw), f64::from(ah));
                }
            } else {
                // The plugin refused the size: the window goes back to the last one it took.
                set_window(f64::from(last.0), f64::from(last.1));
            }
        });
    }
}

/// `adjust_size` for a proposed `w`×`h`; the proposal stands when the plugin can't adjust it.
#[cfg(any(windows, target_os = "macos", test))]
fn adjust(t: &SizeTarget, w: u32, h: u32) -> (u32, u32) {
    let Some(f) = t.adjust_size else { return (w, h) };
    let (mut aw, mut ah) = (w, h);
    // SAFETY: live plugin with a created GUI (see `user_resized`); both out-pointers are locals.
    if unsafe { f(t.plugin, &mut aw, &mut ah) } && aw > 0 && ah > 0 { (aw.min(16_384), ah.min(16_384)) } else { (w, h) }
}

/// How many times `settle` negotiates for a window that the window system keeps shortening.
#[cfg(any(target_os = "macos", test))]
const SETTLE_ROUNDS: usize = 3;

/// How many proposals `fit` makes to the plugin for one round.
#[cfg(any(target_os = "macos", test))]
const FIT_TRIES: usize = 6;

/// The size the plugin accepts that fits a window of `w`×`h`. A plugin that rounds a proposal up
/// (to a step, or to the size it had) answers with a size beyond the window: the proposal then
/// goes down by what it was rounded up by (at least a sixteenth of the window), so that a plugin
/// with steps lands on the next one below. When nothing fits within [`FIT_TRIES`] proposals (the
/// plugin has a minimum bigger than the window), the plugin's answer to the window's own size.
#[cfg(any(target_os = "macos", test))]
fn fit(t: &SizeTarget, (w, h): (u32, u32)) -> (u32, u32) {
    // One side: `proposal` went to the plugin and came back as `answer`, beyond `room`.
    let lower = |proposal: u32, answer: u32, room: u32| {
        if answer <= room {
            return proposal;
        }
        proposal.saturating_sub((answer - proposal).max(room / 16).max(1)).max(1)
    };
    let mut proposal = (w, h);
    for _ in 0..FIT_TRIES {
        let (aw, ah) = adjust(t, proposal.0, proposal.1);
        if aw <= w && ah <= h {
            return (aw, ah);
        }
        proposal = (lower(proposal.0, aw, w), lower(proposal.1, ah, h));
    }
    adjust(t, w, h)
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
    use super::*;
    use std::sync::Arc;

    /// `set_size` calls of the fake plugin below (one test uses it).
    static SET_SIZES: Mutex<Vec<(u32, u32)>> = Mutex::new(Vec::new());
    /// When set, the fake `set_size` calls back into the sizer, the way a plugin resizing its
    /// parent from `set_size` makes the window notify the host again.
    static NESTED: Mutex<Option<Arc<GuiSizer>>> = Mutex::new(None);
    /// When set, the fake `set_size` closes the editor from inside the call (takes the target
    /// away), the way a plugin pumping a nested event loop can.
    static CLOSE_INSIDE: Mutex<Option<Arc<GuiSizer>>> = Mutex::new(None);
    /// The fake `set_size` refuses every size.
    static REFUSE: AtomicBool = AtomicBool::new(false);

    /// Accepts 200..=800 × 100..=600.
    unsafe extern "C" fn fake_adjust(_p: *const clap_plugin, w: *mut u32, h: *mut u32) -> bool {
        // SAFETY: the sizer passes valid out-pointers.
        unsafe {
            *w = (*w).clamp(200, 800);
            *h = (*h).clamp(100, 600);
        }
        true
    }

    unsafe extern "C" fn fake_set_size(_p: *const clap_plugin, w: u32, h: u32) -> bool {
        SET_SIZES.lock().unwrap().push((w, h));
        if let Some(s) = NESTED.lock().unwrap().clone() {
            s.user_resized(999.0, 999.0, |_, _| panic!("a nested notification is not negotiated"));
        }
        if let Some(s) = CLOSE_INSIDE.lock().unwrap().take() {
            s.set_target(None, false);
        }
        !REFUSE.load(Ordering::Relaxed)
    }

    /// The host state the echoing fake plugin below requests its size through.
    static ECHO_HOST: Mutex<Option<Arc<HostState>>> = Mutex::new(None);

    /// Answers `set_size` by requesting the same size back.
    unsafe extern "C" fn echoing_set_size(_p: *const clap_plugin, w: u32, h: u32) -> bool {
        if let Some(host) = ECHO_HOST.lock().unwrap().clone() {
            host.request_resize(w, h);
        }
        true
    }

    #[test]
    fn a_size_echoed_from_set_size_of_a_user_resize_is_dropped() {
        let host = Arc::new(HostState::default());
        *ECHO_HOST.lock().unwrap() = Some(Arc::clone(&host));
        let sizer = GuiSizer::new(320, 240);
        sizer.set_host(Arc::clone(&host));
        sizer.set_target(Some(SizeTarget { plugin: std::ptr::null(), adjust_size: Some(fake_adjust), set_size: Some(echoing_set_size) }), true);
        sizer.user_resized(500.0, 400.0, |_, _| panic!("accepted as is"));
        assert_eq!(sizer.last(), (500, 400));
        assert_eq!(host.gui_resize.load(Ordering::Relaxed), 0, "the echo is not left for the next idle");
        *ECHO_HOST.lock().unwrap() = None;
    }

    /// Declines every size without requesting one, as a plugin that thinks it is already that size.
    unsafe extern "C" fn declining_set_size(_p: *const clap_plugin, _w: u32, _h: u32) -> bool {
        false
    }

    /// Takes every size without requesting one.
    unsafe extern "C" fn quiet_set_size(_p: *const clap_plugin, _w: u32, _h: u32) -> bool {
        true
    }

    #[test]
    fn a_request_waiting_before_a_user_resize_to_its_size_survives_a_decline() {
        let host = Arc::new(HostState::default());
        let sizer = GuiSizer::new(320, 240);
        sizer.set_host(Arc::clone(&host));
        sizer.set_target(Some(SizeTarget { plugin: std::ptr::null(), adjust_size: Some(fake_adjust), set_size: Some(declining_set_size) }), true);
        // The plugin asks for 500×400, and the user drags the window there before the next idle.
        host.request_resize(500, 400);
        let pending = host.gui_resize.load(Ordering::Relaxed);
        let mut set = None;
        sizer.user_resized(500.0, 400.0, |w, h| set = Some((w, h)));
        assert_eq!(set, Some((320.0, 240.0)), "the declined size is undone");
        assert_eq!(host.gui_resize.load(Ordering::Relaxed), pending, "the plugin's own request is left for the next idle");

        // Taken, the same request is met: nothing is left to apply again.
        sizer.set_target(Some(SizeTarget { plugin: std::ptr::null(), adjust_size: Some(fake_adjust), set_size: Some(quiet_set_size) }), true);
        sizer.user_resized(500.0, 400.0, |_, _| panic!("accepted as is"));
        assert_eq!(sizer.last(), (500, 400));
        assert_eq!(host.gui_resize.load(Ordering::Relaxed), 0, "a met request is not applied again");
    }

    #[test]
    fn user_resizes_are_negotiated_with_the_plugin_without_loops() {
        let target = SizeTarget { plugin: std::ptr::null(), adjust_size: Some(fake_adjust), set_size: Some(fake_set_size) };
        let sizes = || SET_SIZES.lock().unwrap().clone();
        let sizer = Arc::new(GuiSizer::new(320, 240));
        // `can_resize` false: nothing is negotiated.
        sizer.set_target(Some(target), false);
        assert_eq!(sizer.constrain(500.0, 400.0), None);
        sizer.user_resized(500.0, 400.0, |_, _| panic!("not resizable"));
        assert!(sizes().is_empty());

        sizer.set_target(Some(target), true);
        assert_eq!(sizer.constrain(50.0, 5000.0), Some((200.0, 600.0)), "adjust_size shapes the drag");
        let mut set = None;
        sizer.user_resized(1000.0, 50.0, |w, h| set = Some((w, h)));
        assert_eq!(set, Some((800.0, 100.0)), "the window follows the adjusted size");
        assert_eq!(sizes(), vec![(800, 100)]);
        sizer.user_resized(640.0, 480.0, |_, _| panic!("accepted as is"));
        sizer.user_resized(640.0, 480.0, |_, _| panic!("accepted as is"));
        assert_eq!(sizes(), vec![(800, 100), (640, 480)], "the same size is not repeated");

        // A plugin `request_resize` being applied: its window notifications are ignored.
        {
            let _applying = sizer.applying();
            assert_eq!(sizer.constrain(300.0, 300.0), None);
            sizer.user_resized(300.0, 300.0, |_, _| panic!("ignored while applying"));
            sizer.requested(300, 300);
        }
        sizer.user_resized(300.0, 300.0, |_, _| panic!("accepted as is"));
        assert_eq!(sizes().len(), 2);

        // A request the plugin applied itself (declining the redundant `set_size` after it) is
        // its size: a user drag back to the size before it reaches the plugin.
        {
            let _applying = sizer.applying();
            sizer.requested(350, 350);
        }
        sizer.user_resized(300.0, 300.0, |_, _| panic!("accepted as is"));
        assert_eq!(SET_SIZES.lock().unwrap().pop(), Some((300, 300)), "the plugin is asked for the old size");

        // A plugin that resizes its parent from `set_size` doesn't start a loop (or deadlock).
        *NESTED.lock().unwrap() = Some(sizer.clone());
        sizer.user_resized(400.0, 400.0, |_, _| panic!("accepted as is"));
        *NESTED.lock().unwrap() = None;
        assert_eq!(sizes(), vec![(800, 100), (640, 480), (400, 400)]);

        // A plugin that refuses the size: the window goes back to the last accepted one.
        REFUSE.store(true, Ordering::Relaxed);
        let mut set = None;
        sizer.user_resized(500.0, 500.0, |w, h| set = Some((w, h)));
        REFUSE.store(false, Ordering::Relaxed);
        assert_eq!(set, Some((400.0, 400.0)));
        assert_eq!(sizer.last(), (400, 400));
        SET_SIZES.lock().unwrap().pop();

        // Closing the editor from inside `set_size` neither deadlocks nor leaves the plugin
        // reachable: the removal is applied when the call returns.
        *CLOSE_INSIDE.lock().unwrap() = Some(sizer.clone());
        sizer.user_resized(450.0, 450.0, |_, _| panic!("accepted as is"));
        assert!(!sizer.resizable());
        assert!(sizer.target.lock().unwrap().is_none());
        sizer.set_target(Some(target), true);

        // A plugin without `adjust_size` gets the user's size as is.
        sizer.set_target(Some(SizeTarget { adjust_size: None, ..target }), true);
        assert_eq!(sizer.constrain(5000.0, 10.0), Some((5000.0, 10.0)));

        // Once the GUI goes, nothing reaches the plugin any more.
        sizer.set_target(None, true);
        assert!(!sizer.resizable());
        sizer.user_resized(500.0, 500.0, |_, _| panic!("no plugin"));
        assert_eq!(sizes().len(), 4);
    }

    /// `set_size` calls reaching the plugin of the settle test.
    static SETTLE_SIZES: Mutex<Vec<(u32, u32)>> = Mutex::new(Vec::new());

    /// Accepts any width, and heights of 150 and more.
    unsafe extern "C" fn tall_adjust(_p: *const clap_plugin, _w: *mut u32, h: *mut u32) -> bool {
        // SAFETY: the sizer passes valid out-pointers.
        unsafe { *h = (*h).max(150) };
        true
    }

    unsafe extern "C" fn settle_set_size(_p: *const clap_plugin, w: u32, h: u32) -> bool {
        SETTLE_SIZES.lock().unwrap().push((w, h));
        true
    }

    /// A window the host resized to what the plugin asked for is not put through `adjust_size`
    /// (which would move it to the plugin's drag rules); one that ended at another size (kept on
    /// its screen) is negotiated.
    #[test]
    fn a_window_at_the_size_the_plugin_asked_for_is_not_negotiated_again() {
        let sizer = GuiSizer::new(300, 200);
        sizer.set_target(Some(SizeTarget { plugin: std::ptr::null(), adjust_size: Some(tall_adjust), set_size: Some(settle_set_size) }), true);
        sizer.requested(300, 120);
        sizer.settle(300.0, 120.0, |_, _| panic!("the window has the size the plugin asked for"));
        assert!(SETTLE_SIZES.lock().unwrap().is_empty(), "the plugin was told a size again");
        assert_eq!(sizer.last(), (300, 120));

        let mut set = None;
        sizer.settle(300.0, 100.0, |w, h| {
            set = Some((w, h));
            (w, h)
        });
        assert_eq!(set, Some((300.0, 150.0)), "a shortened window follows the plugin's rules");
        assert_eq!(*SETTLE_SIZES.lock().unwrap(), vec![(300, 150)]);
    }

    /// `adjust_size` calls of the rounding plugin below.
    static ROUNDING_CALLS: AtomicU32 = AtomicU32::new(0);
    /// `set_size` calls reaching the rounding plugin.
    static ROUNDING_SIZES: Mutex<Vec<(u32, u32)>> = Mutex::new(Vec::new());

    /// Rounds heights up to a multiple of 100, and takes no less than 100.
    unsafe extern "C" fn rounding_adjust(_p: *const clap_plugin, _w: *mut u32, h: *mut u32) -> bool {
        ROUNDING_CALLS.fetch_add(1, Ordering::Relaxed);
        // SAFETY: the sizer passes valid out-pointers.
        unsafe { *h = (*h).div_ceil(100).max(1) * 100 };
        true
    }

    unsafe extern "C" fn rounding_set_size(_p: *const clap_plugin, w: u32, h: u32) -> bool {
        ROUNDING_SIZES.lock().unwrap().push((w, h));
        true
    }

    /// A window the screen shortened to 750 of the plugin's 800: the plugin rounds that proposal
    /// back up to 800 but has a 700 too. The window gets the smaller one (its content size checked),
    /// also when it is shortened again, and the plugin is told the size the window has.
    #[test]
    fn a_plugin_that_rounds_up_to_its_last_size_is_given_a_size_that_fits() {
        let target = SizeTarget { plugin: std::ptr::null(), adjust_size: Some(rounding_adjust), set_size: Some(rounding_set_size) };
        // The most height the screen leaves after each time the window is sized (none: no limit).
        for screen in [vec![], vec![650.0]] {
            ROUNDING_SIZES.lock().unwrap().clear();
            let sizer = GuiSizer::new(300, 800);
            sizer.set_target(Some(target), true);
            let mut screen = screen.into_iter();
            let mut given = Vec::new();
            sizer.settle(300.0, 750.0, |w, h| {
                given.push(h);
                (w, h.min(screen.next().unwrap_or(f64::MAX)))
            });
            let told = ROUNDING_SIZES.lock().unwrap().clone();
            let last = sizer.last();
            let window = given.last().copied().unwrap();
            assert!(f64::from(last.1) <= window, "the plugin ({last:?}) is taller than its window ({window})");
            assert_eq!(told.last().copied(), Some(last), "the plugin was not told its size");
            assert!(last.1 < 800 && last.1.is_multiple_of(100), "the plugin's size {last:?} is not one it accepts");
        }

        // A plugin with a minimum the window can't hold: a bounded number of proposals, and the
        // plugin's own answer.
        ROUNDING_CALLS.store(0, Ordering::Relaxed);
        let sizer = GuiSizer::new(300, 800);
        sizer.set_target(Some(target), true);
        sizer.settle(300.0, 40.0, |w, h| (w, h.min(40.0)));
        assert!(ROUNDING_CALLS.load(Ordering::Relaxed) <= 30, "the negotiation is not bounded");
        assert_eq!(sizer.last(), (300, 100));
    }

    /// The sizer the fake `adjust_size` below closes the editor of, and the target it reopens
    /// it with (none: it stays closed), from inside the call.
    static CLOSE_IN_ADJUST: Mutex<Option<(Arc<GuiSizer>, Option<SizeTarget>)>> = Mutex::new(None);
    /// `set_size` calls reaching the plugins of the close-in-adjust test.
    static LATE_SET_SIZES: Mutex<Vec<(u32, u32)>> = Mutex::new(Vec::new());

    /// Shrinks the proposal (so a `set_size` follows) after closing the editor from inside the
    /// call, the way a plugin pumping a nested event loop that delivers the close can.
    unsafe extern "C" fn closing_adjust(_p: *const clap_plugin, w: *mut u32, h: *mut u32) -> bool {
        if let Some((s, reopen)) = CLOSE_IN_ADJUST.lock().unwrap().take() {
            s.set_target(None, false);
            if let Some(t) = reopen {
                s.set_target(Some(t), true);
            }
        }
        // SAFETY: the sizer passes valid out-pointers.
        unsafe {
            *w -= 1;
            *h -= 1;
        }
        true
    }

    unsafe extern "C" fn recording_set_size(_p: *const clap_plugin, w: u32, h: u32) -> bool {
        LATE_SET_SIZES.lock().unwrap().push((w, h));
        true
    }

    /// A GUI destroyed while `adjust_size` runs gets no `set_size` afterwards, and the window is
    /// left alone; the same when the editor is reopened inside the call (the call's target is
    /// stale either way).
    #[test]
    fn a_close_during_adjust_size_stops_the_resize() {
        let target = SizeTarget { plugin: std::ptr::null(), adjust_size: Some(closing_adjust), set_size: Some(recording_set_size) };
        for reopen in [None, Some(target)] {
            let sizer = Arc::new(GuiSizer::new(320, 240));
            sizer.set_target(Some(target), true);
            *CLOSE_IN_ADJUST.lock().unwrap() = Some((sizer.clone(), reopen));
            sizer.user_resized(500.0, 400.0, |_, _| panic!("the window of a closed editor is not resized"));
            assert!(LATE_SET_SIZES.lock().unwrap().is_empty(), "set_size reached a GUI closed during adjust_size");
            assert_eq!(sizer.last(), (320, 240), "the abandoned size is not remembered");
            assert_eq!(sizer.target.lock().unwrap().is_some(), reopen.is_some(), "the close (and reopen) took effect");
        }
        // Without a close, the same plugin is told its adjusted size.
        let sizer = Arc::new(GuiSizer::new(320, 240));
        sizer.set_target(Some(target), true);
        sizer.user_resized(500.0, 400.0, |_, _| {});
        assert_eq!(*LATE_SET_SIZES.lock().unwrap(), vec![(499, 399)]);
    }

    /// The sizer the fake `set_size` below closes the editor of, from inside the call.
    static CLOSE_IN_SET_SIZE: Mutex<Option<Arc<GuiSizer>>> = Mutex::new(None);
    /// Whether that `set_size` accepts the size.
    static ACCEPT_IN_SET_SIZE: AtomicBool = AtomicBool::new(true);

    unsafe extern "C" fn closing_set_size(_p: *const clap_plugin, _w: u32, _h: u32) -> bool {
        if let Some(s) = CLOSE_IN_SET_SIZE.lock().unwrap().take() {
            s.set_target(None, false);
        }
        ACCEPT_IN_SET_SIZE.load(Ordering::Relaxed)
    }

    /// A GUI closed from inside `set_size` (a nested event loop) leaves its window alone, whether
    /// it accepted the size (the window would follow the adjusted size) or refused it (the window
    /// would go back to the last one).
    #[test]
    fn a_close_during_set_size_stops_the_resize() {
        let target = SizeTarget { plugin: std::ptr::null(), adjust_size: Some(fake_adjust), set_size: Some(closing_set_size) };
        for accept in [true, false] {
            ACCEPT_IN_SET_SIZE.store(accept, Ordering::Relaxed);
            let sizer = Arc::new(GuiSizer::new(320, 240));
            sizer.set_target(Some(target), true);
            *CLOSE_IN_SET_SIZE.lock().unwrap() = Some(sizer.clone());
            // Outside the plugin's range, so an accepted size moves the window too.
            sizer.user_resized(1000.0, 50.0, |_, _| panic!("the window of a closed editor is resized"));
            assert_eq!(sizer.last(), (320, 240), "the size of a closed editor is remembered");
            assert!(sizer.target.lock().unwrap().is_none(), "the close took effect");
        }
    }

    #[test]
    fn sizing_moves_only_the_dragged_edges() {
        let r = (100, 100, 500, 400);
        assert_eq!(sizing_rect(8, r, (300, 200)), (100, 100, 400, 300), "bottom-right");
        assert_eq!(sizing_rect(4, r, (300, 200)), (200, 200, 500, 400), "top-left");
        assert_eq!(sizing_rect(5, r, (300, 200)), (100, 200, 400, 400), "top-right");
        assert_eq!(sizing_rect(7, r, (300, 200)), (200, 100, 500, 300), "bottom-left");
        assert_eq!(sizing_rect(2, (i32::MAX - 1, 0, i32::MAX, 10), (100, 10)), (i32::MAX - 1, 0, i32::MAX, 10), "saturates");
    }
}
