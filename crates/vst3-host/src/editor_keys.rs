//! Transport keys pressed while a plugin's editor window had the keyboard.
//!
//! An editor is a native window of its own, so a key typed in it never reaches the app's own key
//! handling and Space could not start or stop playback. The platform's editor-window code posts
//! such keys here (from the thread that owns the window) and the UI takes them once a frame.

use std::sync::atomic::{AtomicU8, Ordering};

const NONE: u8 = 0;
const PRESENT: u8 = 1;
const SHIFT: u8 = 2;
const COMMAND: u8 = 4;

static PENDING: AtomicU8 = AtomicU8::new(NONE);

/// Remembers a Space press with its modifiers; a later press before [`take`] replaces it, so a
/// key held down or typed fast cannot queue up many toggles.
#[cfg(any(windows, test))]
pub(crate) fn post(shift: bool, command: bool) {
    PENDING.store(PRESENT | if shift { SHIFT } else { 0 } | if command { COMMAND } else { 0 }, Ordering::Release);
}

/// The Space press waiting for the UI, as `(shift, command)`, if any. Each press is returned once.
pub(crate) fn take() -> Option<(bool, bool)> {
    let v = PENDING.swap(NONE, Ordering::AcqRel);
    (v & PRESENT != 0).then_some((v & SHIFT != 0, v & COMMAND != 0))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::{Mutex, MutexGuard, PoisonError};

    /// Held by each test that uses the mailbox, which is process-wide.
    pub(crate) fn alone() -> MutexGuard<'static, ()> {
        static LOCK: Mutex<()> = Mutex::new(());
        LOCK.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[test]
    fn a_posted_key_is_taken_once_with_its_modifiers_and_a_newer_one_replaces_it() {
        let _keys = alone();
        let _ = take();
        assert_eq!(take(), None, "nothing was pressed");
        post(false, false);
        assert_eq!(take(), Some((false, false)));
        assert_eq!(take(), None, "taken keys are gone");
        post(false, false);
        post(true, false);
        assert_eq!(take(), Some((true, false)), "the newest press wins");
        post(false, true);
        assert_eq!(take(), Some((false, true)));
    }
}
