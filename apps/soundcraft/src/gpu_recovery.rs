//! Recovery from a lost graphics device.
//!
//! wgpu reports a device loss on a worker thread. [`Watch`] carries that fact to the UI thread,
//! which closes the window before egui-wgpu can panic on the dead device; [`Recovery`] decides
//! whether the next window is tried in this process, in a new process, or not at all.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

/// Window recreations attempted in this process before falling back to a new process. A reset
/// that keeps happening is more likely to be a driver or adapter state this process cannot leave.
const IN_PROCESS_RESTARTS: u32 = 2;

/// Further windows tried here when the session's unsaved work could not be kept for a new process.
const RESTARTS_FOR_UNKEPT_WORK: u32 = 3;

/// A window that ran this long had recovered: a loss after it is counted as the first again.
const RECOVERED_AFTER: Duration = Duration::from_secs(180);

/// What the outer shell does after a graphics failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    /// Close the dead window and create another one in this process.
    RetryInProcess,
    /// Start a new process with the session's autosave, then exit this one.
    Relaunch,
    /// Do not open another window.
    GiveUp,
}

/// The recovery decision state. Every window run gets a fresh [`Watch`], so a late callback from
/// the previous, dead device cannot condemn the new device before it has drawn.
pub(crate) struct Recovery {
    losses: u32,
    runs: u32,
    relaunched: bool,
    unkept: u32,
}

impl Recovery {
    /// `relaunched` is set in the child process after the process fallback, so that fallback is
    /// used at most once unless a window has recovered since.
    pub(crate) fn new(relaunched: bool) -> Self {
        Self { losses: 0, runs: 0, relaunched, unkept: 0 }
    }

    /// Start one window run and return the loss watch to install on its device.
    pub(crate) fn begin_run(&mut self) -> Watch {
        self.runs = self.runs.saturating_add(1);
        Watch::default()
    }

    /// Whether this run is itself a recovery attempt. A creation failure there is treated as a
    /// failure to recreate the graphics device, whatever its precise wgpu or winit cause. The
    /// process fallback's first window is a recovery attempt too.
    pub(crate) fn is_retry(&self) -> bool {
        self.relaunched || self.runs > 1
    }

    /// A device was lost while its window was open, `ran_for` after the window was opened.
    pub(crate) fn device_lost(&mut self, ran_for: Duration) -> Action {
        if ran_for >= RECOVERED_AFTER {
            self.losses = 0;
            self.relaunched = false;
            self.unkept = 0;
        }
        self.losses = self.losses.saturating_add(1);
        if self.losses <= IN_PROCESS_RESTARTS {
            Action::RetryInProcess
        } else if self.relaunched {
            Action::GiveUp
        } else {
            Action::Relaunch
        }
    }

    /// The window or graphics device could not be created on a recovery attempt.
    pub(crate) fn restart_failed(&self) -> Action {
        if self.relaunched { Action::GiveUp } else { Action::Relaunch }
    }

    /// Whether this process goes on only because it holds unsaved work that could not be kept.
    pub(crate) fn is_keeping_work(&self) -> bool {
        self.unkept > 0
    }

    /// This process should end, but only it holds the unsaved work: try a few more windows, so
    /// the user can still save it.
    pub(crate) fn work_not_kept(&mut self) -> Action {
        self.unkept = self.unkept.saturating_add(1);
        if self.unkept <= RESTARTS_FOR_UNKEPT_WORK { Action::RetryInProcess } else { Action::GiveUp }
    }
}

/// Whether the device of one window run was lost, shared between wgpu's callback thread and the UI thread.
#[derive(Clone, Default)]
pub(crate) struct Watch {
    inner: Arc<Inner>,
}

struct Inner {
    active: AtomicBool,
    lost: AtomicBool,
    closing: AtomicBool,
    detail: Mutex<String>,
}

impl Default for Inner {
    fn default() -> Self {
        Self { active: AtomicBool::new(true), lost: AtomicBool::new(false), closing: AtomicBool::new(false), detail: Mutex::new(String::new()) }
    }
}

impl Watch {
    /// Install loss and error handlers on a newly created wgpu device. Uncaptured errors are fatal
    /// by default; here they are logged and treated as a loss so the session is autosaved and the
    /// dead window is closed instead of panicking inside egui-wgpu.
    pub(crate) fn install(&self, device: &eframe::wgpu::Device, ctx: egui::Context) {
        let lost = self.clone();
        let lost_ctx = ctx.clone();
        device.set_device_lost_callback(move |reason, message| {
            if reason == eframe::wgpu::DeviceLostReason::Destroyed {
                return;
            }
            if lost.note(format!("graphics device lost ({reason:?}): {message}")) {
                log::error!("graphics device lost ({reason:?}): {message}");
                lost_ctx.request_repaint();
            }
        });

        let errors = self.clone();
        device.on_uncaptured_error(Arc::new(move |error| {
            log::error!("uncaptured graphics error: {error}");
            if errors.note(format!("uncaptured graphics error: {error}")) {
                ctx.request_repaint();
            }
        }));
    }

    /// Mark the device unusable. Returns false when another callback reported the loss first, or
    /// when the watch was disarmed because its window was already closing normally.
    fn note(&self, detail: String) -> bool {
        if !self.inner.active.load(Ordering::SeqCst) || self.inner.lost.swap(true, Ordering::SeqCst) {
            return false;
        }
        *self.inner.detail.lock().unwrap_or_else(PoisonError::into_inner) = detail;
        true
    }

    /// Ignore late graphics errors once the window is known to be closing for a reason other than
    /// recovery. Device teardown can otherwise look like a loss and reopen a window the user closed.
    pub(crate) fn disarm(&self) {
        self.inner.active.store(false, Ordering::SeqCst);
    }

    /// Diagnostic device loss used by `--simulate-device-loss`: no wgpu device is harmed, but the
    /// whole close/save/recreate path runs as it does for a real loss.
    pub(crate) fn simulate_after(&self, delay: Duration, ctx: egui::Context) {
        let watch = self.clone();
        let spawned = std::thread::Builder::new().name("soundcraft-gpu-loss-simulation".into()).spawn(move || {
            std::thread::sleep(delay);
            if watch.note("simulated graphics device loss".to_owned()) {
                log::warn!("simulated graphics device loss");
                ctx.request_repaint();
            }
        });
        if let Err(error) = spawned {
            log::warn!("could not simulate a graphics device loss: {error}");
        }
    }

    #[cfg(test)]
    fn note_for_test(&self, detail: &str) -> bool {
        self.note(detail.to_owned())
    }

    /// Whether this run's device was lost or reported a fatal graphics error.
    pub(crate) fn is_lost(&self) -> bool {
        self.inner.lost.load(Ordering::SeqCst)
    }

    /// The first loss or error detail, for the log.
    pub(crate) fn detail(&self) -> String {
        self.inner.detail.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Start closing the window exactly once, even if several callbacks and frames race.
    pub(crate) fn begin_close(&self) -> bool {
        !self.inner.closing.swap(true, Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn losses_restart_in_process_before_the_process_fallback_is_used_once() {
        let mut recovery = Recovery::new(false);
        assert_eq!(recovery.device_lost(Duration::ZERO), Action::RetryInProcess);
        assert!(
            (0..6).any(|_| recovery.device_lost(Duration::ZERO) == Action::Relaunch),
            "repeated losses leave this process instead of retrying forever"
        );

        let mut relaunched = Recovery::new(true);
        assert!(
            (0..8).any(|_| relaunched.device_lost(Duration::ZERO) == Action::GiveUp),
            "the fallback process gives up rather than starting another one"
        );
        assert!((0..4).all(|_| relaunched.device_lost(Duration::ZERO) == Action::GiveUp));
    }

    /// Losses hours apart are not one that keeps happening, in the replacement process either.
    #[test]
    fn a_window_that_recovered_starts_counting_again() {
        for relaunched in [false, true] {
            let mut recovery = Recovery::new(relaunched);
            for loss in 0..=IN_PROCESS_RESTARTS {
                recovery.begin_run();
                assert_eq!(recovery.device_lost(Duration::from_secs(3600)), Action::RetryInProcess, "loss {loss}");
            }
        }
    }

    #[test]
    fn a_failed_recreation_relaunches_only_from_the_parent_process() {
        assert_eq!(Recovery::new(false).restart_failed(), Action::Relaunch);
        assert_eq!(Recovery::new(true).restart_failed(), Action::GiveUp);

        let mut child = Recovery::new(true);
        child.begin_run();
        assert!(child.is_retry(), "the relaunched process's first window is already a recovery attempt");
    }

    #[test]
    fn unkept_work_gets_more_windows_here_but_not_forever() {
        let mut recovery = Recovery::new(false);
        assert_eq!(recovery.work_not_kept(), Action::RetryInProcess);
        assert!((0..8).any(|_| recovery.work_not_kept() == Action::GiveUp));
        recovery.device_lost(Duration::from_secs(3600));
        assert_eq!(recovery.work_not_kept(), Action::RetryInProcess, "a window that recovered counts again");
    }

    #[test]
    fn every_run_has_a_loss_watch_of_its_own() {
        let mut recovery = Recovery::new(false);
        let first = recovery.begin_run();
        assert!(first.note_for_test("lost"));
        assert!(first.is_lost());
        let second = recovery.begin_run();
        assert!(!second.is_lost(), "a late callback from the dead device must not close the replacement window");
    }

    #[test]
    fn only_the_first_loss_report_closes_the_window() {
        let watch = Watch::default();
        assert!(watch.note_for_test("first"));
        assert!(!watch.note_for_test("second"));
        assert!(watch.begin_close());
        assert!(!watch.begin_close());
        assert!(watch.detail().contains("first"));
    }

    #[test]
    fn a_disarmed_watch_ignores_teardown_errors() {
        let watch = Watch::default();
        watch.disarm();
        assert!(!watch.note_for_test("teardown"));
        assert!(!watch.is_lost());
    }
}
