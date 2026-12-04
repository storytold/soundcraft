//! Recovery from a lost graphics device.
//!
//! wgpu reports a device loss on a worker thread. [`Watch`] carries that fact to the UI thread,
//! which closes the window before egui-wgpu can panic on the dead device; [`Recovery`] decides
//! whether the next window is tried in this process, in a new process, or not at all.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

/// Window recreations attempted in this process before falling back to a new process. A reset
/// that keeps happening is more likely to be a driver or adapter state this process cannot leave.
const IN_PROCESS_RESTARTS: u32 = 2;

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
}

impl Recovery {
    /// `relaunched` is set in the child process after the process fallback, so that fallback is
    /// used at most once.
    pub(crate) fn new(relaunched: bool) -> Self {
        Self { losses: 0, runs: 0, relaunched }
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

    /// A device was lost while its window was open.
    pub(crate) fn device_lost(&mut self) -> Action {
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
    autosave_dir: Mutex<Option<PathBuf>>,
}

impl Default for Inner {
    fn default() -> Self {
        Self {
            active: AtomicBool::new(true),
            lost: AtomicBool::new(false),
            closing: AtomicBool::new(false),
            detail: Mutex::new(String::new()),
            autosave_dir: Mutex::new(None),
        }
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

    /// Remember the autosave folder written while closing, for the process fallback.
    pub(crate) fn set_autosave_dir(&self, dir: PathBuf) {
        *self.inner.autosave_dir.lock().unwrap_or_else(PoisonError::into_inner) = Some(dir);
    }

    /// The autosave folder written while closing, if there is one.
    pub(crate) fn autosave_dir(&self) -> Option<PathBuf> {
        self.inner.autosave_dir.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn losses_restart_in_process_before_the_process_fallback_is_used_once() {
        let mut recovery = Recovery::new(false);
        assert_eq!(recovery.device_lost(), Action::RetryInProcess);
        assert!((0..6).any(|_| recovery.device_lost() == Action::Relaunch), "repeated losses leave this process instead of retrying forever");

        let mut relaunched = Recovery::new(true);
        assert!((0..8).any(|_| relaunched.device_lost() == Action::GiveUp), "the fallback process gives up rather than starting another one");
        assert!((0..4).all(|_| relaunched.device_lost() == Action::GiveUp));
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
