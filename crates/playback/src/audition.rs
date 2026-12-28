//! Notes the editor auditions on one track's instrument ([`soundcraft_mix::Audition`]), on their
//! way from the UI thread to the audio callback.
//!
//! The queue has a fixed size and the callback takes what is in it without locking or
//! allocating. A note that does not fit is never dropped silently: it may be a release, so the
//! queue says so ([`AuditionQueue::take_lost`]) and the engine releases every auditioned note
//! after the ones it got.

use soundcraft_mix::{Audition, AuditionEvent};
use soundcraft_model::TrackId;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

/// Auditions waiting for the callback, which takes them all. A person plays a few per second.
pub(crate) const AUDITIONS: usize = 256;

/// A fixed-size queue of auditions for one reader; writers take turns. Lock-free for the reader.
pub(crate) struct AuditionQueue {
    tracks: Vec<AtomicU64>,
    events: Vec<AtomicU32>,
    write: AtomicUsize,
    read: AtomicUsize,
    writers: Mutex<()>,
    lost: AtomicBool,
    /// How many times a Play, Stop or Locate cut the queue ([`Self::cut`]).
    cuts: AtomicU64,
}

impl Default for AuditionQueue {
    fn default() -> Self {
        let n = AUDITIONS.next_power_of_two();
        AuditionQueue {
            tracks: (0..n).map(|_| AtomicU64::new(0)).collect(),
            events: (0..n).map(|_| AtomicU32::new(0)).collect(),
            write: AtomicUsize::new(0),
            read: AtomicUsize::new(0),
            writers: Mutex::new(()),
            lost: AtomicBool::new(false),
            cuts: AtomicU64::new(0),
        }
    }
}

/// An event as one word: a kind byte, the note and the velocity.
fn pack(e: AuditionEvent) -> u32 {
    match e {
        AuditionEvent::On { note, velocity } => u32::from_be_bytes([0, 1, note, velocity]),
        AuditionEvent::Off { note } => u32::from_be_bytes([0, 2, note, 0]),
        AuditionEvent::AllOff => u32::from_be_bytes([0, 3, 0, 0]),
    }
}

fn unpack(v: u32) -> AuditionEvent {
    match v.to_be_bytes() {
        [_, 1, note, velocity] => AuditionEvent::On { note, velocity },
        [_, 2, note, _] => AuditionEvent::Off { note },
        // Only `pack` writes the queue; anything else releases rather than sounds.
        _ => AuditionEvent::AllOff,
    }
}

impl AuditionQueue {
    /// UI thread: queue `a` for the callback. False when the queue is full: the note is dropped,
    /// and the engine releases every auditioned note at its next block.
    pub(crate) fn push(&self, a: Audition) -> bool {
        let _turn = self.writers.lock().unwrap_or_else(PoisonError::into_inner);
        let n = self.events.len();
        let w = self.write.load(Ordering::Relaxed);
        let (Some(t), Some(e)) = (self.tracks.get(w % n), self.events.get(w % n)) else { return false };
        if w.wrapping_sub(self.read.load(Ordering::Acquire)) >= n {
            self.lost.store(true, Ordering::Release);
            return false;
        }
        t.store(a.track.0, Ordering::Relaxed);
        e.store(pack(a.event), Ordering::Relaxed);
        self.write.store(w.wrapping_add(1), Ordering::Release);
        true
    }

    /// Audio thread: where the queue ends now. Every audition accepted so far is before it.
    pub(crate) fn end(&self) -> usize {
        self.write.load(Ordering::Acquire)
    }

    /// UI thread, for a Play, Stop or Locate: where the queue ends now, so that the auditions accepted
    /// before the command never sound after it ([`before`]). Counted ([`Self::cuts`]).
    pub(crate) fn cut(&self) -> usize {
        let _turn = self.writers.lock().unwrap_or_else(PoisonError::into_inner);
        self.cuts.fetch_add(1, Ordering::Relaxed);
        self.write.load(Ordering::Relaxed)
    }

    /// How many cuts there have been: a change says a Play, Stop or Locate went out meanwhile.
    pub(crate) fn cuts(&self) -> u64 {
        self.cuts.load(Ordering::Relaxed)
    }

    /// Audio thread: where the next [`Self::pop_before`] reads.
    pub(crate) fn next(&self) -> usize {
        self.read.load(Ordering::Relaxed)
    }

    /// Audio thread: the next audition before `end` ([`Self::end`]), oldest first.
    pub(crate) fn pop_before(&self, end: usize) -> Option<Audition> {
        let n = self.events.len();
        let r = self.read.load(Ordering::Relaxed);
        if r == end {
            return None;
        }
        let a = Audition {
            track: TrackId(self.tracks.get(r % n)?.load(Ordering::Relaxed)),
            event: unpack(self.events.get(r % n)?.load(Ordering::Relaxed)),
        };
        self.read.store(r.wrapping_add(1), Ordering::Release);
        Some(a)
    }

    /// Audio thread: whether an audition was dropped since the last call. Ask before reading
    /// where the queue ends ([`Self::end`]): every audition accepted before the dropped one is
    /// then before that end, so the release that recovers from the loss comes after all of them.
    pub(crate) fn take_lost(&self) -> bool {
        self.lost.swap(false, Ordering::AcqRel)
    }
}

/// Whether queue place `at` comes before `cut` (places count up and wrap around).
pub(crate) fn before(at: usize, cut: usize) -> bool {
    let d = cut.wrapping_sub(at);
    d != 0 && d <= usize::MAX / 2
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auditions_come_out_in_order_and_a_full_queue_says_it_dropped_one() {
        let q = AuditionQueue::default();
        let on = |track, note| Audition { track: TrackId(track), event: AuditionEvent::On { note, velocity: 90 } };
        let sent = [
            on(7, 60),
            Audition { track: TrackId(7), event: AuditionEvent::Off { note: 60 } },
            Audition { track: TrackId(u64::MAX), event: AuditionEvent::AllOff },
        ];
        assert!(sent.iter().all(|a| q.push(*a)));
        let got: Vec<_> = std::iter::from_fn(|| q.pop_before(q.end())).collect();
        assert_eq!(got, sent);
        assert!(!q.take_lost());
        // Fill it: the one that does not fit is reported, once.
        while q.push(on(1, 1)) {}
        assert!(q.take_lost());
        assert!(!q.take_lost());
        // Taking one out makes room again.
        let end = q.end();
        assert!(q.pop_before(end).is_some());
        assert!(q.push(on(1, 2)));
        // What came after the end that was read waits for the next read.
        while q.pop_before(end).is_some() {}
        assert_eq!(q.pop_before(q.end()), Some(on(1, 2)));
    }
}
