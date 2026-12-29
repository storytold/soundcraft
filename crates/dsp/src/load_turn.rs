//! Turns for making hosted plugins on a thread that must not stand still, such as the window's.
//!
//! A plugin's own code can take a second or more to start, and must run on that thread. A session full of them would
//! hold the window up until the last one is in, so such a thread calls [`begin`] once per frame and makes one plugin in
//! that turn. The others are put off ([`put_off`]) to the turns after it. A thread that never calls [`begin`] has no
//! limit.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::sync::{Mutex, MutexGuard, PoisonError};

#[derive(Default)]
struct PutOff {
    ids: BTreeSet<String>,
    /// How many are done with.
    ended: u64,
}

static PUT_OFF: Mutex<PutOff> = Mutex::new(PutOff { ids: BTreeSet::new(), ended: 0 });

thread_local! {
    /// Whether this thread's turn is used up; `None` without turns.
    static USED: Cell<Option<bool>> = const { Cell::new(None) };
}

fn lock() -> MutexGuard<'static, PutOff> {
    PUT_OFF.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Starts a turn on this thread.
pub fn begin() {
    USED.set(Some(false));
}

/// Whether this thread has made its plugin of this turn.
pub fn used_up() -> bool {
    USED.get() == Some(true)
}

/// Uses up this thread's turn, for making plugin `id`.
pub fn take(id: &str) {
    if USED.get().is_some() {
        USED.set(Some(true));
    }
    done(id);
}

/// Leaves the first use of plugin `id` to a later turn.
pub fn put_off(id: &str) {
    let mut p = lock();
    if !p.ids.contains(id) {
        p.ids.insert(id.to_owned());
    }
}

/// Plugin `id` isn't put off any more.
pub fn done(id: &str) {
    let mut p = lock();
    if p.ids.remove(id) {
        p.ended += 1;
    }
}

/// Whether plugin `id` is put off.
pub fn is_put_off(id: &str) -> bool {
    lock().ids.contains(id)
}

/// A plugin that is put off.
pub fn next() -> Option<String> {
    lock().ids.first().cloned()
}

/// How many plugins are put off, and how many were and are done with.
pub fn counts() -> (usize, u64) {
    let p = lock();
    (p.ids.len(), p.ended)
}
