//! Draws the window when its own repaint doesn't come (Windows).
//!
//! Open plugin windows get their timers and messages through Orion-Studio's message loop. Windows sends
//! a repaint only once no message is waiting, and the loop looks at the time of the next one only
//! then too. Plugins whose timers take longer than their period, or that keep posting messages, never
//! leave such a moment, and Orion-Studio, which does its work while it draws, would stand still. So a
//! message asks for the repaint, which gets its turn among theirs.

use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

/// How long after a frame the next one is overdue. Also the time the loop has for everything else
/// after a frame that had to be sent.
const OVERDUE: Duration = Duration::from_millis(50);

/// Calls `draw` from its own thread, again and again, while a frame is waited for and none comes.
pub struct Overdue(Sender<bool>);

impl Overdue {
    /// `None` when the thread can't be started.
    pub fn new(draw: impl Fn() + Send + 'static) -> Option<Overdue> {
        let (tx, rx) = channel();
        let work = move || {
            while let Ok(mut watching) = rx.recv() {
                let mut due = Instant::now() + OVERDUE;
                while watching {
                    match rx.recv_timeout(due.saturating_duration_since(Instant::now())) {
                        Ok(more) => watching = more,
                        Err(RecvTimeoutError::Timeout) => {
                            draw();
                            // The frames of meanwhile don't count twice.
                            watching = rx.try_iter().last().unwrap_or(watching);
                        }
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                    due = Instant::now() + OVERDUE;
                }
            }
        };
        std::thread::Builder::new().name("overdue-frame".into()).spawn(work).ok()?;
        Some(Overdue(tx))
    }

    /// Whether a frame is waited for, from now on. Not while one runs: a dialog open inside it would
    /// be asked for a frame it can't start, over and over, and its timers would stand still.
    pub fn watch(&self, on: bool) {
        let _ = self.0.send(on);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_that_do_not_come_are_drawn_until_nobody_waits_for_them() {
        let (tx, drawn) = channel();
        let overdue = Overdue::new(move || {
            let _ = tx.send(());
        })
        .expect("thread");
        let wait = Duration::from_secs(30);
        overdue.watch(true);
        assert!(drawn.recv_timeout(wait).is_ok(), "the frame is overdue");
        assert!(drawn.recv_timeout(wait).is_ok(), "and again, while none comes");
        overdue.watch(false);
        // One may be on its way already.
        let _ = drawn.recv_timeout(OVERDUE * 4);
        assert!(drawn.recv_timeout(OVERDUE * 4).is_err(), "no frame is waited for any more");
    }
}
