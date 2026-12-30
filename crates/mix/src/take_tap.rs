//! The audio of an instrument-fed track on its way into its take.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicUsize, Ordering};

use soundcraft_model::TrackId;
use soundcraft_time::Samples;

/// The tap of each armed take that records an instrument's output, by its track.
pub type TakeTaps = HashMap<TrackId, Arc<TakeTap>>;

/// Seconds of audio the writer may fall behind before some is lost.
const RING_SECONDS: usize = 4;
/// No start position was given.
const NO_START: Samples = Samples::MIN;

/// What an audio track hears of an instrument while it records, shared with the take's writer
/// thread. One thread pushes (the audio thread) and one pops (the writer). It is a ring of atomics,
/// so it needs no lock, never blocks and never allocates after it is made. Blocks the writer was too
/// slow for are made up for with as much silence, so the take keeps its timing, and counted.
#[derive(Debug)]
pub struct TakeTap {
    channels: usize,
    slots: Box<[AtomicU32]>,
    mask: usize,
    head: AtomicUsize,
    tail: AtomicUsize,
    /// Where on the timeline the take starts, or [`NO_START`].
    start: AtomicI64,
    /// The first block has been pushed.
    begun: AtomicBool,
    /// Frames still to be left out at the start of the take.
    skip: AtomicUsize,
    /// Frames of silence to queue before the next block.
    owed: AtomicUsize,
    /// Frames lost while the ring was full.
    lost: AtomicUsize,
}

impl TakeTap {
    /// A tap for a take of `channels` channels at `rate`, the session's.
    pub fn new(channels: usize, rate: u32) -> Arc<Self> {
        Self::with_frames(channels, (rate as usize).clamp(8_000, 1 << 20) * RING_SECONDS)
    }

    fn with_frames(channels: usize, frames: usize) -> Arc<Self> {
        let channels = channels.max(1);
        let n = frames.saturating_mul(channels).clamp(2, 1 << 25).next_power_of_two();
        Arc::new(TakeTap {
            channels,
            slots: (0..n).map(|_| AtomicU32::new(0)).collect(),
            mask: n - 1,
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
            start: AtomicI64::new(NO_START),
            begun: AtomicBool::new(false),
            skip: AtomicUsize::new(0),
            owed: AtomicUsize::new(0),
            lost: AtomicUsize::new(0),
        })
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    /// The take starts at `pos` on the timeline, whichever block is pushed first: for punching in
    /// while playing. Call it before the pass begins. Without it the first block starts the take.
    pub fn start_at(&self, pos: Samples) {
        self.start.store(pos, Ordering::Relaxed);
    }

    /// Frames lost so far because the writer was too slow.
    pub fn lost(&self) -> usize {
        self.lost.load(Ordering::Relaxed)
    }

    /// Queue `frames` frames of `planar`, rendered at `pos` by an instrument whose sound is
    /// `latency` frames late. Audio thread only.
    pub fn push(&self, planar: &[Vec<f32>], frames: usize, pos: Samples, latency: usize) {
        if !self.begun.swap(true, Ordering::Relaxed) {
            let start = self.start.load(Ordering::Relaxed);
            // A start further off than the ring is long isn't this pass's: the transport was moved.
            let ring = self.slots.len() / self.channels;
            let gap = pos.checked_sub(start).filter(|_| start != NO_START).and_then(|g| usize::try_from(g).ok()).filter(|g| *g <= ring).unwrap_or(0);
            self.owed.store(gap.saturating_sub(latency), Ordering::Relaxed);
            self.skip.store(latency.saturating_sub(gap), Ordering::Relaxed);
        }
        let skipped = self.skip.load(Ordering::Relaxed).min(frames);
        self.skip.fetch_sub(skipped, Ordering::Relaxed);
        let owed = self.owed.load(Ordering::Relaxed);
        let mut left = owed - self.queue(owed, |_, _| 0.0);
        let new = frames - skipped;
        let kept = if left == 0 {
            self.queue(new, |f, c| planar.get(c).and_then(|x| x.get(skipped + f)).copied().filter(|x| x.is_finite()).unwrap_or(0.0))
        } else {
            0
        };
        left = left.saturating_add(new - kept);
        self.owed.store(left, Ordering::Relaxed);
        self.lost.fetch_add(new - kept, Ordering::Relaxed);
    }

    /// Queue up to `frames` whole frames (`sample(frame, channel)`); returns how many fit.
    fn queue(&self, frames: usize, sample: impl Fn(usize, usize) -> f32) -> usize {
        let head = self.head.load(Ordering::Relaxed);
        let free = self.slots.len().saturating_sub(head.wrapping_sub(self.tail.load(Ordering::Acquire)));
        let n = frames.min(free / self.channels);
        for f in 0..n {
            for c in 0..self.channels {
                if let Some(slot) = self.slots.get(head.wrapping_add(f * self.channels + c) & self.mask) {
                    slot.store(sample(f, c).to_bits(), Ordering::Relaxed);
                }
            }
        }
        self.head.store(head.wrapping_add(n * self.channels), Ordering::Release);
        n
    }

    /// Take everything pushed so far, interleaved, in whole frames. Writer thread only.
    pub fn pop_all(&self, out: &mut Vec<f32>) {
        let (tail, head) = (self.tail.load(Ordering::Relaxed), self.head.load(Ordering::Acquire));
        out.extend(
            (0..head.wrapping_sub(tail))
                .map(|i| self.slots.get(tail.wrapping_add(i) & self.mask).map_or(0.0, |s| f32::from_bits(s.load(Ordering::Relaxed)))),
        );
        self.tail.store(head, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn popped(tap: &TakeTap) -> Vec<f32> {
        let mut out = Vec::new();
        tap.pop_all(&mut out);
        out
    }

    #[test]
    fn frames_a_slow_writer_loses_are_counted_and_become_silence() {
        let tap = TakeTap::with_frames(3, 5); // 16 slots: five whole frames
        let block = |x: f32| vec![vec![x; 4], vec![-x; 4], vec![x; 4]];
        tap.push(&block(1.0), 4, 0, 0);
        tap.push(&block(2.0), 4, 4, 0);
        let mut out = popped(&tap);
        assert_eq!(tap.lost(), 3);
        tap.push(&block(3.0), 1, 8, 0);
        out.extend(popped(&tap));
        let left: Vec<f32> = out.iter().step_by(3).copied().collect();
        assert_eq!(left, [1.0, 1.0, 1.0, 1.0, 2.0, 0.0, 0.0, 0.0, 3.0]);
        assert!(out.chunks(3).all(|f| f[1] == -f[0] && f[2] == f[0]), "channels never shift");
    }

    #[test]
    fn a_take_starts_where_it_was_punched_in() {
        let block = [vec![1.0, 2.0, 3.0, 4.0]];
        for (pos, latency, want) in
            [(100, 0, vec![1.0, 2.0, 3.0, 4.0]), (102, 0, vec![0.0, 0.0, 1.0, 2.0, 3.0, 4.0]), (100, 3, vec![4.0]), (102, 3, vec![2.0, 3.0, 4.0])]
        {
            let tap = TakeTap::new(1, 48_000);
            tap.start_at(100);
            tap.push(&block, 4, pos, latency);
            assert_eq!(popped(&tap), want, "the first block at {pos}, {latency} late");
        }
    }
}
