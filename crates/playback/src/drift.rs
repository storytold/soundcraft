//! Keeps a take in time with the song when the input and the output are two devices.
//!
//! Every device counts its frames by its own crystal. Two of them at "48 kHz" run apart by some
//! tens of parts per million, which over an hour puts the end of a take a tenth of a second or more
//! beside the song it was played to. The callbacks of both streams note how many frames went
//! through and when ([`FrameClock`]); the take writer compares them ([`Drift`]) and stretches or
//! squeezes the take by as much ([`Follower`]). On one clock nothing drifts and the samples are
//! written as they came.

use std::sync::atomic::{AtomicU64, Ordering, fence};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use soundcraft_dsp::offline::LiveKernel;

/// How many frames a stream had carried when its last callback began, and when that was: an output
/// without the block it is about to make, an input with the one that has just come. One callback
/// writes it, without locks; any thread reads it.
#[derive(Debug, Default)]
pub struct FrameClock {
    /// The first callback, which `nanos` counts from.
    epoch: OnceLock<Instant>,
    /// Odd while the callback writes the two below.
    turn: AtomicU64,
    frames: AtomicU64,
    nanos: AtomicU64,
    /// Frames carried, the running callback's included.
    total: AtomicU64,
}

/// A reading of a [`FrameClock`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Tick {
    pub(crate) frames: u64,
    pub(crate) at: Instant,
}

impl FrameClock {
    /// An output callback of `frames` frames began at `at`.
    pub(crate) fn asked_for(&self, frames: usize, at: Instant) {
        self.note(self.total.fetch_add(frames as u64, Ordering::Relaxed), at);
    }

    /// An input callback brought `frames` frames at `at`. They count already: how long the wait for
    /// them was depends on the size of the block, which may change while the stream runs.
    pub(crate) fn brought(&self, frames: usize, at: Instant) {
        self.note(self.total.fetch_add(frames as u64, Ordering::Relaxed) + frames as u64, at);
    }

    fn note(&self, frames: u64, at: Instant) {
        let epoch = *self.epoch.get_or_init(|| at);
        let turn = self.turn.load(Ordering::Relaxed);
        self.turn.store(turn.wrapping_add(1), Ordering::Relaxed);
        fence(Ordering::Release);
        self.frames.store(frames, Ordering::Relaxed);
        self.nanos.store(u64::try_from(at.saturating_duration_since(epoch).as_nanos()).unwrap_or(u64::MAX), Ordering::Relaxed);
        self.turn.store(turn.wrapping_add(2), Ordering::Release);
    }

    /// The last callback, unless there was none yet or one is just being noted.
    pub(crate) fn read(&self) -> Option<Tick> {
        let turn = self.turn.load(Ordering::Acquire);
        let (frames, nanos) = (self.frames.load(Ordering::Relaxed), self.nanos.load(Ordering::Relaxed));
        fence(Ordering::Acquire);
        let whole = turn != 0 && turn.is_multiple_of(2) && self.turn.load(Ordering::Relaxed) == turn;
        let epoch = self.epoch.get().filter(|_| whole)?;
        Some(Tick { frames, at: *epoch + Duration::from_nanos(nanos) })
    }
}

/// A callback can run late but never early, so of the readings of this many seconds only each
/// stream's least late one counts.
const GATHER: f64 = 1.0;
/// How much of what it knew the estimate keeps with each point: it looks back some 20 seconds, long
/// enough to even out the callbacks' jitter and short enough to follow a crystal warming up.
const KEEP: f64 = 0.9;
/// Points before the start is settled that the drift is measured from.
const SETTLE: u32 = 5;
/// Clocks do not jump: a point this many seconds off the line counts only when the next two are off
/// as well.
const ODD: f64 = 0.0015;
/// Points this many seconds off are no drift but a gap in one of the streams.
const GAP: f64 = 0.02;
/// No two working devices run further apart than this (1000 ppm); past it the rates are not what
/// the devices said, and the take is left as it is.
const MOST: f64 = 1e-3;
/// A stream whose last callback is older than this has stalled.
const STALE: Duration = Duration::from_secs(1);

/// How many input frames more than its rate says the input has delivered for what the output
/// played, since the take began.
struct Drift {
    /// Input frames per second, and output frames per second.
    rates: (f64, f64),
    /// Where the take's readings start, so the numbers stay small.
    first: Option<(Tick, Tick)>,
    /// The least late reading of each stream since then, in seconds ahead of its rate.
    best: (f64, f64),
    since: Instant,
    began: Instant,
    /// The estimate at the last point: input frames too many, and more of them per second.
    ahead: f64,
    per_second: f64,
    at: Instant,
    points: u32,
    /// Points in a row that were [`ODD`].
    off: u32,
    /// The estimate for the take's start, once settled.
    start: Option<f64>,
}

impl Drift {
    fn new(input_rate: u32, output_rate: u32, now: Instant) -> Drift {
        let rates = (f64::from(input_rate), f64::from(output_rate));
        let best = (f64::MIN, f64::MIN);
        Drift { rates, first: None, best, since: now, began: now, ahead: 0.0, per_second: 0.0, at: now, points: 0, off: 0, start: None }
    }

    fn note(&mut self, input: Tick, output: Tick, now: Instant) {
        if now.saturating_duration_since(input.at) > STALE || now.saturating_duration_since(output.at) > STALE {
            return;
        }
        if self.first.is_none() {
            (self.since, self.began) = (now, now);
        }
        let (i0, o0) = *self.first.get_or_insert((input, output));
        // Each stream against its nominal rate, in seconds.
        let gain =
            |t: Tick, t0: Tick, rate: f64| t.frames.saturating_sub(t0.frames) as f64 / rate - t.at.saturating_duration_since(t0.at).as_secs_f64();
        self.best = (self.best.0.max(gain(input, i0, self.rates.0)), self.best.1.max(gain(output, o0, self.rates.1)));
        if now.saturating_duration_since(self.since).as_secs_f64() < GATHER {
            return;
        }
        self.since = now;
        let (i, o) = std::mem::replace(&mut self.best, (f64::MIN, f64::MIN));
        self.point((i - o) * self.rates.0, now);
    }

    /// A straight line through all points so far, which with time forgets the oldest.
    fn point(&mut self, point: f64, now: Instant) {
        let dt = now.saturating_duration_since(self.at).as_secs_f64().max(1e-3);
        if self.points == 0 {
            (self.ahead, self.at, self.points) = (point, now, 1);
            return;
        }
        let expected = self.ahead + self.per_second * dt;
        let miss = point - expected;
        if miss.abs() > ODD * self.rates.0 {
            self.off += 1;
            if self.off >= 3 {
                // A stream lost a stretch: go on from there. A short one is made up for; after a
                // long one the take keeps the place it had.
                if miss.abs() > GAP * self.rates.0 {
                    self.start = self.start.map(|s| s + miss);
                }
                (self.ahead, self.at, self.off) = (point, now, 0);
            }
            return;
        }
        self.off = 0;
        let k = f64::from(self.points);
        let all = (2.0 * (2.0 * k + 1.0) / ((k + 1.0) * (k + 2.0)), 6.0 / ((k + 1.0) * (k + 2.0)));
        let (g, h) = if k < 2.0 { (1.0, 1.0) } else { (all.0.max(1.0 - KEEP * KEEP), all.1.max((1.0 - KEEP).powi(2))) };
        self.ahead = expected + g * miss;
        self.per_second += h * miss / dt;
        self.at = now;
        self.points += 1;
        if self.points == SETTLE {
            self.start = Some(self.ahead - self.per_second * now.saturating_duration_since(self.began).as_secs_f64());
        }
    }

    /// Input frames too many since the take began, and more of them per input frame.
    fn now(&self, now: Instant) -> Option<(f64, f64)> {
        let per_frame = self.per_second / self.rates.0;
        let since = now.saturating_duration_since(self.at).as_secs_f64();
        (per_frame.abs() < MOST).then_some((self.ahead - self.start? + self.per_second * since, per_frame))
    }
}

/// Frames the file of a take is sure to hold in the end, of `delivered` that came from the input.
/// The take writer has read on through `followed` of them and left out `left_out` (rounded up;
/// negative: added); the rest still waits for it and may be shortened as much as a take ever is.
pub(crate) fn surely_written(delivered: u64, followed: u64, left_out: i64) -> u64 {
    let waiting = delivered.saturating_sub(followed);
    // One more frame for where the reading stands between two of them.
    delivered.saturating_add_signed(left_out.saturating_neg()).saturating_sub((waiting as f64 * MOST).ceil() as u64 + 1)
}

/// Writes down a take's input at the pace of the output.
pub(crate) struct Follower {
    drift: Drift,
    input: Arc<FrameClock>,
    output: Arc<FrameClock>,
    /// The channels takes record; the others are left out of the work.
    used: Vec<usize>,
    stretch: Stretch,
}

impl Follower {
    pub(crate) fn new(input: (Arc<FrameClock>, u32), output: (Arc<FrameClock>, u32), channels: usize, used: Vec<usize>) -> Follower {
        Follower { drift: Drift::new(input.1, output.1, Instant::now()), input: input.0, output: output.0, used, stretch: Stretch::new(channels) }
    }

    /// What to write for the whole frames of `block`, which just came from the input.
    pub(crate) fn follow<'a>(&'a mut self, block: &'a [f32], now: Instant) -> &'a [f32] {
        if let (Some(i), Some(o)) = (self.input.read(), self.output.read()) {
            self.drift.note(i, o, now);
        }
        if let Some((ahead, per_frame)) = self.drift.now(now) {
            self.stretch.aim(ahead, per_frame, self.drift.rates.0);
        }
        self.stretch.write(block, &self.used)
    }

    /// Input frames left out of the take so far, rounded up (negative: added).
    pub(crate) fn left_out(&self) -> i64 {
        self.stretch.left_out.ceil() as i64
    }

    /// What is still held back when the take ends.
    pub(crate) fn finish(&mut self) -> &[f32] {
        self.stretch.finish(&self.used)
    }
}

/// Reads the input a little faster or slower than it came.
struct Stretch {
    channels: usize,
    kernel: LiveKernel,
    weights: Vec<f32>,
    /// Input frames (interleaved) that are still needed, and where in them the next one is read.
    held: Vec<f32>,
    at: f64,
    /// Input frames per written frame; exactly 1 until `moving`.
    step: f64,
    /// Input frames left out so far (negative: put in).
    left_out: f64,
    /// Drift was found: from here on the take is read between the input's frames.
    moving: bool,
    out: Vec<f32>,
}

impl Stretch {
    fn new(channels: usize) -> Stretch {
        let channels = channels.max(1);
        let reach = LiveKernel::reach(1.0);
        let (weights, held) = (vec![0.0; 2 * reach], vec![0.0; reach * channels]);
        Stretch { channels, kernel: LiveKernel::shared(), weights, held, at: reach as f64, step: 1.0, left_out: 0.0, moving: false, out: Vec::new() }
    }

    /// `ahead` input frames have to be left out by now, and `per_frame` more with each one. A
    /// quarter of a millisecond is let be: less is not heard, and may be the callbacks' jitter.
    /// What is missing is caught up over four seconds, by at most a fiftieth of a semitone.
    fn aim(&mut self, ahead: f64, per_frame: f64, rate: f64) {
        let miss = ahead - self.left_out;
        self.moving |= miss.abs() > rate * 0.000_25;
        if self.moving {
            self.step = 1.0 + (per_frame + miss / (4.0 * rate)).clamp(-MOST, MOST);
        }
    }

    fn write<'a>(&'a mut self, block: &'a [f32], used: &[usize]) -> &'a [f32] {
        let reach = self.weights.len() / 2;
        self.held.extend_from_slice(block);
        if !self.moving {
            // As it came. The last frames stay, for the first ones read between them.
            let keep = self.held.len().saturating_sub(reach * self.channels);
            self.held.drain(..keep);
            return block;
        }
        let frames = self.held.len() / self.channels;
        self.read(frames, used);
        &self.out
    }

    /// Reads on as long as the filter finds `frames` frames to read from.
    fn read(&mut self, frames: usize, used: &[usize]) {
        let reach = self.weights.len() / 2;
        self.out.clear();
        while (self.at as usize) + reach < frames {
            let from = (self.at as usize + 1).saturating_sub(reach) * self.channels;
            self.kernel.weights(1.0, self.at.fract(), &mut self.weights);
            let to = self.out.len();
            self.out.resize(to + self.channels, 0.0);
            for &c in used {
                let sum = self.held.get(from + c..).unwrap_or_default().iter().step_by(self.channels).zip(&self.weights).map(|(x, w)| x * w).sum();
                if let Some(o) = self.out.get_mut(to + c) {
                    *o = sum;
                }
            }
            self.at += self.step;
            self.left_out += self.step - 1.0;
        }
        let done = (self.at as usize).saturating_sub(reach).min(frames);
        self.held.drain(..done * self.channels);
        self.at -= done as f64;
    }

    fn finish(&mut self, used: &[usize]) -> &[f32] {
        self.out.clear();
        if self.moving {
            // Silence after the end, for the filter to reach into.
            let reach = self.weights.len() / 2;
            self.held.resize(self.held.len() + reach * self.channels, 0.0);
            self.read(self.held.len() / self.channels, used);
        }
        &self.out
    }
}

#[cfg(test)]
impl Follower {
    /// One that has already found the input fast (positive) or slow by `per_frame`, which on real
    /// devices takes seconds.
    pub(crate) fn drifting(per_frame: f64, channels: usize, used: Vec<usize>) -> Follower {
        let mut follower = Follower::new((Arc::default(), 48_000), (Arc::default(), 48_000), channels, used);
        follower.stretch.moving = true;
        follower.stretch.step = 1.0 + per_frame;
        follower
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two devices and the take written between them.
    #[derive(Clone, Copy)]
    struct Setup {
        rates: (u32, u32),
        /// How far off its rate each device runs, in parts per million.
        ppm: (f64, f64),
        seconds: f64,
        /// The output stops for this long halfway through.
        gap: f64,
    }

    /// Records `signal` (by the time in the song, in seconds) from the input while the output plays,
    /// with callbacks that come up to 3 ms late and now and then 40.
    fn record(s: Setup, signal: impl Fn(f64) -> f32) -> Vec<f32> {
        let mut noise = 1u32;
        let mut late = move || {
            noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let r = f64::from(noise >> 8) / f64::from(1 << 24);
            if r > 0.98 { 0.04 } else { r * 0.003 }
        };
        let (input_rate, output_rate) = (f64::from(s.rates.0), f64::from(s.rates.1));
        // What they really run at.
        let (real_in, real_out) = (input_rate * (1.0 + s.ppm.0 * 1e-6), output_rate * (1.0 + s.ppm.1 * 1e-6));
        let (input, output) = (Arc::<FrameClock>::default(), Arc::<FrameClock>::default());
        let t0 = Instant::now() + Duration::from_secs(1);
        let at = |t: f64| t0 + Duration::from_secs_f64(t);
        let mut follower = Follower::new((Arc::clone(&input), s.rates.0), (Arc::clone(&output), s.rates.1), 1, vec![0]);
        let (in_block, out_block) = (s.rates.0 as usize / 100, s.rates.1 as usize / 90);
        let (mut next_in, mut next_out) = ((0, in_block as f64 / real_in + late()), (0, late()));
        let (mut waiting, mut take) = (Vec::new(), Vec::new());
        for poll in 0..(s.seconds * 100.0) as usize {
            let now = poll as f64 / 100.0;
            while next_out.1 <= now {
                output.asked_for(out_block, at(next_out.1));
                next_out.0 += 1;
                let begins = (next_out.0 * out_block) as f64 / real_out;
                next_out.1 = (begins + if begins > s.seconds / 2.0 { s.gap } else { 0.0 } + late()).max(next_out.1);
            }
            while next_in.1 <= now {
                input.brought(in_block, at(next_in.1));
                let first = next_in.0 * in_block;
                waiting.extend((first..first + in_block).map(|n| signal(n as f64 / real_in * real_out / output_rate)));
                next_in.0 += 1;
                next_in.1 = (((next_in.0 + 1) * in_block) as f64 / real_in + late()).max(next_in.1);
            }
            take.extend_from_slice(follower.follow(&waiting, at(now)));
            waiting.clear();
        }
        take.extend_from_slice(follower.finish());
        take
    }

    /// A short, soft click at every whole second.
    fn clicks(t: f64) -> f32 {
        let off = (t - t.round()) * 1000.0;
        (-off * off).exp() as f32
    }

    /// How many milliseconds late each second's click is in the take.
    fn lateness(take: &[f32], rate: u32) -> Vec<f64> {
        let rate = rate as usize;
        (1..(take.len() / rate).saturating_sub(1))
            .map(|s| {
                let from = s * rate - rate / 2;
                let loudest = (from..from + rate).max_by(|a, b| take[*a].total_cmp(&take[*b])).unwrap();
                (loudest as f64 - (s * rate) as f64) * 1000.0 / rate as f64
            })
            .collect()
    }

    #[test]
    fn a_take_from_another_device_stays_in_time_to_its_end() {
        for (ppm, rates) in [((150.0, -100.0), (8_000, 8_000)), ((-150.0, 100.0), (8_000, 8_000)), ((90.0, -90.0), (8_000, 11_025))] {
            let take = record(Setup { rates, ppm, seconds: 90.0, gap: 0.0 }, clicks);
            let late = lateness(&take, rates.0);
            let worst = late.iter().copied().fold(0.0, |w: f64, l| w.max(l.abs()));
            assert!(late.len() > 80 && worst < 1.5, "{ppm:?} at {rates:?}: a click is {worst} ms off");
            assert!(late.last().unwrap().abs() < 1.0, "{ppm:?} at {rates:?}: the last click is {late:?} ms off");
        }
    }

    #[test]
    fn devices_on_one_clock_leave_the_take_as_it_came() {
        for ppm in [0.0, 80.0] {
            let signal = |t: f64| (t * 2_000.0).sin() as f32;
            let take = record(Setup { rates: (8_000, 8_000), ppm: (ppm, ppm), seconds: 60.0, gap: 0.0 }, signal);
            assert!(take.len() > 8_000 * 59);
            assert!(take.iter().enumerate().all(|(n, x)| (x - signal(n as f64 / 8_000.0)).abs() < 1e-6), "{ppm} ppm");
        }
    }

    #[test]
    fn a_gap_in_a_stream_does_not_bend_the_take() {
        let take = record(Setup { rates: (8_000, 8_000), ppm: (0.0, 0.0), seconds: 60.0, gap: 0.3 }, clicks);
        assert!(lateness(&take, 8_000).iter().all(|l| l.abs() < 0.5));
    }

    /// A sound server gives longer blocks once another program asks for them.
    #[test]
    fn a_change_of_block_size_is_no_drift() {
        let (input, output, t0) = (FrameClock::default(), FrameClock::default(), Instant::now());
        let at = |frames: usize| t0 + Duration::from_secs_f64(frames as f64 / 48_000.0);
        let mut drift = Drift::new(48_000, 48_000, t0);
        let (mut came, mut played) = (0, 0);
        while came < 30 * 48_000 {
            let block = if came < 15 * 48_000 { 256 } else { 1_024 };
            came += block;
            while played <= came {
                output.asked_for(256, at(played));
                played += 256;
            }
            input.brought(block, at(came));
            drift.note(input.read().unwrap(), output.read().unwrap(), at(came));
        }
        let (ahead, _) = drift.now(at(came)).unwrap();
        assert!(ahead.abs() < 48.0, "{ahead} frames");
    }

    #[test]
    fn every_frame_is_written_when_the_take_ends() {
        let mut stretch = Stretch::new(2);
        let input: Vec<f32> = (0..2_000).map(|n| n as f32).collect();
        let mut frames = stretch.write(&input, &[0, 1]).len();
        stretch.aim(30.0, 0.0, 1_000.0);
        frames += stretch.write(&input, &[0, 1]).len();
        frames += stretch.finish(&[0, 1]).len();
        // At most a thousandth of the second half is left out.
        assert!((3_996..=4_000).contains(&frames), "{frames}");
        // And what is said to be left out is what is missing.
        assert!((4_000 - frames as i64 - stretch.left_out.round() as i64).abs() <= 1, "{frames}, {} left out", stretch.left_out);
    }

    /// A punch counts as whole only once its file is sure to be: what still waits for the take
    /// writer can be written shorter than it came, by a stretch that is not yet known.
    #[test]
    fn a_take_is_never_said_to_hold_more_than_it_will() {
        for (per_frame, waits) in [(0.0002, 480), (0.001, 480), (0.001, 48_000), (-0.0005, 4_800)] {
            for done in (0..4_000).step_by(37) {
                let mut stretch = Stretch::new(1);
                stretch.aim(30.0, per_frame, 1_000.0);
                stretch.step = 1.0 + per_frame;
                let mut written = stretch.write(&vec![0.0; done], &[0]).len();
                let said = surely_written((done + waits) as u64, done as u64, stretch.left_out.ceil() as i64);
                stretch.step = 1.0 + per_frame;
                written += stretch.write(&vec![0.0; waits], &[0]).len();
                written += stretch.finish(&[0]).len();
                assert!(said <= written as u64, "{said} said, {written} written: {done} followed, {waits} waiting at {per_frame}");
                assert!(written as u64 - said <= 3 + 2 * waits as u64 / 1_000, "{said} said, {written} written");
            }
        }
    }
}
