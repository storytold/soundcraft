//! Dynamics: Compressor/Limiter, Expander/Gate, De-Esser and Maximizer.
//!
//! All detectors are stereo-linked (the loudest channel drives a shared gain) so the image does
//! not wander. Gain computers work in the log domain. The Compressor's attack and release move the level it hears; the
//! others smooth the gain reduction.

use std::collections::VecDeque;

use crate::biquad::{Biquad, Coeffs, FilterType};
use crate::params::{Params, choice, lin, log, param_plumbing, toggle};
use crate::util::{DelayLine, GONE, Smoother, Switch, frames_in, is_silent, ms_to_samples, sane_channels, sane_sr, time_coef};
use crate::{Category, ParamInfo, Plugin, PluginInfo, Unit, db_to_gain, gain_to_db};

/// Static soft-knee gain computer: returns the gain reduction amount in dB (≥ 0).
#[inline]
pub(crate) fn compress_gr(level_db: f32, threshold: f32, ratio: f32, knee: f32) -> f32 {
    knee_gr(level_db - threshold, ratio_slope(ratio), knee)
}

/// How many dB of reduction each dB over the threshold asks for.
#[inline]
fn ratio_slope(ratio: f32) -> f32 {
    1.0 - 1.0 / ratio.max(1.0)
}

/// The gain reduction, dB, for a level `over` dB above the threshold.
#[inline]
fn knee_gr(over: f32, slope: f32, knee: f32) -> f32 {
    if knee > 1e-3 && 2.0 * over.abs() <= knee {
        let t = over + knee / 2.0;
        slope * t * t / (2.0 * knee)
    } else if over > 0.0 {
        slope * over
    } else {
        0.0
    }
}

/// The ratio Limit holds the compressor at.
const LIMIT_RATIO: f32 = 1000.0;

/// The level, dB, at which a steady sound of `level_db` leaves the [`Compressor`], before its makeup and mix. `value`
/// gives the plugin's parameters by id.
pub fn compressed_level_db(level_db: f32, value: impl Fn(&str) -> f32) -> f32 {
    let ratio = if value("limiter") >= 0.5 { LIMIT_RATIO } else { value("ratio") };
    level_db - compress_gr(level_db, value("threshold"), ratio, value("knee"))
}

#[inline]
fn ballistic(state: f32, target: f32, att: f32, rel: f32) -> f32 {
    let c = if target > state { att } else { rel };
    target + (state - target) * c
}

// ---------------------------------------------------------------------------------------------

static COMP_PARAMS: [ParamInfo; 16] = [
    lin("threshold", "Threshold", -60.0, 0.0, -24.0, Unit::Db),
    log("ratio", "Ratio", 1.0, 100.0, 3.0, Unit::Ratio),
    log("attack", "Attack", 0.01, 300.0, 10.0, Unit::Ms),
    log("release", "Release", 5.0, 4000.0, 80.0, Unit::Ms),
    lin("knee", "Knee", 0.0, 30.0, 0.0, Unit::Db),
    lin("makeup", "Makeup", 0.0, 40.0, 0.0, Unit::Db),
    // The low filter was a cut and nothing else at first: sessions know it by these ids.
    toggle("sc_hpf_on", "SC LF", false),
    log("sc_hpf_freq", "SC LF Freq", 20.0, 20000.0, 20.0, Unit::Hz),
    toggle("limiter", "Limit", false),
    lin("lookahead", "Lookahead", 0.0, 10.0, 0.0, Unit::Ms),
    lin("mix", "Mix", 0.0, 100.0, 100.0, Unit::Percent),
    choice("sc_lf_type", "SC LF Type", &["Cut", "Band"], 0),
    toggle("sc_hf_on", "SC HF", false),
    choice("sc_hf_type", "SC HF Type", &["Cut", "Band"], 0),
    log("sc_hf_freq", "SC HF Freq", 20.0, 20000.0, 20000.0, Unit::Hz),
    toggle("sc_listen", "SC Listen", false),
];

const COMP_LF_ON: usize = 6;
const COMP_LF_FREQ: usize = 7;
const COMP_LF_TYPE: usize = 11;
const COMP_HF_ON: usize = 12;
const COMP_HF_TYPE: usize = 13;
const COMP_HF_FREQ: usize = 14;
const COMP_LISTEN: usize = 15;
/// How far up the low filter went when it was a cut and nothing else. Within that it changes at once, as it always has, so
/// sessions that move it keep their sound. With Listen on, which they don't know, it moves like the others.
const LOW_CUT_TOP: f32 = 500.0;
/// Width of a side-chain filter of the compressor set to Band.
const COMP_BAND_Q: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// The compressor of the clip effects. A clip stores only the settings that were changed, so what the others
/// start at has to stay as it was. Of the side-chain filters it has the low cut alone.
static CLIP_COMP_PARAMS: [ParamInfo; 11] = [
    lin("threshold", "Threshold", -60.0, 0.0, -20.0, Unit::Db),
    log("ratio", "Ratio", 1.0, 100.0, 4.0, Unit::Ratio),
    log("attack", "Attack", 0.01, 300.0, 10.0, Unit::Ms),
    log("release", "Release", 5.0, 3000.0, 100.0, Unit::Ms),
    lin("knee", "Knee", 0.0, 24.0, 6.0, Unit::Db),
    lin("makeup", "Makeup", 0.0, 40.0, 0.0, Unit::Db),
    toggle("sc_hpf_on", "SC HPF", false),
    log("sc_hpf_freq", "SC HPF Freq", 20.0, 500.0, 100.0, Unit::Hz),
    toggle("limiter", "Limit", false),
    lin("lookahead", "Lookahead", 0.0, 10.0, 0.0, Unit::Ms),
    lin("mix", "Mix", 0.0, 100.0, 100.0, Unit::Percent),
];

/// What the clip effects' compressor is set by.
pub static CLIP_COMP_INFO: PluginInfo = PluginInfo { params: &CLIP_COMP_PARAMS, ..COMP_INFO_BASE };

pub static COMP_INFO: PluginInfo = COMP_INFO_BASE;

const COMP_INFO_BASE: PluginInfo = PluginInfo {
    id: "compressor",
    name: "Compressor/Limiter",
    short_name: "Comp",
    category: Category::Dynamics,
    params: &COMP_PARAMS,
    is_instrument: false,
    audiosuite: true,
};

/// How long a changed threshold, ratio or knee takes: nothing else smooths them as attack and release move the level.
const CURVE_GLIDE_MS: f32 = 10.0;

/// Feed-forward compressor / limiter with optional lookahead and two filters for what it listens to.
///
/// Attack and release move the level it hears, and the gain reduction is what the curve says for that level. With Limit that
/// level stays up for the peaks it holds back: see [`Compressor::hear`].
pub struct Compressor {
    info: &'static PluginInfo,
    p: Params,
    sr: f32,
    ch: usize,
    hf: KeyFilter,
    lf: KeyFilter,
    /// Whether Listen is on, faded.
    listen: Switch,
    /// The sound, and what it listens to, on their way through the lookahead.
    delay: Vec<[DelayLine; 2]>,
    /// The level it hears, linear, the share of the way to a louder sound it goes each frame, and what it falls by each
    /// frame.
    level: f32,
    rise: f32,
    fall: f32,
    /// With Limit, the sidechain levels still inside the lookahead that no later one reaches, each with the frame it came in.
    ahead: VecDeque<(usize, f32)>,
    frame: usize,
    /// The curve for that level: the threshold, [`ratio_slope`] and the knee.
    curve: [Smoother; 3],
    makeup: Smoother,
    mix: Smoother,
    lookahead: usize,
    gr_meter: f32,
    /// Frames of silence in a row the delay lines took last.
    quiet: usize,
}

impl Default for Compressor {
    fn default() -> Self {
        Self::new()
    }
}

impl Compressor {
    pub fn new() -> Self {
        Self::with(&COMP_INFO)
    }

    /// The compressor of the clip effects: [`CLIP_COMP_INFO`].
    pub fn for_clips() -> Self {
        Self::with(&CLIP_COMP_INFO)
    }

    fn with(info: &'static PluginInfo) -> Self {
        let mut c = Self {
            info,
            p: Params::new(info.params),
            sr: 48_000.0,
            ch: 0,
            hf: KeyFilter::new(FilterType::LowPass, COMP_BAND_Q),
            lf: KeyFilter { at_once_to: LOW_CUT_TOP, ..KeyFilter::new(FilterType::HighPass, COMP_BAND_Q) },
            listen: Switch::new(),
            delay: Vec::new(),
            level: 0.0,
            rise: 1.0,
            fall: 0.0,
            ahead: VecDeque::new(),
            frame: 0,
            curve: [Smoother::new(0.0); 3],
            makeup: Smoother::new(1.0),
            mix: Smoother::new(1.0),
            lookahead: 0,
            gr_meter: 0.0,
            quiet: 0,
        };
        c.update();
        c
    }

    fn limiting(&self) -> bool {
        self.p.on(8)
    }

    fn update(&mut self) {
        let sr = self.sr;
        // The level covers 90 % of the way to a louder sound in the attack time, and falls 20 dB in the release time.
        // An attack of a few samples is a little softer than that, but not with Limit, which has peaks to catch.
        let attack = ms_to_samples(self.p.v(2), sr) / std::f32::consts::LN_10;
        self.rise = if self.limiting() { -(-1.0 / attack).exp_m1() } else { 1.0 / (1.0 + attack) };
        self.fall = (-std::f32::consts::LN_10 / ms_to_samples(self.p.v(3), sr).max(1.0)).exp();
        let ratio = if self.limiting() { LIMIT_RATIO } else { self.p.v(1) };
        let curve = [self.p.v(0), ratio_slope(ratio), self.p.v(4)];
        for (s, v) in self.curve.iter_mut().zip(curve) {
            s.set(v);
            // With no sound there is no step to hide, and the first sound gets the settings as they are.
            if self.level == 0.0 {
                s.snap();
            }
        }
        if !self.limiting() {
            self.ahead.clear();
        }
        self.makeup.set(db_to_gain(self.p.v(5)));
        self.mix.set(self.p.v(10) / 100.0);
        self.hf.set(self.p.v(COMP_HF_FREQ));
        self.lf.set(self.p.v(COMP_LF_FREQ));
        let max = self.delay.first().map(|[d, _]| d.max_delay() as usize).unwrap_or(0);
        self.lookahead = (ms_to_samples(self.p.v(9), sr).round() as usize).min(max);
    }

    fn listening(&self) -> usize {
        usize::from(self.p.on(COMP_LISTEN))
    }

    /// The ways the high and the low side-chain filter are set to.
    fn key_ways(&self) -> [usize; 2] {
        [key_way(&self.p, COMP_HF_ON, COMP_HF_TYPE), key_way(&self.p, COMP_LF_ON, COMP_LF_TYPE)]
    }

    /// The gain reduction for the next frame, whose sidechain level is `level` (linear).
    #[inline]
    fn next_gr(&mut self, level: f32) -> f32 {
        self.hear(level);
        let [threshold, slope, knee] = self.curve.each_mut().map(Smoother::next);
        knee_gr(gain_to_db(self.level) - threshold, slope, knee)
    }

    /// Moves the level it hears one frame towards `level`. With Limit it falls no further than to the loudest sound still
    /// inside the lookahead, so the reduction for a sound is there when the sound comes out.
    #[inline]
    fn hear(&mut self, level: f32) {
        let least = if self.limiting() { self.loudest_ahead(level) } else { 0.0 };
        self.level =
            if level > self.level { self.level + (level - self.level) * self.rise } else { (self.level * self.fall).max(least.min(self.level)) };
        if !(self.level >= GONE && self.level.is_finite()) {
            self.level = 0.0;
        }
    }

    /// The loudest sidechain level inside the lookahead, with `level` as the newest.
    #[inline]
    fn loudest_ahead(&mut self, level: f32) -> f32 {
        self.frame = self.frame.wrapping_add(1);
        while self.ahead.back().is_some_and(|(_, l)| *l <= level) {
            self.ahead.pop_back();
        }
        while self.ahead.front().is_some_and(|(at, _)| self.frame.wrapping_sub(*at) > self.lookahead) {
            self.ahead.pop_front();
        }
        self.ahead.push_back((self.frame, level));
        self.ahead.front().map_or(level, |(_, l)| *l)
    }

    /// Whether no sound is left in the filters and delay lines and no setting is on its way: silence
    /// then only moves the gain reduction.
    fn at_rest(&self) -> bool {
        self.quiet >= self.delay.iter().flatten().map(DelayLine::room).max().unwrap_or(0)
            && self.delay.iter().all(|[_, heard]| heard.pushed_nothing(self.lookahead + 1))
            && !self.listen.fading()
            && self.listen.to == self.listening()
            && self.makeup.is_still()
            && self.mix.is_still()
            && self.curve.iter().all(|s| s.is_still())
            && [&self.hf, &self.lf].into_iter().zip(self.key_ways()).all(|(f, way)| f.at_rest(way))
    }

    /// The gain reduction over `frames` of silence, as [`Self::render`] moves it.
    fn recover(&mut self, frames: usize) {
        // The level only falls, so the first frame has the most reduction.
        self.gr_meter = if frames > 0 { self.next_gr(0.0) } else { 0.0 };
        for _ in 1..frames {
            if self.level == 0.0 {
                break;
            }
            self.hear(0.0);
        }
    }

    fn render(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let ch = self.ch.min(io.len());
        let frames = frames_in(io, frames, ch);
        let [hf, lf] = self.key_ways();
        let (la, listening) = (self.lookahead, self.listening());
        // What the low cut does at once would click where it is listened to.
        let heard = self.listen.fading() || self.listen.to.max(listening) > 0;
        self.lf.at_once_to = if heard { 0.0 } else { LOW_CUT_TOP };
        let mut max_gr = 0.0f32;
        for n in 0..frames {
            self.hf.follow(hf);
            self.lf.follow(lf);
            self.listen.follow(listening);
            let mut level = 0.0f32;
            for (c, [_, heard]) in self.delay.iter_mut().enumerate().take(ch) {
                let x = io.get(c).and_then(|b| b.get(n)).copied().unwrap_or(0.0);
                let s = self.lf.next(c, self.hf.next(c, x));
                heard.push(s);
                if s.is_finite() {
                    level = level.max(s.abs());
                }
            }
            let gr = self.next_gr(level);
            max_gr = max_gr.max(gr);
            let g = db_to_gain(-gr) * self.makeup.next();
            let m = self.mix.next();
            for c in 0..ch {
                let (Some(buf), Some([d, heard])) = (io.get_mut(c), self.delay.get_mut(c)) else { continue };
                let Some(x) = buf.get_mut(n) else { continue };
                d.push(*x);
                let dry = if la == 0 { *x } else { d.tap(la + 1) };
                let made = dry * (1.0 - m) + dry * g * m;
                // Lookahead delays what Listen plays too, so it stays in time with the other tracks.
                let pick = |way: usize| if way == 1 { heard.tap(la + 1) } else { made };
                *x = if self.listen.fading() { self.listen.mix(pick(self.listen.from), pick(self.listen.to)) } else { pick(self.listen.to) };
            }
        }
        self.gr_meter = max_gr;
    }
}

impl Plugin for Compressor {
    fn info(&self) -> &'static PluginInfo {
        self.info
    }

    fn set_param(&mut self, id: &str, value: f32) -> bool {
        let known = self.p.set(id, value).is_some();
        if known {
            self.update();
        }
        known
    }

    fn param(&self, id: &str) -> Option<f32> {
        self.p.get(id)
    }

    fn prepare(&mut self, sample_rate: f32, _max_block: usize, channels: usize) {
        self.sr = sane_sr(sample_rate);
        let ch = sane_channels(channels);
        self.ch = ch;
        self.hf.prepare(self.sr, ch);
        self.lf.prepare(self.sr, ch);
        let max = ms_to_samples(10.0, self.sr).ceil() as usize + 2;
        self.delay = (0..ch)
            .map(|_| {
                let mut lines = [DelayLine::default(), DelayLine::default()];
                lines.iter_mut().for_each(|d| d.allocate(max));
                lines
            })
            .collect();
        self.listen.prepare(self.sr);
        self.ahead = VecDeque::with_capacity(max + 1);
        self.curve.iter_mut().for_each(|s| s.set_time(CURVE_GLIDE_MS, self.sr));
        self.makeup.set_time(20.0, self.sr);
        self.mix.set_time(20.0, self.sr);
        self.update();
        self.reset();
    }

    fn reset(&mut self) {
        self.hf.reset();
        self.lf.reset();
        self.delay.iter_mut().flatten().for_each(DelayLine::clear);
        self.listen.reset();
        self.ahead.clear();
        self.level = 0.0;
        self.gr_meter = 0.0;
        self.curve.iter_mut().for_each(Smoother::snap);
        self.makeup.snap();
        self.mix.snap();
    }

    fn resume(&mut self) {
        self.hf.reset();
        self.lf.reset();
        self.delay.iter_mut().flatten().for_each(DelayLine::clear);
        self.listen.reset();
        self.ahead.clear();
    }

    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let ch = self.ch.min(io.len());
        let silent = is_silent(io, frames, ch);
        if silent && self.at_rest() {
            // Silence stays silent, but the gain still recovers for the sound after it.
            self.recover(frames_in(io, frames, ch));
            return;
        }
        self.render(io, frames);
        self.quiet = if silent { self.quiet.saturating_add(frames_in(io, frames, ch)) } else { 0 };
    }

    fn latency(&self) -> usize {
        self.lookahead
    }

    fn latency_params(&self) -> &'static [&'static str] {
        &["lookahead"]
    }

    fn gain_reduction_db(&self) -> f32 {
        self.gr_meter
    }
}

// ---------------------------------------------------------------------------------------------

static GATE_PARAMS: [ParamInfo; 14] = [
    lin("threshold", "Threshold", -80.0, 0.0, -40.0, Unit::Db),
    log("ratio", "Ratio", 1.0, 100.0, 100.0, Unit::Ratio),
    lin("range", "Range", 0.0, 80.0, 80.0, Unit::Db),
    log("attack", "Attack", 0.01, 100.0, 0.5, Unit::Ms),
    lin("hold", "Hold", 0.0, 2000.0, 50.0, Unit::Ms),
    log("release", "Release", 1.0, 4000.0, 100.0, Unit::Ms),
    toggle("lookahead", "Look-ahead", false),
    toggle("sc_hf_on", "SC HF", false),
    choice("sc_hf_type", "SC HF Type", &["Cut", "Band"], 0),
    log("sc_hf_freq", "SC HF Freq", 20.0, 20000.0, 8000.0, Unit::Hz),
    toggle("sc_lf_on", "SC LF", false),
    choice("sc_lf_type", "SC LF Type", &["Cut", "Band"], 0),
    log("sc_lf_freq", "SC LF Freq", 20.0, 20000.0, 100.0, Unit::Hz),
    toggle("sc_listen", "SC Listen", false),
];

const GATE_LOOKAHEAD_MS: f32 = 5.0;
const LOOKAHEAD: usize = 6;
const HF_ON: usize = 7;
const HF_TYPE: usize = 8;
const HF_FREQ: usize = 9;
const LF_ON: usize = 10;
const LF_TYPE: usize = 11;
const LF_FREQ: usize = 12;
const SC_LISTEN: usize = 13;
/// Width of a side-chain filter of the gate set to Band.
const KEY_BAND_Q: f32 = 1.0;
/// How long a side-chain filter takes to a new frequency, and how many samples it keeps its shape on the way.
const KEY_GLIDE_MS: f32 = 20.0;
const KEY_GLIDE_STEP: usize = 16;

pub static GATE_INFO: PluginInfo = PluginInfo {
    id: "expander_gate",
    name: "Expander/Gate",
    short_name: "Gate",
    category: Category::Dynamics,
    params: &GATE_PARAMS,
    is_instrument: false,
    audiosuite: true,
};

/// How much of a level under its threshold the [`ExpanderGate`] takes away, dB.
#[inline]
fn expand_gr(level_db: f32, threshold: f32, ratio: f32, range: f32) -> f32 {
    if level_db < threshold { ((threshold - level_db) * (ratio - 1.0)).min(range) } else { 0.0 }
}

/// The level, dB, at which a steady sound of `level_db` leaves the [`ExpanderGate`]. `value` gives the plugin's
/// parameters by id.
pub fn gated_level_db(level_db: f32, value: impl Fn(&str) -> f32) -> f32 {
    level_db - expand_gr(level_db, value("threshold"), value("ratio"), value("range"))
}

/// One side-chain filter of the compressor or the gate: off, a cut, or only the band around its frequency. A change of
/// way is faded and the frequency glides, so it can be listened to: a filter set to a far lower frequency
/// in one step rings many times louder than the sound.
struct KeyFilter {
    cut: FilterType,
    /// The width of the band.
    q: f32,
    sr: f32,
    /// The frequency it is set to, and its logarithm on the way there.
    to: f32,
    freq: Smoother,
    /// Samples until the filters follow the glide again.
    keep: usize,
    /// On the way to a frequency.
    gliding: bool,
    /// As long as it is off or a cut and stays at or below this frequency, a change counts at once.
    at_once_to: f32,
    /// Nothing played yet: the next frequency counts at once.
    fresh: bool,
    /// 0 is off, 1 the cut, 2 the band.
    way: Switch,
    /// The cut and the band of every channel.
    filters: Vec<[Biquad; 2]>,
}

impl KeyFilter {
    fn new(cut: FilterType, q: f32) -> Self {
        Self {
            cut,
            q,
            sr: 48_000.0,
            to: 1.0,
            freq: Smoother::new(0.0),
            keep: 0,
            gliding: false,
            at_once_to: 0.0,
            fresh: true,
            way: Switch::new(),
            filters: Vec::new(),
        }
    }

    fn prepare(&mut self, sr: f32, ch: usize) {
        self.sr = sr;
        self.way.prepare(sr);
        self.freq.set_time(KEY_GLIDE_MS, sr);
        self.filters = vec![[Biquad::default(); 2]; ch];
    }

    fn set(&mut self, freq: f32) {
        self.to = freq;
        self.freq.set(freq.ln());
    }

    fn design(&mut self) {
        // As an old cut it is the setting itself, without the rounding of the logarithm.
        let there = !self.freq.settling() && self.to <= self.at_once_to;
        let freq = if there { self.to } else { self.freq.value().exp() };
        let cut = Coeffs::design(self.cut, freq, std::f32::consts::FRAC_1_SQRT_2, 0.0, self.sr);
        let band = Coeffs::design(FilterType::BandPass, freq, self.q, 0.0, self.sr);
        for [a, b] in &mut self.filters {
            a.coeffs = cut;
            b.coeffs = band;
        }
    }

    fn reset(&mut self) {
        self.way.reset();
        self.fresh = true;
        self.filters.iter_mut().flatten().for_each(Biquad::reset);
    }

    /// Whether silence leaves silence in it and no setting is on its way.
    fn at_rest(&self, wanted: usize) -> bool {
        let still = || !self.freq.settling() && self.filters.iter().filter_map(|f| f.get(self.way.to - 1)).all(Biquad::at_rest);
        !self.fresh && !self.way.fading() && self.way.to == wanted && (wanted == 0 || still())
    }

    /// Follows the setting for the next sample of all channels.
    #[inline]
    fn follow(&mut self, wanted: usize) {
        let at_once = !self.way.fading() && self.way.to.max(wanted) <= 1 && self.to <= self.at_once_to;
        if at_once && wanted != self.way.to {
            self.way.reset();
        }
        if at_once && !self.gliding && self.freq.settling() && self.freq.value() <= self.at_once_to.ln() {
            self.freq.snap();
            self.design();
        }
        if std::mem::take(&mut self.fresh) || (!self.way.fading() && self.way.to == 0 && self.freq.settling()) {
            // Unheard, it goes there at once.
            self.freq.snap();
            self.design();
            self.keep = 0;
            self.gliding = false;
        } else if self.freq.settling() {
            if self.keep == 0 {
                self.keep = KEY_GLIDE_STEP;
                if self.freq.is_still_for(KEY_GLIDE_STEP) {
                    self.freq.snap();
                } else {
                    self.freq.advance(KEY_GLIDE_STEP);
                }
                self.gliding = self.freq.settling();
                self.design();
            }
            self.keep -= 1;
        }
        if self.way.follow(wanted) && self.way.to > 0 {
            let entered = self.way.to - 1;
            self.filters.iter_mut().filter_map(|f| f.get_mut(entered)).for_each(Biquad::reset);
        }
    }

    #[inline]
    fn next(&mut self, c: usize, x: f32) -> f32 {
        let way = self.way;
        if !way.fading() && way.to == 0 {
            return x;
        }
        let mut play = |way: usize| match way.checked_sub(1) {
            Some(i) => self.filters.get_mut(c).and_then(|f| f.get_mut(i)).map_or(0.0, |f| f.process_sample(x)),
            None => x,
        };
        if way.fading() { way.mix(play(way.from), play(way.to)) } else { play(way.to) }
    }
}

/// The way a side-chain filter is set to, its switch and its kind being parameters `on` and `kind`: see [`KeyFilter::way`].
fn key_way(p: &Params, on: usize, kind: usize) -> usize {
    if p.on(on) { 1 + p.choice(kind).min(1) } else { 0 }
}

/// Downward expander / gate with hold, look-ahead and a filtered side-chain.
pub struct ExpanderGate {
    p: Params,
    sr: f32,
    ch: usize,
    hf: KeyFilter,
    lf: KeyFilter,
    /// The sound, and what the gate listens to, on their way through the look-ahead.
    delay: Vec<[DelayLine; 2]>,
    /// The look-ahead when it is on, in samples.
    look: usize,
    ahead: Switch,
    /// Whether Listen is on, faded.
    listen: Switch,
    env: f32,
    env_rel: f32,
    gr: f32,
    att: f32,
    rel: f32,
    hold: usize,
    hold_left: usize,
    gr_meter: f32,
    least_meter: f32,
}

impl Default for ExpanderGate {
    fn default() -> Self {
        Self::new()
    }
}

impl ExpanderGate {
    pub fn new() -> Self {
        let mut g = Self {
            p: Params::new(&GATE_PARAMS),
            sr: 48_000.0,
            ch: 0,
            hf: KeyFilter::new(FilterType::LowPass, KEY_BAND_Q),
            lf: KeyFilter::new(FilterType::HighPass, KEY_BAND_Q),
            delay: Vec::new(),
            look: 0,
            ahead: Switch::new(),
            listen: Switch::new(),
            env: 0.0,
            env_rel: 0.0,
            gr: 0.0,
            att: 0.0,
            rel: 0.0,
            hold: 0,
            hold_left: 0,
            gr_meter: 0.0,
            least_meter: 0.0,
        };
        g.update();
        g
    }

    fn update(&mut self) {
        self.att = time_coef(self.p.v(3), self.sr);
        self.rel = time_coef(self.p.v(5), self.sr);
        // With look-ahead the sound is late: held that much longer, the gate shuts where it would without.
        self.hold = ms_to_samples(self.p.v(4), self.sr) as usize + if self.p.on(LOOKAHEAD) { self.look } else { 0 };
        self.env_rel = time_coef(5.0, self.sr);
        self.hf.set(self.p.v(HF_FREQ));
        self.lf.set(self.p.v(LF_FREQ));
    }

    /// Returns the gain reduction (dB ≥ 0) for one frame given the linked peak level.
    #[inline]
    pub(crate) fn tick(&mut self, level: f32) -> f32 {
        let level = if level.is_finite() { level } else { 0.0 };
        self.env = level.max(self.env * self.env_rel);
        let ldb = gain_to_db(self.env);
        let thr = self.p.v(0);
        let mut target = expand_gr(ldb, thr, self.p.v(1), self.p.v(2));
        if target <= 0.0 {
            self.hold_left = self.hold;
        } else if target > self.gr && self.hold_left > 0 {
            self.hold_left -= 1;
            target = self.gr;
        }
        // Opening (less reduction) uses attack, closing uses release.
        let c = if target < self.gr { self.att } else { self.rel };
        self.gr = target + (self.gr - target) * c;
        if !self.gr.is_finite() {
            self.gr = 0.0;
        }
        self.gr
    }
}

impl Plugin for ExpanderGate {
    param_plumbing!(GATE_INFO);

    fn prepare(&mut self, sample_rate: f32, _max_block: usize, channels: usize) {
        self.sr = sane_sr(sample_rate);
        self.ch = sane_channels(channels);
        self.hf.prepare(self.sr, self.ch);
        self.lf.prepare(self.sr, self.ch);
        self.look = ms_to_samples(GATE_LOOKAHEAD_MS, self.sr).round() as usize;
        self.delay = (0..self.ch)
            .map(|_| {
                let mut lines = [DelayLine::default(), DelayLine::default()];
                lines.iter_mut().for_each(|d| d.allocate(self.look + 2));
                lines
            })
            .collect();
        self.ahead.prepare(self.sr);
        self.listen.prepare(self.sr);
        self.update();
        self.reset();
    }

    fn reset(&mut self) {
        self.env = 0.0;
        self.gr = 0.0;
        self.hold_left = 0;
        self.gr_meter = 0.0;
        self.least_meter = 0.0;
        self.resume();
    }

    /// It keeps its gain, and drops the sound it holds.
    fn resume(&mut self) {
        self.hf.reset();
        self.lf.reset();
        self.delay.iter_mut().flatten().for_each(DelayLine::clear);
        self.ahead.reset();
        self.listen.reset();
    }

    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let ch = self.ch.min(io.len());
        let frames = frames_in(io, frames, ch);
        let (hf, lf) = (key_way(&self.p, HF_ON, HF_TYPE), key_way(&self.p, LF_ON, LF_TYPE));
        let (ahead, listen) = (usize::from(self.p.on(LOOKAHEAD)), usize::from(self.p.on(SC_LISTEN)));
        let look = self.look;
        let (mut max_gr, mut least_gr) = (0.0f32, f32::INFINITY);
        for n in 0..frames {
            self.hf.follow(hf);
            self.lf.follow(lf);
            self.ahead.follow(ahead);
            self.listen.follow(listen);
            let mut level = 0.0f32;
            for (c, b) in io.iter().take(ch).enumerate() {
                let Some(x) = b.get(n) else { continue };
                let key = self.lf.next(c, self.hf.next(c, *x));
                level = level.max(key.abs());
                if let Some([sound, heard]) = self.delay.get_mut(c) {
                    sound.push(*x);
                    heard.push(key);
                }
            }
            let gr = self.tick(level);
            max_gr = max_gr.max(gr);
            least_gr = least_gr.min(gr);
            let g = db_to_gain(-gr);
            let (ahead, listen) = (self.ahead, self.listen);
            for (b, [sound, heard]) in io.iter_mut().zip(&self.delay).take(ch) {
                let Some(x) = b.get_mut(n) else { continue };
                // Look-ahead delays what Listen plays too, so it stays in time with the other tracks.
                let late = |line: &DelayLine| {
                    let at = |on: usize| line.tap(1 + on * look);
                    if ahead.fading() { ahead.mix(at(ahead.from), at(ahead.to)) } else { at(ahead.to) }
                };
                let pick = |on: usize| if on == 1 { late(heard) } else { late(sound) * g };
                *x = if listen.fading() { listen.mix(pick(listen.from), pick(listen.to)) } else { pick(listen.to) };
            }
        }
        self.gr_meter = max_gr;
        self.least_meter = least_gr.min(max_gr);
    }

    fn latency(&self) -> usize {
        if self.p.on(LOOKAHEAD) { self.look } else { 0 }
    }

    fn latency_params(&self) -> &'static [&'static str] {
        &["lookahead"]
    }

    fn gain_reduction_db(&self) -> f32 {
        self.gr_meter
    }

    fn least_gain_reduction_db(&self) -> f32 {
        self.least_meter
    }
}

// ---------------------------------------------------------------------------------------------

static DEESS_PARAMS: [ParamInfo; 5] = [
    log("freq", "Freq", 2000.0, 16000.0, 6000.0, Unit::Hz),
    lin("range", "Range", 0.0, 40.0, 10.0, Unit::Db),
    lin("threshold", "Threshold", -60.0, 0.0, -30.0, Unit::Db),
    toggle("listen", "Listen", false),
    toggle("hf_only", "HF Only", true),
];

pub static DEESS_INFO: PluginInfo = PluginInfo {
    id: "de_esser",
    name: "De-Esser",
    short_name: "DeEss",
    category: Category::Dynamics,
    params: &DEESS_PARAMS,
    is_instrument: false,
    audiosuite: true,
};

/// Samples between two looks at the de-esser's level.
const DEESS_CHUNK: usize = 16;

/// What the [`DeEsser`] does to the frequency `hz` while it takes off `gr` dB, at the sample rate `sr`. `value` gives the
/// plugin's parameters by id.
pub fn de_essed_db(hz: f32, gr: f32, sr: f32, value: impl Fn(&str) -> f32) -> f32 {
    if value("hf_only") >= 0.5 { deess_shelf(value("freq"), gr, sr).magnitude_db(hz, sr) } else { -gr }
}

/// The filter that takes `gr` dB off the highs in the [`DeEsser`].
fn deess_shelf(freq: f32, gr: f32, sr: f32) -> Coeffs {
    if gr < 0.01 { Coeffs::IDENTITY } else { Coeffs::design(FilterType::HighShelf, freq * 0.8, 0.8, -gr, sr) }
}

/// Dynamic-EQ de-esser: a high-pass sidechain detects sibilance and a high shelf at `freq`
/// dips by up to `range` dB while it exceeds the threshold. With HF Only off the whole sound dips
/// instead. At rest the shelf is flat, so the signal passes untouched.
pub struct DeEsser {
    p: Params,
    sr: f32,
    hp: Vec<Biquad>,
    shelf: Vec<Biquad>,
    env: f32,
    att: f32,
    rel: f32,
    shelf_gr: f32,
    gr_meter: f32,
    /// Whether Listen is on, faded.
    listen: Switch,
    /// What Listen plays, one chunk per channel.
    heard: Vec<[f32; DEESS_CHUNK]>,
    /// Whether only the highs are turned down, faded.
    hf_only: Switch,
    /// The chunk as it came in, one per channel, and the gain it left the last one with: for HF Only off.
    dry: Vec<[f32; DEESS_CHUNK]>,
    gain: f32,
    /// The last block was silent and left nothing ringing in the filters.
    quiet: bool,
}

impl Default for DeEsser {
    fn default() -> Self {
        Self::new()
    }
}

impl DeEsser {
    pub fn new() -> Self {
        let mut d = Self {
            p: Params::new(&DEESS_PARAMS),
            sr: 48_000.0,
            hp: Vec::new(),
            shelf: Vec::new(),
            env: 0.0,
            att: 0.0,
            rel: 0.0,
            shelf_gr: 0.0,
            gr_meter: 0.0,
            listen: Switch::new(),
            heard: Vec::new(),
            hf_only: Switch::new(),
            dry: Vec::new(),
            gain: 1.0,
            quiet: false,
        };
        d.update();
        d
    }

    fn update(&mut self) {
        self.att = time_coef(0.5, self.sr);
        self.rel = time_coef(60.0, self.sr);
        let f = self.p.v(0);
        let sr = self.sr;
        for b in &mut self.hp {
            b.set(FilterType::HighPass, f, std::f32::consts::FRAC_1_SQRT_2, 0.0, sr);
        }
        self.set_shelf(self.shelf_gr);
    }

    fn set_shelf(&mut self, gr: f32) {
        self.shelf_gr = gr;
        let c = deess_shelf(self.p.v(0), gr, self.sr);
        for b in &mut self.shelf {
            b.coeffs = c;
        }
    }

    /// Whether nothing rings, the shelf is flat and stays so, and both switches have come to where they are set.
    fn at_rest(&self) -> bool {
        let set = |switch: &Switch, param: usize| switch.fade_left(usize::from(self.p.on(param))) == 0;
        self.quiet && self.shelf_gr == 0.0 && self.gain == 1.0 && gain_to_db(self.env) <= self.p.v(2) && set(&self.listen, 3) && set(&self.hf_only, 4)
    }

    fn render(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let ch = self.hp.len().min(io.len());
        let frames = frames_in(io, frames, ch);
        let (thr, range, listen) = (self.p.v(2), self.p.v(1), usize::from(self.p.on(3)));
        let hf_only = usize::from(self.p.on(4));
        let mut max_gr = 0.0f32;
        let mut n = 0;
        while n < frames {
            let len = DEESS_CHUNK.min(frames - n);
            for i in 0..len {
                let mut level = 0.0f32;
                for c in 0..ch {
                    let (Some(b), Some(f), Some(heard), Some(dry)) = (io.get(c), self.hp.get_mut(c), self.heard.get_mut(c), self.dry.get_mut(c))
                    else {
                        continue;
                    };
                    let (Some(x), Some(heard), Some(dry)) = (b.get(n + i), heard.get_mut(i), dry.get_mut(i)) else { continue };
                    *dry = *x;
                    let h = f.process_sample(*x);
                    level = level.max(h.abs());
                    *heard = h;
                }
                self.env = ballistic(self.env, level, self.att, self.rel);
                if !self.env.is_finite() {
                    self.env = 0.0;
                }
            }
            let gr = (gain_to_db(self.env) - thr).clamp(0.0, range);
            max_gr = max_gr.max(gr);
            if (gr - self.shelf_gr).abs() > 0.05 || (gr == 0.0 && self.shelf_gr != 0.0) {
                self.set_shelf(gr);
            }
            // While Listen is on or HF Only off, the shelf runs unheard, so it is ready when it is needed.
            for (b, f) in io.iter_mut().zip(self.shelf.iter_mut()).take(ch) {
                if let Some(seg) = b.get_mut(n..n + len) {
                    f.process_block(seg);
                }
            }
            // The whole sound's gain moves in a straight line over the chunk.
            let (from, to) = (self.gain, db_to_gain(-gr));
            self.gain = to;
            for i in 0..len {
                self.listen.follow(listen);
                self.hf_only.follow(hf_only);
                let (switch, highs) = (self.listen, self.hf_only);
                let g = from + (to - from) * (i + 1) as f32 / len as f32;
                for ((b, heard), dry) in io.iter_mut().zip(&self.heard).zip(&self.dry).take(ch) {
                    let (Some(x), Some(h), Some(dry)) = (b.get_mut(n + i), heard.get(i), dry.get(i)) else { continue };
                    let turned = |on: usize| if on == 1 { *x } else { dry * g };
                    let turned = if highs.fading() { highs.mix(turned(highs.from), turned(highs.to)) } else { turned(highs.to) };
                    let pick = |on: usize| if on == 1 { *h } else { turned };
                    *x = if switch.fading() { switch.mix(pick(switch.from), pick(switch.to)) } else { pick(switch.to) };
                }
            }
            n += len;
        }
        self.gr_meter = max_gr;
    }
}

impl Plugin for DeEsser {
    param_plumbing!(DEESS_INFO);

    fn prepare(&mut self, sample_rate: f32, _max_block: usize, channels: usize) {
        self.sr = sane_sr(sample_rate);
        let ch = sane_channels(channels);
        self.hp = vec![Biquad::default(); ch];
        self.shelf = vec![Biquad::default(); ch];
        self.heard = vec![[0.0; DEESS_CHUNK]; ch];
        self.dry = vec![[0.0; DEESS_CHUNK]; ch];
        self.listen.prepare(self.sr);
        self.hf_only.prepare(self.sr);
        self.update();
        self.reset();
    }

    fn reset(&mut self) {
        self.hp.iter_mut().for_each(Biquad::reset);
        self.shelf.iter_mut().for_each(Biquad::reset);
        self.env = 0.0;
        self.gr_meter = 0.0;
        self.listen.reset();
        self.hf_only.reset();
        self.gain = 1.0;
        self.quiet = false;
        self.set_shelf(0.0);
    }

    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let ch = self.hp.len().min(io.len());
        let silent = is_silent(io, frames, ch);
        if silent && self.at_rest() {
            for _ in 0..frames_in(io, frames, ch) {
                self.env = ballistic(self.env, 0.0, self.att, self.rel);
            }
            // Far below any threshold.
            if self.env < 1.0e-20 {
                self.env = 0.0;
            }
            self.gr_meter = 0.0;
            return;
        }
        self.render(io, frames);
        self.quiet = silent && self.hp.iter().chain(&self.shelf).all(Biquad::at_rest);
    }

    fn gain_reduction_db(&self) -> f32 {
        self.gr_meter
    }
}

// ---------------------------------------------------------------------------------------------

static MAX_PARAMS: [ParamInfo; 4] = [
    lin("threshold", "Threshold", -30.0, 0.0, 0.0, Unit::Db),
    lin("ceiling", "Ceiling", -30.0, 0.0, -0.3, Unit::Db),
    log("release", "Release", 1.0, 1000.0, 50.0, Unit::Ms),
    toggle("true_peak", "True Peak", false),
];

pub static MAX_INFO: PluginInfo = PluginInfo {
    id: "maximizer",
    name: "Maximizer",
    short_name: "Max",
    category: Category::Dynamics,
    params: &MAX_PARAMS,
    is_instrument: false,
    audiosuite: true,
};

const MAX_LOOKAHEAD_MS: f32 = 1.5;
/// Samples each point between two samples is worked out from, half of them on each side of it.
/// Fewer at a low sample rate, where at most half the lookahead is used for them.
const PEAK_TAPS: usize = 32;
/// Points worked out between two samples. With the samples themselves that is 8× oversampling,
/// which reads a 20 kHz tone at 48 kHz at most 0.12 dB low.
const PEAK_POINTS: usize = 7;

/// Finds how high a signal goes between its samples, for the limiter's `true_peak`.
struct PeakFinder {
    points: [[f32; PEAK_TAPS]; PEAK_POINTS],
    /// How many samples of each row of `points` are used.
    taps: usize,
}

impl PeakFinder {
    /// For a lookahead of `la` samples, of which it takes at most half, so that at least half is left
    /// for the gain to come down in.
    fn new(la: usize) -> Self {
        let half = (PEAK_TAPS / 2).min(la / 4);
        let (count, half) = (2 * half, half as f64);
        let mut points = [[0.0f32; PEAK_TAPS]; PEAK_POINTS];
        for (k, taps) in points.iter_mut().enumerate() {
            let between = (k + 1) as f64 / (PEAK_POINTS + 1) as f64;
            // A sinc around the point under a Kaiser window, scaled to pass a constant unchanged. The
            // window is a steep one: a gentler one reads the highest frequencies low.
            let weight = |i: usize| {
                let from = half - i as f64 - between;
                let d = std::f64::consts::PI * from;
                d.sin() / d * crate::offline::bessel_i0(3.0 * (1.0 - (from / half).powi(2)).max(0.0).sqrt())
            };
            let sum: f64 = (0..count).map(weight).sum();
            for (i, t) in taps.iter_mut().enumerate().take(count) {
                *t = (weight(i) / sum) as f32;
            }
        }
        Self { points, taps: count }
    }

    /// The highest point between the two samples in the middle of the last `taps` in `d`.
    fn peak(&self, d: &DelayLine) -> f32 {
        let last: [f32; PEAK_TAPS] = std::array::from_fn(|i| if i < self.taps { d.tap(i + 1) } else { 0.0 });
        self.points.iter().map(|taps| taps.iter().zip(&last).map(|(t, x)| t * x).sum::<f32>().abs()).fold(0.0, f32::max)
    }
}

/// Lookahead brickwall limiter: the input is driven by `-threshold` dB and never exceeds the
/// ceiling. Gain is a min-hold over the lookahead window followed by an equal-length moving
/// average, which ramps the gain down before each peak reaches the output.
///
/// With `true_peak` on, it also turns down for the peaks between the samples, as a converter or a
/// lossy encoder makes them. Those are estimates, so there the ceiling is no absolute guarantee:
/// sound close to half the sample rate can still go over it. Such a peak is known only half of the
/// samples it is worked out from (up to [`PEAK_TAPS`] / 2) later, so the average is shorter: the gain
/// is down in time without more latency, and stays down over every sample the peak was worked out from. Switched during playback,
/// the gain goes over from one average to the other. Switched on, this is for the sound that comes in
/// from then on: what is already waiting may only have its samples held. Switched off, the change waits
/// until the sound that came in before is out ([`Self::due`]).
pub struct Maximizer {
    p: Params,
    sr: f32,
    la: usize,
    /// Length of the moving average for `true_peak`: the newest `avg` gains in `smooth`, which holds `la`.
    avg: usize,
    /// How far the gain has gone over from the average of all of `smooth` (0) to the shorter one (1).
    short: f32,
    finder: PeakFinder,
    true_peak: bool,
    /// Samples until the last sound that came in with `true_peak` on is out.
    due: usize,
    delay: Vec<DelayLine>,
    win: Vec<(u64, f32)>,
    win_head: usize,
    win_len: usize,
    clock: u64,
    smooth: Vec<f32>,
    /// The gain each of the last `la` samples asked for, in step with `smooth`.
    asked: Vec<f32>,
    idx: usize,
    /// The sums of all of `smooth`, and of its newest `avg`.
    sum: f64,
    short_sum: f64,
    held: f32,
    rel: f32,
    drive: Smoother,
    ceiling: Smoother,
    gr_meter: f32,
}

impl Default for Maximizer {
    fn default() -> Self {
        Self::new()
    }
}

impl Maximizer {
    pub fn new() -> Self {
        let mut m = Self {
            p: Params::new(&MAX_PARAMS),
            sr: 48_000.0,
            la: 1,
            avg: 1,
            short: 0.0,
            finder: PeakFinder::new(1),
            true_peak: false,
            due: 0,
            delay: Vec::new(),
            win: vec![(0, 1.0)],
            win_head: 0,
            win_len: 0,
            clock: 0,
            smooth: vec![1.0],
            asked: vec![f32::INFINITY],
            idx: 0,
            sum: 1.0,
            short_sum: 1.0,
            held: 1.0,
            rel: 0.0,
            drive: Smoother::new(1.0),
            ceiling: Smoother::new(1.0),
            gr_meter: 0.0,
        };
        m.update();
        m
    }

    fn update(&mut self) {
        self.drive.set(db_to_gain(-self.p.v(0)));
        // The ceiling is a hard guarantee, so it changes immediately.
        let (old, ceiling) = (self.ceiling.value(), db_to_gain(self.p.v(1)));
        self.ceiling.set(ceiling);
        self.ceiling.snap();
        self.rel = time_coef(self.p.v(2), self.sr);
        self.true_peak = self.p.on(3);
        if (self.true_peak || self.due > 0) && ceiling != old && old > 0.0 {
            self.move_ceiling(ceiling / old);
        }
    }

    /// The ceiling is now `by` times what it was. The final clamp keeps the samples already in the
    /// delay below a lower one, but not the signal between them, so their gain follows at once: each gain
    /// in the average comes down to what the samples up to it that are still on their way ask for, so the
    /// gain stays up before a peak and ramps down to it.
    fn move_ceiling(&mut self, by: f32) {
        self.win.iter_mut().for_each(|(_, v)| *v *= by);
        self.asked.iter_mut().for_each(|v| *v *= by);
        if by >= 1.0 {
            // The gains already hold for the lower ceiling there was.
            return;
        }
        let mut need = 1.0f32;
        // The oldest sample has gone out.
        for i in self.idx + 1..self.idx + self.la {
            let i = wrap(i, self.la);
            if let (Some(gain), Some(asked)) = (self.smooth.get_mut(i), self.asked.get(i)) {
                need = need.min(*asked);
                *gain = gain.min(need);
            }
        }
        self.held = self.held.min(need);
        self.sum_up();
    }

    /// Works the two sums out from `smooth`.
    fn sum_up(&mut self) {
        let la = self.smooth.len().max(1);
        let newest = |n: usize| {
            let first = wrap(self.idx + la.saturating_sub(n), la);
            self.smooth.iter().cycle().skip(first).take(n).map(|&v| f64::from(v)).sum()
        };
        (self.sum, self.short_sum) = (newest(la), newest(self.avg));
    }

    fn window_min(&mut self, req: f32, la: usize) -> f32 {
        let cap = self.win.len();
        let t = self.clock;
        self.clock = t.saturating_add(1);
        if cap == 0 {
            return req.min(1.0);
        }
        while self.win_len > 0 && self.win.get(self.win_head).is_some_and(|&(at, _)| at.saturating_add(la as u64) <= t) {
            self.win_head = wrap(self.win_head + 1, cap);
            self.win_len -= 1;
        }
        if !req.is_nan() {
            while self.win_len > 0 && self.win.get(wrap(self.win_head + self.win_len - 1, cap)).is_some_and(|&(_, v)| v >= req) {
                self.win_len -= 1;
            }
            if self.win_len == cap {
                self.win_head = wrap(self.win_head + 1, cap);
                self.win_len -= 1;
            }
            if let Some(slot) = self.win.get_mut(wrap(self.win_head + self.win_len, cap)) {
                *slot = (t, req);
                self.win_len += 1;
            }
        }
        match self.win.get(self.win_head) {
            Some(&(_, v)) if self.win_len > 0 => v.min(1.0),
            _ => 1.0,
        }
    }
}

fn wrap(i: usize, n: usize) -> usize {
    if i < n { i } else { i % n }
}

impl Plugin for Maximizer {
    param_plumbing!(MAX_INFO);

    fn prepare(&mut self, sample_rate: f32, _max_block: usize, channels: usize) {
        self.sr = sane_sr(sample_rate);
        self.la = (ms_to_samples(MAX_LOOKAHEAD_MS, self.sr).round() as usize).max(1);
        self.finder = PeakFinder::new(self.la);
        self.avg = self.la.saturating_sub(self.finder.taps).max(1);
        self.delay = (0..sane_channels(channels))
            .map(|_| {
                let mut d = DelayLine::default();
                d.allocate(self.la.max(PEAK_TAPS) + 2);
                d
            })
            .collect();
        self.win = vec![(0, 1.0); self.la];
        self.smooth = vec![1.0; self.la];
        self.asked = vec![f32::INFINITY; self.la];
        self.drive.set_time(20.0, self.sr);
        self.ceiling.set_time(20.0, self.sr);
        self.update();
        self.reset();
    }

    fn reset(&mut self) {
        self.delay.iter_mut().for_each(DelayLine::clear);
        self.win_head = 0;
        self.win_len = 0;
        self.clock = 0;
        self.smooth.iter_mut().for_each(|v| *v = 1.0);
        self.asked.fill(f32::INFINITY);
        (self.sum, self.short_sum) = (self.la as f64, self.avg as f64);
        self.short = f32::from(u8::from(self.true_peak));
        self.due = 0;
        self.held = 1.0;
        self.idx = 0;
        self.drive.snap();
        self.ceiling.snap();
        self.gr_meter = 0.0;
    }

    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let ch = self.delay.len().min(io.len());
        let frames = frames_in(io, frames, ch);
        let (la, avg) = (self.la.max(1), self.avg.max(1));
        // Switched on, gone over before the first sound that came in after that goes out.
        let over = 1.0 / avg as f32;
        let mut min_gain = 1.0f32;
        for n in 0..frames {
            let drive = self.drive.next();
            let ceil = self.ceiling.next();
            self.due = if self.true_peak { la } else { self.due.saturating_sub(1) };
            let between = self.due > 0;
            let to_short = f32::from(u8::from(between));
            let mut peak = 0.0f32;
            for c in 0..ch {
                let (Some(buf), Some(d)) = (io.get(c), self.delay.get_mut(c)) else { continue };
                let x = buf.get(n).copied().filter(|v| v.is_finite()).unwrap_or(0.0) * drive;
                d.push(x);
                peak = peak.max(x.abs());
                if between {
                    peak = peak.max(self.finder.peak(d));
                }
            }
            // Above 1 for a peak below the ceiling, without end for silence: how far below counts when the
            // ceiling comes down while the peak is on its way (see `move_ceiling`).
            let req = ceil / peak;
            let hold = self.window_min(req, la);
            self.held = if hold < self.held { hold } else { hold + (self.held - hold) * self.rel };
            let leaving_short = self.smooth.get(wrap(self.idx + la - avg, la)).copied().unwrap_or(1.0);
            if let Some(s) = self.smooth.get_mut(self.idx) {
                self.short_sum += f64::from(self.held) - f64::from(leaving_short);
                self.sum += f64::from(self.held) - f64::from(*s);
                *s = self.held;
            }
            if let Some(a) = self.asked.get_mut(self.idx) {
                *a = req;
            }
            self.idx = wrap(self.idx + 1, la);
            if self.idx == 0 {
                // Re-sum once per window to cancel floating-point drift.
                self.sum_up();
            }
            if self.short != to_short {
                self.short = if self.short < to_short { (self.short + over).min(1.0) } else { (self.short - over).max(0.0) };
            }
            let (long, short) = ((self.sum / la as f64) as f32, (self.short_sum / avg as f64) as f32);
            let gone_over = if self.short == 0.0 { long } else { long + (short - long) * self.short };
            let g = gone_over.clamp(0.0, 1.0);
            min_gain = min_gain.min(g);
            for c in 0..ch {
                let (Some(buf), Some(d)) = (io.get_mut(c), self.delay.get(c)) else { continue };
                if let Some(x) = buf.get_mut(n) {
                    *x = (d.tap(la) * g).clamp(-ceil, ceil);
                }
            }
        }
        self.gr_meter = -gain_to_db(min_gain);
    }

    fn latency(&self) -> usize {
        self.la - 1
    }

    fn gain_reduction_db(&self) -> f32 {
        self.gr_meter
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::rest_tests::rests_like_the_full_render;

    /// The curve a window draws is what the compressor does to a sound that holds its level.
    #[test]
    fn the_drawn_curve_is_what_a_steady_level_comes_out_at() {
        for limiter in [0.0, 1.0] {
            for level in [-50.0f32, -21.0, -12.0, -3.0] {
                let mut c = Compressor::new();
                c.prepare(48_000.0, 512, 1);
                assert!(c.set_param("limiter", limiter) && c.set_param("knee", 8.0) && c.set_param("attack", 1.0));
                let mut out = 0.0;
                for _ in 0..200 {
                    let mut io = [vec![db_to_gain(level); 512]];
                    c.process(&mut io, 512);
                    out = gain_to_db(io[0][511]);
                }
                let drawn = compressed_level_db(level, |id| c.param(id).unwrap());
                assert!((out - drawn).abs() < 0.2, "limiter {limiter}, {level} dB: {out} against {drawn}");
            }
        }
    }

    /// Rounding can keep the glide short of its end for good: the filters would then be designed anew all the time.
    #[test]
    fn a_side_chain_filters_glide_ends() {
        for (sr, to) in [(44_100.0, 20.0), (48_000.0, 20.0), (48_000.0, 12_345.0), (192_000.0, 300.0)] {
            let mut f = KeyFilter::new(FilterType::LowPass, KEY_BAND_Q);
            f.prepare(sr, 1);
            f.set(8_000.0);
            f.follow(1);
            f.set(to);
            for _ in 0..sr as usize {
                f.follow(1);
            }
            assert!(!f.freq.settling(), "to {to} Hz at {sr} Hz");
        }
    }

    #[test]
    fn the_gates_drawn_curve_is_what_a_steady_level_comes_out_at() {
        for (range, ratio) in [(80.0, 2.0), (15.0, 4.0)] {
            for level in [-55.0f32, -45.0, -40.5, -12.0] {
                let mut g = ExpanderGate::new();
                g.prepare(48_000.0, 512, 1);
                assert!(g.set_param("range", range) && g.set_param("ratio", ratio) && g.set_param("release", 5.0));
                let mut out = 0.0;
                for _ in 0..200 {
                    let mut io = [vec![db_to_gain(level); 512]];
                    g.process(&mut io, 512);
                    out = gain_to_db(io[0][511]);
                }
                let drawn = gated_level_db(level, |id| g.param(id).unwrap());
                assert!((out - drawn).abs() < 0.2, "range {range}, {level} dB: {out} against {drawn}");
            }
        }
    }

    /// The de-esser's drawn curve at a tone is what it takes off that tone, with the highs alone turned down and with all. A
    /// high shelf bends with the sample rate, so the curve has to know it.
    #[test]
    fn the_de_essers_drawn_curve_is_what_it_takes_off_a_tone() {
        for (hf_only, freq, sr) in [(0.0, 6_000.0, 48_000.0), (1.0, 6_000.0, 48_000.0), (1.0, 16_000.0, 44_100.0), (1.0, 16_000.0, 96_000.0)] {
            for hz in [1000.0f32, 5000.0, 9000.0, 14_000.0] {
                let mut d = DeEsser::new();
                d.prepare(sr, 512, 1);
                assert!(
                    d.set_param("hf_only", hf_only) && d.set_param("freq", freq) && d.set_param("threshold", -60.0) && d.set_param("range", 12.0)
                );
                let tone = |n: usize| 0.5 * (std::f64::consts::TAU * f64::from(hz) * n as f64 / f64::from(sr)).sin() as f32;
                let (mut before, mut after) = (0.0, 0.0);
                for block in 0..200 {
                    let mut io = [(0..512).map(|i| tone(block * 512 + i)).collect::<Vec<f32>>()];
                    let went_in = io[0].clone();
                    d.process(&mut io, 512);
                    if block > 100 {
                        before += went_in.iter().map(|x| x * x).sum::<f32>();
                        after += io[0].iter().map(|x| x * x).sum::<f32>();
                    }
                }
                let taken = 10.0 * (after / before).log10();
                let drawn = de_essed_db(hz, d.gain_reduction_db(), sr, |id| d.param(id).unwrap());
                assert!((taken - drawn).abs() < 0.3, "HF Only {hf_only}, Freq {freq}, {hz} Hz at {sr}: {taken} against {drawn}");
            }
        }
    }

    #[test]
    fn a_compressor_resting_on_silence_does_not_change_the_sound() {
        rests_like_the_full_render(Compressor::new, Compressor::render, Compressor::at_rest);
    }

    #[test]
    fn the_de_esser_rests_on_silence_and_sounds_as_if_it_never_did() {
        rests_like_the_full_render(DeEsser::new, DeEsser::render, DeEsser::at_rest);
    }

    /// A call without samples before the first sound is no silence to rest on: Listen, turned on in the silence after it,
    /// fades in as it does without resting.
    #[test]
    fn a_de_esser_called_without_samples_still_fades_listen_in() {
        let (mut rests, mut full) = (DeEsser::new(), DeEsser::new());
        for p in [&mut rests, &mut full] {
            p.prepare(48_000.0, 256, 1);
        }
        rests.process(&mut [vec![0.0; 256]], 0);
        full.render(&mut [vec![0.0; 256]], 0);
        for block in 0..8 {
            if block == 4 {
                rests.set_param("listen", 1.0);
                full.set_param("listen", 1.0);
            }
            let sound = |n: usize| if block < 5 { 0.0 } else { ((block * 256 + n) as f32 * 0.9).sin() * 0.5 };
            let mut a = [(0..256).map(sound).collect::<Vec<f32>>()];
            let mut b = a.clone();
            rests.process(&mut a, 256);
            full.render(&mut b, 256);
            assert_eq!(a, b, "block {block}");
        }
    }

    /// The window minimum as first written: the last `la` requests in a ring, scanned whole.
    #[test]
    fn window_min_matches_a_scan_of_the_last_requests() {
        let mut x = 0x2545_f491_4f6c_dd1du64;
        let mut next = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        for la in [1usize, 2, 3, 7, 64, 480] {
            let mut m = Maximizer::new();
            m.win = vec![(0, 1.0); la];
            let mut ring = vec![1.0f32; la];
            let mut at = 0;
            for i in 0..6_000 {
                if i == 3_000 {
                    m.reset();
                    ring.iter_mut().for_each(|v| *v = 1.0);
                    at = 0;
                }
                let r = next();
                let req = match r % 16 {
                    0 => f32::NAN,
                    1 => 1.0,
                    2 => 0.25,
                    _ => (r >> 40) as f32 / (1u64 << 24) as f32 * 1.5,
                };
                ring[at] = req;
                at = (at + 1) % la;
                let want = ring.iter().copied().fold(1.0f32, f32::min);
                assert_eq!(m.window_min(req, la).to_bits(), want.to_bits(), "la {la}, sample {i}");
            }
        }
    }
}
