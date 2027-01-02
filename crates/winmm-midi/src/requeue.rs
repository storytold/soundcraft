//! Queueing SysEx buffers again, away from the driver's callback.
//!
//! Microsoft's documentation of `MidiInProc` says not to call multimedia functions from inside
//! the callback, as doing so can cause a deadlock. So the callback does not queue a buffer the
//! driver gave back: it asks ([`Requeue::ask`]: a lock and a wake-up, no WinMM call, no
//! allocation), and a thread of the connection's queues it ([`Requeue::run`]). Closing stops that
//! thread ([`Requeue::stop`]) and waits for it before the handle is reset and closed, so no buffer
//! is queued while it closes.

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

/// The buffers waiting to be queued again, shared by the callback and the thread that queues them.
pub(crate) struct Requeue {
    pending: Mutex<Pending>,
    wake: Condvar,
}

struct Pending {
    /// The buffers asked for, oldest first; each at most once.
    buffers: VecDeque<usize>,
    stopped: bool,
}

impl Requeue {
    /// For a connection with `buffers` SysEx buffers: room for each, so that asking never allocates.
    pub(crate) fn new(buffers: usize) -> Requeue {
        Requeue { pending: Mutex::new(Pending { buffers: VecDeque::with_capacity(buffers), stopped: false }), wake: Condvar::new() }
    }

    fn lock(&self) -> MutexGuard<'_, Pending> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The callback: buffer `index` came back and is to be queued again. Returns at once; once
    /// stopped, nothing more is queued.
    pub(crate) fn ask(&self, index: usize) {
        let mut p = self.lock();
        if p.stopped || p.buffers.contains(&index) {
            return;
        }
        p.buffers.push_back(index);
        drop(p);
        self.wake.notify_one();
    }

    /// The connection closes: [`Self::run`] returns, and the buffers still waiting are not queued.
    pub(crate) fn stop(&self) {
        let mut p = self.lock();
        p.stopped = true;
        p.buffers.clear();
        drop(p);
        self.wake.notify_all();
    }

    /// The queueing thread: pass each buffer asked for to `queue`, in the order asked, until
    /// stopped. `queue` is called without the lock held, so asking never waits for it.
    pub(crate) fn run(&self, mut queue: impl FnMut(usize)) {
        let mut p = self.lock();
        loop {
            if p.stopped {
                return;
            }
            if let Some(index) = p.buffers.pop_front() {
                drop(p);
                queue(index);
                p = self.lock();
                continue;
            }
            p = self.wake.wait(p).unwrap_or_else(PoisonError::into_inner);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Requeue;
    use std::sync::Arc;
    use std::sync::mpsc::{self, Receiver};
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    const WAIT: Duration = Duration::from_secs(5);
    const BRIEF: Duration = Duration::from_millis(50);

    /// A queueing thread that reports each buffer it queues.
    fn worker(requeue: &Arc<Requeue>) -> (JoinHandle<()>, Receiver<usize>) {
        let (tx, rx) = mpsc::channel();
        let r = Arc::clone(requeue);
        let handle = thread::spawn(move || {
            r.run(|i| {
                let _ = tx.send(i);
            })
        });
        (handle, rx)
    }

    #[test]
    fn buffers_asked_for_are_queued_by_the_thread_in_order() {
        let requeue = Arc::new(Requeue::new(4));
        let (handle, queued) = worker(&requeue);
        requeue.ask(2);
        requeue.ask(0);
        assert_eq!(queued.recv_timeout(WAIT), Ok(2));
        assert_eq!(queued.recv_timeout(WAIT), Ok(0));
        requeue.stop();
        assert!(handle.join().is_ok(), "stopping ends the thread");
    }

    #[test]
    fn the_thread_waits_for_a_buffer_and_queues_each_once() {
        let requeue = Arc::new(Requeue::new(4));
        requeue.ask(1);
        requeue.ask(1);
        requeue.ask(3);
        let (handle, queued) = worker(&requeue);
        assert_eq!(queued.recv_timeout(WAIT), Ok(1));
        assert_eq!(queued.recv_timeout(WAIT), Ok(3));
        assert!(queued.recv_timeout(BRIEF).is_err(), "a buffer asked for twice is queued once");
        requeue.ask(1);
        assert_eq!(queued.recv_timeout(WAIT), Ok(1), "once queued, it can be asked for again");
        requeue.stop();
        assert!(handle.join().is_ok());
    }

    #[test]
    fn asking_does_not_wait_for_a_buffer_being_queued() {
        // The first queueing blocks (a WinMM call that takes long): the callback still returns.
        let requeue = Arc::new(Requeue::new(4));
        let (entered_tx, entered) = mpsc::channel();
        let (release_tx, release) = mpsc::channel::<()>();
        let r = Arc::clone(&requeue);
        let handle = thread::spawn(move || {
            let mut queued = Vec::new();
            r.run(|i| {
                let _ = entered_tx.send(i);
                if queued.is_empty() {
                    let _ = release.recv_timeout(WAIT);
                }
                queued.push(i);
            });
            queued
        });
        requeue.ask(0);
        assert_eq!(entered.recv_timeout(WAIT), Ok(0));
        let (asked_tx, asked) = mpsc::channel();
        let r = Arc::clone(&requeue);
        let caller = thread::spawn(move || {
            r.ask(1);
            let _ = asked_tx.send(());
        });
        assert!(asked.recv_timeout(WAIT).is_ok(), "the callback returned while buffer 0 was being queued");
        let _ = release_tx.send(());
        assert_eq!(entered.recv_timeout(WAIT), Ok(1));
        requeue.stop();
        assert!(caller.join().is_ok());
        assert_eq!(handle.join().ok(), Some(vec![0, 1]));
    }

    #[test]
    fn once_stopped_nothing_waiting_or_asked_for_is_queued() {
        let requeue = Arc::new(Requeue::new(4));
        requeue.ask(0);
        requeue.stop();
        requeue.ask(1);
        let (handle, queued) = worker(&requeue);
        assert!(handle.join().is_ok(), "a stopped thread returns at once");
        assert!(queued.recv_timeout(BRIEF).is_err(), "nothing is queued while the connection closes");
    }
}
