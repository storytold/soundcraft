//! Latency and timing for placing takes. The latency the audio backend reports for each open
//! stream: how long after an output callback its first frame is heard, and how long before an
//! input callback its first frame was captured. Both come from cpal's callback timestamps (ASIO:
//! the driver's output and input latencies; WASAPI: the device position and stream latency, for
//! the input only, see [`report_of`]; Core Audio: the I/O buffer plus the device latency and
//! safety offset). Also the stamps of when session samples were heard ([`HeardStamps`]) and
//! captured, told on the stream clock ([`clock_seconds`]; on Core Audio the host time moved by
//! the device latency), and from them a take's [`placement_offset`], with [`nearest_round`] for
//! loop recording.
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

use std::sync::Mutex;
use std::sync::atomic::{
    AtomicBool, AtomicU64, AtomicUsize,
    Ordering::{Acquire, Relaxed, Release},
};
use std::time::{Duration, Instant};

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

/// The process-wide origin that [`InstantCell`] counts from: [`PLAUSIBLE`] before it was first
/// needed, so a capture moved back by any accepted input latency is still after it.
fn epoch() -> Instant {
    static EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    *EPOCH.get_or_init(|| {
        let now = Instant::now();
        now.checked_sub(PLAUSIBLE).unwrap_or(now)
    })
}

/// An instant an audio callback writes and another thread reads, without locking.
#[derive(Debug, Default)]
pub struct InstantCell(
    /// Nanoseconds after [`epoch`] + 1; 0 means none.
    AtomicU64,
);

impl InstantCell {
    /// A cell whose instants may be as early as [`PLAUSIBLE`] before now (the epoch is fixed no
    /// later than that).
    pub fn new() -> Self {
        epoch();
        Self::default()
    }
    pub fn set(&self, at: Instant) {
        let nanos = u64::try_from(at.saturating_duration_since(epoch()).as_nanos()).unwrap_or(u64::MAX - 1);
        self.0.store(nanos + 1, Relaxed);
    }
    /// Set it only when it holds none, so the first writer wins.
    pub fn set_if_empty(&self, at: Instant) {
        let nanos = u64::try_from(at.saturating_duration_since(epoch()).as_nanos()).unwrap_or(u64::MAX - 1);
        let _ = self.0.compare_exchange(0, nanos + 1, Relaxed, Relaxed);
    }
    pub fn clear(&self) {
        self.0.store(0, Relaxed);
    }
    pub fn get(&self) -> Option<Instant> {
        match self.0.load(Relaxed) {
            0 => None,
            v => epoch().checked_add(Duration::from_nanos(v - 1)),
        }
    }
}

/// The stream clock's time of `instant`, in seconds. It stamps the device's own moments rather
/// than the time a callback happens to run. On ASIO, WASAPI and Core Audio the input and output
/// streams share it; on ALSA they do not (see [`shares_stream_clock`]).
pub fn clock_seconds(instant: cpal::StreamInstant) -> f64 {
    instant.as_nanos() as f64 / 1e9
}

/// A cell for a stream clock time (see [`clock_seconds`]) that the input callback writes once.
#[derive(Debug, Default)]
pub struct ClockCell(
    /// `f64` bits + 1; 0 means none.
    AtomicU64,
);

impl ClockCell {
    /// Set it only when it holds none, so the first writer wins.
    pub fn set_if_empty(&self, seconds: f64) {
        let _ = self.0.compare_exchange(0, seconds.to_bits().wrapping_add(1), Relaxed, Relaxed);
    }
    pub fn clear(&self) {
        self.0.store(0, Relaxed);
    }
    pub fn get(&self) -> Option<f64> {
        match self.0.load(Relaxed) {
            0 => None,
            v => Some(f64::from_bits(v.wrapping_sub(1))),
        }
    }
}

/// A moment told two ways: by when an audio callback ran, moved by the latency its stream
/// reports, and by the stream clock (see [`clock_seconds`]) as the backend stamped it (`None`
/// where the input and output do not share one, see [`shares_stream_clock`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Moment {
    pub at: Instant,
    pub clock: Option<f64>,
}

impl Moment {
    /// The moment `seconds` later (earlier when negative).
    pub fn shifted(self, seconds: f64) -> Option<Moment> {
        Some(Moment { at: shift(self.at, seconds)?, clock: self.clock.map(|c| c + seconds) })
    }
}

/// A session sample and when it was heard at the output.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Heard {
    /// Session sample position, fractional when the device runs at another rate.
    pub sample: f64,
    pub when: Moment,
    /// The transport speed the callback rendered at, 1.0 at full speed: session samples went by
    /// at the session rate times this.
    pub speed: f64,
    /// The output latency `when` includes: what the stream reported then, `None` when it had
    /// reported none (`when` is then the callback's time alone). A take is placed by the device
    /// timing only when its stamp had one: a later report, or a stream lost since, does not
    /// change what the stamp measured.
    pub output_latency: Option<Duration>,
    /// The loop the callback rendered, as its length in session samples; `None` without one. A
    /// record start is told by the loop its stamp was taken in, not by one set or cleared since.
    pub round: Option<f64>,
    /// The main mix's delay compensation `when` includes, in session samples (0 with compensation
    /// off): a take is placed earlier by it also when the devices report no timing.
    pub compensation: usize,
}

/// What the output callbacks say about when session samples are heard: the first sample of the
/// pass that the latest Play started, and the first sample of the latest callback. The audio
/// thread only `try_lock`s; a busy lock skips one update of the latest callback, and the pass's
/// stamp waits for the next callback.
#[derive(Debug, Default)]
pub struct HeardStamps {
    /// The pass's first sample, with the number of the pass it belongs to.
    pass: Mutex<Option<(u64, Heard)>>,
    last: Mutex<Option<Heard>>,
    /// Passes started so far, counted without a lock: a pass stamp answers only while its pass is
    /// the latest, so an older one is not taken for a pass whose stamp still waits.
    passes: AtomicU64,
    /// The first sample heard once the latest record pass began, with the number of that record
    /// pass (see [`HeardStamps::record_start_heard`]).
    record: Mutex<Option<(u64, Heard)>>,
    /// Record passes the UI has begun ([`HeardStamps::begin_record`]): a record stamp answers only
    /// for the latest.
    records: AtomicU64,
    /// The main mix's delay compensation the latest stamp was moved by, in session samples (see
    /// [`HeardStamps::compensation`]).
    compensation: AtomicUsize,
    /// The stamps of the callbacks just before and just after the record stamp's.
    beside: Mutex<Option<Beside>>,
}

/// The stamps of the output callbacks just before and just after the one that latched a record
/// stamp (record pass `record`), each going on from it without a jump: the take's first capture
/// can be from the device cycle of either, when the input was armed a callback before the record
/// pass began, or the other way round.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Beside {
    pub(crate) record: u64,
    pub(crate) before: Option<Heard>,
    pub(crate) after: Option<Heard>,
}

impl Beside {
    /// Note `after`, the stamp after record pass `record`'s, in `pending`.
    pub(crate) fn note_after(pending: &mut Option<Beside>, record: u64, after: Heard) {
        match pending {
            Some(b) if b.record == record => b.after = Some(after),
            _ => *pending = Some(Beside { record, before: None, after: Some(after) }),
        }
    }
}

impl HeardStamps {
    /// Note the latest callback's `heard`, which is the first sample of a new pass when `started`;
    /// and publish `pass`, the pass's first sample still to publish, taking it when the lock is
    /// free (it stays for the next callback when it is not).
    pub(crate) fn record(&self, heard: Heard, started: bool, pass: &mut Option<Heard>) {
        if started {
            self.passes.fetch_add(1, Release);
            *pass = Some(heard);
        }
        if pass.is_some()
            && let Ok(mut p) = self.pass.try_lock()
        {
            // Only the audio thread counts passes: the count is this pass's.
            *p = pass.take().map(|h| (self.passes.load(Relaxed), h));
        }
        if let Ok(mut l) = self.last.try_lock() {
            *l = Some(heard);
        }
    }

    /// Note the delay compensation of the main mix (session samples) that the latest callback's
    /// stamp includes.
    pub(crate) fn note_compensation(&self, samples: usize) {
        self.compensation.store(samples, Relaxed);
    }

    /// The main mix's delay compensation in session samples, as the latest stamp included it: a
    /// sample rendered now is heard that much later than the output latency alone says. 0 with
    /// compensation off, and before any callback played.
    pub fn compensation(&self) -> usize {
        self.compensation.load(Relaxed)
    }

    /// The UI begins a record pass, before it tells the audio thread: the stamp the audio thread
    /// latches for it carries this number.
    pub(crate) fn begin_record(&self) {
        self.records.fetch_add(1, Release);
    }

    /// The number of the record pass the UI began last, read by the audio thread when the command
    /// that begins it arrives.
    pub(crate) fn latest_record(&self) -> u64 {
        self.records.load(Acquire)
    }

    /// Publish `pending`, the first sample heard since a record pass began, with that pass's
    /// number, when the lock is free (it stays for the next callback when it is not).
    pub(crate) fn record_begun(&self, pending: &mut Option<(u64, Heard)>) {
        if pending.is_some()
            && let Ok(mut r) = self.record.try_lock()
        {
            *r = pending.take();
        }
    }

    /// When `sample`, the record start, was heard in the loop round the latest record pass began
    /// in, and the speed then: projected from the first sample heard once the pass began (latched
    /// by the audio thread, so later loop rounds do not move it). The record start lies within
    /// about a callback of that sample; in the loop that callback rendered ([`Heard::round`]) the
    /// record start nearest it counts, which takes a wrap between the two into account. `None`
    /// while the latest record pass has no stamp yet (it began while nothing was heard, or a busy
    /// lock holds it back).
    pub fn record_start_heard(&self, sample: f64, rate: f64) -> Option<(Moment, f64)> {
        self.record_start(sample, rate).map(|(heard, begun)| (heard, begun.speed))
    }

    /// [`HeardStamps::record_start_heard`], with the stamp it comes from.
    fn record_start(&self, sample: f64, rate: f64) -> Option<(Moment, Heard)> {
        let (_, begun) = self.latest_record_stamp()?;
        Some((Self::projected(begun, sample, rate)?, begun))
    }

    /// The latest record pass's number and record stamp, while it has one.
    fn latest_record_stamp(&self) -> Option<(u64, Heard)> {
        let latest = self.records.load(Acquire);
        self.record.lock().ok().and_then(|r| *r).filter(|(n, _)| *n == latest)
    }

    /// When `sample` was heard, projected from `stamp`: in the loop that stamp's callback rendered,
    /// the `sample` nearest it.
    fn projected(stamp: Heard, sample: f64, rate: f64) -> Option<Moment> {
        let mut ahead = sample - stamp.sample;
        if let Some(len) = stamp.round.filter(|l| *l > 0.0) {
            ahead -= (ahead / len).round() * len;
        }
        stamp.when.shifted(ahead / (rate * stamp.speed).max(1.0))
    }

    /// Publish `pending` (see [`Beside`]) when the lock is free, keeping what an earlier publish of
    /// the same record pass gave (it stays for the next callback when the lock is busy).
    pub(crate) fn record_beside(&self, pending: &mut Option<Beside>) {
        let Some(new) = *pending else { return };
        if let Ok(mut b) = self.beside.try_lock() {
            let kept = b.filter(|b| b.record == new.record);
            *b = Some(Beside {
                record: new.record,
                before: new.before.or(kept.and_then(|k| k.before)),
                after: new.after.or(kept.and_then(|k| k.after)),
            });
            *pending = None;
        }
    }

    /// Of the record stamp `begun` of record pass `n` and the stamps beside it ([`Beside`]), the
    /// one of the device cycle the take's first sample was `captured` in, `input_latency` before
    /// its input callback, at the session `rate`. Where both streams of a cycle are stamped with
    /// one time on the stream clock (ASIO's `systemTime`), the cycle's output callback is the
    /// input's callback time: that stamp is the one nearest it (less the output latency and the
    /// delay compensation it includes). Projected from a stamp of another cycle, a clock that
    /// counts in whole milliseconds (`timeGetTime`, as ASIO4ALL stamps) would be up to a
    /// millisecond off. Without the clock on both sides, the record stamp.
    fn in_step(&self, n: u64, begun: Heard, captured: Option<Moment>, input_latency: Option<Duration>, rate: f64) -> Heard {
        let Some(called) = captured.and_then(|c| c.clock).zip(input_latency).map(|(c, l)| c + l.as_secs_f64()) else { return begun };
        let beside = self.beside.lock().ok().and_then(|b| *b).filter(|b| b.record == n);
        let gap = |h: &Heard| {
            let delay = h.compensation as f64 / (rate * h.speed).max(1.0);
            h.when.clock.zip(h.output_latency).map(|(c, l)| (c - l.as_secs_f64() - delay - called).abs())
        };
        let Some(own) = gap(&begun) else { return begun };
        [beside.and_then(|b| b.before), beside.and_then(|b| b.after)]
            .into_iter()
            .flatten()
            .filter_map(|h| gap(&h).map(|g| (g, h)))
            .fold((own, begun), |best, next| if next.0 < best.0 { next } else { best })
            .1
    }

    /// The latest record pass's record stamp, and the stamp [`HeardStamps::take_start_heard`]
    /// projects its record start from for a take first `captured` with `input_latency` at the
    /// session `rate` (for the log). `None` while that pass has no record stamp.
    pub fn take_start_stamps(&self, captured: Option<Moment>, input_latency: Option<Duration>, rate: f64) -> Option<(Heard, Heard)> {
        let (n, begun) = self.latest_record_stamp()?;
        Some((begun, self.in_step(n, begun, captured, input_latency, rate)))
    }

    /// When `sample`, the record start of the latest record pass, was heard, to place the take
    /// whose first sample was `captured`: as latched when the pass began
    /// ([`HeardStamps::record_start_heard`]), so a later pass does not move it (a PlayFrom while
    /// recording starts one, from its own position) and neither does a Locate or a later loop
    /// round. Only while the record pass has no stamp yet is it projected from the latest pass
    /// or callback ([`HeardStamps::heard_at`]); in a loop of `round` samples, then, the round
    /// nearest `captured` counts ([`nearest_round`]). With it, the output latency the stamp it
    /// comes from included ([`Heard::output_latency`]). The record stamp is projected from the
    /// callback of the device cycle `captured` was in, the input having reported `input_latency`
    /// (see `HeardStamps::in_step`).
    pub fn take_start_heard(
        &self,
        sample: f64,
        rate: f64,
        round: Option<f64>,
        captured: Option<Moment>,
        input_latency: Option<Duration>,
    ) -> Option<(Moment, Option<Duration>)> {
        if let Some((n, begun)) = self.latest_record_stamp() {
            let stamp = self.in_step(n, begun, captured, input_latency, rate);
            return Some((Self::projected(stamp, sample, rate)?, stamp.output_latency));
        }
        let (heard, stamp) = self.heard_from(sample, rate)?;
        let heard = match round.zip(captured) {
            // A round lasts longer at half speed: the session samples go by at the speed played.
            Some((len, captured)) => nearest_round(heard, captured, len / (rate * stamp.speed)),
            None => heard,
        };
        Some((heard, stamp.output_latency))
    }

    /// When `sample` was (or will be) heard at the session `rate`, and the transport speed of the
    /// stamp that tells it (see [`Heard::speed`]): from the start of the latest pass when that is
    /// the sample, else projected from the latest callback at the speed it rendered.
    pub fn heard_at(&self, sample: f64, rate: f64) -> Option<(Moment, f64)> {
        self.heard_from(sample, rate).map(|(heard, stamp)| (heard, stamp.speed))
    }

    /// The main mix's delay compensation (session samples) included in the stamp that tells when
    /// `sample`, the record start of the latest record pass, was heard: the stamp latched as the
    /// pass began, else the latest pass or callback (see [`HeardStamps::take_start_heard`]). 0
    /// before any stamp. Placement takes it also when the devices report no latency, since the
    /// mix delays what is heard by it whatever the driver says.
    pub fn take_start_compensation(&self, sample: f64, rate: f64) -> usize {
        self.record_start(sample, rate)
            .map(|(_, begun)| begun)
            .or_else(|| self.heard_from(sample, rate).map(|(_, stamp)| stamp))
            .map_or(0, |h| h.compensation)
    }

    /// How long the input keeps taking in after a punch-out for the main mix's delay
    /// compensation: the longer of the latest stamp's (the last punched sample still leaves the
    /// mix that much later) and that of the stamp of `record_start`, the latest record pass's
    /// start (the take is placed earlier by it, see [`HeardStamps::take_start_compensation`]),
    /// each at the transport speed its callback rendered at, which a Stop putting the speed back
    /// does not change. Zero before any stamp.
    pub fn punch_compensation(&self, record_start: f64, rate: f64) -> Duration {
        let time = |h: Heard| Duration::try_from_secs_f64(h.compensation as f64 / (rate * h.speed).max(1.0)).unwrap_or_default();
        let latest = self.last.lock().ok().and_then(|l| *l).map(time);
        let start = self
            .record_start(record_start, rate)
            .map(|(_, begun)| begun)
            .or_else(|| self.heard_from(record_start, rate).map(|(_, stamp)| stamp))
            .map(time);
        latest.max(start).unwrap_or_default()
    }

    /// [`HeardStamps::heard_at`], with the stamp it comes from.
    fn heard_from(&self, sample: f64, rate: f64) -> Option<(Moment, Heard)> {
        let latest = self.passes.load(Acquire);
        let pass = self.pass.lock().ok().and_then(|p| *p);
        if let Some((_, p)) = pass.filter(|(n, p)| *n == latest && (p.sample - sample).abs() < 0.5) {
            return Some((p.when, p));
        }
        let last = self.last.lock().ok().and_then(|l| *l)?;
        Some((last.when.shifted((sample - last.sample) / (rate * last.speed).max(1.0))?, last))
    }
}

/// `heard`, when a sample of a loop of `period` seconds is heard, moved by whole rounds to the
/// round nearest `captured`. A sample after the pass start is projected from the latest callback
/// (see [`HeardStamps::heard_at`]), which names the round that callback is in, not the round a
/// take began in. Right while the take's real offset is under half a round: only a fallback for
/// a record pass that has no stamp latched when it began (see
/// [`HeardStamps::record_start_heard`]), as a capture-to-playback gap of half a round or more
/// (a short loop, a long round trip) lands it a whole round off.
pub fn nearest_round(heard: Moment, captured: Moment, period: f64) -> Moment {
    if period.is_nan() || period <= 0.0 {
        return heard;
    }
    let gap = if captured.at >= heard.at {
        captured.at.duration_since(heard.at).as_secs_f64()
    } else {
        -heard.at.duration_since(captured.at).as_secs_f64()
    };
    let rounds = (gap / period).round();
    if rounds == 0.0 { heard } else { heard.shifted(rounds * period).unwrap_or(heard) }
}

/// `at` moved by `seconds` (earlier when negative).
pub fn shift(at: Instant, seconds: f64) -> Option<Instant> {
    let d = Duration::try_from_secs_f64(seconds.abs()).ok()?;
    if seconds < 0.0 { at.checked_sub(d) } else { at.checked_add(d) }
}

/// Session samples a take's first sample precedes the record start by: from its capture at
/// `captured` to the moment `heard` that the record start was heard, at `rate`.
///
/// The stream clock decides when both moments have it: a callback can run late (an input
/// callback waits while the mix renders the output in the same device cycle, longer the heavier
/// the session), and timing by the callbacks would place the take late by that wait. The clocks
/// are trusted only within half the reported `round_trip` of the callback timing, the most such
/// a wait can be; past that the backend stamps its moments otherwise than expected, and the
/// callback timing places the take.
pub fn placement_offset(heard: Moment, captured: Moment, rate: f64, round_trip: Option<Duration>) -> i64 {
    let seconds = if heard.at >= captured.at {
        heard.at.duration_since(captured.at).as_secs_f64()
    } else {
        -captured.at.duration_since(heard.at).as_secs_f64()
    };
    let by_callbacks = (seconds * rate).round() as i64;
    let Some(by_clock) = heard.clock.zip(captured.clock).map(|(h, c)| ((h - c) * rate).round() as i64) else {
        return by_callbacks;
    };
    let bound = round_trip.map_or(0.0, |rt| rt.as_secs_f64() * rate / 2.0);
    if (by_clock.abs_diff(by_callbacks) as f64) <= bound {
        by_clock
    } else {
        log::warn!("stream clock places the take {by_clock} samples early, the callbacks {by_callbacks}: using the callbacks");
        by_callbacks
    }
}

/// Whether the input and output streams of the audio system named `host` (cpal's host name) stamp
/// their times on one clock from one origin, so that a capture time of the input can be compared
/// with a playback time of the output: Core Audio (the host time), WASAPI (the performance
/// counter) and ASIO (the driver's system time). cpal 0.18's ALSA counts each stream's times from
/// that stream's own start, so its input and output times differ by however far apart the two
/// streams were opened. There, and on systems not listed, the callback timing places takes (see
/// [`placement_offset`]).
pub fn shares_stream_clock(host: &str) -> bool {
    matches!(host, "CoreAudio" | "WASAPI" | "ASIO")
}

/// Whether a stream stamps its times on the stream clock: its system shares one with the other
/// stream (`shared`, see [`shares_stream_clock`]) and, on macOS, its Core Audio device latency was
/// read (`device_latency`, see [`coreaudio_device_latency`]). Without that latency one stream
/// would keep cpal's times while the other is moved to the converters: one clock, two bases, a
/// take placed off by the buffer and the safety offset that cpal's times add (about 1 000
/// samples at 48 kHz, inside the bound [`placement_offset`] trusts the clock within). The
/// callback timing places the take then.
pub(crate) fn clock_usable(shared: bool, device_latency: Option<Duration>) -> bool {
    shared && (!cfg!(target_os = "macos") || device_latency.is_some())
}

/// Whether a stream that stamped its times on the stream clock when it opened (`usable`, see
/// [`clock_usable`]) still does. cpal 0.18.2 moves a Core Audio stream of the default device to
/// the new default without rebuilding it (`DeviceChanged`, `rerouted`): the device latency read
/// at the open (`device_latency`) is then the former device's, and a converter latency of the new
/// one, inside the bound [`placement_offset`] trusts the clock within, would place takes late by
/// it. From then on the callback timing places takes, as for a stream without that latency;
/// cpal's own times (other systems) follow the new device.
pub(crate) fn clock_still_usable(usable: bool, device_latency: Option<Duration>, rerouted: bool) -> bool {
    usable && !(rerouted && device_latency.is_some())
}

/// Whether a stream error says cpal moved the stream to another default device.
pub(crate) fn rerouted(e: &cpal::Error) -> bool {
    e.kind() == cpal::ErrorKind::DeviceChanged
}

/// [`shares_stream_clock`] for the audio system `device` belongs to.
pub(crate) fn device_shares_stream_clock(device: &cpal::Device) -> bool {
    use cpal::traits::DeviceTrait;
    device.id().is_ok_and(|id| shares_stream_clock(id.host().name()))
}

/// When the first frame of an input callback was captured, on the stream clock; `None` when the
/// stream's system does not share its clock with the output (`shared`, see
/// [`shares_stream_clock`]).
///
/// With `device_latency` (Core Audio, see [`coreaudio_device_latency`]) the time is the callback's
/// host time less that latency; otherwise it is cpal's capture time.
pub(crate) fn capture_clock(info: &cpal::InputCallbackInfo, device_latency: Option<Duration>, shared: bool) -> Option<f64> {
    let t = info.timestamp();
    shared.then(|| device_latency.map_or_else(|| clock_seconds(t.capture), |l| from_host_time(clock_seconds(t.callback), l, true)))
}

/// When the first frame of an output callback will be heard, on the stream clock; `None` when the
/// stream's system does not share its clock with the input (`shared`, see
/// [`shares_stream_clock`]).
///
/// With `device_latency` (Core Audio, see [`coreaudio_device_latency`]) the time is the callback's
/// host time plus that latency; otherwise it is cpal's playback time.
pub(crate) fn playback_clock(info: &cpal::OutputCallbackInfo, device_latency: Option<Duration>, shared: bool) -> Option<f64> {
    let t = info.timestamp();
    shared.then(|| device_latency.map_or_else(|| clock_seconds(t.playback), |l| from_host_time(clock_seconds(t.callback), l, false)))
}

/// A Core Audio callback's host time (seconds on the stream clock) moved to the converters: an
/// input frame was captured `device_latency` before the HAL stamped it, an output frame is heard
/// `device_latency` after.
pub(crate) fn from_host_time(host_time: f64, device_latency: Duration, input: bool) -> f64 {
    if input { host_time - device_latency.as_secs_f64() } else { host_time + device_latency.as_secs_f64() }
}

/// The device latency of a Core Audio device for one direction (`kAudioDevicePropertyLatency`:
/// the converters and the driver, not the buffer or the safety offset), at `rate` Hz.
///
/// cpal 0.18's Core Audio stamps cannot place a take: the callback's `AudioTimeStamp.mHostTime`
/// is already the HAL's time for the buffer's first frame (one buffer before the input callback
/// runs and one after the output callback runs, safety offset included), and cpal moves it by the
/// buffer, the safety offset and the device latency again (RustAudio/cpal#1398). Measured on a
/// Fireface UFX through a cable, the host time moved by the device latency alone gives the round
/// trip the converters show; cpal's capture and playback times give twice the buffer and both
/// safety offsets more. `None` when the device or the property cannot be read; that stream then
/// stamps no time on the stream clock (see [`clock_usable`]) and the callback timing places the
/// take (see [`placement_offset`]). So does a device whose name another device of the same
/// direction shares: the property is read from a device found by its name, which could then be
/// the other one.
#[cfg(target_os = "macos")]
pub(crate) fn coreaudio_device_latency(device: &cpal::Device, input: bool, rate: u32) -> Option<Duration> {
    use coreaudio::audio_unit::macos_helpers::{
        audio_unit_from_device_id_uninitialized, get_audio_device_ids, get_audio_device_supports_scope, get_device_name,
    };
    use coreaudio::audio_unit::{Element, Scope};
    /// `kAudioDevicePropertyLatency` ('ltnc').
    const DEVICE_LATENCY: u32 = u32::from_be_bytes(*b"ltnc");
    let name = crate::devices::device_name(device)?;
    let scope = if input { Scope::Input } else { Scope::Output };
    let named = get_audio_device_ids()
        .ok()?
        .into_iter()
        .filter(|id| get_device_name(*id).is_ok_and(|n| n == name) && get_audio_device_supports_scope(*id, scope).unwrap_or_default());
    let id = only(named)?;
    let unit = audio_unit_from_device_id_uninitialized(id, input).ok()?;
    let frames: u32 = unit.get_property(DEVICE_LATENCY, scope, Element::Output).ok()?;
    Some(Duration::from_secs_f64(f64::from(frames) / f64::from(rate.max(1))))
}

/// The one item of `items`: `None` when there is none, or more than one to tell apart.
#[cfg(any(target_os = "macos", test))]
fn only<T>(mut items: impl Iterator<Item = T>) -> Option<T> {
    let first = items.next()?;
    items.next().is_none().then_some(first)
}

/// Elsewhere the backends' own capture and playback times are used as they are.
#[cfg(not(target_os = "macos"))]
pub(crate) fn coreaudio_device_latency(_device: &cpal::Device, _input: bool, _rate: u32) -> Option<Duration> {
    None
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

    /// Whether the stream that plays now is lost, after another one was opened beside it or took its place.
    #[cfg(any(target_os = "windows", test))]
    pub(crate) fn follow(&self, lost: bool) {
        self.lost.store(lost, Relaxed);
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
/// whose shared-mode period is 480). Taking nothing leaves recorded MIDI where the engine rendered
/// it, and an audio take placed by the record offset and the delay compensation alone (the device
/// timing needs both latencies).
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
    /// A Core Audio stream whose device latency could not be read stamps no stream-clock time: its
    /// raw cpal time would be set against the other stream's corrected one. Elsewhere the shared
    /// clock is used as cpal stamps it.
    #[test]
    fn a_stream_without_its_core_audio_latency_stamps_no_clock_time() {
        let read = Some(Duration::from_micros(500));
        assert!(clock_usable(true, read));
        assert!(!clock_usable(false, read), "not a shared clock");
        assert_eq!(clock_usable(true, None), !cfg!(target_os = "macos"), "the latency of a Core Audio device is needed");
    }

    use super::*;
    use cpal::{InputCallbackInfo, InputStreamTimestamp, OutputCallbackInfo, OutputStreamTimestamp, StreamInstant};

    /// A Core Audio device is found by its name: one whose name another device of the same
    /// direction shares is not told apart, and its latency is not read (the callback timing then
    /// places the take).
    #[test]
    fn a_device_name_two_devices_share_names_neither() {
        assert_eq!(only([7].into_iter()), Some(7));
        assert_eq!(only([7, 9].into_iter()), None);
        assert_eq!(only(std::iter::empty::<u32>()), None);
    }

    fn at(micros: u64) -> StreamInstant {
        StreamInstant::from_micros(micros)
    }

    #[test]
    fn a_take_begun_in_an_earlier_loop_round_is_timed_by_that_round() {
        let t0 = Instant::now();
        let moment = |s: f64| Moment { at: t0 + Duration::from_secs_f64(s), clock: Some(100.0 + s) };
        // A 0.25 s loop; the take began 3 ms after its start sample was heard, and the latest
        // callback, two rounds on, projects that sample to its own round.
        let captured = moment(10.003);
        let projected = moment(10.5);
        let heard = nearest_round(projected, captured, 0.25);
        assert!(heard.at.duration_since(t0).abs_diff(Duration::from_secs(10)) < Duration::from_micros(1), "{heard:?}");
        assert!(heard.clock.is_some_and(|c| (c - 110.0).abs() < 1e-9), "{heard:?}");
        assert_eq!(placement_offset(heard, captured, 48_000.0, None), -144);
        // The same round, or no loop, stays as it is.
        assert_eq!(nearest_round(moment(10.0), captured, 0.25), moment(10.0));
        assert_eq!(nearest_round(projected, captured, 0.0), projected);
    }

    #[test]
    fn a_take_whose_gap_is_over_half_a_loop_round_is_placed_by_the_round_its_pass_began_in() {
        // A 4800-sample loop (0.1 s at 48 kHz) and 3840 samples (0.08 s) from the capture of the
        // take's first sample to when the record start is heard: over half a round.
        let rate = 48_000.0;
        let t0 = Instant::now() + Duration::from_secs(1);
        let moment = |s: f64| Moment { at: shift(t0, s).unwrap(), clock: Some(100.0 + s) };
        let stamps = HeardStamps::default();
        stamps.begin_record();
        // The punch at sample 1_100: the first callback after it outputs sample 1_000 at 10 s.
        let mut pending = Some((
            stamps.latest_record(),
            Heard { sample: 1_000.0, when: moment(10.0), speed: 1.0, output_latency: None, round: Some(4_800.0), compensation: 0 },
        ));
        stamps.record_begun(&mut pending);
        assert_eq!(pending, None);
        // Rounds later the latest callback outputs sample 1_000 again, at 10.3 s.
        stamps.record(
            Heard { sample: 1_000.0, when: moment(10.3), speed: 1.0, output_latency: None, round: None, compensation: 0 },
            false,
            &mut None,
        );
        let start = 1_100.0;
        let heard_then = 10.0 + 100.0 / rate;
        let captured = moment(heard_then - 0.08);
        let (heard, speed) = stamps.record_start_heard(start, rate).unwrap();
        assert_eq!(speed, 1.0);
        assert_eq!(placement_offset(heard, captured, rate, None), 3_840);
        assert_eq!(placement_offset(heard, captured, rate, Some(Duration::from_millis(80))), 3_840, "by the clock as well");
        // The round nearest the capture, from the latest callback, is a whole round off.
        let (projected, _) = stamps.heard_at(start, rate).unwrap();
        assert_eq!(placement_offset(nearest_round(projected, captured, 0.1), captured, rate, None), -960);
        // A record start just after a wrap from the latched sample is heard just after it.
        let mut pending = Some((
            stamps.latest_record(),
            Heard { sample: 4_790.0, when: moment(20.0), speed: 1.0, output_latency: None, round: Some(4_800.0), compensation: 0 },
        ));
        stamps.record_begun(&mut pending);
        let (heard, _) = stamps.record_start_heard(10.0, rate).unwrap();
        assert!(heard.clock.is_some_and(|c| (c - (120.0 + 20.0 / rate)).abs() < 1e-9), "{heard:?}");
        // A later record pass whose stamp is not published yet has none: the earlier one's does not answer.
        stamps.begin_record();
        assert_eq!(stamps.record_start_heard(start, rate), None);
    }

    /// A punch at sample 4_784 of a 4_800-sample loop whose stamp latched sample 32, just after
    /// the wrap: the record start was heard 48 samples before the stamp. It still is when the
    /// loop is cleared before the take is placed (a PlayFrom while recording): the stamp keeps
    /// the loop it was taken in, rather than projecting 4_752 samples after it.
    #[test]
    fn a_record_stamp_is_told_by_the_loop_it_was_taken_in() {
        let rate = 48_000.0;
        let t0 = Instant::now() + Duration::from_secs(1);
        let moment = |s: f64| Moment { at: shift(t0, s).unwrap(), clock: Some(100.0 + s) };
        let stamps = HeardStamps::default();
        stamps.begin_record();
        let mut pending = Some((
            stamps.latest_record(),
            Heard { sample: 32.0, when: moment(10.0), speed: 1.0, output_latency: None, round: Some(4_800.0), compensation: 0 },
        ));
        stamps.record_begun(&mut pending);
        let (heard, _) = stamps.take_start_heard(4_784.0, rate, None, None, None).unwrap();
        assert!(heard.clock.is_some_and(|c| (c - (110.0 - 48.0 / rate)).abs() < 1e-9), "{heard:?}");
        // A stamp taken without a loop is not wrapped by one set since.
        stamps.begin_record();
        let mut pending = Some((
            stamps.latest_record(),
            Heard { sample: 32.0, when: moment(20.0), speed: 1.0, output_latency: None, round: None, compensation: 0 },
        ));
        stamps.record_begun(&mut pending);
        let (heard, _) = stamps.take_start_heard(4_784.0, rate, Some(4_800.0), None, None).unwrap();
        assert!(heard.clock.is_some_and(|c| (c - (120.0 + 4_752.0 / rate)).abs() < 1e-9), "{heard:?}");
    }

    /// The punch tail waits for the delay compensation at the speed its stamps rendered at (a Stop
    /// that puts the speed back to 1 does not halve it), and for the record start's compensation
    /// when an insert removed since has lowered the latest one.
    #[test]
    fn a_punch_tail_waits_for_the_compensation_of_its_stamps() {
        let rate = 48_000.0;
        let t0 = Instant::now() + Duration::from_secs(1);
        let moment = |s: f64| Moment { at: shift(t0, s).unwrap(), clock: None };
        let heard = |sample: f64, speed: f64, compensation: usize| Heard {
            sample,
            when: moment(sample / rate),
            speed,
            output_latency: None,
            round: None,
            compensation,
        };
        let stamps = HeardStamps::default();
        assert_eq!(stamps.punch_compensation(0.0, rate), Duration::ZERO);
        stamps.begin_record();
        // 480 samples of compensation at half speed: 20 ms.
        let mut pending = Some((stamps.latest_record(), heard(0.0, 0.5, 480)));
        stamps.record_begun(&mut pending);
        stamps.record(heard(4_800.0, 0.5, 480), false, &mut None);
        assert_eq!(stamps.punch_compensation(0.0, rate), Duration::from_millis(20));
        // The latent insert is removed during the pass: the take is still placed by the 480.
        stamps.record(heard(9_600.0, 0.5, 0), false, &mut None);
        assert_eq!(stamps.punch_compensation(0.0, rate), Duration::from_millis(20));
        // One added: the latest stamp's is the longer.
        stamps.record(heard(14_400.0, 1.0, 1_440), false, &mut None);
        assert_eq!(stamps.punch_compensation(0.0, rate), Duration::from_millis(30));
    }

    /// cpal moves a Core Audio stream of the default device to the new default: from then on it
    /// stamps no stream-clock time, as the device latency read at its open is the former
    /// device's. Elsewhere cpal's own times follow the new device.
    #[test]
    fn a_core_audio_stream_moved_to_another_device_stamps_no_clock_time() {
        let latency = Some(Duration::from_micros(1_500));
        assert!(clock_still_usable(true, latency, false));
        assert!(!clock_still_usable(true, latency, true), "the former device's latency");
        assert!(clock_still_usable(true, None, true), "cpal's own times (WASAPI)");
        assert!(!clock_still_usable(false, None, false));
    }

    /// A record pass with no stamp yet (nothing played since it began, or a busy lock held it
    /// back) is timed as before the stamps: projected from the latest output, in a loop to the
    /// round nearest the capture.
    #[test]
    fn a_take_start_without_a_record_stamp_is_projected_from_the_latest_output() {
        let rate = 48_000.0;
        let t0 = Instant::now() + Duration::from_secs(1);
        let moment = |s: f64| Moment { at: shift(t0, s).unwrap(), clock: Some(100.0 + s) };
        let stamps = HeardStamps::default();
        assert_eq!(stamps.take_start_heard(0.0, rate, None, None, None), None, "nothing heard yet");
        stamps.record(Heard { sample: 0.0, when: moment(10.0), speed: 1.0, output_latency: None, round: None, compensation: 0 }, true, &mut None);
        stamps.record(
            Heard { sample: 4_800.0, when: moment(10.1), speed: 1.0, output_latency: None, round: None, compensation: 0 },
            false,
            &mut None,
        );
        stamps.begin_record();
        assert_eq!(stamps.take_start_heard(0.0, rate, None, None, None), Some((moment(10.0), None)), "the pass start");
        let (later, _) = stamps.take_start_heard(9_600.0, rate, None, None, None).unwrap();
        assert!(later.clock.is_some_and(|c| (c - 110.2).abs() < 1e-9), "projected from the latest callback: {later:?}");
        // A loop of 4_800 (0.1 s): sample 0 projected from the latest callback is heard at 10.0 s;
        // the round nearest a capture at 10.31 s is the one at 10.3 s.
        let (got, _) = stamps.take_start_heard(4_800.0, rate, Some(4_800.0), Some(moment(10.31)), None).unwrap();
        assert!(got.clock.is_some_and(|c| (c - 110.3).abs() < 1e-9), "{got:?}");
    }

    #[test]
    fn a_pass_stamp_skipped_on_a_busy_lock_is_published_by_the_next_callback() {
        let stamps = HeardStamps::default();
        let moment = |s: u64| Moment { at: epoch() + Duration::from_secs(s), clock: Some(s as f64) };
        let mut pending = None;
        stamps.record(Heard { sample: 0.0, when: moment(1), speed: 1.0, output_latency: None, round: None, compensation: 0 }, true, &mut pending);
        assert_eq!(pending, None);
        // A second Play from the same sample, at half speed, while the UI reads the pass; the
        // latest callback after it also renders on from elsewhere before the pass is published.
        let start = Heard { sample: 0.0, when: moment(10), speed: 0.5, output_latency: None, round: None, compensation: 0 };
        {
            let _reading = stamps.pass.lock().unwrap();
            stamps.record(start, true, &mut pending);
        }
        assert_eq!(pending, Some(start), "kept for the next callback");
        let later = Heard { sample: 48_000.0, when: moment(12), speed: 0.5, output_latency: None, round: None, compensation: 0 };
        *stamps.last.lock().unwrap() = Some(later);
        // Until then the old pass's stamp does not answer for the new pass: the latest callback
        // tells it, two seconds before at half speed.
        assert_eq!(stamps.heard_at(0.0, 48_000.0), Some((moment(10), 0.5)), "not the old pass's start");
        stamps.record(
            Heard { sample: 48_512.0, when: moment(13), speed: 0.5, output_latency: None, round: None, compensation: 0 },
            false,
            &mut pending,
        );
        assert_eq!(pending, None);
        assert_eq!(stamps.heard_at(0.0, 48_000.0), Some((start.when, 0.5)), "the new pass's start and its speed");
    }

    #[test]
    fn an_instant_cell_keeps_a_capture_from_before_it_was_made() {
        let cell = InstantCell::new();
        // The first callback after the recorder opened, its first frame captured 20 ms earlier.
        let captured = Instant::now().checked_sub(Duration::from_millis(20)).unwrap();
        cell.set_if_empty(captured);
        let kept = cell.get().unwrap();
        assert!(kept.max(captured) - kept.min(captured) < Duration::from_micros(1), "{kept:?} vs {captured:?}");
        cell.clear();
        cell.set(captured);
        let kept = cell.get().unwrap();
        assert!(kept.max(captured) - kept.min(captured) < Duration::from_micros(1));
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
    fn an_instant_cell_holds_one_instant_and_the_first_writer_wins() {
        let cell = InstantCell::new();
        assert_eq!(cell.get(), None);
        let t = Instant::now();
        cell.set_if_empty(t);
        cell.set_if_empty(t + Duration::from_millis(5));
        let got = cell.get().map(|g| g.saturating_duration_since(t).max(t.saturating_duration_since(g)));
        assert!(got.is_some_and(|d| d < Duration::from_micros(1)), "{got:?}");
        cell.clear();
        assert_eq!(cell.get(), None);
    }

    #[test]
    fn the_pass_start_or_the_latest_callback_tells_when_a_sample_is_heard() {
        let stamps = HeardStamps::default();
        let t0 = Instant::now();
        assert_eq!(stamps.heard_at(1_000.0, 48_000.0), None);
        // Play from 1_000; the first callback's first sample is heard at t0, 100 s on the clock.
        let start = Moment { at: t0, clock: Some(100.0) };
        stamps.record(Heard { sample: 1_000.0, when: start, speed: 1.0, output_latency: None, round: None, compensation: 0 }, true, &mut None);
        // Later callbacks move the latest stamp on.
        stamps.record(
            Heard { sample: 49_000.0, when: start.shifted(1.0).unwrap(), speed: 1.0, output_latency: None, round: None, compensation: 0 },
            false,
            &mut None,
        );
        assert_eq!(stamps.heard_at(1_000.0, 48_000.0), Some((start, 1.0)), "the pass start is exact");
        // A punch at 25_000 is projected from the latest callback: half a second after the start.
        let (punch, _) = stamps.heard_at(25_000.0, 48_000.0).unwrap();
        assert!(punch.at.duration_since(t0).abs_diff(Duration::from_millis(500)) < Duration::from_micros(1), "{punch:?}");
        assert!(punch.clock.is_some_and(|c| (c - 100.5).abs() < 1e-9), "{punch:?}");
    }

    #[test]
    fn a_sample_is_projected_at_the_speed_the_latest_callback_played() {
        let stamps = HeardStamps::default();
        let t0 = Instant::now();
        let start = Moment { at: t0, clock: Some(100.0) };
        // At half speed 48_000 session samples go by in two seconds.
        stamps.record(
            Heard { sample: 49_000.0, when: start.shifted(2.0).unwrap(), speed: 0.5, output_latency: None, round: None, compensation: 0 },
            false,
            &mut None,
        );
        let (punch, speed) = stamps.heard_at(25_000.0, 48_000.0).unwrap();
        assert_eq!(speed, 0.5, "with the speed of the stamp it was projected from");
        assert!(punch.at.duration_since(t0).abs_diff(Duration::from_secs(1)) < Duration::from_micros(1), "{punch:?}");
        assert!(punch.clock.is_some_and(|c| (c - 101.0).abs() < 1e-9), "{punch:?}");
    }

    /// Moments `seconds` apart by both the callbacks and the clock, from `at` and 50 s on the clock.
    fn moment(at: Instant, seconds: f64) -> Moment {
        Moment { at: shift(at, seconds).unwrap(), clock: Some(50.0 + seconds) }
    }

    #[test]
    fn the_placement_offset_is_how_long_capture_began_before_the_start_was_heard() {
        let t = Instant::now() + Duration::from_secs(1);
        let rt = Some(Duration::from_micros(12_979)); // 623 samples
        let heard = moment(t, 0.0);
        assert_eq!(placement_offset(heard, moment(t, -607.0 / 48_000.0), 48_000.0, rt), 607);
        assert_eq!(placement_offset(heard, moment(t, 0.001), 48_000.0, rt), -48);
        // Without the clock on either side the callbacks decide.
        let no_clock = |m: Moment| Moment { clock: None, ..m };
        assert_eq!(placement_offset(no_clock(heard), moment(t, -0.01), 48_000.0, rt), 480);
    }

    /// An RME Fireface UFX under Core Audio at 1024 frames and 48 kHz (device latency 22 in and 41
    /// out, safety offset 24 each way): the output callback's host time is 2096 samples after the
    /// input callback's for a 2159-sample round trip through a cable. cpal's capture and playback
    /// times add the buffer and the safety offset again (4255) and fall back to the callbacks; the
    /// host times moved by the device latency alone give the round trip.
    #[test]
    fn core_audio_host_times_moved_by_the_device_latency_give_the_round_trip() {
        let rate = 48_000.0;
        let t = Instant::now() + Duration::from_secs(1);
        let (input_host, output_host) = (50.0, 50.0 + 2_096.0 / rate);
        let rt = Some(Duration::from_secs_f64(2_159.0 / rate));
        let heard = |clock| Moment { at: t, clock: Some(clock) };
        let captured = |clock| Moment { at: shift(t, -2_131.0 / rate).unwrap(), clock: Some(clock) };
        let cpal = placement_offset(heard(output_host + 1_089.0 / rate), captured(input_host - 1_070.0 / rate), rate, rt);
        assert_eq!(cpal, 2_131, "cpal's times are 4255 samples apart: the callbacks place the take");
        let latency = |frames: f64| Duration::from_secs_f64(frames / rate);
        let fixed = placement_offset(
            heard(from_host_time(output_host, latency(41.0), false)),
            captured(from_host_time(input_host, latency(22.0), true)),
            rate,
            rt,
        );
        assert_eq!(fixed, 2_159);
    }

    #[test]
    fn an_input_callback_that_runs_late_does_not_place_the_take_late() {
        // Core Audio, buffer 1024 (Mac mini and Fireface UFX): the input callback of a device
        // cycle runs after the output callback has rendered the mix, here 0.4 ms later. The
        // clock says the take began 2159 samples (input 1070 + output 1089) before the start
        // was heard; the callbacks, 19 fewer, which placed takes 13 to 18 samples late.
        let t = Instant::now() + Duration::from_secs(1);
        let rate = 48_000.0;
        let heard = moment(t, 1_089.0 / rate);
        let waited = 19.0 / rate;
        let captured = Moment { at: shift(t, waited - 1_070.0 / rate).unwrap(), clock: Some(50.0 - 1_070.0 / rate) };
        let rt = Some(Duration::from_secs_f64(2_159.0 / rate));
        assert_eq!(placement_offset(heard, captured, rate, rt), 2_159);
        // A heavier session waits longer, up to the device buffer; the clock still decides.
        let busy = Moment { at: shift(t, 1_000.0 / rate - 1_070.0 / rate).unwrap(), ..captured };
        assert_eq!(placement_offset(heard, busy, rate, rt), 2_159);
    }

    /// cpal 0.18's ALSA counts each stream's times from that stream's own start, so an input opened
    /// 5 ms after the output stamps its captures 5 ms behind the output's playback times. Within half
    /// the round trip of the callbacks, that clock would place the take 240 samples late; the
    /// callbacks place it there instead. Where one clock serves both streams it still decides.
    #[test]
    fn streams_that_count_from_their_own_start_are_placed_by_the_callbacks() {
        let rate = 48_000.0;
        let t = Instant::now() + Duration::from_secs(1);
        let rt = Some(Duration::from_secs_f64(623.0 / rate));
        let secs = |s: f64| StreamInstant::from_nanos((s * 1e9).round() as u64);
        // The start is heard at 10 s and the take's first sample was captured 607 samples before;
        // the input callback ran 19 samples late, so the callbacks alone say 588.
        let (heard_at, captured_at) = (10.0, 10.0 - 607.0 / rate);
        let place = |host: &str, input_opened_after: f64| {
            let shared = shares_stream_clock(host);
            let output = OutputCallbackInfo::new(OutputStreamTimestamp { callback: secs(heard_at - 0.002), playback: secs(heard_at) });
            let capture = captured_at - input_opened_after;
            let input = InputCallbackInfo::new(InputStreamTimestamp { callback: secs(capture + 0.002), capture: secs(capture) });
            let heard = Moment { at: t, clock: playback_clock(&output, None, shared) };
            let captured = Moment { at: shift(t, (19.0 - 607.0) / rate).unwrap(), clock: capture_clock(&input, None, shared) };
            placement_offset(heard, captured, rate, rt)
        };
        assert_eq!(place("ALSA", 0.005), 588, "the input's own start is not the output's");
        for host in ["CoreAudio", "WASAPI", "ASIO"] {
            assert_eq!(place(host, 0.0), 607, "{host}: one clock for both streams decides");
        }
    }

    #[test]
    fn a_clock_far_from_the_callbacks_is_not_trusted() {
        // Clock moments a backend stamps otherwise than expected (here two buffers of 1024 off)
        // fall back to the callbacks, as does a stream that reported no latency to bound them.
        let t = Instant::now() + Duration::from_secs(1);
        let rate = 48_000.0;
        let heard = moment(t, 1_089.0 / rate);
        let captured = Moment { at: shift(t, -1_070.0 / rate).unwrap(), clock: Some(50.0 - 3_118.0 / rate) };
        let rt = Some(Duration::from_secs_f64(2_159.0 / rate));
        assert_eq!(placement_offset(heard, captured, rate, rt), 2_159);
        let late = Moment { at: shift(t, 19.0 / rate - 1_070.0 / rate).unwrap(), clock: Some(50.0 - 1_070.0 / rate) };
        assert_eq!(placement_offset(heard, late, rate, None), 2_140);
    }

    #[test]
    fn a_clock_cell_holds_the_first_time_written() {
        let cell = ClockCell::default();
        assert_eq!(cell.get(), None);
        cell.set_if_empty(0.0);
        cell.set_if_empty(7.5);
        assert_eq!(cell.get(), Some(0.0), "zero is a time, and the first writer wins");
        cell.clear();
        cell.set_if_empty(7.5);
        assert_eq!(cell.get(), Some(7.5));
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
    fn a_stream_that_takes_over_from_a_lost_one_shows_its_latency() {
        let latency = ReportedLatency::default();
        latency.lose();
        latency.follow(false);
        latency.observe(Some(Duration::from_micros(6750)), 480, 48_000);
        assert_eq!(latency.get(), Some(Duration::from_micros(6750)));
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
