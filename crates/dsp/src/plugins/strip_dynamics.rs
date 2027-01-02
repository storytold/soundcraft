//! The Channel Strip's gate and compressor.
//!
//! Both hear the same level: the louder side, past a low cut, averaged. Each makes its own gain reduction from it, and
//! attack and release move that reduction in dB. The two reductions add up.

use crate::util::{Smoother, Svf, ms_to_samples};
use crate::{db_to_gain, gain_to_db};

/// The corner of the low cut in front of the level, Hz.
const KEY_CUT_HZ: f32 = 20.0;
/// The corner of the low-pass that averages the level, Hz.
const AVERAGE_HZ: f32 = 20.0;
/// How many dB the gate takes away for each dB under its threshold.
const GATE_SLOPE: f32 = 99.0;
const GATE_ATTACK_MS: f32 = 0.02;
const GATE_HOLD_MS: f32 = 1.0;
/// The most the compressor takes away, dB.
const COMP_MOST_DB: f64 = 36.0;
/// How long a changed threshold, ratio or range takes: a short attack would let it through as a step.
const GLIDE_MS: f32 = 10.0;
/// A reduction this close to where it goes, dB, has arrived.
const ARRIVED_DB: f64 = 1.0e-6;
/// How much of what is left a reduction covers in the time of its knob: about 91 %.
const TIMES: f32 = 2.4;

/// The share of what is left that a reduction covers each frame.
fn pace(ms: f32, sr: f32) -> f64 {
    f64::from(TIMES / ms_to_samples(ms, sr).max(TIMES))
}

/// A gain reduction in dB on its way. Double precision: with a long release the steps are too small for single.
#[derive(Clone, Copy, Default, PartialEq)]
struct Reduction {
    db: f64,
    grow: f64,
    shrink: f64,
}

impl Reduction {
    #[inline]
    fn follow(&mut self, wanted: f64) {
        let left = wanted - self.db;
        self.db = if left.abs() < ARRIVED_DB { wanted } else { self.db + left * if left > 0.0 { self.grow } else { self.shrink } };
    }
}

/// What the sound leaves in the gate and compressor.
#[derive(Clone, Copy, Default, PartialEq)]
struct Memory {
    average: Svf,
    gate: Reduction,
    comp: Reduction,
    /// Frames the gate still waits before it closes.
    hold_left: usize,
    /// How much of the gate and of the compressor is heard, 0 to 1: a switch fades.
    heard: [f32; 2],
}

/// The settings of [`StripDynamics`], in the units of the knobs.
#[derive(Clone, Copy, Default)]
pub(super) struct Settings {
    pub(super) gate_on: bool,
    pub(super) gate_threshold: f32,
    pub(super) gate_range: f32,
    pub(super) gate_release: f32,
    pub(super) comp_on: bool,
    pub(super) comp_threshold: f32,
    pub(super) comp_ratio: f32,
    pub(super) comp_attack: f32,
    pub(super) comp_release: f32,
    pub(super) comp_makeup: f32,
}

pub(super) struct StripDynamics {
    set: Settings,
    sr: f32,
    /// The low cut of each channel.
    cut: Vec<Svf>,
    cut_g: f32,
    average: [f32; 3],
    now: Memory,
    /// The gate's threshold and range, and the compressor's threshold and how much of each dB over it goes.
    curve: [Smoother; 4],
    makeup: Smoother,
    hold: usize,
    fade_step: f32,
    meter: f32,
    /// The last block was silent and moved nothing, so another silent one will not either.
    pub(super) at_rest: bool,
}

impl StripDynamics {
    pub(super) fn new() -> Self {
        Self {
            set: Settings::default(),
            sr: 48_000.0,
            cut: Vec::new(),
            cut_g: 0.0,
            average: [0.0; 3],
            now: Memory::default(),
            curve: [Smoother::new(0.0); 4],
            makeup: Smoother::new(1.0),
            hold: 0,
            fade_step: 1.0,
            meter: 0.0,
            at_rest: false,
        }
    }

    pub(super) fn set(&mut self, set: Settings) {
        self.set = set;
        let slope = 1.0 - 1.0 / set.comp_ratio.max(1.0);
        for (s, v) in self.curve.iter_mut().zip([set.gate_threshold, set.gate_range, set.comp_threshold, slope]) {
            s.set(v);
        }
        self.makeup.set(db_to_gain(set.comp_makeup));
        let (gate, comp) = (&mut self.now.gate, &mut self.now.comp);
        (gate.grow, gate.shrink) = (pace(set.gate_release, self.sr), pace(GATE_ATTACK_MS, self.sr));
        (comp.grow, comp.shrink) = (pace(set.comp_attack, self.sr), pace(set.comp_release, self.sr));
        self.at_rest = false;
    }

    /// Makes it ready for `sr`, and for a switch to fade over `fade_ms`.
    pub(super) fn prepare(&mut self, sr: f32, channels: usize, fade_ms: f32) {
        self.sr = sr;
        self.cut = vec![Svf::default(); channels];
        let corner = |hz: f32| (std::f32::consts::PI * hz / sr).tan();
        self.cut_g = corner(KEY_CUT_HZ);
        self.average = Svf::coefs(corner(AVERAGE_HZ), std::f32::consts::SQRT_2);
        self.hold = ms_to_samples(GATE_HOLD_MS, sr).round() as usize;
        self.fade_step = 1.0 / ms_to_samples(fade_ms, sr).max(1.0);
        self.curve.iter_mut().for_each(|s| s.set_time(GLIDE_MS, sr));
        self.makeup.set_time(20.0, sr);
        self.set(self.set);
        self.reset();
    }

    pub(super) fn reset(&mut self) {
        self.now.average = Svf::default();
        self.now.gate.db = 0.0;
        self.now.comp.db = 0.0;
        self.now.hold_left = 0;
        self.meter = 0.0;
        self.makeup.snap();
        self.forget_sound();
    }

    /// Drops the sound it holds, and keeps the level and the gain.
    pub(super) fn forget_sound(&mut self) {
        self.cut.iter_mut().for_each(|f| *f = Svf::default());
        self.at_rest = false;
    }

    /// The first block after a reset or bypass: the settings count at once.
    pub(super) fn start(&mut self) {
        self.now.heard = [self.set.gate_on, self.set.comp_on].map(f32::from);
        self.curve.iter_mut().for_each(Smoother::snap);
        self.at_rest = false;
    }

    pub(super) fn gain_reduction_db(&self) -> f32 {
        self.meter
    }

    /// The gain for the next frame, whose level past the low cut is `level`.
    #[inline]
    fn next_gain(&mut self, level: f32) -> f32 {
        let level = gain_to_db(self.now.average.step(level, self.average).max(0.0));
        let [gate_threshold, range, comp_threshold, slope] = self.curve.each_mut().map(Smoother::next);
        let makeup = self.makeup.next();
        let on = [self.set.gate_on, self.set.comp_on];
        for (heard, on) in self.now.heard.iter_mut().zip(on) {
            *heard = if on { (*heard + self.fade_step).min(1.0) } else { (*heard - self.fade_step).max(0.0) };
        }
        let mut gain = 1.0;
        let mut taken = 0.0;
        // One that is switched off keeps its reduction, and goes on from there when it comes back.
        let [gate_heard, comp_heard] = self.now.heard;
        if gate_heard > 0.0 {
            let wanted = f64::from(((gate_threshold - level) * GATE_SLOPE).clamp(0.0, range.max(0.0)));
            if wanted == 0.0 || wanted < self.now.gate.db {
                self.now.hold_left = self.hold;
                self.now.gate.follow(wanted);
            } else if self.now.hold_left > 0 {
                self.now.hold_left -= 1;
            } else {
                self.now.gate.follow(wanted);
            }
            let db = self.now.gate.db as f32;
            gain *= 1.0 + (db_to_gain(-db) - 1.0) * gate_heard;
            taken += if on[0] { db } else { 0.0 };
        }
        if comp_heard > 0.0 {
            self.now.comp.follow(f64::from(((level - comp_threshold) * slope).max(0.0)));
            // It stops here and not before: a louder sound still gets there sooner.
            self.now.comp.db = self.now.comp.db.min(COMP_MOST_DB);
            let db = self.now.comp.db as f32;
            gain *= 1.0 + (db_to_gain(-db) * makeup - 1.0) * comp_heard;
            taken += if on[1] { db } else { 0.0 };
        }
        self.meter = self.meter.max(taken);
        gain
    }

    /// Turns the first `frames` samples of `io` down. `silent` says that they hold only zeros.
    pub(super) fn process(&mut self, io: &mut [Vec<f32>], frames: usize, silent: bool) {
        if silent && self.at_rest {
            return;
        }
        let before = self.now;
        self.meter = 0.0;
        for n in 0..frames {
            if self.now.heard == [0.0; 2] && !self.set.gate_on && !self.set.comp_on {
                // Nobody hears them, so they come back with the settings as they are then, and without old sound.
                self.cut.iter_mut().for_each(|f| *f = Svf::default());
                self.curve.iter_mut().for_each(Smoother::snap);
                self.makeup.snap();
                break;
            }
            let mut level = 0.0f32;
            for (b, f) in io.iter().zip(&mut self.cut) {
                let x = b.get(n).copied().unwrap_or(0.0);
                level = level.max(f.highpass(x, self.cut_g, std::f32::consts::SQRT_2).abs());
            }
            let gain = self.next_gain(level);
            for x in io.iter_mut().take(self.cut.len()).filter_map(|b| b.get_mut(n)) {
                *x *= gain;
            }
        }
        self.at_rest = silent
            && self.now == before
            && self.cut.iter().all(|f| *f == Svf::default())
            && self.makeup.is_still()
            && self.curve.iter().all(|s| s.is_still());
    }
}
