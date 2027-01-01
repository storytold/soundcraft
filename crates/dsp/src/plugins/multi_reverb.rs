//! Reverb: seven types in three sizes.
//!
//! Every type is a [`Kind`]: the walls its first reflections come from (the image-source method for
//! a box-shaped room), the diffusers and the delay before the tail, and the lengths, absorption and
//! movement of a 16-line feedback delay network. A plate has no walls; its waves are dispersed
//! instead, high before low. Non-linear has no feedback at all: a dense burst of echoes that stops.
//!
//! Type and size change while the sound plays: the new space starts empty in a second [`Tank`] and
//! the two are crossfaded, so nothing is allocated or cleared on the audio thread.

use std::f32::consts::{FRAC_PI_2, PI, SQRT_2, TAU};

use crate::params::{Params, choice, lin, log, param_plumbing};
use crate::util::{Rng, Smoother, Switch, flush, frames_in, ms_to_samples, sane_channels, sane_sr};
use crate::{Category, ParamInfo, Plugin, PluginInfo, Unit, db_to_gain};

const LINES: usize = 16;
/// Diffusers per side: the first two also blur the early reflections, the rest only the tail.
const DIFFUSERS: usize = 6;
const EARLY_DIFFUSERS: usize = 2;
/// Reflections kept per side of the input.
const REFLECTIONS: usize = 16;
/// Echoes of a Non-linear burst.
const BURST_TAPS: usize = 192;
/// The longest Non-linear burst.
const BURST_MAX_S: f32 = 2.0;
const DISPERSERS: usize = 32;
const MAX_PREDELAY_MS: f32 = 250.0;
/// Fade from one type or size to another.
const TYPE_FADE_MS: f32 = 80.0;
const PRE_DELAY_FADE_MS: f32 = 30.0;
/// Time constant of the gains that Decay moves.
const GAIN_GLIDE_MS: f32 = 10.0;
/// The filters move once in this many samples, counted across blocks.
const TICK: usize = 16;
const SPEED_OF_SOUND: f32 = 343.0;

const TYPE: usize = 0;
const SIZE: usize = 1;
const INPUT_GAIN: usize = 2;
const PRE_DELAY: usize = 3;
const DECAY: usize = 4;
const DIFFUSION: usize = 5;
const DAMPING: usize = 6;
const LPF: usize = 7;
const LOW_CUT: usize = 8;
const WIDTH: usize = 9;
const MIX: usize = 10;

const SIZES: usize = 3;
const NON_LINEAR: usize = 6;

static PARAMS: [ParamInfo; 11] = [
    choice("type", "Type", &["Hall", "Church", "Plate", "Room 1", "Room 2", "Ambient", "Non-linear"], 0),
    choice("size", "Size", &["Small", "Medium", "Large"], 1),
    lin("input_gain", "Input Gain", -24.0, 12.0, 0.0, Unit::Db),
    lin("pre_delay", "Pre-Delay", 0.0, MAX_PREDELAY_MS, 10.0, Unit::Ms),
    log("decay", "Decay", 0.1, 20.0, 2.0, Unit::Seconds),
    lin("diffusion", "Diffusion", 0.0, 100.0, 85.0, Unit::Percent),
    log("damping", "HF Damping", 1000.0, 20000.0, 6000.0, Unit::Hz),
    log("lpf", "Low-Pass", 500.0, 20000.0, 20000.0, Unit::Hz),
    log("low_cut", "Low Cut", 20.0, 1000.0, 20.0, Unit::Hz),
    lin("width", "Width", 0.0, 100.0, 100.0, Unit::Percent),
    lin("mix", "Mix", 0.0, 100.0, 25.0, Unit::Percent),
];

pub static INFO: PluginInfo = PluginInfo {
    id: "reverb",
    name: "Reverb",
    short_name: "Reverb",
    category: Category::Reverb,
    params: &PARAMS,
    is_instrument: false,
    audiosuite: true,
};

/// How long the Reverb lasts, in seconds, for values of its `type` and `decay` parameters. This is
/// Decay itself, except that a Non-linear burst stops after two seconds at most.
pub fn reverb_seconds(kind: f32, decay: f32) -> f32 {
    let clamp = |i: usize, v: f32| PARAMS.get(i).map_or(v, |p| p.clamp(v));
    let decay = clamp(DECAY, decay);
    if clamp(TYPE, kind) as usize == NON_LINEAR { decay.min(BURST_MAX_S) } else { decay }
}

/// One type of space, with a value for each size where size changes it.
struct Kind {
    /// Width, depth and height in metres of the room the first reflections come from; none for 0.
    room: [[f32; 3]; SIZES],
    /// What a wall gives back of a reflection.
    walls: f32,
    /// Above this the space is dull, whatever the filters.
    tone_hz: f32,
    early: f32,
    late: f32,
    /// How long the tail waits after the sound.
    late_ms: [f32; SIZES],
    /// Shortest and longest line of the network.
    lines_ms: [(f32, f32); SIZES],
    /// Shortest and longest of the tail's own diffusers.
    diffusers_ms: [(f32, f32); SIZES],
    /// The diffusers' coefficient at full Diffusion.
    diffusion: f32,
    /// Decay of the lows (below `low_hz`) and of the highs (above HF Damping), as parts of Decay.
    low: f32,
    low_hz: f32,
    high: f32,
    mod_ms: f32,
    mod_hz: f32,
    /// How much later than the highs the lows arrive.
    dispersion_ms: [f32; SIZES],
    /// Evens out the loudness of the types and sizes.
    level_db: [f32; SIZES],
}

const HALL: Kind = Kind {
    room: [[16.0, 22.0, 9.0], [22.0, 34.0, 13.0], [30.0, 48.0, 18.0]],
    walls: 0.8,
    tone_hz: 7000.0,
    early: 0.45,
    late: 0.9,
    late_ms: [12.0, 22.0, 34.0],
    lines_ms: [(31.0, 67.0), (43.0, 97.0), (59.0, 139.0)],
    diffusers_ms: [(7.0, 23.0), (11.0, 37.0), (15.0, 52.0)],
    diffusion: 0.72,
    low: 1.2,
    low_hz: 250.0,
    high: 0.35,
    mod_ms: 0.5,
    mod_hz: 0.45,
    dispersion_ms: [0.0; SIZES],
    level_db: [1.8, 2.2, 2.3],
};

const CHURCH: Kind = Kind {
    room: [[12.0, 24.0, 12.0], [18.0, 45.0, 20.0], [28.0, 80.0, 30.0]],
    walls: 0.9,
    tone_hz: 4200.0,
    early: 0.25,
    late: 0.97,
    late_ms: [20.0, 38.0, 60.0],
    lines_ms: [(53.0, 113.0), (73.0, 157.0), (97.0, 211.0)],
    diffusers_ms: [(14.0, 41.0), (21.0, 61.0), (29.0, 83.0)],
    diffusion: 0.82,
    low: 1.45,
    low_hz: 350.0,
    high: 0.22,
    mod_ms: 0.7,
    mod_hz: 0.3,
    dispersion_ms: [0.0; SIZES],
    level_db: [4.2, 4.9, 5.7],
};

const PLATE: Kind = Kind {
    room: [[0.0; 3]; SIZES],
    walls: 0.0,
    tone_hz: 16000.0,
    early: 0.0,
    late: 1.0,
    late_ms: [0.0; SIZES],
    lines_ms: [(9.0, 23.0), (13.0, 37.0), (19.0, 53.0)],
    diffusers_ms: [(2.3, 6.1), (3.1, 9.7), (4.3, 13.9)],
    diffusion: 0.7,
    low: 1.0,
    low_hz: 250.0,
    high: 0.7,
    mod_ms: 0.3,
    mod_hz: 1.1,
    dispersion_ms: [3.0, 5.0, 8.0],
    level_db: [3.5, 3.7, 3.7],
};

/// A furnished room: soft walls, warm.
const ROOM_1: Kind = Kind {
    room: [[3.2, 4.1, 2.4], [4.9, 6.8, 2.9], [8.3, 11.2, 3.7]],
    walls: 0.72,
    tone_hz: 5000.0,
    early: 0.7,
    late: 0.72,
    late_ms: [3.0, 6.0, 10.0],
    lines_ms: [(11.0, 29.0), (17.0, 41.0), (23.0, 59.0)],
    diffusers_ms: [(2.9, 8.3), (4.1, 11.0), (5.9, 17.0)],
    diffusion: 0.68,
    low: 1.1,
    low_hz: 250.0,
    high: 0.35,
    mod_ms: 0.15,
    mod_hz: 0.6,
    dispersion_ms: [0.0; SIZES],
    level_db: [-3.1, -1.0, -1.4],
};

/// A bare room: long and hard, bright, with echoes that stand out.
const ROOM_2: Kind = Kind {
    room: [[2.1, 4.9, 2.3], [4.2, 10.9, 2.6], [7.1, 21.3, 4.3]],
    walls: 0.93,
    tone_hz: 14000.0,
    early: 0.7,
    late: 0.7,
    late_ms: [5.0, 11.0, 19.0],
    lines_ms: [(7.0, 27.0), (13.0, 53.0), (19.0, 97.0)],
    diffusers_ms: [(1.1, 3.1), (1.7, 5.3), (2.3, 7.9)],
    diffusion: 0.5,
    low: 0.9,
    low_hz: 300.0,
    high: 0.8,
    mod_ms: 0.08,
    mod_hz: 0.5,
    dispersion_ms: [0.0; SIZES],
    level_db: [-2.8, -0.5, -0.3],
};

/// The air around a sound: mostly first reflections, with a quiet tail well behind them.
const AMBIENT: Kind = Kind {
    room: [[6.0, 7.0, 5.0], [11.0, 13.0, 8.0], [17.0, 23.0, 12.0]],
    walls: 0.88,
    tone_hz: 9000.0,
    early: 0.93,
    late: 0.36,
    late_ms: [18.0, 30.0, 46.0],
    lines_ms: [(19.0, 47.0), (29.0, 71.0), (41.0, 101.0)],
    diffusers_ms: [(6.0, 19.0), (9.0, 29.0), (13.0, 43.0)],
    diffusion: 0.75,
    low: 0.9,
    low_hz: 250.0,
    high: 0.5,
    mod_ms: 0.35,
    mod_hz: 0.4,
    dispersion_ms: [0.0; SIZES],
    level_db: [-4.5, -4.6, -2.3],
};

const BURST: Kind = Kind {
    room: [[0.0; 3]; SIZES],
    walls: 0.0,
    tone_hz: 12000.0,
    early: 0.0,
    late: 1.0,
    late_ms: [0.0; SIZES],
    lines_ms: [(1.0, 9.0), (1.5, 14.0), (2.5, 22.0)],
    diffusers_ms: [(2.1, 5.3), (3.7, 9.1), (5.9, 14.3)],
    diffusion: 0.7,
    low: 1.0,
    low_hz: 250.0,
    high: 0.3,
    mod_ms: 0.0,
    mod_hz: 0.0,
    dispersion_ms: [0.0; SIZES],
    level_db: [-1.9, -1.8, -1.9],
};

const KINDS: [&Kind; 7] = [&HALL, &CHURCH, &PLATE, &ROOM_1, &ROOM_2, &AMBIENT, &BURST];

/// How a Non-linear burst goes from its start to its stop, in dB: a small one falls, a medium one
/// holds its level, a large one swells.
const BURST_SLOPE_DB: [f32; SIZES] = [-9.0, 0.0, 14.0];
/// The first gap between its echoes; the gaps grow so that the last one falls at the longest burst.
const BURST_GAP_MS: [f32; SIZES] = [0.7, 1.4, 2.6];

/// An echo of one side of the input, heard left and right.
#[derive(Clone, Copy, Default)]
struct Reflection {
    delay: usize,
    left: f32,
    right: f32,
}

/// A type at a size, worked out for a sample rate.
struct Layout {
    kind: &'static Kind,
    size: usize,
    burst: bool,
    reflections: [[Reflection; REFLECTIONS]; 2],
    late: usize,
    lines: [usize; LINES],
    diffusers: [[usize; DIFFUSERS]; 2],
    /// Coefficient of the dispersing allpasses; 0 for none.
    disperse: f32,
    tone: f32,
    low_lp: f32,
    mod_depth: f32,
    mod_inc: f32,
    /// Echoes of a burst: delay and weight.
    taps: [(usize, f32); BURST_TAPS],
    level: f32,
}

/// Part of the way a one-pole low-pass at `hz` goes per sample.
fn one_pole(hz: f32, sr: f32) -> f32 {
    1.0 - (-TAU * hz / sr).exp()
}

/// The `i`th of `n` values spaced evenly in ratio from `lo` to `hi`.
fn spread((lo, hi): (f32, f32), i: usize, n: usize) -> f32 {
    lo * (hi / lo).powf(i as f32 / (n - 1) as f32)
}

/// The first reflections of a box-shaped room by the image-source method, for a source on the left
/// or right in front of the listener. The reflections of a side carry an energy of about 1.
fn reflections([w, d, h]: [f32; 3], walls: f32, sr: f32) -> [[Reflection; REFLECTIONS]; 2] {
    let mut out = [[Reflection::default(); REFLECTIONS]; 2];
    if w <= 0.0 {
        return out;
    }
    let ear = [0.47 * w, 0.31 * d, 0.45 * h];
    for (side, kept) in out.iter_mut().enumerate() {
        let source = [if side == 0 { 0.33 } else { 0.64 } * w, 0.68 * d, 0.52 * h];
        let direct = distance(source, ear);
        // Nearest first, by distance.
        let mut far = [f32::INFINITY; REFLECTIONS];
        for image in 0..27 * 8 {
            let (cell, flips) = (image / 8, image % 8);
            let cells = [cell % 3, cell / 3 % 3, cell / 9];
            let (mut at, mut bounces) = ([0.0; 3], 0);
            for axis in 0..3 {
                let n = cells[axis] - 1;
                let flip: i32 = (flips >> axis) & 1;
                at[axis] = 2.0 * n as f32 * [w, d, h][axis] + if flip == 1 { -source[axis] } else { source[axis] };
                bounces += (2 * n - flip).abs();
            }
            let dist = distance(at, ear);
            let place = far.partition_point(|f| *f <= dist);
            if bounces == 0 || place >= REFLECTIONS {
                continue;
            }
            far[place..].rotate_right(1);
            kept[place..].rotate_right(1);
            far[place] = dist;
            let gain = walls.powi(bounces) * direct / dist;
            let pan = (1.3 * (at[0] - ear[0]) / dist).clamp(-0.95, 0.95);
            kept[place] = Reflection {
                delay: ms_to_samples((dist - direct) / SPEED_OF_SOUND * 1000.0, sr).round() as usize + 1,
                left: gain * ((1.0 - pan) * 0.5).sqrt(),
                right: gain * ((1.0 + pan) * 0.5).sqrt(),
            };
        }
    }
    let energy: f32 = out.iter().flatten().map(|r| r.left * r.left + r.right * r.right).sum();
    let scale = (2.0 / energy.max(1.0e-9)).sqrt();
    out.iter_mut().flatten().for_each(|r| (r.left, r.right) = (r.left * scale, r.right * scale));
    out
}

fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    a.iter().zip(b).map(|(a, b)| (a - b) * (a - b)).sum::<f32>().sqrt()
}

/// Line lengths in samples, longer from one to the next, with no small common factors, so their
/// echoes rarely fall together.
fn line_lengths(range: (f32, f32), sr: f32) -> [usize; LINES] {
    let mut rng = Rng::new(0x51D3);
    let mut last = 1;
    std::array::from_fn(|i| {
        let ms = spread(range, i, LINES) * (1.0 + 0.012 * rng.bipolar());
        let mut n = (ms_to_samples(ms, sr) as usize).max(last + 1);
        while [2, 3, 5, 7].iter().any(|p| n.is_multiple_of(*p)) {
            n += 1;
        }
        last = n;
        n
    })
}

/// The echoes of a burst: gaps that grow by the same ratio, each off its place by chance. Where the
/// gaps are wide the echoes weigh more, so that the burst holds its level.
fn burst_taps(gap_ms: f32, sr: f32) -> [(usize, f32); BURST_TAPS] {
    // The ratio that puts the last echo at the longest burst, by bisection.
    let total = |r: f32| (0..BURST_TAPS).map(|i| gap_ms * r.powi(i as i32)).sum::<f32>();
    let (mut lo, mut hi) = (1.0f32, 1.1f32);
    for _ in 0..24 {
        let mid = 0.5 * (lo + hi);
        if total(mid) < BURST_MAX_S * 1000.0 { lo = mid } else { hi = mid }
    }
    let mut rng = Rng::new(0xB5E7);
    let (mut at, mut gap) = (0.0, gap_ms);
    std::array::from_fn(|_| {
        let ms = at + gap * 0.5 * (1.0 + 0.9 * rng.bipolar());
        let weight = gap.sqrt();
        at += gap;
        gap *= lo;
        (ms_to_samples(ms, sr) as usize + 1, if rng.bipolar() < 0.0 { -weight } else { weight })
    })
}

impl Layout {
    fn new(program: usize, sr: f32) -> Self {
        let (which, size) = (program / SIZES, program % SIZES);
        let kind = KINDS[which];
        let burst = which == NON_LINEAR;
        let long = DIFFUSERS - EARLY_DIFFUSERS;
        let diffusers = std::array::from_fn(|side| {
            std::array::from_fn(|i| {
                let ms = if i < EARLY_DIFFUSERS {
                    spread(kind.diffusers_ms[size], 0, long) * [0.31, 0.53][i]
                } else {
                    spread(kind.diffusers_ms[size], i - EARLY_DIFFUSERS, long)
                };
                (ms_to_samples(ms * [1.0, 1.071][side], sr) as usize).max(1)
            })
        });
        // An allpass z⁻¹ − a over 1 − a·z⁻¹ delays the lows by (1 + a) / (1 − a) samples.
        let low_delay = ms_to_samples(kind.dispersion_ms[size], sr) / DISPERSERS as f32;
        Self {
            kind,
            size,
            burst,
            reflections: reflections(kind.room[size], kind.walls, sr),
            late: ms_to_samples(kind.late_ms[size], sr) as usize + 1,
            lines: line_lengths(kind.lines_ms[size], sr),
            diffusers,
            disperse: if low_delay > 1.0 { (low_delay - 1.0) / (low_delay + 1.0) } else { 0.0 },
            tone: one_pole(kind.tone_hz, sr),
            low_lp: one_pole(kind.low_hz, sr),
            mod_depth: ms_to_samples(kind.mod_ms, sr),
            mod_inc: kind.mod_hz / sr,
            taps: if burst { burst_taps(BURST_GAP_MS[size], sr) } else { [(1, 0.0); BURST_TAPS] },
            level: db_to_gain(kind.level_db[size]),
        }
    }

    /// The longest delay read from the line of the early reflections.
    fn early_reach(&self) -> usize {
        let echoes = self.reflections.iter().flatten().map(|r| r.delay);
        let taps = self.taps.iter().map(|t| t.0);
        echoes.chain(taps).chain([self.late]).max().unwrap_or(1)
    }
}

/// A delay line that is emptied by forgetting what it holds: reads past what was written since are 0.
#[derive(Default)]
struct Line {
    buf: Vec<f32>,
    mask: usize,
    pos: usize,
    filled: usize,
}

impl Line {
    fn allocate(&mut self, max_delay: usize) {
        let len = (max_delay + 4).next_power_of_two();
        self.buf = vec![0.0; len];
        self.mask = len - 1;
        self.clear();
    }

    fn clear(&mut self) {
        self.pos = 0;
        self.filled = 0;
    }

    #[inline]
    fn push(&mut self, x: f32) {
        if let Some(s) = self.buf.get_mut(self.pos) {
            *s = x;
        }
        self.pos = (self.pos + 1) & self.mask;
        self.filled = (self.filled + 1).min(self.buf.len());
    }

    /// The sample written `d` pushes ago (1 is the last one).
    #[inline]
    fn tap(&self, d: usize) -> f32 {
        if d > self.filled {
            return 0.0;
        }
        self.buf.get(self.pos.wrapping_sub(d) & self.mask).copied().unwrap_or(0.0)
    }

    /// Between two samples, by a cubic that never gains at any frequency. `d` is at least 2.
    #[inline]
    fn read(&self, d: f32) -> f32 {
        let i = d as usize;
        let f = d - i as f32;
        let (xm1, x0, x1, x2) = (self.tap(i - 1), self.tap(i), self.tap(i + 1), self.tap(i + 2));
        let c1 = 0.5 * (x1 - xm1);
        let c2 = xm1 - 2.5 * x0 + 2.0 * x1 - 0.5 * x2;
        let c3 = 0.5 * (x2 - xm1) + 1.5 * (x0 - x1);
        ((c3 * f + c2) * f + c1) * f + x0
    }

    /// A Schroeder allpass around `d` samples of this line.
    #[inline]
    fn allpass(&mut self, x: f32, d: usize, g: f32) -> f32 {
        let old = self.tap(d);
        let v = flush(x + g * old);
        self.push(v);
        old - g * v
    }
}

/// In-place normalized 16-point fast Walsh–Hadamard transform: an orthogonal mix of the lines.
#[inline]
fn hadamard(v: &mut [f32; LINES]) {
    for shift in 0..LINES.ilog2() {
        let h = 1 << shift;
        for i in (0..LINES).filter(|i| i & h == 0) {
            let (a, b) = (v[i], v[i + h]);
            (v[i], v[i + h]) = (a + b, a - b);
        }
    }
    v.iter_mut().for_each(|x| *x *= 0.25);
}

/// Gains on their way to new values, one step a sample; still ones cost nothing.
#[derive(Default)]
struct Gliding {
    now: Vec<f32>,
    to: Vec<f32>,
    step: f32,
    /// How many samples a glide takes, and how many are left of this one.
    whole: usize,
    left: usize,
}

impl Gliding {
    fn new(len: usize, sr: f32) -> Self {
        let samples = ms_to_samples(GAIN_GLIDE_MS, sr);
        // Twelve time constants leave nothing to hear of the last step.
        Self { now: vec![0.0; len], to: vec![0.0; len], step: 1.0 - (-1.0 / samples).exp(), whole: (12.0 * samples) as usize, left: 0 }
    }

    fn set(&mut self, i: usize, v: f32) {
        if let Some(to) = self.to.get_mut(i) {
            *to = v;
        }
        self.left = self.whole;
    }

    fn snap(&mut self) {
        self.now.copy_from_slice(&self.to);
        self.left = 0;
    }

    /// Moves on by one sample. True when a glide ends.
    #[inline]
    fn advance(&mut self) -> bool {
        if self.left == 0 {
            return false;
        }
        self.left -= 1;
        if self.left == 0 {
            self.snap();
            return true;
        }
        for (now, to) in self.now.iter_mut().zip(&self.to) {
            *now += (to - *now) * self.step;
        }
        false
    }
}

/// The room a sound is in: everything that differs between types and holds sound.
#[derive(Default)]
struct Tank {
    program: usize,
    diffusers: [[Line; DIFFUSERS]; 2],
    dispersers: [[f32; DISPERSERS]; 2],
    tone: [f32; 2],
    early: [Line; 2],
    lines: [Line; LINES],
    /// What each line's absorption remembers of the lows and of all but the highs.
    low: [f32; LINES],
    mid: [f32; LINES],
    /// The gains of all lines for the highs, for the mids over them, and for the lows over those,
    /// then the most each diffuser may ring.
    gains: Gliding,
    /// The gain of each echo of a burst, and how many of them are heard.
    taps: Gliding,
    heard: usize,
    lfo: [f32; 2],
    late: Smoother,
}

impl Tank {
    fn allocate(&mut self, layouts: &[Layout], sr: f32) {
        let most = |of: &dyn Fn(&Layout) -> usize| layouts.iter().map(of).max().unwrap_or(1);
        for side in 0..2 {
            for (i, line) in self.diffusers[side].iter_mut().enumerate() {
                line.allocate(most(&|l| l.diffusers[side][i]));
            }
            self.early[side].allocate(most(&Layout::early_reach));
        }
        for (i, line) in self.lines.iter_mut().enumerate() {
            line.allocate(most(&|l| l.lines[i] + (2.0 * l.mod_depth) as usize + 3));
        }
        self.gains = Gliding::new(3 * LINES + 2 * DIFFUSERS, sr);
        self.taps = Gliding::new(BURST_TAPS, sr);
        self.late.set_time(30.0, sr);
    }

    /// Starts as an empty room of the given program.
    fn start(&mut self, program: usize) {
        self.program = program;
        self.diffusers.iter_mut().flatten().chain(&mut self.early).chain(&mut self.lines).for_each(Line::clear);
        self.dispersers = [[0.0; DISPERSERS]; 2];
        self.tone = [0.0; 2];
        self.low = [0.0; LINES];
        self.mid = [0.0; LINES];
        self.lfo = [0.0, 0.37];
    }

    /// Sets how fast each line loses its sound, for a decay in seconds. The level evens out what
    /// the decay does to the energy of the tail, so a long one is not much louder than a short one.
    fn set_decay(&mut self, layout: &Layout, seconds: f32, sr: f32) {
        // In samples, so that lengths and decays compare.
        let decay = (seconds * sr).max(1.0);
        // A long diffuser would ring on past a short decay.
        for (i, len) in layout.diffusers.as_flattened().iter().enumerate() {
            self.gains.set(3 * LINES + i, 10f32.powf(-3.0 * *len as f32 / (0.6 * decay)));
        }
        if layout.burst {
            return self.set_burst(layout, decay);
        }
        let kind = layout.kind;
        let after = |len: usize, decay: f32| 10f32.powf(-3.0 * len as f32 / decay);
        let mut kept = 0.0;
        for (i, len) in layout.lines.into_iter().enumerate() {
            let (low, mid, high) = (after(len, decay * kind.low), after(len, decay), after(len, decay * kind.high));
            self.gains.set(i, high);
            self.gains.set(LINES + i, mid - high);
            self.gains.set(2 * LINES + i, low - mid);
            kept += mid * mid / LINES as f32;
        }
        self.late.set(kind.late * (1.0 - kept).max(0.0).sqrt());
    }

    fn set_burst(&mut self, layout: &Layout, decay: f32) {
        let slope = BURST_SLOPE_DB[layout.size];
        let mut energy = 0.0;
        for (i, (delay, weight)) in layout.taps.into_iter().enumerate() {
            let at = delay as f32 / decay;
            // The stop: the last twentieth.
            let end = ((1.0 - at) * 20.0).clamp(0.0, 1.0);
            let e = if end > 0.0 { db_to_gain(slope * (at - 0.5)) * end * end * (3.0 - 2.0 * end) } else { 0.0 };
            self.taps.set(i, weight * e);
            energy += (weight * e).powi(2);
        }
        self.heard = BURST_TAPS;
        for i in 0..LINES {
            self.gains.set(i, layout.kind.high);
            self.gains.set(LINES + i, 1.0 - layout.kind.high);
            self.gains.set(2 * LINES + i, 0.0);
        }
        // The transform spreads each echo over sixteen outputs.
        self.late.set(4.0 / energy.max(1.0e-6).sqrt());
    }

    /// The settings count at once: nothing has played yet.
    fn snap(&mut self) {
        self.gains.snap();
        self.taps.snap();
        self.late.snap();
        self.count_echoes();
    }

    /// The echoes are in the order of time, so those past the stop are at the end.
    fn count_echoes(&mut self) {
        self.heard = self.taps.now.iter().rposition(|g| *g != 0.0).map_or(0, |i| i + 1);
    }

    /// One sample of both sides of the input. Adds the sound of `pairs` pairs of channels, each
    /// different, to `out`, times `level`.
    #[inline]
    fn process(&mut self, layout: &Layout, input: [f32; 2], set: &Settings, level: f32, out: &mut [f32; LINES]) {
        self.gains.advance();
        let most = &self.gains.now[3 * LINES..];
        let g = set.diffusion * layout.kind.diffusion;
        let mut late = [0.0; 2];
        for side in 0..2 {
            self.tone[side] = flush(self.tone[side] + (input[side] - self.tone[side]) * layout.tone);
            let mut v = self.tone[side];
            for i in 0..EARLY_DIFFUSERS {
                v = self.diffusers[side][i].allpass(v, layout.diffusers[side][i], g.min(most[side * DIFFUSERS + i]));
            }
            self.early[side].push(v);
            let mut v = self.early[side].tap(layout.late);
            for i in EARLY_DIFFUSERS..DIFFUSERS {
                v = self.diffusers[side][i].allpass(v, layout.diffusers[side][i], g.min(most[side * DIFFUSERS + i]));
            }
            if layout.disperse > 0.0 {
                v = disperse(&mut self.dispersers[side], v, layout.disperse);
            }
            late[side] = v;
        }
        let mut lines = self.read_lines(layout);
        let (high, rest) = self.gains.now.split_at(LINES);
        let (mid, low) = rest.split_at(LINES);
        for (i, x) in lines.iter_mut().enumerate() {
            self.low[i] = flush(self.low[i] + (*x - self.low[i]) * layout.low_lp);
            self.mid[i] = flush(self.mid[i] + (*x - self.mid[i]) * set.damp);
            *x = high[i] * *x + mid[i] * self.mid[i] + low[i] * self.low[i];
        }
        hadamard(&mut lines);
        // The lines go round and round, except in a burst: there they pass once and blur the echoes.
        let next = if layout.burst { self.burst(layout) } else { std::array::from_fn(|i| lines[i] + 0.5 * late[i % 2]) };
        for (line, x) in self.lines.iter_mut().zip(next) {
            line.push(flush(x));
        }
        let tail = self.late.next();
        let level = level * layout.level;
        for (pair, o) in out.as_chunks_mut::<2>().0.iter_mut().take(set.pairs).enumerate() {
            let early = self.reflect(layout, pair);
            for (side, o) in o.iter_mut().enumerate() {
                // The transform's first output is the plain sum of the lines, so it comes last.
                let x = lines[(2 * pair + side + 1) % LINES] * tail + early[side] * layout.kind.early;
                *o += x * level;
            }
        }
    }

    #[inline]
    fn read_lines(&mut self, layout: &Layout) -> [f32; LINES] {
        let mut waves = [0.0; 4];
        for (n, ratio) in [1.0, 1.37].into_iter().enumerate() {
            let phase = &mut self.lfo[n];
            *phase = (*phase + layout.mod_inc * ratio).fract();
            (waves[2 * n], waves[2 * n + 1]) = (*phase * TAU).sin_cos();
        }
        std::array::from_fn(|i| {
            // Half the lines stand still, on whole samples: nothing dulls them but the absorption.
            if i & 2 == 0 {
                return self.lines[i].tap(layout.lines[i]);
            }
            let wave = waves[i / 4] * if i & 1 == 0 { 1.0 } else { -1.0 };
            self.lines[i].read(layout.lines[i] as f32 + layout.mod_depth * (1.0 + wave))
        })
    }

    /// The echoes of a burst, spread over the lines.
    #[inline]
    fn burst(&mut self, layout: &Layout) -> [f32; LINES] {
        if self.taps.advance() {
            self.count_echoes();
        }
        let mut lines = [0.0; LINES];
        for (i, (g, (delay, _))) in self.taps.now.iter().zip(&layout.taps).take(self.heard).enumerate() {
            lines[i % LINES] += g * self.early[i % 2].tap(*delay);
        }
        hadamard(&mut lines);
        lines
    }

    /// The first reflections for a pair of channels. Every pair past the first turns the sign of
    /// its own half of them, so that no two pairs sound alike.
    #[inline]
    fn reflect(&self, layout: &Layout, pair: usize) -> [f32; 2] {
        let mut sum = [0.0; 2];
        if layout.kind.early == 0.0 {
            return sum;
        }
        for (line, echoes) in self.early.iter().zip(&layout.reflections) {
            for (i, e) in echoes.iter().enumerate() {
                let x = line.tap(e.delay);
                let x = if (i & pair).count_ones() & 1 == 0 { x } else { -x };
                sum[0] += e.left * x;
                sum[1] += e.right * x;
            }
        }
        sum
    }
}

/// What a tank follows from sample to sample.
struct Settings {
    diffusion: f32,
    damp: f32,
    pairs: usize,
}

/// A chain of first-order allpasses that holds the lows back behind the highs.
#[inline]
fn disperse(state: &mut [f32; DISPERSERS], mut x: f32, a: f32) -> f32 {
    for z in state {
        let y = *z - a * x;
        *z = flush(x + a * y);
        x = y;
    }
    x
}

/// Coefficients of a second-order state-variable filter without resonance.
#[derive(Clone, Copy, Default)]
struct SvfCoeffs {
    a1: f32,
    a2: f32,
    a3: f32,
}

impl SvfCoeffs {
    fn new(hz: f32, sr: f32) -> Self {
        let g = (PI * (hz / sr).min(0.49)).tan();
        let a1 = 1.0 / (1.0 + g * (g + SQRT_2));
        Self { a1, a2: g * a1, a3: g * g * a1 }
    }
}

#[derive(Clone, Copy, Default)]
struct Svf([f32; 2]);

impl Svf {
    /// The low-passed and the high-passed sample.
    #[inline]
    fn process(&mut self, c: &SvfCoeffs, x: f32) -> (f32, f32) {
        let [z1, z2] = self.0;
        let v3 = x - z2;
        let v1 = c.a1 * z1 + c.a2 * v3;
        let v2 = z2 + c.a2 * z1 + c.a3 * v3;
        self.0 = [flush(2.0 * v1 - z1), flush(2.0 * v2 - z2)];
        (v2, x - SQRT_2 * v1 - v2)
    }
}

/// The Low-Pass and Low Cut of one channel.
#[derive(Clone, Copy, Default)]
struct Tone {
    lpf: Svf,
    low_cut: Svf,
}

pub struct MultiReverb {
    p: Params,
    sr: f32,
    ch: usize,
    /// Nothing has played since `reset`: the settings count at once, without a glide.
    fresh: bool,
    layouts: Vec<Layout>,
    tanks: [Tank; 2],
    /// Which tank plays. The other one is fading out or free.
    front: usize,
    program: Switch,
    pre: [Line; 2],
    pre_delay: Switch,
    tick: usize,
    gain: Smoother,
    diffusion: Smoother,
    width: Smoother,
    mix: Smoother,
    decay: f32,
    /// Logarithms, moved once a tick.
    damping: Smoother,
    lpf: Smoother,
    low_cut: Smoother,
    damp: f32,
    lpf_c: SvfCoeffs,
    low_cut_c: SvfCoeffs,
    tone: Vec<Tone>,
}

impl Default for MultiReverb {
    fn default() -> Self {
        Self::new()
    }
}

impl MultiReverb {
    pub fn new() -> Self {
        let glide = Smoother::new(0.0);
        let mut r = Self {
            p: Params::new(&PARAMS),
            sr: 48_000.0,
            ch: 0,
            fresh: true,
            layouts: Vec::new(),
            tanks: Default::default(),
            front: 0,
            program: Switch::new(),
            pre: Default::default(),
            pre_delay: Switch::new(),
            tick: 0,
            gain: glide,
            diffusion: glide,
            width: glide,
            mix: glide,
            decay: 0.0,
            damping: glide,
            lpf: glide,
            low_cut: glide,
            damp: 1.0,
            lpf_c: SvfCoeffs::default(),
            low_cut_c: SvfCoeffs::default(),
            tone: Vec::new(),
        };
        r.update();
        r
    }

    fn update(&mut self) {
        self.gain.set(db_to_gain(self.p.v(INPUT_GAIN)));
        self.diffusion.set(self.p.v(DIFFUSION) / 100.0);
        self.width.set(self.p.v(WIDTH) / 100.0);
        self.mix.set(self.p.v(MIX) / 100.0);
        self.damping.set(self.p.v(DAMPING).ln());
        self.lpf.set(self.p.v(LPF).ln());
        self.low_cut.set(self.p.v(LOW_CUT).ln());
    }

    fn wanted_program(&self) -> usize {
        self.p.choice(TYPE) * SIZES + self.p.choice(SIZE)
    }

    fn set_filters(&mut self) {
        self.damp = one_pole(self.damping.value().exp(), self.sr);
        self.lpf_c = SvfCoeffs::new(self.lpf.value().exp(), self.sr);
        self.low_cut_c = SvfCoeffs::new(self.low_cut.value().exp(), self.sr);
    }

    /// The first sample after a `reset`.
    fn begin(&mut self) {
        for s in [&mut self.gain, &mut self.diffusion, &mut self.width, &mut self.mix, &mut self.damping, &mut self.lpf, &mut self.low_cut] {
            s.snap();
        }
        self.set_filters();
        self.enter(self.wanted_program());
    }

    /// Plays the given program from an empty room.
    fn enter(&mut self, program: usize) {
        if let (Some(tank), Some(layout)) = (self.tanks.get_mut(self.front), self.layouts.get(program)) {
            tank.start(program);
            tank.set_decay(layout, self.decay, self.sr);
            tank.snap();
        }
    }

    /// What moves once a tick.
    fn control(&mut self) {
        if self.damping.settling() || self.lpf.settling() || self.low_cut.settling() {
            self.damping.advance(TICK);
            self.lpf.advance(TICK);
            self.low_cut.advance(TICK);
            self.set_filters();
        }
    }

    /// One sample of the reverb alone, for up to sixteen channels.
    #[inline]
    fn wet(&mut self, input: [f32; 2], wanted: usize, pre_delay: usize, pairs: usize) -> [f32; LINES] {
        if self.program.follow(wanted) {
            self.front ^= 1;
            self.enter(wanted);
        }
        self.pre_delay.follow(pre_delay);
        let mut late = [0.0; 2];
        for ((line, x), late) in self.pre.iter_mut().zip(input).zip(&mut late) {
            line.push(x);
            *late = line.tap(self.pre_delay.to + 1);
            if self.pre_delay.fading() {
                *late = self.pre_delay.mix(line.tap(self.pre_delay.from + 1), *late);
            }
        }
        let set = Settings { diffusion: self.diffusion.next(), damp: self.damp, pairs };
        let mut out = [0.0; LINES];
        // Two rooms have nothing in common, so their powers are crossfaded.
        let (new, old, rise) = if self.program.fading() {
            let rise = self.program.level.powi(2) * (3.0 - 2.0 * self.program.level);
            let (new, old) = (rise * FRAC_PI_2).sin_cos();
            (new, old, rise)
        } else {
            (1.0, 0.0, 1.0)
        };
        for (n, tank) in self.tanks.iter_mut().enumerate() {
            let level = if n == self.front { new } else { old };
            if level > 0.0
                && let Some(layout) = self.layouts.get(tank.program)
            {
                // The new room hears the sound come up: cut in, its first echo would be a click.
                let heard = if n == self.front { late.map(|x| x * rise) } else { late };
                tank.process(layout, heard, &set, level, &mut out);
            }
        }
        out
    }
}

/// Both sides of the input at sample `n`: the first two channels, and half of every other one on
/// each side. A mono input feeds both; non-finite reads as 0.
fn input_sides(io: &[Vec<f32>], ch: usize, n: usize) -> [f32; 2] {
    let at = |c: usize| io.get(c).and_then(|b| b.get(n)).copied().filter(|v| v.is_finite()).unwrap_or(0.0);
    let rest = 0.5 * (2..ch).map(at).sum::<f32>();
    [at(0) + rest, at(1.min(ch - 1)) + rest]
}

impl Plugin for MultiReverb {
    param_plumbing!(INFO);

    fn prepare(&mut self, sample_rate: f32, _max_block: usize, channels: usize) {
        self.sr = sane_sr(sample_rate);
        self.ch = sane_channels(channels);
        let sr = self.sr;
        self.layouts = (0..KINDS.len() * SIZES).map(|program| Layout::new(program, sr)).collect();
        for tank in &mut self.tanks {
            tank.allocate(&self.layouts, sr);
        }
        self.pre.iter_mut().for_each(|l| l.allocate(ms_to_samples(MAX_PREDELAY_MS, sr) as usize + 2));
        self.program.prepare_ms(TYPE_FADE_MS, sr);
        self.pre_delay.prepare_ms(PRE_DELAY_FADE_MS, sr);
        for s in [&mut self.gain, &mut self.width, &mut self.mix] {
            s.set_time(30.0, sr);
        }
        for s in [&mut self.diffusion, &mut self.damping, &mut self.lpf, &mut self.low_cut] {
            s.set_time(50.0, sr);
        }
        self.tone = vec![Tone::default(); self.ch];
        self.reset();
    }

    fn reset(&mut self) {
        self.pre.iter_mut().for_each(Line::clear);
        self.tone.fill(Tone::default());
        self.program.reset();
        self.pre_delay.reset();
        self.tick = 0;
        self.fresh = true;
    }

    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let ch = self.ch.min(io.len());
        let frames = frames_in(io, frames, ch);
        if ch == 0 || frames == 0 {
            return;
        }
        let decay = self.p.v(DECAY);
        if self.decay != decay {
            self.decay = decay;
            for tank in &mut self.tanks {
                if let Some(layout) = self.layouts.get(tank.program) {
                    tank.set_decay(layout, decay, self.sr);
                }
            }
        }
        if std::mem::take(&mut self.fresh) {
            self.begin();
        }
        let wanted = self.wanted_program();
        let pre_delay = ms_to_samples(self.p.v(PRE_DELAY), self.sr).round() as usize;
        let pairs = ch.div_ceil(2).min(LINES / 2);
        for n in 0..frames {
            if self.tick == 0 {
                self.control();
            }
            self.tick = (self.tick + 1) % TICK;
            let gain = self.gain.next();
            let wet = self.wet(input_sides(io, ch, n).map(|x| x * gain), wanted, pre_delay, pairs);
            let (width, mix) = (self.width.next(), self.mix.next());
            let voices = ch.min(LINES);
            let middle = wet.iter().take(voices).sum::<f32>() / voices as f32;
            for (c, (b, tone)) in io.iter_mut().zip(&mut self.tone).enumerate().take(ch) {
                let Some(x) = b.get_mut(n) else { continue };
                let w = wet.get(c % LINES).copied().unwrap_or(0.0);
                let w = if ch > 1 { middle + (w - middle) * width } else { w };
                let w = tone.low_cut.process(&self.low_cut_c, tone.lpf.process(&self.lpf_c, w).0).1;
                let dry = if x.is_finite() { *x * gain } else { 0.0 };
                *x = dry * (1.0 - mix) + w * mix;
            }
        }
    }

    fn tail_samples(&self) -> usize {
        let which = self.p.choice(TYPE);
        let size = self.p.choice(SIZE).min(SIZES - 1);
        let Some(kind) = KINDS.get(which) else { return 0 };
        // Before the fall begins: the way through the walls, diffusers and lines.
        let ms = self.p.v(PRE_DELAY) + kind.late_ms[size] + 6.0 * kind.diffusers_ms[size].1 + 2.0 * kind.lines_ms[size].1 + TYPE_FADE_MS;
        let decay = reverb_seconds(which as f32, self.p.v(DECAY));
        let fall = if which == NON_LINEAR { decay } else { decay * kind.low.max(1.0) * 1.3 };
        ms_to_samples(ms + fall * 1000.0, self.sr) as usize
    }
}
