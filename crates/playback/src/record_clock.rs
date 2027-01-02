//! Capture and playback positions in the shared ASIO callback sequence.
//!
//! CPAL's ASIO backend dispatches the already-open output before the input added to the same
//! driver. Both see the same hardware cycle. Counting it avoids rounding short buffers to the
//! driver's millisecond callback timestamps; endpoint timestamps still supply its latencies.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

#[derive(Default)]
pub(crate) struct OutputClock {
    pub(crate) cycle: AtomicU64,
    pub(crate) first_play: Stamp,
}

#[derive(Default)]
pub(crate) struct Stamp {
    cycle: AtomicU64,
    latency_ns: AtomicU64,
    frames: AtomicU64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Block {
    pub(crate) cycle: u64,
    pub(crate) latency_ns: u64,
    pub(crate) frames: u64,
}

impl Stamp {
    pub(crate) fn clear(&self) {
        self.cycle.store(0, Ordering::Release);
    }

    pub(crate) fn write(&self, cycle: u64, latency: Duration, frames: usize) {
        self.latency_ns.store(latency.as_nanos() as u64, Ordering::Relaxed);
        self.frames.store(frames as u64, Ordering::Relaxed);
        self.cycle.store(cycle, Ordering::Release);
    }

    pub(crate) fn read(&self) -> Option<Block> {
        let cycle = self.cycle.load(Ordering::Acquire);
        (cycle != 0).then(|| Block { cycle, latency_ns: self.latency_ns.load(Ordering::Relaxed), frames: self.frames.load(Ordering::Relaxed) })
    }
}

/// The callback cycle an input's first block belongs to, from the output clock's count read in
/// the input's callback. An input that runs before the output in each device cycle (`first`, an
/// input opened first) reads the count before the output raises it for that cycle: one less than
/// an input that runs after the output reads in the same cycle.
pub(crate) fn cycle_of_input(count: u64, first: bool) -> u64 {
    count.wrapping_add(u64::from(first))
}

/// Number of samples by which a raw take's first sample predates the audible play origin.
pub(crate) fn placement_offset(input: Block, output: Block, rate: u32) -> Option<i64> {
    if input.frames == 0 || input.frames != output.frames || rate == 0 {
        return None;
    }
    let phase = (i128::from(output.cycle) - i128::from(input.cycle)) * i128::from(input.frames);
    let latency_ns = i128::from(input.latency_ns) + i128::from(output.latency_ns);
    let latency = (latency_ns * i128::from(rate) + 500_000_000) / 1_000_000_000;
    let offset = i64::try_from(phase + latency).ok()?;
    // Reject discontinuous or stale pairs instead of shifting a take an implausible amount.
    (offset.unsigned_abs() <= u64::from(rate) / 2).then_some(offset)
}

#[cfg(test)]
mod tests {
    use super::{Block, OutputClock, cycle_of_input, placement_offset};
    use std::sync::atomic::Ordering;

    #[test]
    fn uses_the_signed_callback_difference_and_driver_latency() {
        let input = Block { cycle: 3103, latency_ns: 6_333_333, frames: 256 };
        let output = Block { cycle: 3104, latency_ns: 15_166_667, frames: 256 };
        assert_eq!(placement_offset(input, output, 48_000), Some(1288));
        assert_eq!(placement_offset(Block { cycle: 3104, ..input }, output, 48_000), Some(1032));
        assert_eq!(placement_offset(Block { cycle: 3105, ..input }, output, 48_000), Some(776));
        assert_eq!(placement_offset(input, Block { frames: 512, ..output }, 48_000), None);
        assert_eq!(placement_offset(input, Block { cycle: 4000, ..output }, 48_000), None);
    }

    /// One device cycle: the output's callback raises the count and, on its first playing block,
    /// stamps it; the input's callback reads the count, before or after the output's.
    fn placement(input_runs_first: bool, latencies: (u64, u64)) -> Option<i64> {
        let clock = OutputClock::default();
        let frames = 256;
        let mut input = None;
        for cycle in 1..=6u64 {
            let read = |input: &mut Option<Block>| {
                // The take's first block is the one of the third cycle.
                if cycle == 3 {
                    let count = clock.cycle.load(Ordering::Relaxed);
                    *input = Some(Block { cycle: cycle_of_input(count, input_runs_first), latency_ns: latencies.0, frames });
                }
            };
            if input_runs_first {
                read(&mut input);
            }
            let count = clock.cycle.fetch_add(1, Ordering::Relaxed) + 1;
            if cycle == 3 {
                clock.first_play.write(count, std::time::Duration::from_nanos(latencies.1), frames as usize);
            }
            if !input_runs_first {
                read(&mut input);
            }
        }
        placement_offset(input?, clock.first_play.read()?, 48_000)
    }

    #[test]
    fn an_input_running_first_in_each_cycle_is_placed_as_one_running_after_the_output() {
        for latencies in [(6_333_333, 15_166_667), (0, 0), (20_000_000, 1_000_000)] {
            let after = placement(false, latencies);
            assert!(after.is_some());
            assert_eq!(placement(true, latencies), after);
        }
        // Without the count moved on, it is one buffer off.
        assert_ne!(cycle_of_input(5, false), cycle_of_input(5, true));
    }
}
