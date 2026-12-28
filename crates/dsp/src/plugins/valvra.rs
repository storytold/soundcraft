//! Valvra: the preamp of a mixer strip. Tubes, transformers and the circuit around them, by the models of
//! <https://github.com/hwangtab/valvra> (GPL-3.0, crate `soundcraft-valvra`). The parameters are Valvra's.

use crate::params::{Params, choice, lin, param_plumbing, toggle};
use crate::util::{frames_in, sane_channels, sane_sr};
use crate::{Category, ParamInfo, Plugin, PluginInfo, Unit};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};

pub const ID: &str = "valvra";
pub const MODES: &[&str] = &["V72 Preamp", "Console Output", "Culture Vulture", "RNDI DI", "HiFi 300B"];
const TUBES: &[&str] = &["Preset", "12AX7 RSD-1", "12AX7 RSD-2", "12AX7 EHX", "12AU7", "6SN7", "300B", "EF86 (triode)", "EL34", "6L6GC"];
const TOPOLOGIES: &[&str] = &["Preset", "Common Cathode", "Cathode Follower", "SRPP", "Long-Tailed Pair", "Cascode"];
const TRANSFORMERS: &[&str] = &["Preset", "Off", "Marinair", "UTC A-12", "Jensen", "Lundahl"];
/// The seeds a session's numbers hold exactly.
pub const SEEDS: u32 = 1 << 24;

const fn part(id: &'static str, name: &'static str, default: f32) -> ParamInfo {
    lin(id, name, 0.0, 1.0, default, Unit::None)
}

/// In the order `crates/valvra/cpp/valvra.cpp` has them.
static PARAMS: [ParamInfo; 42] = [
    choice("mode", "Mode", MODES, 0),
    lin("drive", "Drive", 0.0, 3.0, 1.0, Unit::None),
    lin("input", "Input Trim", -24.0, 24.0, 0.0, Unit::Db),
    lin("output", "Output", -24.0, 24.0, 0.0, Unit::Db),
    part("mix", "Mix", 1.0),
    choice("match", "Level Match", &["Off", "Mode Trim", "Analyze Match", "Constant Level"], 3),
    lin("analyzed", "Analyzed Output Trim", -24.0, 24.0, 0.0, Unit::Db),
    choice("profile", "Target Profile", &["Auto", "V72", "Console Output", "Culture Vulture", "RNDI", "HiFi 300B"], 0),
    part("realism", "Realism", 0.35),
    choice("quality", "Quality", &["Low (1x)", "Medium (2x)", "High (4x)", "Ultra (8x)"], 0),
    choice("spread", "Component Spread", &["Modern", "Vintage", "Warm", "Wild"], 0),
    choice("cv_mode", "Culture Vulture Mode", &["T", "P1", "P2"], 1),
    choice("mains", "Mains Frequency", &["50 Hz", "60 Hz"], 0),
    lin("cv_bias", "Bias (g3)", -2.0, 1.5, 0.0, Unit::None),
    choice("engine", "Analog Engine", &["Off", "Opto Glue", "FET Punch", "Tape Print", "Synth FX"], 0),
    part("engine_amount", "Engine Amount", 0.35),
    part("engine_mix", "Engine Mix", 1.0),
    choice("stages", "Stage Count", &["Preset", "1 Stage", "2 Stages", "3 Stages", "4 Stages"], 0),
    choice("input_iron", "Input Transformer", TRANSFORMERS, 0),
    choice("output_iron", "Output Transformer", TRANSFORMERS, 0),
    choice("limiter", "Output Safety", &["Off", "Soft", "Brick-wall"], 0),
    lin("ceiling", "Ceiling", -3.0, -0.1, -1.0, Unit::Db),
    lin("lookahead", "Lookahead", 1.0, 10.0, 1.3, Unit::Ms),
    choice("routing", "Stereo Routing", &["Stereo", "Mid/Side"], 0),
    toggle("delta", "Hear What It Adds", false),
    lin("seed", "Unit", 0.0, (SEEDS - 1) as f32, 0.0, Unit::None),
    choice("tube1", "Stage 1 Tube", TUBES, 0),
    choice("topology1", "Stage 1 Topology", TOPOLOGIES, 0),
    lin("drive1", "Stage 1 Drive", -12.0, 12.0, 0.0, Unit::Db),
    lin("bias1", "Stage 1 Bias", -0.8, 0.8, 0.0, Unit::None),
    choice("tube2", "Stage 2 Tube", TUBES, 0),
    choice("topology2", "Stage 2 Topology", TOPOLOGIES, 0),
    lin("drive2", "Stage 2 Drive", -12.0, 12.0, 0.0, Unit::Db),
    lin("bias2", "Stage 2 Bias", -0.8, 0.8, 0.0, Unit::None),
    choice("tube3", "Stage 3 Tube", TUBES, 0),
    choice("topology3", "Stage 3 Topology", TOPOLOGIES, 0),
    lin("drive3", "Stage 3 Drive", -12.0, 12.0, 0.0, Unit::Db),
    lin("bias3", "Stage 3 Bias", -0.8, 0.8, 0.0, Unit::None),
    choice("tube4", "Stage 4 Tube", TUBES, 0),
    choice("topology4", "Stage 4 Topology", TOPOLOGIES, 0),
    lin("drive4", "Stage 4 Drive", -12.0, 12.0, 0.0, Unit::Db),
    lin("bias4", "Stage 4 Bias", -0.8, 0.8, 0.0, Unit::None),
];

pub static INFO: PluginInfo = PluginInfo {
    id: ID,
    name: "Valvra",
    short_name: "Valvra",
    category: Category::Harmonic,
    params: &PARAMS,
    is_instrument: false,
    audiosuite: true,
};

/// A starting point of Valvra's own: its name, what it is for, and what it sets.
pub struct Preset {
    pub name: &'static str,
    pub group: &'static str,
    pub mode: usize,
    pub drive: f32,
    pub output: f32,
    pub mix: f32,
    pub seed: u32,
    pub cv_mode: usize,
}

const fn preset(name: &'static str, group: &'static str, mode: usize, [drive, output, mix]: [f32; 3], seed: u32) -> Preset {
    Preset { name, group, mode, drive, output, mix, seed: seed % SEEDS, cv_mode: 1 }
}

pub static PRESETS: [Preset; 13] = [
    preset("Drum Bus Glue", "Drums", 0, [0.8, -1.0, 1.0], 0xD70B_AA55),
    preset("Punchy Kick", "Drums", 1, [1.4, -4.0, 0.85], 0x1234_0042),
    preset("Snare Body", "Drums", 0, [1.2, -2.0, 0.7], 0x5319_4155),
    Preset { cv_mode: 2, ..preset("Room Mics Vulture", "Drums", 2, [1.6, -6.0, 0.6], 0xCA_11EE) },
    preset("Lead Vocal Warmth", "Vocal", 0, [0.6, 0.0, 1.0], 0x0110_CA11),
    Preset { cv_mode: 0, ..preset("Vocal Double", "Vocal", 2, [0.9, -2.0, 0.9], 0x0D08_1E42) },
    preset("Rap Vocal Aggro", "Vocal", 1, [2.0, -5.0, 1.0], 0xAAF1_9421),
    preset("Bass DI Push", "Bass", 3, [1.2, -1.0, 1.0], 0xBA55),
    preset("Bass Amp Color", "Bass", 0, [1.0, 0.0, 0.85], 0x0005_E3D1),
    preset("Mix Bus Subtle", "Master", 0, [0.4, 0.0, 0.5], 0x00FE_ED42),
    preset("Master Glue", "Master", 0, [0.35, 0.0, 0.7], 0x000B_EEFF),
    preset("Guitar Crunch", "Guitar", 1, [2.8, -3.0, 1.0], 0x0077_AAEE),
    preset("Console Master Drive", "Master", 1, [0.9, 0.0, 0.65], 0x0C05_01FF),
];

/// The realism each mode is meant to have.
pub const REALISM: [f32; 5] = [0.36, 0.31, 0.46, 0.26, 0.22];

/// What it measured in the last block; see `soundcraft_valvra::Meters`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Meters {
    pub input_db: f32,
    pub output_db: f32,
    pub output_peak_db: f32,
    pub sag_percent: f32,
    pub warmup: f32,
    pub thermal: f32,
    pub reduction_db: f32,
    pub field: f32,
    pub magnetization: f32,
    pub score: f32,
    /// 0 when nothing is wrong, else 1 to 6: the input is low or hot, the drive low or high, the output or the supply over.
    pub reason: u32,
}

/// Samples kept for the window's picture of the harmonics.
pub const SCOPE: usize = 4096;

/// One playing instance as its window sees it.
pub struct Live {
    track: AtomicU64,
    meters: [AtomicU32; 10],
    reason: AtomicU32,
    scope: Box<[AtomicU32]>,
    written: AtomicU32,
    warm_up: AtomicBool,
}

static PLAYING: Mutex<Vec<Weak<Live>>> = Mutex::new(Vec::new());

/// The preamp playing on a track, if one is.
pub fn live(track: u64) -> Option<Arc<Live>> {
    let all = PLAYING.lock().unwrap_or_else(PoisonError::into_inner);
    all.iter().rev().filter_map(Weak::upgrade).find(|l| l.track.load(Ordering::Relaxed) == track)
}

impl Live {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            track: AtomicU64::new(u64::MAX),
            meters: std::array::from_fn(|_| AtomicU32::new((-120f32).to_bits())),
            reason: AtomicU32::new(0),
            scope: (0..SCOPE).map(|_| AtomicU32::new(0)).collect(),
            written: AtomicU32::new(0),
            warm_up: AtomicBool::new(false),
        })
    }

    fn register(self: &Arc<Self>) {
        let mut all = PLAYING.lock().unwrap_or_else(PoisonError::into_inner);
        all.retain(|l| l.strong_count() > 0);
        if !all.iter().any(|l| std::ptr::eq(l.as_ptr(), Arc::as_ptr(self))) {
            all.push(Arc::downgrade(self));
        }
    }

    pub fn meters(&self) -> Meters {
        let m = |i: usize| f32::from_bits(self.meters[i].load(Ordering::Relaxed));
        Meters {
            input_db: m(0),
            output_db: m(1),
            output_peak_db: m(2),
            sag_percent: m(3),
            warmup: m(4),
            thermal: m(5),
            reduction_db: m(6),
            field: m(7),
            magnetization: m(8),
            score: m(9),
            reason: self.reason.load(Ordering::Relaxed),
        }
    }

    /// The last [`SCOPE`] samples that came out, the oldest first.
    pub fn scope(&self) -> Vec<f32> {
        let at = self.written.load(Ordering::Relaxed) as usize;
        (0..SCOPE).map(|i| f32::from_bits(self.scope[(at + i) % SCOPE].load(Ordering::Relaxed))).collect()
    }

    /// Has the tubes start cold.
    pub fn warm_up(&self) {
        self.warm_up.store(true, Ordering::Relaxed);
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn put(&self, m: &soundcraft_valvra::Meters, out: &[f32]) {
        let all = [m.input_db, m.output_db, m.output_peak_db, m.sag_percent, m.warmup, m.thermal, m.reduction_db, m.field, m.magnetization, m.score];
        for (to, v) in self.meters.iter().zip(all) {
            to.store(v.to_bits(), Ordering::Relaxed);
        }
        self.reason.store(u32::try_from(m.reason).unwrap_or(0), Ordering::Relaxed);
        let mut at = self.written.load(Ordering::Relaxed) as usize;
        for v in out {
            self.scope[at % SCOPE].store(v.to_bits(), Ordering::Relaxed);
            at = (at + 1) % SCOPE;
        }
        self.written.store(at as u32, Ordering::Relaxed);
    }
}

pub struct Valvra {
    p: Params,
    /// One for each pair of channels.
    #[cfg(not(target_arch = "wasm32"))]
    units: Vec<soundcraft_valvra::Valvra>,
    channels: usize,
    offline: bool,
    live: Arc<Live>,
}

impl Default for Valvra {
    fn default() -> Self {
        Self::new()
    }
}

impl Valvra {
    pub fn new() -> Self {
        Self {
            p: Params::new(&PARAMS),
            #[cfg(not(target_arch = "wasm32"))]
            units: Vec::new(),
            channels: 0,
            offline: false,
            live: Live::new(),
        }
    }

    fn update(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        for unit in &mut self.units {
            for (i, v) in self.p.all().iter().enumerate() {
                unit.set(i, *v);
            }
        }
    }
}

impl Plugin for Valvra {
    param_plumbing!(INFO);

    fn set_offline(&mut self, offline: bool) {
        self.offline = offline;
    }

    fn set_track(&mut self, track: u64) {
        self.live.track.store(track, Ordering::Relaxed);
    }

    fn latency_params(&self) -> &'static [&'static str] {
        &["quality", "engine", "limiter", "lookahead"]
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn latency(&self) -> usize {
        self.units.first().map_or(0, soundcraft_valvra::Valvra::latency)
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn gain_reduction_db(&self) -> f32 {
        self.units.first().map_or(0.0, |u| -u.meters().reduction_db)
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn prepare(&mut self, sample_rate: f32, _max_block: usize, channels: usize) {
        self.channels = sane_channels(channels);
        let pairs = self.channels.div_ceil(2);
        self.units.truncate(pairs);
        while self.units.len() < pairs {
            let Some(unit) = soundcraft_valvra::Valvra::new() else { break };
            self.units.push(unit);
        }
        // Set before it is made ready, so that it starts as it is set.
        self.update();
        for unit in &mut self.units {
            unit.prepare(f64::from(sane_sr(sample_rate)), self.offline);
        }
        if !self.offline {
            self.live.register();
        }
    }

    #[cfg(target_arch = "wasm32")]
    fn prepare(&mut self, sample_rate: f32, _max_block: usize, channels: usize) {
        let _ = sane_sr(sample_rate);
        self.channels = sane_channels(channels);
    }

    fn reset(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        self.units.iter_mut().for_each(soundcraft_valvra::Valvra::reset);
    }

    #[cfg(target_arch = "wasm32")]
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let _ = frames_in(io, frames, self.channels.min(io.len()));
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let ch = self.channels.min(io.len());
        let frames = frames_in(io, frames, ch);
        if self.live.warm_up.swap(false, Ordering::Relaxed) {
            self.units.iter_mut().for_each(soundcraft_valvra::Valvra::warm_up);
        }
        for (pair, unit) in io[..ch].chunks_mut(2).zip(&mut self.units) {
            match pair {
                [l, r] => unit.process(&mut l[..frames], Some(&mut r[..frames])),
                [l] => unit.process(&mut l[..frames], None),
                _ => {}
            }
        }
        if let (false, Some(unit), Some(out)) = (self.offline, self.units.first(), io.first()) {
            self.live.put(&unit.meters(), &out[..frames]);
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
