//! The latency the audio backend reports for each open stream: how long after an output callback
//! its first frame is heard, and how long before an input callback its first frame was captured.
//! Both come from cpal's callback timestamps (ASIO: the driver's output and input latencies;
//! WASAPI: the device position and stream latency, for the input only, see [`report_of`]; Core
//! Audio: the I/O buffer plus the device latency and safety offset).
//!
//! Two figures are kept per stream. Code that times audio by the latency uses the last report as
//! it came ([`ReportedLatency::last_report`], which a stream error does not hide). The window and the commands show the typical full-period
//! report of the last half to one second of audio ([`ReportedLatency::recent`]). WASAPI times each
//! input callback against the clock when cpal reads it, so its report varies from one callback to
//! the next. A TASCAM Model 12 input in shared mode (48 kHz, 480-frame period) read the full-period
//! figure (482–498) in runs of a few callbacks, runs of a small residual (0–116) between them,
//! now and then the full figure plus 48 or 96, and after a late wake about two periods (cpal
//! drains every pending packet, and the oldest is two periods old). The last report jumps between
//! these, the smallest is the residual, and the largest is an outlier.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::time::Duration;

/// A report longer than this is treated as missing: it would come from a mismatched clock.
const PLAUSIBLE: Duration = Duration::from_secs(1);

/// The shown figure covers the current bucket of this fraction of a second of audio and the
/// bucket before it, so between 0.5 and 1 s. Half a second holds about 50 WASAPI shared periods
/// (10 ms) and at least two callbacks at the largest buffer (8192 frames at 48 kHz is 171 ms);
/// a real change still shows within a second. Counted in the stream's frames, not a wall clock,
/// so it needs no timer on the audio thread (or in a browser).
const BUCKETS_PER_SECOND: u64 = 2;

/// How many recent reports are kept for the shown figure: a second of 480-frame callbacks with
/// room to spare. With shorter callbacks the window is the last this many reports instead.
const KEPT: usize = 128;

/// What one stream's audio callback reports, read by the UI and by timing.
#[derive(Debug)]
pub struct ReportedLatency {
    /// The last plausible report, nanoseconds + 1 (0: nothing reported, so a zero-latency report
    /// stays visible). Kept after the stream is marked lost: see [`ReportedLatency::last_report`].
    last: AtomicU64,
    /// The stream's error callback said it is gone: the figures are hidden (not the last report).
    lost: AtomicBool,
    /// The last [`KEPT`] plausible reports, each its nanoseconds (a plausible report fits in 32
    /// bits) with the number of its bucket + 1 in the high 32 bits; 0 is an empty slot.
    kept: [AtomicU64; KEPT],
    /// The slot the next report goes to.
    next: AtomicUsize,
    /// The number of the current bucket (see [`BUCKETS_PER_SECOND`]).
    bucket: AtomicU64,
    /// Frames the stream has handled in the current bucket.
    frames: AtomicU64,
    /// The longest callback of the current and of the previous bucket, in nanoseconds: the
    /// device's period, which sets what counts as a full-period report (see
    /// [`ReportedLatency::recent`]).
    period: [AtomicU64; 2],
}

impl Default for ReportedLatency {
    fn default() -> ReportedLatency {
        ReportedLatency {
            last: AtomicU64::new(0),
            lost: AtomicBool::new(false),
            kept: std::array::from_fn(|_| AtomicU64::new(0)),
            next: AtomicUsize::new(0),
            bucket: AtomicU64::new(0),
            frames: AtomicU64::new(0),
            period: [AtomicU64::new(0), AtomicU64::new(0)],
        }
    }
}

impl ReportedLatency {
    /// Record one callback's report, for a callback of `frames` frames at `rate` Hz. A missing or
    /// implausible report keeps the last valid one. A lost stream still keeps its last report
    /// (see [`ReportedLatency::last_report`]), but shows nothing. Only the stream's audio callback calls this.
    pub fn observe(&self, report: Option<Duration>, frames: usize, rate: u32) {
        let rate = u64::from(rate.max(1));
        let handled = self.frames.load(Relaxed).saturating_add(frames as u64);
        let mut bucket = self.bucket.load(Relaxed);
        if handled >= (rate / BUCKETS_PER_SECOND).max(1) {
            bucket += 1;
            self.period[(bucket % 2) as usize].store(0, Relaxed);
            self.bucket.store(bucket, Relaxed);
            self.frames.store(0, Relaxed);
        } else {
            self.frames.store(handled, Relaxed);
        }
        let callback = (frames as u64).saturating_mul(1_000_000_000) / rate;
        self.period[(bucket % 2) as usize].fetch_max(callback, Relaxed);
        if let Some(latency) = report.filter(|d| *d <= PLAUSIBLE) {
            let nanos = u64::try_from(latency.as_nanos()).unwrap_or(u64::MAX).min(u64::MAX - 1);
            let slot = self.next.load(Relaxed);
            self.kept[slot].store(((bucket + 1) << 32) | nanos, Relaxed);
            self.next.store((slot + 1) % KEPT, Relaxed);
            self.last.store(nanos + 1, Relaxed);
        }
    }

    /// The stream's error callback said it is gone: nothing is shown until a new stream replaces
    /// it ([`ReportedLatency::get`] and [`ReportedLatency::recent`] return `None`). The last
    /// report stays for [`ReportedLatency::last_report`]: an error does not always stop the
    /// stream (an ASIO driver can report one and keep running), and audio still timed by it
    /// keeps its offset.
    pub fn lose(&self) {
        self.lost.store(true, Relaxed);
    }

    /// The last plausible report, or `None` before the stream reported one or after it was lost.
    pub fn get(&self) -> Option<Duration> {
        if self.lost.load(Relaxed) {
            return None;
        }
        self.last_report()
    }

    /// The last plausible report whether or not the stream was marked lost, `None` before the
    /// stream reported one. This is the figure for timing: a stream error hides the figures but
    /// does not move recorded audio or MIDI.
    pub fn last_report(&self) -> Option<Duration> {
        match self.last.load(Relaxed) {
            0 => None,
            v => Some(Duration::from_nanos(v - 1)),
        }
    }

    /// The typical full-period report of the last half to one second of audio, or `None` when
    /// [`ReportedLatency::get`] is. This is the figure to show.
    ///
    /// A full-period report is one at least half the device's period (the longest callback of
    /// the window): a callback's first frame waited at least about a period to be delivered, so
    /// a shorter report is WASAPI's residual (0–116 samples against a 480-frame period on a
    /// Model 12), not the device's latency. Half the period splits the two with room either way,
    /// and needs no threshold of its own: half the largest report would not do, since a backlog
    /// packet reports two periods and would push the threshold up to the full-period figure. The
    /// median of the full-period reports then drops the occasional +48/+96 and backlog outliers.
    /// A window with no full-period report (an input with nothing buffered) shows the median of
    /// all its reports.
    pub fn recent(&self) -> Option<Duration> {
        let last = u64::try_from(self.get()?.as_nanos()).unwrap_or(u64::MAX);
        let bucket = self.bucket.load(Relaxed);
        let mut window: Vec<u64> = self
            .kept
            .iter()
            .map(|k| k.load(Relaxed))
            // Kept with their bucket + 1 (0: an empty slot): the current bucket and the one before.
            .filter(|&k| (bucket.max(1)..=bucket + 1).contains(&(k >> 32)))
            .map(|k| k & u64::from(u32::MAX))
            .collect();
        let half_period = self.period.iter().map(|p| p.load(Relaxed)).max().unwrap_or(0) / 2;
        let full: Vec<u64> = window.iter().copied().filter(|&r| r >= half_period).collect();
        if !full.is_empty() {
            window = full;
        }
        if window.is_empty() {
            // No plausible report in the window (only missing ones lately): the last one still is.
            return Some(Duration::from_nanos(last));
        }
        window.sort_unstable();
        Some(Duration::from_nanos(window[window.len() / 2]))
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

/// The output report of one callback of a stream of the audio system `host` (cpal's host name), as
/// it is taken: `None` (not reported) on WASAPI and where the system is not known.
///
/// cpal 0.18 gives WASAPI's playback instant as the frames written less the device position, plus
/// the stream latency. The device position is already the sample playing at the speakers
/// (IAudioClock::GetPosition), so the stream latency is counted twice, and the sum was not the
/// same from one launch to the next (#1893: 2250 to 2650 frames at 48 kHz on a TASCAM Model 12,
/// whose shared-mode period is 480). Taking nothing leaves recorded MIDI where the engine
/// rendered it, and the window shows the output latency as not reported.
pub(crate) fn report_of(host: Option<&str>, report: Option<Duration>) -> Option<Duration> {
    host.filter(|h| *h != "WASAPI").and(report)
}

/// Input latency of one callback: from when its first frame was captured to the callback.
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

    /// `samples` at 48 kHz as a report.
    fn report(samples: u64) -> Option<Duration> {
        Some(Duration::from_nanos(samples * 1_000_000_000 / 48_000))
    }

    /// Feed `samples`, one report per 480-frame callback at 48 kHz (WASAPI shared's period), and
    /// return what is shown after each.
    fn shown_after(latency: &ReportedLatency, samples: &[u64]) -> Vec<Option<u64>> {
        samples
            .iter()
            .map(|&s| {
                latency.observe(report(s), 480, 48_000);
                latency.recent().map(|l| frames(l, 48_000))
            })
            .collect()
    }

    /// A WASAPI shared input as polled on a TASCAM Model 12 (48 kHz, 480-frame period): the
    /// full-period figure (482–498, creeping with clock drift) in runs of about three, runs of a
    /// small residual (0–116), and now and then the full figure plus 48 or 96.
    fn model_12_input(callbacks: usize) -> Vec<u64> {
        let pattern = [482, 530, 482, 482, 1, 85, 49, 482, 482, 482, 482, 47, 482, 482, 483, 483, 25, 50, 26, 483, 578];
        (0..callbacks).map(|i| pattern[i % pattern.len()] + (i as u64 / 100)).collect()
    }

    #[test]
    fn the_shown_input_is_the_typical_full_period_report_of_a_square_wave() {
        // The largest report would show 530-598 (the +48/+96 steps), the smallest the residual.
        let latency = ReportedLatency::default();
        let shown = shown_after(&latency, &model_12_input(600));
        for (i, s) in shown.iter().enumerate().skip(30) {
            let s = s.expect("shown");
            assert!((482..=490).contains(&s), "callback {i}: {s}");
        }
        assert_eq!(latency.get(), report(model_12_input(600)[599]), "timing keeps the raw last report");
    }

    #[test]
    fn a_backlog_packet_does_not_double_the_shown_input() {
        // cpal drains every pending WASAPI packet in one wake: after a late wake the first packet
        // reports about two periods (964) and the next, moments later, one (482). A poll only
        // sees the second; the shown figure must not take the first.
        let latency = ReportedLatency::default();
        let samples: Vec<u64> = (0..300)
            .map(|i| {
                if i % 10 == 0 {
                    964
                } else if i % 10 == 1 {
                    482
                } else {
                    [483, 49, 483][i % 3]
                }
            })
            .collect();
        let shown = shown_after(&latency, &samples);
        assert!(shown.iter().skip(30).all(|s| matches!(s, Some(482..=484))), "{shown:?}");
    }

    #[test]
    fn a_steady_report_is_shown_as_it_is() {
        // ASIO and Core Audio report the same figure every callback.
        let latency = ReportedLatency::default();
        assert!(shown_after(&latency, &[324; 300]).iter().all(|s| *s == Some(324)));
    }

    #[test]
    fn a_window_of_only_small_reports_shows_their_typical_figure() {
        // An input with nothing buffered reports only short figures: still shown, not null.
        let latency = ReportedLatency::default();
        let shown = shown_after(&latency, &[1, 85, 49, 47, 25, 50, 26, 116, 49].repeat(30));
        assert!(shown.iter().skip(10).all(|s| *s == Some(49)), "{shown:?}");
    }

    #[test]
    fn empty_slots_are_not_reports() {
        // Two small reports in a new stream: their median, not a zero from the unused slots.
        let latency = ReportedLatency::default();
        assert_eq!(shown_after(&latency, &[49, 50]), vec![Some(49), Some(50)]);
    }

    #[test]
    fn the_shown_latency_follows_a_change_within_a_second_of_audio() {
        // 480-frame callbacks at 48 kHz: 50 fill a half-second bucket, so after 100 callbacks
        // (one second) at the new figure the old one has left the window.
        let latency = ReportedLatency::default();
        shown_after(&latency, &[530; 200]);
        let shown = shown_after(&latency, &[483; 100]);
        assert_eq!(shown[0], Some(530), "one new report does not move the typical figure");
        assert_eq!(shown[99], Some(483));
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
        assert_eq!(latency.last_report(), Some(Duration::from_micros(6750)), "timing keeps the last report");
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
    fn input_latency_is_from_capture_to_the_callback() {
        // ASIO: capture = callback - the driver's input latency (283 frames at 48 kHz here).
        let info = InputCallbackInfo::new(InputStreamTimestamp { callback: at(2_000_000), capture: at(1_994_104) });
        let latency = input_report(&info);
        assert_eq!(latency.map(|l| frames(l, 48_000)), Some(283));
        let info = InputCallbackInfo::new(InputStreamTimestamp { callback: at(2_000_000), capture: at(2_000_500) });
        assert_eq!(input_report(&info), None, "a capture after the callback is not a latency");
    }
}
