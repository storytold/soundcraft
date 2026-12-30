//! Realtime Pitch Shifter: two crossfaded read taps sweeping through a short delay (granular
//! "rotating tape head" design). Latency is half the grain window.

use crate::params::{Params, lin, param_plumbing};
use crate::util::{DelayLine, Smoother, frames_in, is_silent, ms_to_samples, sane_channels, sane_sr};
use crate::{Category, ParamInfo, Plugin, PluginInfo, Unit};

const WINDOW_MS: f32 = 50.0;
/// How long the fade to one read head takes once the shift is back at 0.
const SETTLE_MS: f32 = 20.0;

static PITCH_PARAMS: [ParamInfo; 3] = [
    lin("semitones", "Semitones", -24.0, 24.0, 0.0, Unit::Semitones),
    lin("cents", "Fine", -100.0, 100.0, 0.0, Unit::Cents),
    lin("mix", "Mix", 0.0, 100.0, 100.0, Unit::Percent),
];

pub static PITCH_INFO: PluginInfo = PluginInfo {
    id: "pitch_shifter",
    name: "Pitch Shifter",
    short_name: "Pitch",
    category: Category::PitchShift,
    params: &PITCH_PARAMS,
    is_instrument: false,
    audiosuite: true,
};

pub struct PitchShifter {
    p: Params,
    sr: f32,
    lines: Vec<DelayLine>,
    window: f32,
    phase: f32,
    shift: Smoother,
    mix: Smoother,
    /// Back at no shift, the two read heads stand still wherever they were and comb the sound. This
    /// fades to one clean head (0 to 1); then the heads go back to where they start.
    settle: f32,
    /// The last block was silent and so is all the lines hold.
    quiet: bool,
}

impl Default for PitchShifter {
    fn default() -> Self {
        Self::new()
    }
}

impl PitchShifter {
    pub fn new() -> Self {
        let mut p = Self {
            p: Params::new(&PITCH_PARAMS),
            sr: 48_000.0,
            lines: Vec::new(),
            window: 2400.0,
            phase: 0.0,
            shift: Smoother::new(0.0),
            mix: Smoother::new(1.0),
            settle: 0.0,
            quiet: false,
        };
        p.update();
        p
    }

    fn update(&mut self) {
        self.shift.set(self.p.v(0) + self.p.v(1) / 100.0);
        self.mix.set(self.p.v(2) / 100.0);
    }

    /// Whether the lines hold no sound and no setting is on its way.
    fn at_rest(&self) -> bool {
        self.quiet && self.shift.is_still() && self.mix.is_still()
    }

    fn settle_step(&self) -> f32 {
        1.0 / ms_to_samples(SETTLE_MS, self.sr).max(1.0)
    }

    /// How far the read heads turn in one sample at `shift` semitones.
    fn turn_at(&self, shift: f32) -> f32 {
        (1.0 - 2f32.powf(shift / 12.0)) / self.window
    }

    /// Turns the read heads by one sample.
    #[inline]
    fn turn(&mut self, shift: f32, turn: f32, settle_step: f32) {
        self.phase += turn;
        self.phase -= self.phase.floor();
        if !self.phase.is_finite() {
            self.phase = 0.0;
        }
        if shift == 0.0 && self.phase != 0.0 {
            self.settle += settle_step;
            if self.settle >= 1.0 {
                self.settle = 0.0;
                self.phase = 0.0;
            }
        } else if self.settle > 0.0 {
            self.settle = (self.settle - settle_step).max(0.0);
        }
    }

    fn render(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let ch = self.lines.len().min(io.len());
        let frames = frames_in(io, frames, ch);
        let w = self.window;
        let half = w * 0.5 + 2.0;
        let settle_step = self.settle_step();
        for n in 0..frames {
            let shift = self.shift.next();
            let m = self.mix.next();
            let turn = self.turn_at(shift);
            self.turn(shift, turn, settle_step);
            let settle = self.settle;
            let p2 = if self.phase >= 0.5 { self.phase - 0.5 } else { self.phase + 0.5 };
            let g1 = (std::f32::consts::PI * self.phase).sin().powi(2);
            let g2 = 1.0 - g1;
            let (d1, d2) = (self.phase * w + 2.0, p2 * w + 2.0);
            for c in 0..ch {
                let (Some(buf), Some(line)) = (io.get_mut(c), self.lines.get_mut(c)) else { continue };
                let Some(x) = buf.get_mut(n) else { continue };
                line.push(if x.is_finite() { *x } else { 0.0 });
                let wet = g1 * line.read(d1) + g2 * line.read(d2);
                let dry = line.read(half);
                let wet = if settle > 0.0 { wet + (dry - wet) * settle } else { wet };
                *x = dry * (1.0 - m) + wet * m;
            }
        }
    }
}

impl Plugin for PitchShifter {
    param_plumbing!(PITCH_INFO);

    fn prepare(&mut self, sample_rate: f32, _max_block: usize, channels: usize) {
        self.sr = sane_sr(sample_rate);
        // Even, so half of it is a whole number of samples: read between two samples, the sound
        // would lose its top (44.1 kHz has 2,205 samples in 50 ms).
        self.window = ((ms_to_samples(WINDOW_MS, self.sr) * 0.5).round() * 2.0).max(16.0);
        self.lines = (0..sane_channels(channels))
            .map(|_| {
                let mut d = DelayLine::default();
                d.allocate(self.window as usize + 8);
                d
            })
            .collect();
        self.shift.set_time(30.0, self.sr);
        self.mix.set_time(20.0, self.sr);
        self.update();
        self.reset();
    }

    fn reset(&mut self) {
        self.lines.iter_mut().for_each(DelayLine::clear);
        self.phase = 0.0;
        self.settle = 0.0;
        self.quiet = false;
        self.shift.snap();
        self.mix.snap();
    }

    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let ch = self.lines.len().min(io.len());
        let silent = is_silent(io, frames, ch);
        if silent && self.at_rest() {
            // The read heads go on turning.
            let (shift, step) = (self.shift.value(), self.settle_step());
            let turn = self.turn_at(shift);
            for _ in 0..frames_in(io, frames, ch) {
                self.turn(shift, turn, step);
            }
            return;
        }
        self.render(io, frames);
        let held = self.window as usize + 8;
        self.quiet = silent && self.lines.iter().all(|l| l.pushed_nothing(held));
    }

    fn latency(&self) -> usize {
        (self.window * 0.5 + 1.0).round() as usize
    }
}

#[cfg(test)]
mod tests {
    use super::super::rest_tests::rests_once_the_tail_has_ended;
    use super::*;

    #[test]
    fn it_rests_on_silence_and_sounds_as_if_it_never_did() {
        rests_once_the_tail_has_ended(PitchShifter::new, PitchShifter::render, PitchShifter::at_rest, &[]);
    }
}
