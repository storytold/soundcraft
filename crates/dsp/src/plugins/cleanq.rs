//! CleanQ: a 24-band dynamic parametric EQ.
//!
//! Author @s0lidr0ck. CleanQ is their own work: they wrote it in their own repository and bring it
//! here from there (s0lidr0ck/FreeDAWm at fbe3471, `crates/dsp/src/plugins/fs/cleanq/`), under
//! Apache-2.0 OR MIT.
//!
//! Each band is a bell, low or high shelf, low or high cut (6 to 96 dB/oct), notch or band pass,
//! on both channels, one side, or the mid or side signal, and a bell or shelf can be dynamic: its
//! gain moves by up to its range while its own band of the input is over the threshold. Globals:
//! output trim, phase invert, solo (hear one band's region of the input), auto gain (keeps the
//! curve's average level), and the dynamic bands' attack and release. Zero latency.
//!
//! The engine ([`dsp`]) speaks a packed layout of 127 values; this wrapper holds the parameters in
//! units (Hz, dB, Q, ms), converts them with the engine's own knob maps, packs them and pushes the
//! ones that moved before each block. The magnitude response for drawing ([`cleanq_response`],
//! [`cleanq_band_response`]) goes through the same filter design as the audio.
//!
//! A fresh instance filters from sample zero: its first block with audio first seats the current
//! settings through the live reset, so the bands, output, invert, solo and auto gain start at
//! their targets. This is an intentional departure from CleanQ's FreeDAWm version, where a fresh instance
//! passes its first 15 samples dry (until the first control step) and glides its smoothed values
//! from their defaults. Later blocks are unchanged: parameter changes reach the engine before the
//! block and take effect at its control steps, every 16 samples.

pub mod dsp;

use dsp::CleanQDsp;

use crate::params::{Params, choice, lin, log, toggle};
use crate::util::{sane_channels, sane_sr};
use crate::{Category, ParamInfo, Plugin, PluginInfo, Unit};

// ---------------------------------------------------------------- parameter layout
pub const NUM_GLOBAL_PARAMS: usize = 6;
pub const G_OUTPUT_GAIN: usize = 0;
pub const G_INVERT: usize = 1;
pub const G_SOLO: usize = 2;
pub const G_AUTO_GAIN: usize = 3;
pub const G_DYN_ATTACK: usize = 4;
pub const G_DYN_RELEASE: usize = 5;

/// Fields of each band, in order.
pub const F_ON: usize = 0;
pub const F_TYPE: usize = 1;
pub const F_PLACE: usize = 2;
pub const F_SLOPE: usize = 3;
pub const F_DYN: usize = 4;
pub const F_FREQ: usize = 5;
pub const F_GAIN: usize = 6;
pub const F_Q: usize = 7;
pub const F_THRESHOLD: usize = 8;
pub const F_RANGE: usize = 9;
pub const NUM_BAND_FIELDS: usize = 10;

/// How many bands CleanQ has.
pub const NUM_BANDS: usize = dsp::NUM_BANDS;
pub const NUM_CLEANQ_PARAMS: usize = NUM_GLOBAL_PARAMS + NUM_BANDS * NUM_BAND_FIELDS; // 246

/// Parameter index for one band field.
pub const fn band_param(slot: usize, field: usize) -> usize {
    NUM_GLOBAL_PARAMS + slot * NUM_BAND_FIELDS + field
}

const ON_CHOICES: [&str; 3] = ["Off", "Bypassed", "Active"];
const TYPE_CHOICES: [&str; 7] = ["Bell", "Low Shelf", "High Shelf", "Low Cut", "High Cut", "Notch", "Band Pass"];
const PLACE_CHOICES: [&str; 5] = ["Stereo", "Left", "Right", "Mid", "Side"];
const SLOPE_CHOICES: [&str; 8] = ["6 dB/oct", "12 dB/oct", "18 dB/oct", "24 dB/oct", "36 dB/oct", "48 dB/oct", "72 dB/oct", "96 dB/oct"];
const SOLO_CHOICES: [&str; 25] = [
    "None", "Band 1", "Band 2", "Band 3", "Band 4", "Band 5", "Band 6", "Band 7", "Band 8", "Band 9", "Band 10", "Band 11", "Band 12", "Band 13",
    "Band 14", "Band 15", "Band 16", "Band 17", "Band 18", "Band 19", "Band 20", "Band 21", "Band 22", "Band 23", "Band 24",
];

/// The table: the globals, then bands 1..24 × ten fields. Frequency, Q and the times use log
/// tapers over exactly the ranges the engine's knob maps cover, so a control moves the sound as
/// the knobs of CleanQ's FreeDAWm version do.
macro_rules! cleanq_params {
    ($( ($tag:literal, $num:literal) ),* $(,)?) => {
        [
            lin("output_gain", "Output", -24.0, 24.0, 0.0, Unit::Db),
            toggle("invert", "Phase Invert", false),
            choice("solo", "Solo Band", &SOLO_CHOICES, 0),
            toggle("auto_gain", "Auto Gain", false),
            log("dyn_attack", "Dynamic Attack", 0.1, 500.0, 10.0, Unit::Ms),
            log("dyn_release", "Dynamic Release", 5.0, 5000.0, 100.0, Unit::Ms),
            $(
                choice(concat!("b", $tag, "_on"), concat!("Band ", $num, " On"), &ON_CHOICES, 0),
                choice(concat!("b", $tag, "_type"), concat!("Band ", $num, " Type"), &TYPE_CHOICES, 0),
                choice(concat!("b", $tag, "_place"), concat!("Band ", $num, " Place"), &PLACE_CHOICES, 0),
                choice(concat!("b", $tag, "_slope"), concat!("Band ", $num, " Slope"), &SLOPE_CHOICES, 1),
                // Only bells and shelves move with the input; the name says so, since the cuts,
                // notch and band pass take the switch but stay static.
                toggle(concat!("b", $tag, "_dyn"), concat!("Band ", $num, " Dynamic (Bell, Shelf)"), false),
                log(concat!("b", $tag, "_freq"), concat!("Band ", $num, " Freq"), 10.0, 20_000.0, 1000.0, Unit::Hz),
                lin(concat!("b", $tag, "_gain"), concat!("Band ", $num, " Gain"), -30.0, 30.0, 0.0, Unit::Db),
                log(concat!("b", $tag, "_q"), concat!("Band ", $num, " Q"), 0.025, 40.0, 1.0, Unit::None),
                lin(concat!("b", $tag, "_thr"), concat!("Band ", $num, " Threshold"), -60.0, 0.0, -20.0, Unit::Db),
                lin(concat!("b", $tag, "_range"), concat!("Band ", $num, " Range"), -30.0, 30.0, 0.0, Unit::Db),
            )*
        ]
    };
}

static CLEANQ_PARAMS: [ParamInfo; NUM_CLEANQ_PARAMS] = cleanq_params!(
    ("01", 1),
    ("02", 2),
    ("03", 3),
    ("04", 4),
    ("05", 5),
    ("06", 6),
    ("07", 7),
    ("08", 8),
    ("09", 9),
    ("10", 10),
    ("11", 11),
    ("12", 12),
    ("13", 13),
    ("14", 14),
    ("15", 15),
    ("16", 16),
    ("17", 17),
    ("18", 18),
    ("19", 19),
    ("20", 20),
    ("21", 21),
    ("22", 22),
    ("23", 23),
    ("24", 24),
);

pub static CLEANQ_INFO: PluginInfo = PluginInfo {
    id: "cleanq",
    name: "CleanQ",
    short_name: "CleanQ",
    category: Category::Eq,
    params: &CLEANQ_PARAMS,
    is_instrument: false,
    audiosuite: false,
};

/// A choice parameter's value as the engine's integer field.
fn field(v: f32) -> i32 {
    if v.is_finite() { v.round() as i32 } else { 0 }
}

/// Folds the parameters (by index, in [`CLEANQ_INFO`] order, already clamped) into the 127
/// packed values the engine speaks: `push(packed index, value)`. The engine's own bypass is held
/// off; the insert slot bypasses.
fn pack_for_dsp(get: impl Fn(usize) -> f32, mut push: impl FnMut(usize, f32)) {
    push(dsp::P_OUT_GAIN, dsp::out_db_to_knob(f64::from(get(G_OUTPUT_GAIN))));
    push(dsp::P_BYPASS, 0.0);
    push(dsp::P_INVERT, get(G_INVERT));
    // Solo: 0 = none, 1..24 = the band. The engine wants band / 24 with 0 = none.
    push(dsp::P_SOLO, get(G_SOLO) / 24.0f32);
    push(dsp::P_AUTO_GAIN, get(G_AUTO_GAIN));
    push(dsp::P_DYN_ATTACK, dsp::attack_to_knob(f64::from(get(G_DYN_ATTACK))));
    push(dsp::P_DYN_RELEASE, dsp::release_to_knob(f64::from(get(G_DYN_RELEASE))));

    for s in 0..NUM_BANDS {
        let f = |field_index: usize| get(band_param(s, field_index));
        push(dsp::band_param(s, dsp::K_MODE), dsp::pack_mode(&mode_fields(&f)));
        push(dsp::band_param(s, dsp::K_FREQ), dsp::freq_to_knob(f64::from(f(F_FREQ))));
        push(dsp::band_param(s, dsp::K_GAIN), dsp::gain_to_knob(f64::from(f(F_GAIN))));
        push(dsp::band_param(s, dsp::K_Q), dsp::q_to_knob(f64::from(f(F_Q))));
        let d = dsp::DynFields { threshold_db: f64::from(f(F_THRESHOLD)), range_db: f64::from(f(F_RANGE)) };
        push(dsp::band_param(s, dsp::K_DYN), dsp::pack_dyn(&d));
    }
}

/// One band's mode fields from its parameters (`f` reads a band field).
fn mode_fields(f: &impl Fn(usize) -> f32) -> dsp::ModeFields {
    dsp::ModeFields { on: field(f(F_ON)), type_: field(f(F_TYPE)), place: field(f(F_PLACE)), slope: field(f(F_SLOPE)), dyn_: f(F_DYN) >= 0.5 }
}

/// Sets every non-finite sample to 0 and says whether there was one. On the way in, a NaN or
/// infinite sample would otherwise stay in the filters' state for good; on the way out, output
/// pushed past the `f32` range (24 stacked +30 dB shelves) becomes silence, not an infinity.
fn flush_non_finite(io: &mut [Vec<f32>], nc: usize, frames: usize) -> bool {
    let mut found = false;
    for ch in io.iter_mut().take(nc) {
        for v in ch.iter_mut().take(frames) {
            if !v.is_finite() {
                *v = 0.0;
                found = true;
            }
        }
    }
    found
}

// ---------------------------------------------------------------- the curve, for drawing
/// One band as the engine decodes it: `(active, design)`, from parameters in [`CLEANQ_INFO`]
/// order. The values go through the same knob conversion and packing the audio path uses.
fn band_design(p: &Params, slot: usize, fs: f64) -> (bool, dsp::Design) {
    let f = |field_index: usize| p.v(band_param(slot, field_index));
    let mode = dsp::unpack_mode(dsp::pack_mode(&mode_fields(&f)));
    let freq = dsp::knob_to_freq(dsp::freq_to_knob(f64::from(f(F_FREQ))));
    let gain = dsp::knob_to_gain_db(dsp::gain_to_knob(f64::from(f(F_GAIN))));
    let q = dsp::knob_to_q(dsp::q_to_knob(f64::from(f(F_Q))));
    let d = dsp::design_filter(mode.type_, dsp::slope_to_order(mode.slope), freq, gain, q, fs);
    (mode.on == dsp::ON_ACTIVE, d)
}

fn params_from(overrides: &[(&str, f32)]) -> Params {
    let mut p = Params::new(&CLEANQ_PARAMS);
    for (id, v) in overrides {
        let _ = p.set(id, *v);
    }
    p
}

fn response_at(freqs: &[f32], sr: f32, mut db: impl FnMut(f64) -> f64) -> Vec<f32> {
    let fs = f64::from(sane_sr(sr));
    freqs.iter().map(|&f| if f.is_finite() && f >= 0.0 { db(2.0 * std::f64::consts::PI * f64::from(f) / fs) as f32 } else { 0.0 }).collect()
}

/// CleanQ's static magnitude response in dB at `freqs` (Hz), for curve drawing: the sum of the
/// Active bands (bypassed and off bands do not count). `params` overrides the defaults by id;
/// unknown ids are ignored. Dynamic movement and the output trim are not included.
pub fn cleanq_response(params: &[(&str, f32)], freqs: &[f32], sr: f32) -> Vec<f32> {
    let p = params_from(params);
    let fs = f64::from(sane_sr(sr));
    let bands: Vec<(bool, dsp::Design)> = (0..NUM_BANDS).map(|s| band_design(&p, s, fs)).collect();
    response_at(freqs, sr, |w| bands.iter().filter(|(active, _)| *active).map(|(_, d)| dsp::magnitude_db(d, w)).sum())
}

/// One band's static magnitude response in dB at `freqs` (Hz), whatever its on state, for drawing
/// that band alone. `band` is 0-based; a band past the last is flat (0 dB).
pub fn cleanq_band_response(params: &[(&str, f32)], band: usize, freqs: &[f32], sr: f32) -> Vec<f32> {
    if band >= NUM_BANDS {
        return vec![0.0; freqs.len()];
    }
    let p = params_from(params);
    let (_, d) = band_design(&p, band, f64::from(sane_sr(sr)));
    response_at(freqs, sr, |w| dsp::magnitude_db(&d, w))
}

// ---------------------------------------------------------------- the plugin
pub struct CleanQ {
    p: Params,
    dsp: Box<CleanQDsp>,
    last_pushed: [f32; dsp::NUM_PARAMS],
    force_push: bool,
    /// A parameter was set since the last push; an idle EQ skips the packing.
    dirty: bool,
    channels: usize,
    sample_rate: f64,
    /// It has processed audio: `prepare` and `reset` are then live resets ([`CleanQ::live`]);
    /// before that they are a fresh start, and the first block with audio seats the settings with
    /// a live reset before its first sample. An empty block does not count.
    processed: bool,
}

impl Default for CleanQ {
    fn default() -> Self {
        Self::new()
    }
}

impl CleanQ {
    pub fn new() -> Self {
        let mut s = CleanQ {
            p: Params::new(&CLEANQ_PARAMS),
            dsp: Box::new(CleanQDsp::new()),
            last_pushed: [0.0; dsp::NUM_PARAMS],
            force_push: true,
            dirty: true,
            channels: 2,
            sample_rate: 48_000.0,
            processed: false,
        };
        s.prepare(48_000.0, 512, 2);
        s
    }

    /// Packs the parameters and hands the engine only what moved since the last push, or all of
    /// it right after a fresh prepare.
    fn push_params(&mut self) {
        let force = std::mem::replace(&mut self.force_push, false);
        if !std::mem::replace(&mut self.dirty, false) && !force {
            return;
        }
        let p = &self.p;
        let dsp = &mut self.dsp;
        let last = &mut self.last_pushed;
        pack_for_dsp(
            |i| p.v(i),
            |i, v| {
                if let Some(slot) = last.get_mut(i)
                    && (force || v.to_bits() != slot.to_bits())
                {
                    *slot = v;
                    dsp.set_parameter(i, v);
                }
            },
        );
    }

    /// The live reset (transport play, stop, locate): every value pushed now, then the engine's
    /// audio state cleared with each glide seated at its target. Settings are kept. No allocation.
    fn live(&mut self) {
        self.force_push = true;
        self.push_params();
        self.dsp.reset_live(self.sample_rate);
    }

    /// A dynamic band's current gain offset in dB (0 for a static band), as of the last block.
    pub fn dyn_offset_db(&self, band: usize) -> f32 {
        self.dsp.dyn_offset_db.get(band).copied().unwrap_or(0.0)
    }

    /// The auto-gain compensation target, in dB; the audio glides to it.
    pub fn auto_gain_db(&self) -> f32 {
        self.dsp.auto_gain_db
    }

    /// |H| in dB of one band at `w` (radians per sample) from the engine's live, smoothed
    /// coefficients.
    pub fn live_band_magnitude_db(&self, band: usize, w: f64) -> f64 {
        self.dsp.band_magnitude_db(band, w)
    }
}

impl Plugin for CleanQ {
    fn info(&self) -> &'static PluginInfo {
        &CLEANQ_INFO
    }

    fn set_param(&mut self, id: &str, value: f32) -> bool {
        let known = self.p.set(id, value).is_some();
        self.dirty |= known;
        known
    }

    fn param(&self, id: &str) -> Option<f32> {
        self.p.get(id)
    }

    fn prepare(&mut self, sample_rate: f32, _max_block: usize, channels: usize) {
        self.channels = sane_channels(channels);
        self.sample_rate = f64::from(sane_sr(sample_rate));
        if self.processed {
            self.live();
            return;
        }
        self.dsp.prepare(self.sample_rate);
        self.force_push = true;
    }

    fn reset(&mut self) {
        if self.processed {
            self.live();
            return;
        }
        self.dsp.prepare(self.sample_rate);
        self.force_push = true;
    }

    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let nc = self.channels.min(io.len());
        if nc == 0 {
            return;
        }
        if frames == 0 || io.iter().take(nc).all(Vec::is_empty) {
            // No audio: nothing changes, not even the topology. An empty callback with another
            // channel count between two blocks must not reset the live filters' tails.
            return;
        }
        let mono = nc == 1;
        if !self.processed {
            // The first block with audio: every value pushed and seated at its target, so the
            // bands filter from sample zero (the FreeDAWm version passes its first 15 samples dry).
            self.processed = true;
            self.dsp.set_mono(mono);
            self.live();
        } else if self.dsp.mono() != mono {
            // A played insert now given one channel, or two again (prepared anew for them, or a
            // shorter `io`): its bands are decoded for that and seated before this block, as on a
            // fresh insert, rather than a control step later.
            self.dsp.set_mono(mono);
            self.live();
        } else {
            self.push_params();
        }
        flush_non_finite(io, nc, frames);
        self.dsp.process(io, nc, frames);
        if flush_non_finite(io, nc, frames) {
            // The state may have overflowed with it: start the next block from clean filters.
            self.dsp.reset_live(self.sample_rate);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(hz: f32, amp: f32, len: usize) -> Vec<f32> {
        (0..len).map(|i| amp * (std::f32::consts::TAU * hz * i as f32 / 48_000.0).sin()).collect()
    }

    fn run(s: &mut CleanQ, io: &mut [Vec<f32>], block: usize) {
        let len = io.iter().map(Vec::len).min().unwrap_or(0);
        let mut buf: Vec<Vec<f32>> = io.iter().map(|_| vec![0.0; block]).collect();
        let mut pos = 0;
        while pos < len {
            let n = block.min(len - pos);
            for (b, c) in buf.iter_mut().zip(io.iter()) {
                b[..n].copy_from_slice(&c[pos..pos + n]);
            }
            s.process(&mut buf, n);
            for (b, c) in buf.iter().zip(io.iter_mut()) {
                c[pos..pos + n].copy_from_slice(&b[..n]);
            }
            pos += n;
        }
    }

    /// Every type, place and slope somewhere, dynamics on half the bands.
    fn busy(s: &mut CleanQ) {
        for b in 0..NUM_BANDS {
            let t = format!("b{:02}_", b + 1);
            s.set_param(&format!("{t}on"), 2.0);
            s.set_param(&format!("{t}type"), (b % 7) as f32);
            s.set_param(&format!("{t}place"), (b % 5) as f32);
            s.set_param(&format!("{t}slope"), (b % 8) as f32);
            s.set_param(&format!("{t}dyn"), (b % 2) as f32);
            s.set_param(&format!("{t}freq"), dsp::knob_to_freq(0.1 + 0.035 * b as f32) as f32);
            s.set_param(&format!("{t}gain"), dsp::knob_to_gain_db(0.3 + 0.017 * b as f32) as f32);
            s.set_param(&format!("{t}thr"), -40.0);
            s.set_param(&format!("{t}range"), if b % 3 == 0 { 9.0 } else { -9.0 });
        }
    }

    #[test]
    fn the_curve_matches_the_live_coefficients_once_settled() {
        let mut s = CleanQ::new();
        busy(&mut s);
        let mut io = vec![vec![0.0f32; 48_000], vec![0.0f32; 48_000]];
        run(&mut s, &mut io, 512);
        let p = params_from(&CLEANQ_PARAMS.iter().map(|i| (i.id, s.param(i.id).unwrap_or(i.default))).collect::<Vec<_>>());
        let w = 2.0 * std::f64::consts::PI * 700.0 / 48_000.0;
        // Static bands only: dynamic ones move with the signal.
        for slot in (0..NUM_BANDS).filter(|b| b % 2 == 0) {
            let (_, d) = band_design(&p, slot, 48_000.0);
            let (live, drawn) = (s.live_band_magnitude_db(slot, w), dsp::magnitude_db(&d, w));
            assert!((live - drawn).abs() < 0.01, "band {}: {live} vs {drawn}", slot + 1);
        }
    }

    #[test]
    fn a_live_reset_does_not_reglide() {
        // A fresh instance settled on the settings over a second of silence, and a played one with
        // another history, reset: from the first sample on they render alike.
        let set = |s: &mut CleanQ| {
            busy(s);
            s.set_param("output_gain", 14.0);
            s.set_param("invert", 1.0);
            s.set_param("auto_gain", 1.0);
        };
        let mut settled = CleanQ::new();
        set(&mut settled);
        run(&mut settled, &mut [vec![0.0f32; 48_000], vec![0.0f32; 48_000]], 512);
        let mut live = CleanQ::new();
        set(&mut live);
        run(&mut live, &mut [tone(300.0, 0.9, 30_000), tone(5000.0, 0.9, 30_000)], 256);
        live.reset();
        let src = vec![tone(440.0, 0.5, 8192), tone(2000.0, 0.5, 8192)];
        let (mut a, mut b) = (src.clone(), src);
        run(&mut settled, &mut a, 512);
        run(&mut live, &mut b, 512);
        let worst = a.iter().flatten().zip(b.iter().flatten()).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
        assert!(worst < 1e-4, "after reset the output glides from defaults: worst difference {worst}");
    }
}
