//! Small realtime building blocks shared by the plugins.

use std::f32::consts::TAU;

/// Default sample rate used when a host passes something unusable.
pub(crate) const FALLBACK_SR: f32 = 48_000.0;

/// Sanitizes a host sample rate into 1 kHz ..= 1.536 MHz.
pub(crate) fn sane_sr(sr: f32) -> f32 {
    if sr.is_finite() && sr >= 1000.0 { sr.min(1_536_000.0) } else { FALLBACK_SR }
}

/// Upper bound on channels any plugin will allocate state for.
pub(crate) const MAX_CHANNELS: usize = 64;

pub(crate) fn sane_channels(ch: usize) -> usize {
    ch.min(MAX_CHANNELS)
}

/// Converts milliseconds to (fractional) samples, never negative or non-finite.
#[inline]
pub(crate) fn ms_to_samples(ms: f32, sr: f32) -> f32 {
    let s = ms * 0.001 * sr;
    if s.is_finite() { s.max(0.0) } else { 0.0 }
}

/// One-pole coefficient for a time constant in milliseconds.
#[inline]
pub(crate) fn time_coef(ms: f32, sr: f32) -> f32 {
    let n = ms_to_samples(ms, sr);
    if n < 1.0e-3 { 0.0 } else { (-1.0 / n).exp() }
}

/// Flushes denormals and non-finite values in feedback paths to zero.
#[inline]
pub(crate) fn flush(x: f32) -> f32 {
    let a = x.abs();
    if (a > 1.0e-25) & (a < f32::INFINITY) { x } else { 0.0 }
}

/// 180 dB below full scale, far under what 24 bits can hold: a tail that has faded this far has ended.
pub(crate) const GONE: f32 = 1.0e-9;

/// Whether the last `n` samples written to a ring, the next one going to `pos`, are all below [`GONE`].
pub(crate) fn wrote_nothing(ring: &[f32], pos: usize, n: usize) -> bool {
    let gone = |part: &[f32]| part.iter().fold(true, |all, x| all & (x.abs() < GONE));
    let (before, after) = ring.split_at(pos.min(ring.len()));
    let round = n.saturating_sub(before.len()).min(after.len());
    gone(&before[before.len().saturating_sub(n)..]) && gone(&after[after.len() - round..])
}

/// Whether the first `channels` buffers hold nothing but zeros in their first `frames` samples. Stops at the
/// first sound, so it costs next to nothing while a track plays. A call without a channel or a sample tells nothing, so it
/// is not silence: a plugin that counts how long it has been quiet would count time that never passed.
pub(crate) fn is_silent(io: &[Vec<f32>], frames: usize, channels: usize) -> bool {
    channels.min(io.len()) > 0 && frames_in(io, frames, channels) > 0 && io.iter().take(channels).all(|c| c.iter().take(frames).all(|x| *x == 0.0))
}

/// Number of frames a plugin may safely touch.
pub(crate) fn frames_in(io: &[Vec<f32>], frames: usize, channels: usize) -> usize {
    io.iter().take(channels).map(Vec::len).fold(frames, usize::min)
}

/// One-pole exponential parameter smoother (no zipper noise).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Smoother {
    cur: f32,
    target: f32,
    coef: f32,
}

impl Smoother {
    pub(crate) fn new(v: f32) -> Self {
        Self { cur: v, target: v, coef: 0.0 }
    }

    /// Sets the time constant (default ~20 ms is typical).
    pub(crate) fn set_time(&mut self, ms: f32, sr: f32) {
        self.coef = time_coef(ms, sr);
    }

    pub(crate) fn set(&mut self, v: f32) {
        if v.is_finite() {
            self.target = v;
        }
    }

    pub(crate) fn snap(&mut self) {
        self.cur = self.target;
    }

    pub(crate) fn value(&self) -> f32 {
        self.cur
    }

    pub(crate) fn target(&self) -> f32 {
        self.target
    }

    pub(crate) fn settling(&self) -> bool {
        self.cur != self.target
    }

    #[inline]
    pub(crate) fn next(&mut self) -> f32 {
        if self.cur != self.target {
            self.cur = self.target + (self.cur - self.target) * self.coef;
            if (self.cur - self.target).abs() <= 1.0e-6 * (1.0 + self.target.abs()) {
                self.cur = self.target;
            }
        }
        self.cur
    }

    /// Whether [`Self::next`] no longer moves the value: it has arrived, or it is so close that the next step
    /// rounds to nothing. The second can last for good, so `settling` alone would never let a plugin rest.
    pub(crate) fn is_still(mut self) -> bool {
        let before = self.cur;
        self.next() == before
    }

    /// As [`Self::is_still`], for steps of `n` samples with [`Self::advance`].
    pub(crate) fn is_still_for(mut self, n: usize) -> bool {
        let before = self.cur;
        self.advance(n) == before
    }

    /// Advances `n` samples at once (used for block-rate coefficient updates).
    pub(crate) fn advance(&mut self, n: usize) -> f32 {
        if self.cur != self.target {
            let k = self.coef.powi(n.min(i32::MAX as usize) as i32);
            self.cur = self.target + (self.cur - self.target) * k;
            if (self.cur - self.target).abs() <= 1.0e-6 * (1.0 + self.target.abs()) {
                self.cur = self.target;
            }
        }
        self.cur
    }
}

/// Topology-preserving-transform state-variable filter, 12 dB per octave: its corner can move while
/// it plays without a click. `g` is `tan(pi * corner / sample rate)`, `k` is 1 / Q.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Svf {
    ic1: f32,
    ic2: f32,
}

impl Svf {
    /// What [`Self::step`] needs for the corner `g` and the damping `k`.
    #[inline]
    pub(crate) fn coefs(g: f32, k: f32) -> [f32; 3] {
        let a1 = 1.0 / (1.0 + g * (g + k));
        let a2 = g * a1;
        [a1, a2, g * a2]
    }

    /// What is below the corner.
    #[inline]
    pub(crate) fn step(&mut self, x: f32, coefs: [f32; 3]) -> f32 {
        self.split(x, coefs).map_or(0.0, |(_, low)| low)
    }

    #[inline]
    pub(crate) fn lowpass(&mut self, x: f32, g: f32, k: f32) -> f32 {
        self.step(x, Self::coefs(g, k))
    }

    #[inline]
    pub(crate) fn highpass(&mut self, x: f32, g: f32, k: f32) -> f32 {
        self.split(x, Self::coefs(g, k)).map_or(0.0, |(band, low)| x - k * band - low)
    }

    /// What is around the corner, and what is below it. After a sample that is no number it starts again.
    #[inline]
    fn split(&mut self, x: f32, [a1, a2, a3]: [f32; 3]) -> Option<(f32, f32)> {
        let v3 = x - self.ic2;
        let v1 = a1 * self.ic1 + a2 * v3;
        let v2 = self.ic2 + a2 * self.ic1 + a3 * v3;
        self.ic1 = flush(2.0 * v1 - self.ic1);
        self.ic2 = flush(2.0 * v2 - self.ic2);
        if v2.is_finite() {
            Some((v1, v2))
        } else {
            *self = Svf::default();
            None
        }
    }
}

/// How long [`Switch`] takes from one way of playing to another.
const SWITCH_MS: f32 = 10.0;

/// A setting that picks one of several ways to play, faded when it changes while the sound plays.
/// A change during a fade waits for its end.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Switch {
    /// The way being left, and the one that plays. The same outside a fade.
    pub(crate) from: usize,
    pub(crate) to: usize,
    /// How far the fade has come, 0 to 1.
    pub(crate) level: f32,
    step: f32,
    fresh: bool,
}

impl Switch {
    pub(crate) fn new() -> Self {
        Self { from: 0, to: 0, level: 1.0, step: 1.0, fresh: true }
    }

    pub(crate) fn prepare(&mut self, sr: f32) {
        self.prepare_ms(SWITCH_MS, sr);
    }

    /// Like [`Self::prepare`], for a fade of `ms`.
    pub(crate) fn prepare_ms(&mut self, ms: f32, sr: f32) {
        self.step = 1.0 / ms_to_samples(ms, sr).max(1.0);
    }

    /// Nothing plays yet: the next setting counts at once.
    pub(crate) fn reset(&mut self) {
        self.fresh = true;
    }

    /// Follows the setting for the next sample. True when a fade begins.
    #[inline]
    pub(crate) fn follow(&mut self, wanted: usize) -> bool {
        if std::mem::take(&mut self.fresh) {
            (self.from, self.to, self.level) = (wanted, wanted, 1.0);
        }
        let begins = self.from == self.to && wanted != self.to;
        if begins {
            self.to = wanted;
            self.level = 0.0;
        }
        if self.from != self.to {
            self.level += self.step;
            if self.level >= 1.0 {
                self.level = 1.0;
                self.from = self.to;
            }
        }
        begins
    }

    /// How many samples until every way being left has faded out, with `wanted` as the setting:
    /// what is left of a running fade, and a whole fade more when `wanted` differs from the way
    /// it fades to, since that change waits for the running fade to end.
    pub(crate) fn fade_left(&self, wanted: usize) -> usize {
        if self.fresh {
            return 0;
        }
        let running = if self.from != self.to { self.steps_from(self.level) } else { 0 };
        let waiting = if wanted != self.to { self.steps_from(0.0) } else { 0 };
        running.saturating_add(waiting)
    }

    /// How many `follow` calls take a fade from `level` to its end. It adds the same f32 steps
    /// `follow` adds, since their rounding can need more calls than `(1 - level) / step`.
    fn steps_from(&self, mut level: f32) -> usize {
        let mut n = 0;
        // The second test keeps a step that cannot move the level from looping for ever.
        while level < 1.0 && level + self.step > level {
            level += self.step;
            n += 1;
        }
        n
    }

    #[inline]
    pub(crate) fn fading(&self) -> bool {
        self.from != self.to
    }

    /// The sound of a fade between `from` and `to`.
    #[inline]
    pub(crate) fn mix(&self, from: f32, to: f32) -> f32 {
        from + (to - from) * self.level
    }
}

/// Power-of-two circular delay line with fractional reads.
#[derive(Debug, Clone, Default)]
pub(crate) struct DelayLine {
    buf: Vec<f32>,
    mask: usize,
    pos: usize,
}

impl DelayLine {
    /// Allocates room for at least `max_delay` samples of delay.
    pub(crate) fn allocate(&mut self, max_delay: usize) {
        let len = max_delay.saturating_add(4).clamp(4, 1 << 26).next_power_of_two();
        self.buf = vec![0.0; len];
        self.mask = len - 1;
        self.pos = 0;
    }

    pub(crate) fn clear(&mut self) {
        self.buf.iter_mut().for_each(|x| *x = 0.0);
    }

    /// Takes over what `other` holds, without allocating. Lines of another size are left as they are.
    pub(crate) fn copy_from(&mut self, other: &Self) {
        if self.buf.len() == other.buf.len() {
            self.buf.copy_from_slice(&other.buf);
            self.pos = other.pos;
        }
    }

    /// How many samples the line holds: after this many zeros it holds only zeros.
    pub(crate) fn room(&self) -> usize {
        self.buf.len()
    }

    /// Whether the last `n` samples pushed are too quiet to matter.
    pub(crate) fn pushed_nothing(&self, n: usize) -> bool {
        wrote_nothing(&self.buf, self.pos, n)
    }

    /// Largest delay (in samples) that `read` supports.
    pub(crate) fn max_delay(&self) -> f32 {
        self.buf.len().saturating_sub(3) as f32
    }

    #[inline]
    pub(crate) fn push(&mut self, x: f32) {
        if let Some(s) = self.buf.get_mut(self.pos) {
            *s = x;
        }
        self.pos = (self.pos + 1) & self.mask;
    }

    /// Reads the sample written `d` pushes ago (`d = 1` is the last written sample).
    #[inline]
    pub(crate) fn tap(&self, d: usize) -> f32 {
        let idx = self.pos.wrapping_sub(d) & self.mask;
        self.buf.get(idx).copied().unwrap_or(0.0)
    }

    /// Linear-interpolated read `d` samples back (clamped to 1..=max_delay).
    #[inline]
    pub(crate) fn read(&self, d: f32) -> f32 {
        let d = if d.is_finite() { d.clamp(1.0, self.max_delay().max(1.0)) } else { 1.0 };
        let i = d as usize;
        let f = d - i as f32;
        let a = self.tap(i);
        let b = self.tap(i + 1);
        a + (b - a) * f
    }

    /// Cubic (Hermite) interpolated read, for modulated delays.
    #[inline]
    pub(crate) fn read_cubic(&self, d: f32) -> f32 {
        let d = if d.is_finite() { d.clamp(2.0, (self.max_delay() - 1.0).max(2.0)) } else { 2.0 };
        let i = d as usize;
        let f = d - i as f32;
        let xm1 = self.tap(i - 1);
        let x0 = self.tap(i);
        let x1 = self.tap(i + 1);
        let x2 = self.tap(i + 2);
        let c1 = 0.5 * (x1 - xm1);
        let c2 = xm1 - 2.5 * x0 + 2.0 * x1 - 0.5 * x2;
        let c3 = 0.5 * (x2 - xm1) + 1.5 * (x0 - x1);
        ((c3 * f + c2) * f + c1) * f + x0
    }
}

/// Xorshift32 noise source (deterministic, allocation free).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Rng(u32);

impl Rng {
    pub(crate) fn new(seed: u32) -> Self {
        Self(if seed == 0 { 0x9E37_79B9 } else { seed })
    }

    #[inline]
    pub(crate) fn next_u32(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.0 = x;
        x
    }

    /// Uniform white noise in -1..1.
    #[inline]
    pub(crate) fn bipolar(&mut self) -> f32 {
        (self.next_u32() >> 8) as f32 * (2.0 / 16_777_216.0) - 1.0
    }
}

/// Pink noise via a sum of first-order filtered white noise (Kellet-style economy filter).
#[derive(Debug, Clone, Copy)]
pub(crate) struct PinkNoise {
    b: [f32; 7],
}

impl PinkNoise {
    pub(crate) fn new() -> Self {
        Self { b: [0.0; 7] }
    }

    #[inline]
    pub(crate) fn next(&mut self, white: f32) -> f32 {
        let b = &mut self.b;
        b[0] = 0.99886 * b[0] + white * 0.0555179;
        b[1] = 0.99332 * b[1] + white * 0.0750759;
        b[2] = 0.96900 * b[2] + white * 0.153_852;
        b[3] = 0.86650 * b[3] + white * 0.3104856;
        b[4] = 0.55000 * b[4] + white * 0.5329522;
        b[5] = -0.7616 * b[5] - white * 0.016_898;
        let out = b[0] + b[1] + b[2] + b[3] + b[4] + b[5] + b[6] + white * 0.5362;
        b[6] = white * 0.115926;
        out * 0.11
    }
}

/// Sine LFO with phase in 0..1.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Lfo {
    phase: f32,
}

impl Lfo {
    pub(crate) fn new() -> Self {
        Self { phase: 0.0 }
    }

    pub(crate) fn reset(&mut self) {
        self.phase = 0.0;
    }

    /// Advances by `inc` cycles and returns sin at `offset` cycles ahead (for stereo spread).
    #[inline]
    pub(crate) fn tick(&mut self, inc: f32) -> f32 {
        let inc = if inc.is_finite() { inc.clamp(0.0, 0.5) } else { 0.0 };
        self.phase += inc;
        if self.phase >= 1.0 {
            self.phase -= 1.0;
        }
        self.phase
    }

    #[inline]
    pub(crate) fn sin_at(phase: f32) -> f32 {
        (phase * TAU).sin()
    }
}

/// DC blocking one-pole high-pass.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DcBlocker {
    r: f32,
    x1: f32,
    y1: f32,
}

impl DcBlocker {
    pub(crate) fn new(cutoff_hz: f32, sr: f32) -> Self {
        let mut d = Self { r: 0.995, x1: 0.0, y1: 0.0 };
        d.set_cutoff(cutoff_hz, sr);
        d
    }

    pub(crate) fn set_cutoff(&mut self, cutoff_hz: f32, sr: f32) {
        let fc = if cutoff_hz.is_finite() { cutoff_hz.clamp(0.1, 1000.0) } else { 5.0 };
        self.r = (-TAU * fc / sane_sr(sr)).exp();
    }

    pub(crate) fn reset(&mut self) {
        self.x1 = 0.0;
        self.y1 = 0.0;
    }

    /// Whether what is left in it is smaller than `level`.
    pub(crate) fn is_below(&self, level: f32) -> bool {
        self.x1.abs() < level && self.y1.abs() < level
    }

    #[inline]
    pub(crate) fn process(&mut self, x: f32) -> f32 {
        let y = x - self.x1 + self.r * self.y1;
        self.x1 = x;
        self.y1 = flush(y);
        self.y1
    }
}

/// Sorts pending note events by offset in place (insertion sort; tiny lists, no allocation).
pub(crate) fn sort_events<T: Copy>(ev: &mut [T], key: impl Fn(&T) -> usize) {
    for i in 1..ev.len() {
        let mut j = i;
        while j > 0 {
            let (Some(a), Some(b)) = (ev.get(j - 1), ev.get(j)) else { break };
            if key(a) <= key(b) {
                break;
            }
            ev.swap(j - 1, j);
            j -= 1;
        }
    }
}

/// Converts a MIDI note number to Hz (A4 = 440).
#[inline]
pub(crate) fn note_hz(note: f32) -> f32 {
    440.0 * 2f32.powf((note - 69.0) / 12.0)
}

#[cfg(test)]
mod tests {
    #[test]
    fn flush_matches_the_finite_and_magnitude_test() {
        let edge = 1.0e-25f32.to_bits();
        let special = [0, 0x8000_0000, 1, edge - 1, edge, edge + 1, 0x7f7f_ffff, 0x7f80_0000, 0xff80_0000, 0x7fc0_0000, 0xffc0_0001];
        for b in (0..=u32::MAX).step_by(997).chain(special).chain(special.map(|b| b | 0x8000_0000)) {
            let x = f32::from_bits(b);
            let want = if x.is_finite() && x.abs() > 1.0e-25 { x } else { 0.0 };
            assert_eq!(super::flush(x).to_bits(), want.to_bits(), "{b:#x}");
        }
    }
}
