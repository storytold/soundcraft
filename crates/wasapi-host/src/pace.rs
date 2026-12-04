//! Whether an exclusive render stream keeps up with its rate, and the period to reopen it at when
//! it does not (#1963). Pure code, so it is tested on every platform.
//!
//! In exclusive event-driven mode the driver signals the event once per period and the stream
//! writes one period each time. Some drivers signal at their own buffer instead: the RME Fireface
//! UFX with its driver buffer at 256 frames, opened at the 144-frame minimum period, signals every
//! 5.33 ms (256 frames at 48 kHz), so 144 frames go out per 256 frames of time and the device
//! position advances at 0.56 × the rate. Nothing fails (no timeout, no error, `ReleaseBuffer`
//! succeeds), but the output does not play. Measured on Windows with `SC_WASAPI_DIAG`
//! (wintest/1963-diag): ask 64 → 144 frames on RME 256 advanced 27216 frames in 1.0019 s; ask
//! 256 advanced at the rate and played.
//!
//! [`PaceCheck`] watches the frames handed to the driver (one period per event; the device
//! position followed exactly these in the measurement) against QPC for [`WINDOW_HNS`] after a few
//! warm-up passes; below [`MIN_RATIO`] of the rate the stream does not keep up, and the time
//! between events gives the driver's own period (`driver_frames` of [`Pace::Slow`]).
//! [`next_buffer`] picks the period to reopen at.

/// Passes skipped before the measurement starts (the primed buffer and the first events).
pub const WARMUP_PASSES: u32 = 3;
/// How long the position is measured: 0.3 s.
pub const WINDOW_HNS: u64 = 3_000_000;
/// With no verdict this long after the first pass (events too rare to measure), the stream does
/// not keep up: at least 1 s, longer for a long period ([`give_up_hns`]).
pub const GIVE_UP_HNS: u64 = 10_000_000;
/// The longest [`give_up_hns`]: 8 s, inside the 10 s the caller waits for a stream to open. The
/// longest buffer the Playback Engine takes, 8192 frames, needs 6.4 s at 8 kHz.
pub const MAX_GIVE_UP_HNS: u64 = 80_000_000;
/// The share of the rate the position must advance at.
pub const MIN_RATIO: f64 = 0.9;

/// The verdict on a stream's pace.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Pace {
    /// The frames go out at (about) the rate.
    Keeps { ratio: f64 },
    /// The frames go out slower than [`MIN_RATIO`] of the rate.
    Slow {
        /// How fast it advances, as a share of the rate.
        ratio: f64,
        /// The mean time between the driver's events, in 100 ns units (0 when no event came).
        event_interval_hns: u64,
        /// That time as frames at the rate: the period the driver really runs at (0: unknown).
        driver_frames: u32,
    },
}

/// Watches one stream's first passes: feed it every pass with [`PaceCheck::pass`] (an event and
/// the frames handed to the driver so far) or [`PaceCheck::idle`] (a wait that timed out), until one returns a verdict.
#[derive(Debug, Clone)]
pub struct PaceCheck {
    rate: u32,
    give_up: u64,
    first: Option<u64>,
    warm: u32,
    start: Option<(u64, u64)>,
    passes: u64,
}

/// How long [`PaceCheck`] waits for a verdict on a stream opened at `period_frames` at `rate`:
/// [`GIVE_UP_HNS`], or, for a long period, the time a stream that keeps up needs for one: the
/// first event up to a period after the first timed-out wait, [`WARMUP_PASSES`], the pass that
/// starts the window, [`WINDOW_HNS`] rounded up to whole periods, and a period to spare. So an
/// exclusive stream at, say, 16384 frames at 48 kHz (341 ms) is measured, not given up on after
/// three passes; a device that sends no event still gets a verdict, within [`MAX_GIVE_UP_HNS`].
pub fn give_up_hns(period_frames: u32, rate: u32) -> u64 {
    let period = if rate == 0 { 0 } else { u64::from(period_frames) * 10_000_000 / u64::from(rate) };
    GIVE_UP_HNS.max(period.saturating_mul(u64::from(WARMUP_PASSES) + 3).saturating_add(WINDOW_HNS)).min(MAX_GIVE_UP_HNS)
}

impl PaceCheck {
    /// The check for a stream opened at `period_frames` (one period per event) at `rate`.
    pub fn new(rate: u32, period_frames: u32) -> PaceCheck {
        PaceCheck { rate, give_up: give_up_hns(period_frames, rate), first: None, warm: 0, start: None, passes: 0 }
    }

    /// An event at QPC `t_100ns`, with `position_frames` handed to the driver so far: the verdict
    /// once [`WINDOW_HNS`] has been measured.
    pub fn pass(&mut self, t_100ns: u64, position_frames: u64) -> Option<Pace> {
        self.first.get_or_insert(t_100ns);
        if self.warm < WARMUP_PASSES {
            self.warm += 1;
            return self.idle(t_100ns);
        }
        let Some((t0, p0)) = self.start else {
            self.start = Some((t_100ns, position_frames));
            return self.idle(t_100ns);
        };
        self.passes += 1;
        let dt = t_100ns.saturating_sub(t0);
        if dt < WINDOW_HNS {
            return self.idle(t_100ns);
        }
        let expected = f64::from(self.rate) * dt as f64 / 1e7;
        let ratio = if expected > 0.0 { position_frames.saturating_sub(p0) as f64 / expected } else { 0.0 };
        if ratio >= MIN_RATIO {
            return Some(Pace::Keeps { ratio });
        }
        let interval = dt / self.passes.max(1);
        Some(Pace::Slow { ratio, event_interval_hns: interval, driver_frames: frames_of(interval, self.rate) })
    }

    /// A pass with no event (the wait timed out) at `t_100ns`: [`Pace::Slow`] once
    /// [`give_up_hns`] has gone by without a verdict.
    pub fn idle(&mut self, t_100ns: u64) -> Option<Pace> {
        let first = *self.first.get_or_insert(t_100ns);
        if t_100ns.saturating_sub(first) < self.give_up {
            return None;
        }
        let interval = match self.start {
            Some((t0, _)) if self.passes > 0 => t_100ns.saturating_sub(t0) / self.passes,
            _ => 0,
        };
        Some(Pace::Slow { ratio: 0.0, event_interval_hns: interval, driver_frames: frames_of(interval, self.rate) })
    }
}

fn frames_of(hns: u64, rate: u32) -> u32 {
    u32::try_from((u128::from(hns) * u128::from(rate) + 5_000_000) / 10_000_000).unwrap_or(u32::MAX)
}

/// The buffer to reopen a stream at that runs `current` frames and did not keep up, the driver's
/// events coming every `driver_frames` (0: unknown): the smallest of `candidates` (the periods
/// [`crate::period::DevicePeriod::candidates`] gives, in frames, ascending, ending at the default)
/// at or above both the driver's period and `current + 1`, capped at the largest candidate (the
/// default period). `None` when no candidate is larger than `current`: nothing left to try.
pub fn next_buffer(current: u32, driver_frames: u32, candidates: &[u32]) -> Option<u32> {
    let target = driver_frames.max(current.saturating_add(1));
    let larger = candidates.iter().copied().filter(|&c| c > current);
    larger.clone().filter(|&c| c >= target).min().or_else(|| larger.max())
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    /// A fake driver: an event every `interval_frames` of time, `per_event` frames of position
    /// each time. Returns the verdict and the time it came at (ms after the first event).
    fn run(interval_frames: u32, per_event: u64) -> (Pace, f64) {
        let mut check = PaceCheck::new(RATE, u32::try_from(per_event).unwrap_or(0));
        let step = 1e7 * f64::from(interval_frames) / f64::from(RATE);
        for i in 0..10_000u64 {
            let t = (i as f64 * step) as u64;
            if let Some(p) = check.pass(1_000_000_000 + t, i * per_event) {
                return (p, t as f64 / 1e4);
            }
        }
        panic!("no verdict")
    }

    /// The RME UFX on driver buffer 256 at the 144 minimum (measured: events every 5.33 ms, 144
    /// frames each, 0.5625 ×): slow, the driver at 256, said within 0.5 s.
    #[test]
    fn events_at_the_drivers_buffer_are_slow() {
        let (p, at_ms) = run(256, 144);
        let Pace::Slow { ratio, event_interval_hns, driver_frames } = p else { panic!("{p:?}") };
        assert!((ratio - 0.5625).abs() < 0.01, "{ratio}");
        assert_eq!(driver_frames, 256);
        assert!((53_300..=53_400).contains(&event_interval_hns), "{event_interval_hns}");
        assert!(at_ms < 500.0, "said at {at_ms} ms");
    }

    /// The same device at 256 (events every 256 frames, 256 each), and the RME on buffer 64 at
    /// 144 (events every 144 frames): they keep up.
    #[test]
    fn a_stream_at_its_rate_keeps_up() {
        for (interval, per) in [(256, 256), (144, 144), (480, 480), (32, 32)] {
            let (p, _) = run(interval, per);
            assert!(matches!(p, Pace::Keeps { ratio } if (ratio - 1.0).abs() < 0.02), "{interval}: {p:?}");
        }
    }

    /// Passes with no frames (a `GetBuffer` with no packet each time) while events come at the
    /// period are slow too (silence still goes out as frames, so this is never a quiet stream).
    #[test]
    fn a_position_that_stands_still_is_slow() {
        let (p, _) = run(144, 0);
        assert!(matches!(p, Pace::Slow { ratio, driver_frames: 144, .. } if ratio == 0.0), "{p:?}");
    }

    /// Jitter of a few percent is not slow.
    #[test]
    fn a_little_jitter_keeps_up() {
        let (p, _) = run(144, 135);
        assert!(matches!(p, Pace::Keeps { .. }), "{p:?}");
    }

    /// No event at all: slow, interval unknown, after GIVE_UP_HNS of timeouts.
    #[test]
    fn no_events_give_up_after_a_second() {
        let mut check = PaceCheck::new(RATE, 144);
        let mut verdict = None;
        for k in 0..20u64 {
            if let Some(p) = check.idle(k * 2_000_000) {
                verdict = Some((p, k));
                break;
            }
        }
        assert_eq!(verdict, Some((Pace::Slow { ratio: 0.0, event_interval_hns: 0, driver_frames: 0 }, 5)));
    }

    /// #1963 review: a long period that keeps up gets its verdict (before: at 16384 frames at
    /// 48 kHz, 341 ms, the 1 s deadline ran out on the pass that starts the window, slow at ratio
    /// 0). The first event comes a period after Start, after the 200 ms waits time out on the way.
    #[test]
    fn a_long_period_that_keeps_up_is_measured() {
        for (rate, period) in [(48_000u32, 16_384u32), (8_000, 8_192), (32_000, 8_192), (44_100, 8_192)] {
            let mut check = PaceCheck::new(rate, period);
            let step = 10_000_000 * u64::from(period) / u64::from(rate);
            let mut verdict = None;
            // QPC in 100 ns: the waits time out every 200 ms until the first event.
            'run: for k in 1..(step / 2_000_000 + 1) {
                if let Some(p) = check.idle(k * 2_000_000) {
                    verdict = Some(p);
                    break 'run;
                }
            }
            if verdict.is_none() {
                for i in 0..20u64 {
                    if let Some(p) = check.pass(step * (i + 1), i * u64::from(period)) {
                        verdict = Some(p);
                        break;
                    }
                }
            }
            assert!(matches!(verdict, Some(Pace::Keeps { ratio }) if (ratio - 1.0).abs() < 0.02), "{period} at {rate}: {verdict:?}");
        }
    }

    /// No event at a long period still gives up, after that period's longer deadline.
    #[test]
    fn no_events_at_a_long_period_give_up_later() {
        let deadline = give_up_hns(16_384, RATE);
        assert_eq!(deadline, 6 * 3_413_333 + WINDOW_HNS);
        assert_eq!(give_up_hns(144, RATE), GIVE_UP_HNS, "short periods: 1 s as before");
        assert!(give_up_hns(8_192, 8_000) < MAX_GIVE_UP_HNS, "the Playback Engine's longest buffer at 8 kHz");
        assert_eq!(give_up_hns(u32::MAX, 8_000), MAX_GIVE_UP_HNS, "never past the open's own wait");
        let mut check = PaceCheck::new(RATE, 16_384);
        assert_eq!(check.idle(0), None);
        assert_eq!(check.idle(deadline - 1), None);
        assert!(matches!(check.idle(deadline), Some(Pace::Slow { ratio, driver_frames: 0, .. }) if ratio == 0.0));
    }

    /// The UFX: 144 slow with events at 256 → 256; a driver at 300 → the next candidate up
    /// (432 = 3 × 144); past the default → the default; at the default → nothing left.
    #[test]
    fn the_next_buffer_covers_the_drivers_period() {
        let c = [144, 256, 288, 432, 480];
        assert_eq!(next_buffer(144, 256, &c), Some(256));
        assert_eq!(next_buffer(144, 300, &c), Some(432));
        assert_eq!(next_buffer(144, 1024, &c), Some(480), "capped at the default");
        assert_eq!(next_buffer(144, 0, &c), Some(256), "unknown: the next one up");
        assert_eq!(next_buffer(144, 144, &c), Some(256), "never the same size again");
        assert_eq!(next_buffer(480, 1024, &c), None, "the default is the last");
    }
}
