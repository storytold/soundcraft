//! Following long offline work from another thread: how far it got, and stopping it. The work says
//! where it is with [`at`], wherever it loops over a lot of audio; on a thread nobody follows that
//! costs next to nothing and never stops it.

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// A piece of work being followed.
#[derive(Debug, Default)]
pub struct Follow {
    cancelled: AtomicBool,
    /// How far it is, 0 to 1, as the bits of an `f32`.
    progress: AtomicU32,
}

/// What the thread works on, and the part of the whole the current step covers.
#[derive(Clone)]
struct Step {
    follow: Arc<Follow>,
    from: f32,
    to: f32,
}

thread_local! {
    static STEP: RefCell<Option<Step>> = const { RefCell::new(None) };
}

/// Puts the step it replaced back when dropped (also when the work panics).
struct Restore(Option<Step>);

impl Drop for Restore {
    fn drop(&mut self) {
        let previous = self.0.take();
        STEP.with(|s| *s.borrow_mut() = previous);
    }
}

fn within<T>(step: Step, work: impl FnOnce() -> T) -> T {
    let _restore = Restore(STEP.with(|s| s.replace(Some(step))));
    work()
}

impl Follow {
    /// Asks the work to stop. It does at its next [`at`].
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    /// How far the work is, 0 to 1. It never goes back.
    pub fn progress(&self) -> f32 {
        f32::from_bits(self.progress.load(Ordering::Relaxed))
    }

    /// Runs `work` on this thread, followed.
    pub fn watch<T>(self: &Arc<Self>, work: impl FnOnce() -> T) -> T {
        within(Step { follow: Arc::clone(self), from: 0.0, to: 1.0 }, work)
    }
}

/// Runs `work` as the part from `from` to `to` (0 to 1) of the current step: its own 0 to 1 is that
/// part.
pub fn part<T>(from: f32, to: f32, work: impl FnOnce() -> T) -> T {
    let Some(step) = STEP.with(|s| s.borrow().clone()) else { return work() };
    let place = |f: f32| step.from + (step.to - step.from) * f.clamp(0.0, 1.0);
    within(Step { from: place(from), to: place(to), follow: step.follow }, || {
        let made = work();
        let _ = at(1, 1);
        made
    })
}

/// Says that `done` of the `all` in the current step is done. False when the work is to stop: what
/// it made so far is then thrown away, so it may return anything.
#[must_use]
pub fn at(done: usize, all: usize) -> bool {
    STEP.with(|s| {
        let step = s.borrow();
        let Some(Step { follow, from, to }) = step.as_ref() else { return true };
        if follow.is_cancelled() {
            return false;
        }
        let f = if all == 0 { 1.0 } else { (done as f64 / all as f64).min(1.0) as f32 };
        let now = from + (to - from) * f;
        if now > follow.progress() {
            follow.progress.store(now.to_bits(), Ordering::Relaxed);
        }
        true
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_parts_add_up_and_a_cancel_reaches_the_work() {
        assert!(at(1, 2), "nobody follows this thread");
        let follow = Arc::new(Follow::default());
        follow.watch(|| {
            part(0.5, 1.0, || {
                part(0.0, 0.5, || {
                    assert!(at(1, 2));
                    assert!((follow.progress() - 0.625).abs() < 1e-6, "{}", follow.progress());
                });
                assert!((follow.progress() - 0.75).abs() < 1e-6, "its end: {}", follow.progress());
                assert!(at(1, 1));
            });
            assert!(at(0, 1) && follow.progress() == 1.0, "never back");
            follow.cancel();
            assert!(!part(0.0, 1.0, || at(0, 1)));
        });
        assert!(at(0, 1), "it no longer follows this thread");
    }

    /// A cancelled process stops early, and still gives audio of the length asked for.
    #[test]
    fn the_long_processes_stop_when_cancelled_and_are_followed_to_the_end() {
        use crate::offline::{self, SpeedRampChange, SpeedRampSelection};
        let audio = vec![vec![0.25f32; 200_000]; 2];
        type Process = fn(&[Vec<f32>]) -> Vec<Vec<f32>>;
        let all: [(&str, Process); 5] = [
            ("time_stretch", |a| offline::time_stretch(a, 1.5, 48_000.0)),
            ("pitch_shift", |a| offline::pitch_shift(a, 3.0, 48_000.0)),
            ("resample", |a| offline::resample(a, 48_000, 44_100)),
            ("resample, odd rate", |a| offline::resample(a, 48_000, 47_999)),
            ("speed_ramp", |a| offline::speed_ramp(a, SpeedRampChange::SlowDown, SpeedRampSelection::FitTo, true)),
        ];
        for (name, process) in all {
            let plain = process(&audio);
            let follow = Arc::new(Follow::default());
            assert!(follow.watch(|| process(&audio)) == plain, "{name}: following it changed the audio");
            assert!(follow.progress() > 0.5, "{name}: {}", follow.progress());
            let follow = Arc::new(Follow::default());
            follow.cancel();
            let stopped = follow.watch(|| process(&audio));
            assert!(stopped != plain && follow.progress() < 0.1, "{name}: {}", follow.progress());
            assert!(stopped.iter().zip(&plain).all(|(s, p)| s.len() == p.len()), "{name}");
        }
    }
}
