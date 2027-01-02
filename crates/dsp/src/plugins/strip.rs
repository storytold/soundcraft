//! Channel Strip: input trim → 3-band EQ with HPF → gate and compressor → output.

use super::eq::{StripEq, strip_eq};
use super::strip_dynamics::{Settings, StripDynamics};
use crate::params::{Params, lin, log, toggle};
use crate::util::{Smoother, frames_in, is_silent, ms_to_samples, sane_channels, sane_sr};
use crate::{Category, ParamInfo, Plugin, PluginInfo, Unit, db_to_gain};

static STRIP_PARAMS: [ParamInfo; 22] = [
    lin("input_gain", "Input", -24.0, 24.0, 0.0, Unit::Db),
    toggle("gate_on", "Gate", false),
    lin("gate_threshold", "Gate Thresh", -80.0, 0.0, -50.0, Unit::Db),
    lin("gate_range", "Gate Range", 0.0, 80.0, 40.0, Unit::Db),
    log("gate_release", "Gate Release", 1.0, 4000.0, 150.0, Unit::Ms),
    toggle("comp_on", "Comp", false),
    lin("comp_threshold", "Comp Thresh", -60.0, 0.0, -18.0, Unit::Db),
    log("comp_ratio", "Comp Ratio", 1.0, 100.0, 3.0, Unit::Ratio),
    log("comp_attack", "Comp Attack", 0.01, 300.0, 10.0, Unit::Ms),
    log("comp_release", "Comp Release", 5.0, 3000.0, 120.0, Unit::Ms),
    lin("comp_makeup", "Comp Makeup", 0.0, 40.0, 0.0, Unit::Db),
    toggle("eq_on", "EQ", true),
    toggle("hpf_on", "HPF", false),
    log("hpf_freq", "HPF Freq", 10.0, 2000.0, 80.0, Unit::Hz),
    lin("low_gain", "Low Gain", -24.0, 24.0, 0.0, Unit::Db),
    log("low_freq", "Low Freq", 20.0, 1000.0, 100.0, Unit::Hz),
    lin("mid_gain", "Mid Gain", -24.0, 24.0, 0.0, Unit::Db),
    log("mid_freq", "Mid Freq", 100.0, 8000.0, 1000.0, Unit::Hz),
    log("mid_q", "Mid Q", 0.1, 10.0, 1.0, Unit::None),
    lin("high_gain", "High Gain", -24.0, 24.0, 0.0, Unit::Db),
    log("high_freq", "High Freq", 1000.0, 20000.0, 8000.0, Unit::Hz),
    lin("output_gain", "Output", -24.0, 24.0, 0.0, Unit::Db),
];

pub static STRIP_INFO: PluginInfo = PluginInfo {
    id: "channel_strip",
    name: "Channel Strip",
    short_name: "Strip",
    category: Category::Dynamics,
    params: &STRIP_PARAMS,
    is_instrument: false,
    audiosuite: true,
};

/// The EQ's knobs: strip index → the EQ's parameter id.
const EQ_ROUTES: &[(usize, &str)] = &[
    (12, "hpf_on"),
    (13, "hpf_freq"),
    (14, "low_shelf_gain"),
    (15, "low_shelf_freq"),
    (16, "mid_gain"),
    (17, "mid_freq"),
    (18, "mid_q"),
    (19, "high_shelf_gain"),
    (20, "high_shelf_freq"),
];

/// How long a section takes to fade in or out when it is switched while it plays.
const SWITCH_MS: f32 = 10.0;
/// The longest block a switch fades in; a longer one switches at once.
const MAX_SCRATCH: usize = 65_536;

/// How much of a section is heard: 0 (off) to 1 (on).
#[derive(Clone, Copy, Default)]
struct Switch {
    level: f32,
    /// The frames a fade out has left, counted when it starts. `None` when it is not fading out.
    out_left: Option<usize>,
}

impl Switch {
    /// A fade out has frames left. Rounding can bring the level to 0 before the last of them, so the
    /// level alone does not tell that it is over.
    fn fading_out(&self) -> bool {
        self.out_left.is_some_and(|left| left > 0)
    }

    /// Runs `section` over the block when it is on, and fades it in or out after a switch. `dry` is
    /// scratch for the sound without the section, `step` the fade per sample.
    fn process(&mut self, on: bool, step: f32, section: &mut dyn Plugin, dry: &mut [Vec<f32>], io: &mut [Vec<f32>], frames: usize) {
        let target = if on { 1.0 } else { 0.0 };
        if self.level == target && (on || !self.fading_out()) {
            self.out_left = None;
            if on {
                section.process(io, frames);
            }
            return;
        }
        // A section stops at the end of its fade out, not at the end of the block, so the gain it
        // holds until it comes back does not depend on the block size. The length of the fade out
        // is counted in frames from where it starts, so that the sum of the blocks cannot move it.
        let left = if on { None } else { Some(self.out_left.unwrap_or_else(|| (self.level / step).ceil() as usize)) };
        self.out_left = left;
        let frames = left.map_or(frames, |left| frames.min(left));
        for (d, x) in dry.iter_mut().zip(io.iter()) {
            if let (Some(d), Some(x)) = (d.get_mut(..frames), x.get(..frames)) {
                d.copy_from_slice(x);
            }
        }
        section.process(io, frames);
        let start = self.level;
        let at = |n: usize| if on { (start + step * (n + 1) as f32).min(1.0) } else { (start - step * (n + 1) as f32).max(0.0) };
        for (x, d) in io.iter_mut().zip(dry.iter()) {
            for (n, (x, d)) in x.iter_mut().zip(d).take(frames).enumerate() {
                *x = *d + (*x - *d) * at(n);
            }
        }
        if frames > 0 {
            self.level = at(frames - 1);
            if let Some(left) = self.out_left.as_mut() {
                *left -= frames;
                if *left == 0 {
                    self.level = 0.0;
                }
            }
        }
    }
}

/// EQ + gate + compressor in one insert.
pub struct ChannelStrip {
    p: Params,
    eq: StripEq,
    dynamics: StripDynamics,
    input: Smoother,
    output: Smoother,
    ch: usize,
    eq_switch: Switch,
    switch_step: f32,
    dry: Vec<Vec<f32>>,
    /// Nothing has played since the last reset or bypass, so the sections start switched as they are set.
    fresh: bool,
}

impl Default for ChannelStrip {
    fn default() -> Self {
        Self::new()
    }
}

impl ChannelStrip {
    pub fn new() -> Self {
        let mut s = Self {
            p: Params::new(&STRIP_PARAMS),
            eq: strip_eq(),
            dynamics: StripDynamics::new(),
            input: Smoother::new(1.0),
            output: Smoother::new(1.0),
            ch: 0,
            eq_switch: Switch::default(),
            switch_step: 1.0,
            dry: Vec::new(),
            fresh: true,
        };
        for &(idx, id) in EQ_ROUTES {
            s.eq.set_param(id, s.p.v(idx));
        }
        s.update();
        s
    }

    fn update(&mut self) {
        let p = &self.p;
        self.input.set(db_to_gain(p.v(0)));
        self.output.set(db_to_gain(p.v(21)));
        self.dynamics.set(Settings {
            gate_on: p.on(1),
            gate_threshold: p.v(2),
            gate_range: p.v(3),
            gate_release: p.v(4),
            comp_on: p.on(5),
            comp_threshold: p.v(6),
            comp_ratio: p.v(7),
            comp_attack: p.v(8),
            comp_release: p.v(9),
            comp_makeup: p.v(10),
        });
    }
}

impl Plugin for ChannelStrip {
    fn info(&self) -> &'static PluginInfo {
        &STRIP_INFO
    }

    fn set_param(&mut self, id: &str, value: f32) -> bool {
        let Some(idx) = self.p.set(id, value) else { return false };
        if let Some((_, eq_id)) = EQ_ROUTES.iter().find(|(i, _)| *i == idx) {
            self.eq.set_param(eq_id, self.p.v(idx));
        }
        self.update();
        true
    }

    fn param(&self, id: &str) -> Option<f32> {
        self.p.get(id)
    }

    fn prepare(&mut self, sample_rate: f32, max_block: usize, channels: usize) {
        let sr = sane_sr(sample_rate);
        self.ch = sane_channels(channels);
        self.dynamics.prepare(sr, self.ch, SWITCH_MS);
        self.eq.prepare(sr, max_block, channels);
        self.switch_step = 1.0 / ms_to_samples(SWITCH_MS, sr).max(1.0);
        self.dry = vec![vec![0.0; max_block.min(MAX_SCRATCH)]; self.ch];
        self.input.set_time(20.0, sr);
        self.output.set_time(20.0, sr);
        self.reset();
    }

    fn reset(&mut self) {
        self.dynamics.reset();
        self.eq.reset();
        self.input.snap();
        self.output.snap();
        self.fresh = true;
    }

    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let ch = self.ch.min(io.len());
        let frames = frames_in(io, frames, ch);
        for n in 0..frames {
            let g = self.input.next();
            for b in io.iter_mut().take(ch) {
                if let Some(x) = b.get_mut(n) {
                    *x *= g;
                }
            }
        }
        let on = self.p.on(11);
        let at_once = frames > self.dry.first().map_or(0, Vec::len);
        // A strip that was just prepared holds no sound yet, and gliding to its settings keeps a sound it comes back into whole.
        let eq_was_off = !self.fresh && self.eq_switch.level == 0.0 && !self.eq_switch.fading_out();
        if frames > 0 {
            let fresh = std::mem::take(&mut self.fresh);
            if fresh || at_once {
                self.eq_switch = Switch { level: if on { 1.0 } else { 0.0 }, out_left: None };
            }
            if fresh {
                self.dynamics.start();
            }
            if on && eq_was_off {
                // The sound it holds is from before it was switched off.
                self.eq.reset();
            }
        }
        self.eq_switch.process(on, self.switch_step, &mut self.eq, &mut self.dry, io, frames);
        let silent = is_silent(io, frames, ch);
        self.dynamics.process(io, frames, silent);
        for n in 0..frames {
            let g = self.output.next();
            for b in io.iter_mut().take(ch) {
                if let Some(x) = b.get_mut(n) {
                    *x *= g;
                }
            }
        }
    }

    fn gain_reduction_db(&self) -> f32 {
        self.dynamics.gain_reduction_db()
    }

    fn resume(&mut self) {
        self.dynamics.forget_sound();
        self.eq.reset();
        // What was switched during the bypass is as it is set from the first sample on.
        self.fresh = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::rest_tests::rests_once_the_tail_has_ended;

    #[test]
    fn a_resting_gate_and_compressor_sound_as_if_they_never_did() {
        fn without_rest(strip: &mut ChannelStrip, io: &mut [Vec<f32>], frames: usize) {
            strip.dynamics.at_rest = false;
            strip.process(io, frames);
        }
        // Short enough to close and to let go within the test's silences.
        let set = [("gate_on", 1.0), ("comp_on", 1.0), ("gate_release", 100.0), ("comp_release", 100.0)];
        rests_once_the_tail_has_ended(ChannelStrip::new, without_rest, |strip| strip.dynamics.at_rest, &set);
    }
}
