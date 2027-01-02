//! Channel Strip: input trim → gate → compressor → 3-band EQ with HPF → output.

use super::dynamics::{Compressor, ExpanderGate};
use super::eq::PlainEq7;
use crate::params::{Params, lin, log, toggle};
use crate::util::{Smoother, frames_in, ms_to_samples, sane_channels, sane_sr};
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

#[derive(Clone, Copy)]
enum Target {
    Gate,
    Comp,
    Eq,
}

/// Parameter forwarding: strip index → (module, module parameter id).
const ROUTES: &[(usize, Target, &str)] = &[
    (2, Target::Gate, "threshold"),
    (3, Target::Gate, "range"),
    (4, Target::Gate, "release"),
    (6, Target::Comp, "threshold"),
    (7, Target::Comp, "ratio"),
    (8, Target::Comp, "attack"),
    (9, Target::Comp, "release"),
    (10, Target::Comp, "makeup"),
    (12, Target::Eq, "hpf_on"),
    (13, Target::Eq, "hpf_freq"),
    (14, Target::Eq, "low_shelf_gain"),
    (15, Target::Eq, "low_shelf_freq"),
    (16, Target::Eq, "mid_gain"),
    (17, Target::Eq, "mid_freq"),
    (18, Target::Eq, "mid_q"),
    (19, Target::Eq, "high_shelf_gain"),
    (20, Target::Eq, "high_shelf_freq"),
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

/// Gate + compressor + EQ in one insert.
pub struct ChannelStrip {
    p: Params,
    gate: ExpanderGate,
    comp: Compressor,
    eq: PlainEq7,
    input: Smoother,
    output: Smoother,
    ch: usize,
    /// The gate, the compressor and the EQ.
    switches: [Switch; 3],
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
            gate: ExpanderGate::new(),
            comp: Compressor::new(),
            eq: PlainEq7::new(),
            input: Smoother::new(1.0),
            output: Smoother::new(1.0),
            ch: 0,
            switches: [Switch::default(); 3],
            switch_step: 1.0,
            dry: Vec::new(),
            fresh: true,
        };
        s.comp.set_param("knee", 6.0);
        for &(idx, _, _) in ROUTES {
            s.forward(idx);
        }
        s.update();
        s
    }

    fn forward(&mut self, idx: usize) {
        let v = self.p.v(idx);
        for &(i, t, id) in ROUTES {
            if i == idx {
                match t {
                    Target::Gate => self.gate.set_param(id, v),
                    Target::Comp => self.comp.set_param(id, v),
                    Target::Eq => self.eq.set_param(id, v),
                };
            }
        }
    }

    fn update(&mut self) {
        self.input.set(db_to_gain(self.p.v(0)));
        self.output.set(db_to_gain(self.p.v(21)));
    }
}

impl Plugin for ChannelStrip {
    fn info(&self) -> &'static PluginInfo {
        &STRIP_INFO
    }

    fn set_param(&mut self, id: &str, value: f32) -> bool {
        let Some(idx) = self.p.set(id, value) else { return false };
        self.forward(idx);
        self.update();
        true
    }

    fn param(&self, id: &str) -> Option<f32> {
        self.p.get(id)
    }

    fn prepare(&mut self, sample_rate: f32, max_block: usize, channels: usize) {
        let sr = sane_sr(sample_rate);
        self.ch = sane_channels(channels);
        self.gate.prepare(sr, max_block, channels);
        self.comp.prepare(sr, max_block, channels);
        self.eq.prepare(sr, max_block, channels);
        self.switch_step = 1.0 / ms_to_samples(SWITCH_MS, sr).max(1.0);
        self.dry = vec![vec![0.0; max_block.min(MAX_SCRATCH)]; self.ch];
        self.input.set_time(20.0, sr);
        self.output.set_time(20.0, sr);
        self.reset();
    }

    fn reset(&mut self) {
        self.gate.reset();
        self.comp.reset();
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
        let on = [self.p.on(1), self.p.on(5), self.p.on(11)];
        let step = self.switch_step;
        let at_once = frames > self.dry.first().map_or(0, Vec::len);
        // A strip that was just prepared holds no sound yet, and gliding to its settings keeps a sound it comes back into whole.
        let eq_was_off = !self.fresh && self.switches[2].level == 0.0 && !self.switches[2].fading_out();
        if frames > 0 && (std::mem::take(&mut self.fresh) || at_once) {
            self.switches = on.map(|on| Switch { level: if on { 1.0 } else { 0.0 }, out_left: None });
        }
        if frames > 0 && on[2] && eq_was_off {
            // The sound it holds is from before it was switched off. The gate and the compressor
            // hold only a gain, and go on from there.
            self.eq.reset();
        }
        let sections: [&mut dyn Plugin; 3] = [&mut self.gate, &mut self.comp, &mut self.eq];
        for ((switch, on), section) in self.switches.iter_mut().zip(on).zip(sections) {
            switch.process(on, step, section, &mut self.dry, io, frames);
        }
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
        let mut gr = 0.0;
        if self.p.on(1) {
            gr += self.gate.gain_reduction_db();
        }
        if self.p.on(5) {
            gr += self.comp.gain_reduction_db();
        }
        gr
    }

    fn resume(&mut self) {
        self.gate.resume();
        self.comp.resume();
        self.eq.reset();
        // What was switched during the bypass is as it is set from the first sample on.
        self.fresh = true;
    }
}
