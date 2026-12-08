//! The latency the audio backend reports for each open stream: how long after an output callback
//! its first frame is heard, and how long before an input callback its first frame was captured.
//! Both come from cpal's callback timestamps (ASIO: the driver's output and input latencies;
//! WASAPI: the device position and stream latency; Core Audio: the I/O buffer plus the device
//! latency and safety offset).
//!
//! Two figures are kept per stream. Code that times audio by the latency uses the last report as
//! it came ([`ReportedLatency::get`]). The window and the commands show the largest
//! report of the last half to one second of audio ([`ReportedLatency::recent`]): WASAPI times each
//! callback against the clock when cpal reads it, so its report varies from one callback to the
//! next (a TASCAM Model 12 input in shared mode read 530 samples and, moments later, 49), and a
//! readout of the last callback alone jumps between such figures.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;

/// A report longer than this is treated as missing: it would come from a mismatched clock.
const PLAUSIBLE: Duration = Duration::from_secs(1);

/// Stored once the stream is lost: nothing is reported from then on.
const LOST: u64 = u64::MAX;

/// The shown figure is the largest report of the current bucket of this much audio and of the
/// bucket before it, so it covers between 0.5 and 1 s. Half a second holds about 50 WASAPI shared
/// periods (10 ms) and at least two callbacks at the largest buffer (8192 frames at 48 kHz is
/// 171 ms); a real change still shows within a second. Counted in the
/// stream's frames, not a wall clock, so it needs no timer on the audio thread (or in a browser).
const BUCKETS_PER_SECOND: u64 = 2;

/// What one stream's audio callback reports, read by the UI and by timing.
/// Every value is nanoseconds + 1, and 0 means nothing reported, so a zero-latency report stays
/// visible.
#[derive(Debug, Default)]
pub struct ReportedLatency {
    /// The last plausible report; [`LOST`] once the stream failed.
    last: AtomicU64,
    /// The largest plausible report in the current bucket of audio (see
    /// [`BUCKETS_PER_SECOND`]).
    current: AtomicU64,
    /// The largest plausible report in the bucket before.
    previous: AtomicU64,
    /// Frames the stream has handled in the current bucket.
    frames: AtomicU64,
}

impl ReportedLatency {
    /// Record one callback's report, for a callback of `frames` frames at `rate` Hz. A missing or
    /// implausible report keeps the last valid one, and a lost stream keeps reporting nothing.
    /// Only the stream's audio callback calls this.
    pub fn observe(&self, report: Option<Duration>, frames: usize, rate: u32) {
        let bucket = (u64::from(rate) / BUCKETS_PER_SECOND).max(1);
        let handled = self.frames.load(Relaxed).saturating_add(frames as u64);
        if handled >= bucket {
            self.previous.store(self.current.swap(0, Relaxed), Relaxed);
            self.frames.store(0, Relaxed);
        } else {
            self.frames.store(handled, Relaxed);
        }
        if let Some(latency) = report.filter(|d| *d <= PLAUSIBLE) {
            let nanos = u64::try_from(latency.as_nanos()).unwrap_or(u64::MAX).min(LOST - 2);
            self.current.fetch_max(nanos + 1, Relaxed);
            let mut seen = self.last.load(Relaxed);
            while seen != LOST {
                match self.last.compare_exchange_weak(seen, nanos + 1, Relaxed, Relaxed) {
                    Ok(_) => break,
                    Err(now) => seen = now,
                }
            }
        }
    }

    /// The stream failed (its error callback said it is gone): its figures are no longer the
    /// device's, so nothing is reported until a new stream replaces it.
    pub fn lose(&self) {
        self.last.store(LOST, Relaxed);
    }

    /// The last plausible report, or `None` before the stream reported one or after it was lost.
    /// This is the figure for timing.
    pub fn get(&self) -> Option<Duration> {
        match self.last.load(Relaxed) {
            0 | LOST => None,
            v => Some(Duration::from_nanos(v - 1)),
        }
    }

    /// The largest plausible report of the last half to one second of audio, or `None` when
    /// [`ReportedLatency::get`] is. This is the figure to show: it holds still where the
    /// per-callback report varies (WASAPI).
    pub fn recent(&self) -> Option<Duration> {
        let last = match self.last.load(Relaxed) {
            0 | LOST => return None,
            v => v,
        };
        // `last` too: it is in the window, and covers a read between the bucket swap and store.
        let largest = self.current.load(Relaxed).max(self.previous.load(Relaxed)).max(last);
        Some(Duration::from_nanos(largest - 1))
    }
}

/// A report as the window and the commands show it: a zero report is what a backend gives when it
/// does not know (seen with a Windows virtual input), so it is shown as not reported.
/// `Player::output_latency` and `Recorder::input_latency` (for timing) still return it as given.
pub fn shown(latency: Option<Duration>) -> Option<Duration> {
    latency.filter(|l| !l.is_zero())
}

/// Output latency of one callback: from the callback to when its first frame is played.
pub(crate) fn output_report(info: &cpal::OutputCallbackInfo) -> Option<Duration> {
    let t = info.timestamp();
    t.playback.checked_duration_since(t.callback)
}

/// Input latency of one callback: from when its first frame was captured to the callback.
#[cfg(not(target_os = "freebsd"))]
pub(crate) fn input_report(info: &cpal::InputCallbackInfo) -> Option<Duration> {
    let t = info.timestamp();
    t.callback.checked_duration_since(t.capture)
}

/// `latency` in frames at `rate` Hz, rounded to the nearest frame.
pub fn frames(latency: Duration, rate: u32) -> u64 {
    (latency.as_secs_f64() * f64::from(rate)).round() as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpal::{InputCallbackInfo, InputStreamTimestamp, OutputCallbackInfo, OutputStreamTimestamp, StreamInstant};

    fn at(micros: u64) -> StreamInstant {
        StreamInstant::from_micros(micros)
    }

    #[test]
    fn a_stream_reports_nothing_until_its_first_plausible_callback() {
        let latency = ReportedLatency::default();
        assert_eq!(latency.get(), None);
        latency.observe(None, 480, 48_000);
        latency.observe(Some(Duration::from_secs(2)), 480, 48_000);
        assert_eq!(latency.get(), None, "a missing or implausible report is not a measurement");
        latency.observe(Some(Duration::ZERO), 480, 48_000);
        assert_eq!(latency.get(), Some(Duration::ZERO), "zero is a valid report");
    }

    #[test]
    fn a_missing_or_implausible_report_keeps_the_last_valid_latency() {
        let latency = ReportedLatency::default();
        latency.observe(Some(Duration::from_micros(6750)), 480, 48_000);
        latency.observe(None, 480, 48_000);
        latency.observe(Some(Duration::from_secs(5)), 480, 48_000);
        assert_eq!(latency.get(), Some(Duration::from_micros(6750)));
        latency.observe(Some(Duration::from_micros(5896)), 480, 48_000);
        assert_eq!(latency.get(), Some(Duration::from_micros(5896)));
    }

    #[test]
    fn the_shown_latency_is_the_largest_recent_report_while_per_callback_reports_jump() {
        // WASAPI shared, TASCAM Model 12 at 48 kHz: the input read 530 samples and, moments later,
        // 49. Reports switching between them every 480-frame callback still read a steady 530.
        let (big, small) = (Duration::from_micros(11_042), Duration::from_micros(1_021));
        let latency = ReportedLatency::default();
        for i in 0..400 {
            latency.observe(Some(if i % 2 == 0 { big } else { small }), 480, 48_000);
            assert_eq!(latency.recent().map(|l| frames(l, 48_000)), Some(530), "callback {i}");
        }
        assert_eq!(latency.get(), Some(small), "placement keeps the raw last report");
    }

    #[test]
    fn the_shown_latency_lets_go_of_a_report_after_at_most_a_second_of_audio() {
        let latency = ReportedLatency::default();
        latency.observe(Some(Duration::from_micros(11_042)), 480, 48_000);
        // 480-frame callbacks at 48 kHz: 50 fill a half-second bucket, so the large report leaves
        // the window within 100 callbacks (one second) and never before 50.
        let small = Duration::from_micros(1_021);
        let shown: Vec<_> = (0..100)
            .map(|_| {
                latency.observe(Some(small), 480, 48_000);
                latency.recent()
            })
            .collect();
        assert!(shown[..49].iter().all(|l| *l == Some(Duration::from_micros(11_042))), "{shown:?}");
        assert_eq!(shown[99], Some(small));
    }

    #[test]
    fn a_lost_stream_reports_nothing_and_its_late_callbacks_are_ignored() {
        let latency = ReportedLatency::default();
        latency.observe(Some(Duration::from_micros(6750)), 480, 48_000);
        latency.lose();
        assert_eq!(latency.get(), None, "a dead stream's figures are not shown");
        assert_eq!(latency.recent(), None);
        latency.observe(Some(Duration::from_micros(6750)), 480, 48_000);
        assert_eq!(latency.get(), None, "a callback after the error does not bring them back");
        assert_eq!(latency.recent(), None);
    }

    #[test]
    fn a_zero_report_is_shown_as_not_reported() {
        // A Windows virtual input reported 0 samples: the backend did not know, it was not instant.
        assert_eq!(shown(Some(Duration::ZERO)), None);
        assert_eq!(shown(Some(Duration::from_micros(6750))), Some(Duration::from_micros(6750)));
        assert_eq!(shown(None), None);
    }

    #[test]
    fn output_latency_is_from_the_callback_to_playback() {
        // ASIO: playback = callback + the driver's output latency (324 frames at 48 kHz here).
        let info = OutputCallbackInfo::new(OutputStreamTimestamp { callback: at(1_000_000), playback: at(1_006_750) });
        let latency = output_report(&info);
        assert_eq!(latency, Some(Duration::from_micros(6750)));
        assert_eq!(latency.map(|l| frames(l, 48_000)), Some(324));
        // A playback instant before the callback is not a latency.
        let info = OutputCallbackInfo::new(OutputStreamTimestamp { callback: at(1_000_000), playback: at(999_000) });
        assert_eq!(output_report(&info), None);
    }

    #[test]
    #[cfg(not(target_os = "freebsd"))]
    fn input_latency_is_from_capture_to_the_callback() {
        // ASIO: capture = callback - the driver's input latency (283 frames at 48 kHz here).
        let info = InputCallbackInfo::new(InputStreamTimestamp { callback: at(2_000_000), capture: at(1_994_104) });
        let latency = input_report(&info);
        assert_eq!(latency.map(|l| frames(l, 48_000)), Some(283));
        let info = InputCallbackInfo::new(InputStreamTimestamp { callback: at(2_000_000), capture: at(2_000_500) });
        assert_eq!(input_report(&info), None, "a capture after the callback is not a latency");
    }
}
