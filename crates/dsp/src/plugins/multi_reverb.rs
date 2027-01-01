//! Reverb: seven types in three sizes.
//!
//! Every type is a [`Kind`]: a pattern of first echoes, different for each ear, the diffusers and
//! the delay before the tail, and the lengths, absorption and movement of a 16-line feedback delay
//! network whose left and right halves may share much or little. A size stretches all of it alike.
//! Non-linear has no feedback at all: a burst of echoes that swells and falls.
//!
//! Type and size change while the sound plays: the new space starts empty in a second [`Tank`] and
//! the two are crossfaded, so nothing is allocated or cleared on the audio thread.

use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, PI, SQRT_2, TAU};

use crate::params::{Params, choice, lin, log, param_plumbing};
use crate::util::{Rng, Smoother, Switch, flush, frames_in, ms_to_samples, sane_channels, sane_sr};
use crate::{Category, ParamInfo, Plugin, PluginInfo, Unit, db_to_gain};

const LINES: usize = 16;
/// Diffusers per side: the first four blur the later ones of the first echoes, the rest the tail.
const DIFFUSERS: usize = 8;
const EARLY_DIFFUSERS: usize = 4;
/// Their lengths in a medium space.
const BLUR_MS: [f32; EARLY_DIFFUSERS] = [1.13, 2.29, 3.71, 5.87];
/// First echoes per side of the input, half of them for each ear.
const REFLECTIONS: usize = 32;
/// Echoes of a Non-linear burst.
const BURST_TAPS: usize = 256;
/// Over this many of them the echoes close up.
const BURST_BUILD: usize = 12;
/// The longest Decay a Non-linear burst follows. Its last echoes come later: see [`BURST_SHAPE`].
const BURST_MAX_S: f32 = 1.6;
const MAX_PREDELAY_MS: f32 = 250.0;
/// Fade from one type or size to another.
const TYPE_FADE_MS: f32 = 80.0;
const PRE_DELAY_FADE_MS: f32 = 30.0;
/// Time constant of the gains that Decay moves.
const GAIN_GLIDE_MS: f32 = 10.0;
/// The filters move once in this many samples, counted across blocks.
const TICK: usize = 16;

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
    lin("pre_delay", "Pre-Delay", 0.0, MAX_PREDELAY_MS, 0.0, Unit::Ms),
    log("decay", "Decay", 0.1, 20.0, 3.4, Unit::Seconds),
    lin("diffusion", "Diffusion", 0.0, 100.0, 87.0, Unit::Percent),
    log("damping", "HF Damping", 1000.0, 20000.0, 15100.0, Unit::Hz),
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

/// The Decay that counts, in seconds, for values of the Reverb's `type` and `decay` parameters. This
/// is Decay itself, except that a Non-linear burst grows no further past 1.6 seconds.
pub fn reverb_seconds(kind: f32, decay: f32) -> f32 {
    let clamp = |i: usize, v: f32| PARAMS.get(i).map_or(v, |p| p.clamp(v));
    let decay = clamp(DECAY, decay);
    if clamp(TYPE, kind) as usize == NON_LINEAR { decay.min(BURST_MAX_S) } else { decay }
}

/// The knobs a type starts with: Decay by size, in seconds, then Pre-Delay, HF Damping and Low-Pass. A medium
/// Hall's are the defaults of the parameters.
const STARTS: [([f32; SIZES], [f32; 3]); NON_LINEAR + 1] = [
    ([2.2, 3.4, 4.5], [0.0, 15100.0, 20000.0]),
    ([4.4, 6.5, 8.7], [120.0, 6140.0, 6140.0]),
    ([0.817, 1.2, 1.6], [0.0, 13450.0, 20000.0]),
    ([0.501, 0.751, 1.0], [0.0, 11930.0, 20000.0]),
    ([0.501, 0.751, 1.0], [0.0, 20000.0, 11110.0]),
    ([0.11, 0.165, 0.22], [0.0, 11110.0, 9520.0]),
    ([0.176, 0.263, 0.351], [0.0, 11110.0, 4010.0]),
];

/// What else changes when the settings `set` are stored in a Reverb that holds `held` until then: another type or size
/// brings its starting knobs, except those `set` has a value for.
pub(super) fn starting_knobs(set: &[(String, f32)], held: impl Fn(&str) -> Option<f32>) -> Vec<(String, f32)> {
    let new = |p: &ParamInfo| set.iter().rev().find(|(k, _)| k == p.id).map(|(_, v)| *v);
    let [kind, size] = [&PARAMS[TYPE], &PARAMS[SIZE]].map(|p| {
        let was = p.clamp(held(p.id).unwrap_or(p.default));
        (was, p.clamp(new(p).unwrap_or(was)))
    });
    if kind.0 == kind.1 && size.0 == size.1 {
        return Vec::new();
    }
    let Some((decay, [pre_delay, damping, lpf])) = STARTS.get(kind.1 as usize) else { return Vec::new() };
    let decay = decay.get(size.1 as usize).copied().unwrap_or(PARAMS[DECAY].default);
    let knobs = [(DECAY, decay), (PRE_DELAY, *pre_delay), (DAMPING, *damping), (LPF, *lpf)];
    knobs.into_iter().map(|(i, v)| (&PARAMS[i], v)).filter(|(p, _)| new(p).is_none()).map(|(p, v)| (p.id.to_string(), v)).collect()
}

/// How long Decay is in each size for the same space.
const DECAY_SIZES: [f32; SIZES] = [1.0 / 1.5, 1.0, 2.0 / 1.5];

/// One type of space in its medium size.
struct Kind {
    /// A burst of echoes in place of first echoes and a tail.
    burst: bool,
    /// What a size does to every length.
    sizes: [f32; SIZES],
    /// The Decay this space is made for, and how long it rings there: see [`ring`].
    decay_s: f32,
    ring_s: f32,
    /// The first and the last of the first echoes, how far they fall from one to the other, and how
    /// much of that fall waits for the end (1: none).
    early_ms: (f32, f32),
    early_fall_db: f32,
    early_bend: f32,
    early: f32,
    late: f32,
    /// How much quieter the first echoes are in the other ear.
    apart_db: f32,
    /// How much of each half of the tail goes over to the other on every round: 0 for none, 1 for an
    /// even mix.
    share: f32,
    /// How long the tail waits after the sound.
    late_ms: f32,
    /// From here on the first echoes are blurred, and the diffusers' coefficient for that at full
    /// Diffusion.
    blur_ms: f32,
    blur: f32,
    /// Shortest and longest line of the network.
    lines_ms: (f32, f32),
    /// Shortest and longest of the tail's own diffusers.
    diffusers_ms: (f32, f32),
    /// The diffusers' coefficient at full Diffusion.
    diffusion: f32,
    /// What the air takes from the sound above `air_hz`: alone, it would end them in this time.
    air_s: f32,
    air_hz: f32,
    mod_ms: f32,
    mod_hz: f32,
    /// The gain of what lies above `tone_hz`, whatever the filters.
    tone_hz: f32,
    tone: f32,
    /// Evens out the loudness of the types.
    level_db: f32,
}

const HALL: Kind = Kind {
    burst: false,
    sizes: [1.0 / 1.5, 1.0, 2.0 / 1.5],
    decay_s: 3.4,
    ring_s: 2.06,
    early_ms: (1.9, 55.0),
    early_fall_db: 8.0,
    early_bend: 1.0,
    early: 0.64,
    late: 1.0,
    apart_db: 24.0,
    share: 0.65,
    late_ms: 1.0,
    blur_ms: 45.0,
    blur: 0.3,
    lines_ms: (47.0, 137.0),
    diffusers_ms: (5.0, 17.0),
    diffusion: 0.27,
    air_s: 1.25,
    air_hz: 8000.0,
    mod_ms: 0.5,
    mod_hz: 0.45,
    tone_hz: 6000.0,
    tone: 0.76,
    level_db: -3.8,
};

const CHURCH: Kind = Kind {
    burst: false,
    sizes: [1.0 / 1.5, 1.0, 2.0 / 1.5],
    decay_s: 6.5,
    ring_s: 3.95,
    early_ms: (4.0, 150.0),
    early_fall_db: 12.0,
    early_bend: 1.0,
    early: 0.3,
    late: 0.88,
    apart_db: 6.0,
    share: 0.48,
    late_ms: 1.0,
    blur_ms: 45.0,
    blur: 0.25,
    lines_ms: (61.0, 157.0),
    diffusers_ms: (11.0, 41.0),
    diffusion: 0.42,
    air_s: 0.16,
    air_hz: 8000.0,
    mod_ms: 0.7,
    mod_hz: 0.3,
    tone_hz: 6000.0,
    tone: 0.72,
    level_db: 1.7,
};

const PLATE: Kind = Kind {
    burst: false,
    sizes: [1.0 / 1.2, 1.0, 1.58 / 1.2],
    decay_s: 1.2,
    ring_s: 1.27,
    early_ms: (0.0, 120.0),
    early_fall_db: 14.0,
    early_bend: 1.0,
    early: 0.28,
    late: 0.95,
    apart_db: 2.0,
    share: 0.9,
    late_ms: 1.0,
    blur_ms: 200.0,
    blur: 0.0,
    lines_ms: (41.0, 127.0),
    diffusers_ms: (0.7, 2.3),
    diffusion: 0.27,
    air_s: 12.0,
    air_hz: 9000.0,
    mod_ms: 0.3,
    mod_hz: 1.1,
    tone_hz: 16000.0,
    tone: 2.3,
    level_db: 0.1,
};

/// A furnished room: warm, with soft walls.
const ROOM_1: Kind = Kind {
    burst: false,
    sizes: [1.0 / 1.2, 1.0, 1.58 / 1.2],
    decay_s: 0.75,
    ring_s: 1.46,
    early_ms: (7.5, 150.0),
    early_fall_db: 14.0,
    early_bend: 1.0,
    early: 0.33,
    late: 0.95,
    apart_db: 1.0,
    share: 1.0,
    late_ms: 10.0,
    blur_ms: 50.0,
    blur: 0.5,
    lines_ms: (47.0, 137.0),
    diffusers_ms: (0.5, 1.9),
    diffusion: 0.2,
    air_s: 0.5,
    air_hz: 8300.0,
    mod_ms: 0.15,
    mod_hz: 0.6,
    tone_hz: 20000.0,
    tone: 2.4,
    level_db: -0.8,
};

/// A bare room: hard and bright.
const ROOM_2: Kind = Kind {
    burst: false,
    sizes: [1.0 / 1.2, 1.0, 1.58 / 1.2],
    decay_s: 0.75,
    ring_s: 1.13,
    early_ms: (7.5, 200.0),
    early_fall_db: 11.0,
    early_bend: 1.2,
    early: 0.33,
    late: 0.95,
    apart_db: 0.0,
    share: 1.0,
    late_ms: 14.0,
    blur_ms: 45.0,
    blur: 0.53,
    lines_ms: (47.0, 137.0),
    diffusers_ms: (0.4, 1.7),
    diffusion: 0.2,
    air_s: 1.9,
    air_hz: 5500.0,
    mod_ms: 0.08,
    mod_hz: 0.5,
    tone_hz: 5000.0,
    tone: 0.8,
    level_db: -1.2,
};

/// The air around a sound: a cloud of echoes that holds and then falls, over a short, dark tail.
const AMBIENT: Kind = Kind {
    burst: false,
    sizes: [1.0 / 1.2, 1.0, 1.58 / 1.2],
    decay_s: 0.165,
    ring_s: 0.43,
    early_ms: (7.5, 228.0),
    early_fall_db: 24.0,
    early_bend: 3.0,
    early: 0.57,
    late: 0.42,
    apart_db: 1.0,
    share: 1.0,
    late_ms: 40.0,
    blur_ms: 40.0,
    blur: 0.49,
    lines_ms: (17.0, 43.0),
    diffusers_ms: (5.0, 19.0),
    diffusion: 0.2,
    air_s: 8.0,
    air_hz: 9000.0,
    mod_ms: 0.2,
    mod_hz: 0.4,
    tone_hz: 14000.0,
    tone: 1.45,
    level_db: -4.8,
};

const BURST: Kind = Kind {
    burst: true,
    sizes: [0.88, 1.0, 1.15],
    decay_s: 0.263,
    ring_s: 0.263,
    early_ms: (0.0, 1.0),
    early_fall_db: 0.0,
    early_bend: 1.0,
    early: 0.0,
    late: 1.0,
    apart_db: 0.0,
    share: 1.0,
    late_ms: 7.1,
    blur_ms: 90.0,
    blur: 0.1,
    lines_ms: (1.5, 7.0),
    diffusers_ms: (9.0, 31.0),
    diffusion: 0.0,
    air_s: 8.0,
    air_hz: 9000.0,
    mod_ms: 0.0,
    mod_hz: 0.0,
    tone_hz: 14000.0,
    tone: 1.25,
    level_db: -10.7,
};

const KINDS: [&Kind; 7] = [&HALL, &CHURCH, &PLATE, &ROOM_1, &ROOM_2, &AMBIENT, &BURST];

/// The level of a Non-linear burst in dB at parts of its length: it swells, falls in two steps and
/// trails off.
const BURST_SHAPE: [(f32, f32); 10] = [
    (0.0, -10.0),
    (0.12, -9.0),
    (0.3, 0.0),
    (0.38, -2.0),
    (0.6, -7.5),
    (0.88, -25.0),
    (1.25, -25.5),
    (1.65, -57.0),
    (2.1, -68.0),
    (BURST_END, -88.0),
];
/// Where it is loudest. Decay moves only what comes after.
const BURST_PEAK: f32 = 0.3;
/// Up to this many times its own Decay a burst falls more slowly at the same length.
const BURST_SLOW: f32 = 1.43;
/// Where it stops.
const BURST_END: f32 = 2.7;
/// The first and the least gap between the echoes of a medium one. After the least they grow so that
/// the last one falls at the end of the longest.
const BURST_GAP_MS: (f32, f32) = (27.0, 5.0);

/// An echo of one side of the input, heard in one ear.
#[derive(Clone, Copy, Default)]
struct Reflection {
    delay: usize,
    gain: f32,
}

/// A type at a size, worked out for a sample rate.
struct Layout {
    kind: &'static Kind,
    size: usize,
    reflections: [[Reflection; REFLECTIONS]; 2],
    /// How many echoes of a side, or of a burst, come before the blurred ones, and how much the blur
    /// delays a side.
    clear: usize,
    blur: [usize; 2],
    late: usize,
    lines: [usize; LINES],
    diffusers: [[usize; DIFFUSERS]; 2],
    tone: f32,
    /// The turn between the halves of the tail, as cosine and sine.
    turn: (f32, f32),
    air: f32,
    mod_depth: f32,
    mod_inc: f32,
    /// Echoes of a burst: delay and weight.
    taps: [(usize, f32); BURST_TAPS],
    level: f32,
}

/// How long a space rings in seconds, and that as a part of what it does at the Decay it is made for.
/// A space never rings much shorter than its walls allow: a short Decay hardly shortens it, and only
/// a long one goes up in step. In a burst these are the length of the burst and how slowly it falls:
/// Decay slows the fall first and then, past [`BURST_SLOW`], stretches the whole.
fn ring(kind: &Kind, size: usize, decay: f32) -> (f32, f32) {
    let of_its_own = decay / (kind.decay_s * DECAY_SIZES[size]);
    let slower = |x: f32| (0.28 + 0.72 * x.powi(5)).powf(0.2);
    let long = kind.ring_s * kind.sizes[size];
    if kind.burst {
        (long * (of_its_own / BURST_SLOW).max(1.0), slower(of_its_own.min(BURST_SLOW)))
    } else {
        (long * slower(of_its_own), slower(of_its_own))
    }
}

/// Part of the way a one-pole low-pass at `hz` goes per sample.
fn one_pole(hz: f32, sr: f32) -> f32 {
    1.0 - (-TAU * hz / sr).exp()
}

/// The `i`th of `n` values spaced evenly in ratio from `lo` to `hi`.
fn spread((lo, hi): (f32, f32), i: usize, n: usize) -> f32 {
    lo * (hi / lo).powf(i as f32 / (n - 1) as f32)
}

/// The first echoes of each side of the input. Every other one is for the other ear, so the ears
/// have none in common. Those of a side carry an energy of 1.
fn reflections(kind: &Kind, size: f32, sr: f32) -> [[Reflection; REFLECTIONS]; 2] {
    let mut rng = Rng::new(0x7A31);
    let (first, last) = kind.early_ms;
    let mut sides = [[Reflection::default(); REFLECTIONS]; 2];
    for echoes in &mut sides {
        for (i, echo) in echoes.iter_mut().enumerate() {
            // Each ear hears its first echo at once and the others a little off an even beat.
            let (n, other) = (i / 2, i % 2);
            let off = if n == 0 { 0.02 * other as f32 } else { 0.45 * rng.bipolar() };
            let at = (n as f32 + off) / (REFLECTIONS / 2) as f32;
            let fall = kind.early_fall_db * at.powf(kind.early_bend) + kind.apart_db * other as f32;
            let sign = if rng.bipolar() < 0.0 { -1.0 } else { 1.0 };
            *echo =
                Reflection { delay: ms_to_samples((first + (last - first) * at) * size, sr).round() as usize + 1, gain: sign * db_to_gain(-fall) };
        }
        let energy: f32 = echoes.iter().map(|e| e.gain * e.gain).sum();
        echoes.iter_mut().for_each(|e| e.gain /= energy.sqrt());
    }
    sides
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

/// The echoes of a burst, each off its place by chance: they close up at first, and then the gaps
/// grow by the same ratio. Where the gaps are wide the echoes weigh more, so that the burst holds its
/// level.
fn burst_taps(size: f32, longest_ms: f32, sr: f32) -> [(usize, f32); BURST_TAPS] {
    let (first, least) = (BURST_GAP_MS.0 * size, BURST_GAP_MS.1 * size);
    let gap = |i: usize, grow: f32| {
        if i < BURST_BUILD { spread((first, least), i, BURST_BUILD) } else { least * grow.powi((i - BURST_BUILD) as i32) }
    };
    // The ratio that puts the last echo at the end of the longest burst, by bisection.
    let (mut lo, mut hi) = (1.0f32, 1.1f32);
    for _ in 0..24 {
        let mid = 0.5 * (lo + hi);
        if (0..BURST_TAPS).map(|i| gap(i, mid)).sum::<f32>() < longest_ms { lo = mid } else { hi = mid }
    }
    let mut rng = Rng::new(0xB5E7);
    let mut at = 0.0;
    std::array::from_fn(|i| {
        let gap = gap(i, lo);
        let ms = if i == 0 { 0.0 } else { at + gap * 0.45 * rng.bipolar() };
        at += gap;
        let weight = gap.sqrt();
        (ms_to_samples(ms, sr) as usize + 1, if rng.bipolar() < 0.0 { -weight } else { weight })
    })
}

impl Layout {
    fn new(program: usize, sr: f32) -> Self {
        let (which, size) = (program / SIZES, program % SIZES);
        let kind = KINDS[which];
        let longest = ring(kind, size, BURST_MAX_S).0 * BURST_END;
        let (which_size, size) = (size, kind.sizes[size]);
        let stretch = |(a, b): (f32, f32)| (a * size, b * size);
        let long = DIFFUSERS - EARLY_DIFFUSERS;
        let diffusers: [[usize; DIFFUSERS]; 2] = std::array::from_fn(|side| {
            std::array::from_fn(|i| {
                let ms = if i < EARLY_DIFFUSERS { BLUR_MS[i] * size } else { spread(stretch(kind.diffusers_ms), i - EARLY_DIFFUSERS, long) };
                (ms_to_samples(ms * [1.0, 1.071][side], sr) as usize).max(1)
            })
        });
        let blur: [usize; 2] = diffusers.map(|d| d.iter().take(EARLY_DIFFUSERS).sum());
        let longest_blur = blur[0].max(blur[1]);
        let reflections = reflections(kind, size, sr);
        let taps = if kind.burst { burst_taps(size, longest * 1000.0, sr) } else { [(1, 0.0); BURST_TAPS] };
        // An echo sooner than the blur itself stays clear.
        let from = (ms_to_samples(kind.blur_ms * size, sr) as usize).max(longest_blur);
        let clear = if kind.burst {
            taps.iter().position(|t| t.0 > from).unwrap_or(BURST_TAPS)
        } else {
            (0..REFLECTIONS).step_by(2).find(|i| reflections.iter().all(|side| side[*i..].iter().all(|e| e.delay > from))).unwrap_or(REFLECTIONS)
        };
        Self {
            kind,
            size: which_size,
            reflections,
            clear,
            blur,
            late: ms_to_samples(kind.late_ms * size, sr) as usize + 1,
            lines: line_lengths(stretch(kind.lines_ms), sr),
            diffusers,
            tone: low_pass(kind.tone_hz, sr),
            turn: {
                let (sin, cos) = (kind.share * FRAC_PI_4).sin_cos();
                (cos, sin)
            },
            air: one_pole(kind.air_hz, sr),
            mod_depth: ms_to_samples(kind.mod_ms, sr),
            mod_inc: kind.mod_hz / sr,
            taps,
            level: db_to_gain(kind.level_db),
        }
    }

    /// The longest delay read from the line of the early reflections.
    fn early_reach(&self) -> usize {
        let echoes = self.reflections.iter().flatten().map(|r| r.delay);
        let taps = self.taps.iter().map(|t| t.0 + self.late);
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

/// An orthogonal mix of the lines: a fast Walsh–Hadamard transform within the even (left) and the
/// odd (right) ones, then a turn by `(cos, sin)` between each pair of the two.
#[inline]
fn mix(v: &mut [f32; LINES], (cos, sin): (f32, f32)) {
    for shift in 1..LINES.ilog2() {
        let h = 1 << shift;
        for i in (0..LINES).filter(|i| i & h == 0) {
            let (a, b) = (v[i], v[i + h]);
            (v[i], v[i + h]) = (a + b, a - b);
        }
    }
    let norm = (2.0 / LINES as f32).sqrt();
    for pair in v.as_chunks_mut::<2>().0 {
        let (a, b) = (pair[0] * norm, pair[1] * norm);
        *pair = [a * cos + b * sin, a * sin - b * cos];
    }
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
    tone: [Gentle; 2],
    early: [Line; 2],
    /// The same, blurred.
    blurred: [Line; 2],
    lines: [Line; LINES],
    /// What each line's absorption remembers of all but the highs.
    mid: [f32; LINES],
    /// The gains of all lines for the highs and for the rest over them, then the most each diffuser
    /// may ring.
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
            self.blurred[side].allocate(most(&Layout::early_reach));
        }
        for (i, line) in self.lines.iter_mut().enumerate() {
            line.allocate(most(&|l| l.lines[i] + (2.0 * l.mod_depth) as usize + 3));
        }
        self.gains = Gliding::new(2 * LINES + 2 * DIFFUSERS, sr);
        self.taps = Gliding::new(BURST_TAPS, sr);
        self.late.set_time(30.0, sr);
    }

    /// Starts as an empty room of the given program.
    fn start(&mut self, program: usize) {
        self.program = program;
        self.diffusers.iter_mut().flatten().chain(&mut self.early).chain(&mut self.blurred).chain(&mut self.lines).for_each(Line::clear);
        self.tone = Default::default();
        self.mid = [0.0; LINES];
        self.lfo = [0.0, 0.37];
    }

    /// Sets how fast each line loses its sound, for a decay in seconds. The first echoes stay as they
    /// are, and a longer tail is also a louder one.
    fn set_decay(&mut self, layout: &Layout, seconds: f32, sr: f32) {
        let kind = layout.kind;
        let seconds = if layout.kind.burst { seconds.min(BURST_MAX_S) } else { seconds };
        let (long, part) = ring(kind, layout.size, seconds);
        // In samples, so that lengths and decays compare.
        let decay = (long * sr).max(1.0);
        // A long diffuser would ring on past a short decay.
        for (i, len) in layout.diffusers.as_flattened().iter().enumerate() {
            self.gains.set(2 * LINES + i, 10f32.powf(-3.0 * *len as f32 / (0.6 * decay)));
        }
        let air = kind.air_s * kind.sizes[layout.size] * sr;
        let after = |len: usize, decay: f32| 10f32.powf(-3.0 * len as f32 / decay);
        let mut kept = 0.0;
        for (i, len) in layout.lines.into_iter().enumerate() {
            // The lines pass a burst on once, so there they take nothing from it.
            let mid = if layout.kind.burst { 1.0 } else { after(len, decay) };
            let high = mid * after(len, air);
            self.gains.set(i, high);
            self.gains.set(LINES + i, mid - high);
            kept += mid * mid / LINES as f32;
        }
        if layout.kind.burst {
            return self.set_burst(layout, decay, part);
        }
        let of_its_own = (seconds / (kind.decay_s * DECAY_SIZES[layout.size])).clamp(0.2, 3.0);
        let level = of_its_own.powf(0.25) * part.min(3.0).powf(0.35);
        self.late.set(kind.late * level * (1.0 - kept).max(0.0).sqrt());
    }

    fn set_burst(&mut self, layout: &Layout, long: f32, slower: f32) {
        let mut energy = 0.0;
        for (i, (delay, weight)) in layout.taps.into_iter().enumerate() {
            let e = burst_level(delay as f32 / long, slower);
            self.taps.set(i, weight * e);
            energy += (weight * e).powi(2);
        }
        self.heard = BURST_TAPS;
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
        let most = &self.gains.now[2 * LINES..];
        let blur = set.diffusion * layout.kind.blur;
        let g = set.diffusion * layout.kind.diffusion;
        let mut late = [0.0; 2];
        for side in 0..2 {
            let soft = self.tone[side].process(layout.tone, input[side]);
            let mut v = soft + layout.kind.tone * (input[side] - soft);
            self.early[side].push(v);
            if layout.kind.blur > 0.0 {
                for i in 0..EARLY_DIFFUSERS {
                    v = self.diffusers[side][i].allpass(v, layout.diffusers[side][i], blur.min(most[side * DIFFUSERS + i]));
                }
                self.blurred[side].push(v);
            }
            let mut v = self.early[side].tap(layout.late);
            for i in EARLY_DIFFUSERS..DIFFUSERS {
                v = self.diffusers[side][i].allpass(v, layout.diffusers[side][i], g.min(most[side * DIFFUSERS + i]));
            }
            late[side] = v;
        }
        let mut lines = self.read_lines(layout);
        let (high, mid) = self.gains.now.split_at(LINES);
        for (i, x) in lines.iter_mut().enumerate() {
            self.mid[i] = flush(self.mid[i] + (*x - self.mid[i]) * layout.air);
            *x = high[i] * *x + mid[i] * self.mid[i];
        }
        mix(&mut lines, layout.turn);
        // The lines go round and round, except in a burst: there they pass once and blur the echoes.
        let next = if layout.kind.burst { self.burst(layout) } else { std::array::from_fn(|i| lines[i] + 0.5 * late[i % 2]) };
        for (line, x) in self.lines.iter_mut().zip(next) {
            line.push(flush(x));
        }
        let tail = self.late.next();
        let level = level * layout.level;
        for (pair, o) in out.as_chunks_mut::<2>().0.iter_mut().take(set.pairs).enumerate() {
            let early = self.reflect(layout, pair);
            for (side, o) in o.iter_mut().enumerate() {
                // Two sides of one sum of the lines sound alike, so each side takes another sum. The
                // mix gives plain sums first, so the first pair leaves them out.
                let sum = ((pair + 1) % (LINES / 2)) ^ (6 * side);
                let x = lines[2 * sum + side] * tail + early[side] * layout.kind.early;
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
            lines[i % LINES] += g * self.echo(layout, i % 2, i, *delay + layout.late);
        }
        mix(&mut lines, layout.turn);
        lines
    }

    /// A side of the input `delay` ago, as the `i`th echo has it: clear or blurred.
    #[inline]
    fn echo(&self, layout: &Layout, side: usize, i: usize, delay: usize) -> f32 {
        if i < layout.clear { self.early[side].tap(delay) } else { self.blurred[side].tap(delay - layout.blur[side]) }
    }

    /// The first echoes for a pair of channels. Every pair past the first turns the sign of its own
    /// half of them, so that no two pairs sound alike.
    #[inline]
    fn reflect(&self, layout: &Layout, pair: usize) -> [f32; 2] {
        let mut sum = [0.0; 2];
        if layout.kind.early == 0.0 {
            return sum;
        }
        for (side, echoes) in layout.reflections.iter().enumerate() {
            for (i, e) in echoes.iter().enumerate() {
                let x = e.gain * self.echo(layout, side, i, e.delay);
                sum[side ^ (i & 1)] += if ((i / 2) & pair).count_ones() & 1 == 0 { x } else { -x };
            }
        }
        sum
    }
}

/// The gain of a burst at a part of its length.
fn burst_level(at: f32, slower: f32) -> f32 {
    let next = BURST_SHAPE.partition_point(|p| p.0 <= at);
    let (Some(a), Some(b)) = (BURST_SHAPE.get(next.wrapping_sub(1)), BURST_SHAPE.get(next)) else { return 0.0 };
    let level = a.1 + (b.1 - a.1) * (at - a.0) / (b.0 - a.0);
    db_to_gain(if at > BURST_PEAK { level / slower } else { level })
}

/// What a tank follows from sample to sample.
struct Settings {
    diffusion: f32,
    pairs: usize,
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
    /// The high-passed sample.
    #[inline]
    fn high_pass(&mut self, c: &SvfCoeffs, x: f32) -> f32 {
        let [z1, z2] = self.0;
        let v3 = x - z2;
        let v1 = c.a1 * z1 + c.a2 * v3;
        let v2 = z2 + c.a2 * z1 + c.a3 * v3;
        self.0 = [flush(2.0 * v1 - z1), flush(2.0 * v2 - z2)];
        x - SQRT_2 * v1 - v2
    }
}

/// A first-order low-pass: it dulls the highs gently. `part` is that of [`low_pass`].
#[derive(Clone, Copy, Default)]
struct Gentle(f32);

impl Gentle {
    #[inline]
    fn process(&mut self, part: f32, x: f32) -> f32 {
        let v = (x - self.0) * part;
        let y = v + self.0;
        self.0 = flush(y + v);
        y
    }
}

fn low_pass(hz: f32, sr: f32) -> f32 {
    let g = (PI * (hz / sr).min(0.49)).tan();
    g / (1.0 + g)
}

/// The HF Damping, Low-Pass and Low Cut of one channel.
#[derive(Clone, Copy, Default)]
struct Tone {
    damping: Gentle,
    lpf: Gentle,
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
    damping_part: f32,
    lpf_part: f32,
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
            damping_part: 1.0,
            lpf_part: 1.0,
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
        self.damping_part = low_pass(self.damping.value().exp(), self.sr);
        self.lpf_part = low_pass(self.lpf.value().exp(), self.sr);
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
        let set = Settings { diffusion: self.diffusion.next(), pairs };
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
                let w = tone.lpf.process(self.lpf_part, tone.damping.process(self.damping_part, w));
                let w = tone.low_cut.high_pass(&self.low_cut_c, w);
                let dry = if x.is_finite() { *x * gain } else { 0.0 };
                *x = dry * (1.0 - mix) + w * mix;
            }
        }
    }

    fn tail_samples(&self) -> usize {
        let which = self.p.choice(TYPE);
        let size = self.p.choice(SIZE).min(SIZES - 1);
        let Some(kind) = KINDS.get(which) else { return 0 };
        let stretch = kind.sizes[size];
        // Before the fall begins: the way through the first echoes, diffusers and lines.
        let way = kind.late_ms.max(kind.early_ms.1) + 4.0 * BLUR_MS[EARLY_DIFFUSERS - 1] + 6.0 * kind.diffusers_ms.1 + 2.0 * kind.lines_ms.1;
        let ms = self.p.v(PRE_DELAY) + way * stretch + TYPE_FADE_MS;
        let (long, _) = ring(kind, size, reverb_seconds(which as f32, self.p.v(DECAY)));
        let fall = long * if which == NON_LINEAR { BURST_END } else { 1.3 };
        ms_to_samples(ms + fall * 1000.0, self.sr) as usize
    }
}
