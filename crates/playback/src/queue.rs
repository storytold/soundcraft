//! The queue from the control thread to the audio callback. The standard library's unbounded one frees a block of its
//! storage in the receiver every 31 messages; this one makes its room once.

use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, SendError, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex, PoisonError};

/// What the callback finds without the sender's help. More waits with the sender, as with a device that stands still.
const ROOM: usize = 1024;

pub(crate) struct Sender<T> {
    tx: SyncSender<T>,
    /// Sent while the queue was full, oldest first. The receiver never touches it.
    waiting: Arc<Mutex<VecDeque<T>>>,
}

impl<T> Clone for Sender<T> {
    fn clone(&self) -> Self {
        Self { tx: self.tx.clone(), waiting: Arc::clone(&self.waiting) }
    }
}

pub(crate) fn channel<T>() -> (Sender<T>, Receiver<T>) {
    let (tx, rx) = sync_channel(ROOM);
    (Sender { tx, waiting: Arc::default() }, rx)
}

impl<T> Sender<T> {
    /// Never blocks on the receiver. An error when it is gone.
    pub(crate) fn send(&self, message: T) -> Result<(), SendError<T>> {
        let mut waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
        waiting.push_back(message);
        self.pass_on(&mut waiting)
    }

    /// Passes on what waits, as far as there is room now.
    pub(crate) fn flush(&self) {
        let _ = self.pass_on(&mut self.waiting.lock().unwrap_or_else(PoisonError::into_inner));
    }

    fn pass_on(&self, waiting: &mut VecDeque<T>) -> Result<(), SendError<T>> {
        while let Some(next) = waiting.pop_front() {
            match self.tx.try_send(next) {
                Ok(()) => {}
                Err(TrySendError::Full(next)) => {
                    waiting.push_front(next);
                    break;
                }
                Err(TrySendError::Disconnected(next)) => return Err(SendError(next)),
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn more_than_there_is_room_for_arrives_in_order() {
        let (tx, rx) = channel();
        let sent = ROOM * 3;
        for i in 0..sent {
            tx.send(i).unwrap();
        }
        let mut got = Vec::new();
        while got.len() < sent {
            let had = got.len();
            got.extend(rx.try_iter());
            assert!(got.len() > had);
            tx.flush();
        }
        assert!(got.into_iter().eq(0..sent));
        drop(rx);
        assert!(tx.send(0).is_err());
    }
}
