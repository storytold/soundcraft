//! Parametric equalizers: EQ 1-Band and EQ 7-Band (low cut, low shelf, three peaks, high shelf, high cut).

use crate::analog_shape;
use crate::biquad::{Biquad, Coeffs, FilterType, butterworth_qs};
use crate::params::{Params, choice, lin, log, toggle};
use crate::util::{Smoother, frames_in, is_silent, sane_channels, sane_sr};
use crate::view::{ChoiceIs, EqBand, EqView};
use crate::{Category, ParamInfo, Plugin, PluginInfo, Unit, db_to_gain};

const SLOPES: &[&str] = &["6 dB/oct", "12 dB/oct", "18 dB/oct", "24 dB/oct"];
/// What the outer filters of EQ 7-Band can be: a cut with a slope, or a notch with a Q.
const CUT_TYPES: &[&str] = &["Filter", "Notch"];
/// What its lowest and highest band can be.
const SHELF_TYPES: &[&str] = &["Shelf", "Bell"];
/// The highest Q a shelf takes; above it the shelf would ring instead of getting steeper. A higher Q, set for a bell,
/// counts as this one while the band is a shelf.
const SHELF_MAX_Q: f32 = 2.0;

/// The parameters from `invert` on came later: their defaults leave the sound of a session saved without them as it was.
static EQ7_PARAMS: [ParamInfo; 35] = [
    lin("input_gain", "Input", -24.0, 24.0, 0.0, Unit::Db),
    toggle("hpf_on", "Low Cut", false),
    log("hpf_freq", "Low Cut Freq", 10.0, 8000.0, 80.0, Unit::Hz),
    choice("hpf_slope", "Low Cut Slope", SLOPES, 1),
    log("low_shelf_freq", "LF Freq", 20.0, 1000.0, 100.0, Unit::Hz),
    lin("low_shelf_gain", "LF Gain", -24.0, 24.0, 0.0, Unit::Db),
    log("low_shelf_q", "LF Q", 0.1, 10.0, 0.707, Unit::None),
    log("low_mid_freq", "LMF Freq", 20.0, 2000.0, 250.0, Unit::Hz),
    lin("low_mid_gain", "LMF Gain", -24.0, 24.0, 0.0, Unit::Db),
    log("low_mid_q", "LMF Q", 0.1, 10.0, 1.0, Unit::None),
    log("mid_freq", "MF Freq", 100.0, 8000.0, 1000.0, Unit::Hz),
    lin("mid_gain", "MF Gain", -24.0, 24.0, 0.0, Unit::Db),
    log("mid_q", "MF Q", 0.1, 10.0, 1.0, Unit::None),
    log("high_mid_freq", "HMF Freq", 200.0, 20000.0, 4000.0, Unit::Hz),
    lin("high_mid_gain", "HMF Gain", -24.0, 24.0, 0.0, Unit::Db),
    log("high_mid_q", "HMF Q", 0.1, 10.0, 1.0, Unit::None),
    log("high_shelf_freq", "HF Freq", 1000.0, 20000.0, 8000.0, Unit::Hz),
    lin("high_shelf_gain", "HF Gain", -24.0, 24.0, 0.0, Unit::Db),
    log("high_shelf_q", "HF Q", 0.1, 10.0, 0.707, Unit::None),
    toggle("lpf_on", "High Cut", false),
    log("lpf_freq", "High Cut Freq", 120.0, 20000.0, 18000.0, Unit::Hz),
    choice("lpf_slope", "High Cut Slope", SLOPES, 1),
    lin("output_gain", "Output", -24.0, 24.0, 0.0, Unit::Db),
    toggle("invert", "Phase Invert", false),
    choice("hpf_type", "Low Cut Type", CUT_TYPES, 0),
    log("hpf_q", "Low Cut Q", 0.1, 10.0, 1.0, Unit::None),
    choice("lpf_type", "High Cut Type", CUT_TYPES, 0),
    log("lpf_q", "High Cut Q", 0.1, 10.0, 1.0, Unit::None),
    toggle("low_shelf_on", "LF On", true),
    choice("low_shelf_type", "LF Type", SHELF_TYPES, 0),
    toggle("low_mid_on", "LMF On", true),
    toggle("mid_on", "MF On", true),
    toggle("high_mid_on", "HMF On", true),
    toggle("high_shelf_on", "HF On", true),
    choice("high_shelf_type", "HF Type", SHELF_TYPES, 0),
];

pub static EQ7_INFO: PluginInfo = PluginInfo {
    id: "eq_7band",
    name: "EQ 7-Band",
    short_name: "EQ7",
    category: Category::Eq,
    params: &EQ7_PARAMS,
    is_instrument: false,
    audiosuite: true,
};

/// The bands of EQ 7-Band, low to high: each node edits its band's frequency, gain and Q and turns the band on and off;
/// the cuts at the ends move only across, and have a Q only as notches.
static EQ7_BANDS: [EqBand; 7] = [
    EqBand {
        label: "LC",
        freq: "hpf_freq",
        q: Some("hpf_q"),
        q_when: Some(ChoiceIs { param: "hpf_type", any_of: &[1] }),
        on: Some("hpf_on"),
        kind: Some("hpf_type"),
        slope: Some("hpf_slope"),
        ..EqBand::NONE
    },
    EqBand {
        label: "LF",
        freq: "low_shelf_freq",
        gain: Some("low_shelf_gain"),
        q: Some("low_shelf_q"),
        q_most: Some((ChoiceIs { param: "low_shelf_type", any_of: &[0] }, SHELF_MAX_Q)),
        on: Some("low_shelf_on"),
        kind: Some("low_shelf_type"),
        ..EqBand::NONE
    },
    EqBand { label: "LMF", freq: "low_mid_freq", gain: Some("low_mid_gain"), q: Some("low_mid_q"), on: Some("low_mid_on"), ..EqBand::NONE },
    EqBand { label: "MF", freq: "mid_freq", gain: Some("mid_gain"), q: Some("mid_q"), on: Some("mid_on"), ..EqBand::NONE },
    EqBand { label: "HMF", freq: "high_mid_freq", gain: Some("high_mid_gain"), q: Some("high_mid_q"), on: Some("high_mid_on"), ..EqBand::NONE },
    EqBand {
        label: "HF",
        freq: "high_shelf_freq",
        gain: Some("high_shelf_gain"),
        q: Some("high_shelf_q"),
        q_most: Some((ChoiceIs { param: "high_shelf_type", any_of: &[0] }, SHELF_MAX_Q)),
        on: Some("high_shelf_on"),
        kind: Some("high_shelf_type"),
        ..EqBand::NONE
    },
    EqBand {
        label: "HC",
        freq: "lpf_freq",
        q: Some("lpf_q"),
        q_when: Some(ChoiceIs { param: "lpf_type", any_of: &[1] }),
        on: Some("lpf_on"),
        kind: Some("lpf_type"),
        slope: Some("lpf_slope"),
        ..EqBand::NONE
    },
];

/// EQ 7-Band's window: its response with a node per band.
pub static EQ7_VIEW: EqView = EqView { bands: &EQ7_BANDS, response: eq7_response };

const EQ1_TYPES: &[&str] = &["Peak", "Low Shelf", "High Shelf", "High Pass", "Low Pass", "Notch", "Band Pass"];

/// How the filters of EQ 1-Band are made: as in its first version, which a song saved with that one keeps, or with the
/// shape of an analog filter up to 20 kHz (a notch has its plain one) and a slope for the cuts.
const EQ1_SHAPES: &[&str] = &["Original", "Analog"];
/// A notch with a Q is this much narrower than the filter of that Q. Two in a row, as EQ 7-Band has them, are then 3 dB
/// down across frequency / Q.
const NOTCH_Q: f32 = 1.553_774;

/// The parameters from `input_gain` on came later: a session saved without them gets their defaults, which leave its sound
/// as it was. What a new EQ starts with instead is in [`EQ1_START`].
static EQ1_PARAMS: [ParamInfo; 9] = [
    choice("type", "Type", EQ1_TYPES, 0),
    log("freq", "Freq", 20.0, 20000.0, 1000.0, Unit::Hz),
    lin("gain", "Gain", -24.0, 24.0, 0.0, Unit::Db),
    log("q", "Q", 0.1, 10.0, 1.0, Unit::None),
    lin("output_gain", "Output", -24.0, 24.0, 0.0, Unit::Db),
    lin("input_gain", "Input", -24.0, 24.0, 0.0, Unit::Db),
    toggle("invert", "Phase Invert", false),
    choice("slope", "Slope", SLOPES, 1),
    // Automation would only switch between two sounds of one setting.
    ParamInfo { automatable: false, ..choice("shape", "Filter Shape", EQ1_SHAPES, 0) },
];

/// The filters EQ 1-Band runs one after the other at most.
const EQ1_SECTIONS: usize = 2 * 2;

/// What a new EQ 1-Band starts with where that isn't the default.
pub(crate) const EQ1_START: &[(&str, f32)] = &[("shape", 1.0)];

pub static EQ1_INFO: PluginInfo = PluginInfo {
    id: "eq_1band",
    name: "EQ 1-Band",
    short_name: "EQ1",
    category: Category::Eq,
    params: &EQ1_PARAMS,
    is_instrument: false,
    audiosuite: true,
};

/// EQ 1-Band's one band: its gain applies only to the peak and shelf types.
static EQ1_BANDS: [EqBand; 1] = [EqBand {
    label: "Band",
    freq: "freq",
    gain: Some("gain"),
    q: Some("q"),
    gain_when: Some(ChoiceIs { param: "type", any_of: &[0, 1, 2] }),
    slope: Some("slope"),
    slope_for_q: &[ChoiceIs { param: "type", any_of: &[3, 4] }, ChoiceIs { param: "shape", any_of: &[1] }],
    ..EqBand::NONE
}];

/// EQ 1-Band's window: its response with one node.
pub static EQ1_VIEW: EqView = EqView { bands: &EQ1_BANDS, response: eq1_response };

#[inline]
fn val(v: &[f32], i: usize) -> f32 {
    v.get(i).copied().unwrap_or(0.0)
}

/// Writes 1–2 cascaded sections for an HPF/LPF of the given slope index (6/12/18/24 dB/oct).
fn pass_filter(slope: usize, high: bool, freq: f32, sr: f32) -> [Coeffs; 2] {
    let (k1, k2) = if high { (FilterType::HighPass1, FilterType::HighPass) } else { (FilterType::LowPass1, FilterType::LowPass) };
    match slope {
        0 => [Coeffs::design(k1, freq, 0.707, 0.0, sr), Coeffs::IDENTITY],
        2 => [Coeffs::design(k1, freq, 0.707, 0.0, sr), Coeffs::design(k2, freq, 1.0, 0.0, sr)],
        3 => {
            let q = butterworth_qs(4);
            let q0 = q.first().copied().unwrap_or(0.54);
            let q1 = q.get(1).copied().unwrap_or(1.31);
            [Coeffs::design(k2, freq, q0, 0.0, sr), Coeffs::design(k2, freq, q1, 0.0, sr)]
        }
        _ => [Coeffs::design(k2, freq, std::f32::consts::FRAC_1_SQRT_2, 0.0, sr), Coeffs::IDENTITY],
    }
}

const PLAIN_EQ7_SECTIONS: usize = 9;
/// The sections EQ 7-Band runs one after the other at most: four for each cut, two for each band between them.
const EQ7_SECTIONS: usize = 4 + 5 * 2 + 4;

/// What a band of EQ 7-Band does with its settings.
enum Eq7Filter {
    Notch { freq: f32, q: f32 },
    Cut { slope: usize, high: bool, freq: f32 },
    Band { kind: FilterType, freq: f32, q: f32, gain: f32 },
}

/// The filters the settings ask for, low to high: `None` for a band that is off or flat.
fn eq7_filters(v: &[f32]) -> [Option<Eq7Filter>; 7] {
    let cut = |[on, freq, slope, kind, q]: [usize; 5], high| {
        let freq = val(v, freq);
        (val(v, on) >= 0.5).then(|| {
            if val(v, kind) >= 0.5 {
                Eq7Filter::Notch { freq, q: val(v, q) }
            } else {
                Eq7Filter::Cut { slope: val(v, slope).round() as usize, high, freq }
            }
        })
    };
    // Each band's frequency (its gain and Q follow), its switch and, for the outer two, its shelf and its choice.
    let band = |i: usize, on: usize, shelf: Option<(FilterType, usize)>| {
        let (freq, gain, q) = (val(v, i), val(v, i + 1), val(v, i + 2));
        (gain.abs() > 1e-4 && val(v, on) >= 0.5).then(|| match shelf {
            Some((kind, bell)) if val(v, bell) < 0.5 => Eq7Filter::Band { kind, freq, q: q.min(SHELF_MAX_Q), gain },
            _ => Eq7Filter::Band { kind: FilterType::Peak, freq, q, gain },
        })
    };
    [
        cut([1, 2, 3, 24, 25], true),
        band(4, 28, Some((FilterType::LowShelf, 29))),
        band(7, 30, None),
        band(10, 31, None),
        band(13, 32, None),
        band(16, 33, Some((FilterType::HighShelf, 34))),
        cut([19, 20, 21, 26, 27], false),
    ]
}

fn design_eq7(v: &[f32], sr: f32) -> [Coeffs; EQ7_SECTIONS] {
    let mut c = [Coeffs::IDENTITY; EQ7_SECTIONS];
    let mut at = 0;
    for (n, filter) in eq7_filters(v).into_iter().enumerate() {
        let size = if n == 0 || n == 6 { 4 } else { 2 };
        let slots = c.iter_mut().skip(at).take(size);
        at += size;
        match filter {
            None => {}
            Some(Eq7Filter::Notch { freq, q }) => {
                slots.take(2).for_each(|slot| *slot = Coeffs::design(FilterType::Notch, freq, q * NOTCH_Q, 0.0, sr));
            }
            Some(Eq7Filter::Cut { slope, high, freq }) => slots.zip(analog_cut(slope, high, freq, sr)).for_each(|(slot, c)| *slot = c),
            Some(Eq7Filter::Band { kind, freq, q, gain }) => {
                let q = if kind == FilterType::Peak { peak_q(q, gain) } else { q };
                slots.zip(analog_shape::design(kind, freq, q, gain, sr)).for_each(|(slot, c)| *slot = c);
            }
        }
    }
    c
}

/// EQ 7-Band as it was first made, with one plain filter for each band.
fn design_plain_eq7(v: &[f32], sr: f32) -> [Coeffs; PLAIN_EQ7_SECTIONS] {
    let mut c = [Coeffs::IDENTITY; PLAIN_EQ7_SECTIONS];
    let ends = |filter| match filter {
        Some(Eq7Filter::Notch { freq, q }) => [Coeffs::design(FilterType::Notch, freq, q, 0.0, sr), Coeffs::IDENTITY],
        Some(Eq7Filter::Cut { slope, high, freq }) => pass_filter(slope, high, freq, sr),
        _ => [Coeffs::IDENTITY; 2],
    };
    let [low, bands @ .., high] = eq7_filters(v);
    [c[0], c[1]] = ends(low);
    for (slot, band) in c.iter_mut().skip(2).zip(bands) {
        if let Some(Eq7Filter::Band { kind, freq, q, gain }) = band {
            *slot = Coeffs::design(kind, freq, q, gain, sr);
        }
    }
    [c[7], c[8]] = ends(high);
    c
}

/// The filters of the Channel Strip's EQ: a low cut, a low shelf, a bell and a high shelf.
const STRIP_SECTIONS: usize = 4;

/// The Channel Strip's EQ, set by the parameters of EQ 7-Band that the strip has knobs for.
pub(crate) type StripEq = Eq<STRIP_SECTIONS>;

pub(crate) fn strip_eq() -> StripEq {
    Eq::build(&EQ7_INFO, design_strip, &[0, 22], Some(23))
}

fn design_strip(v: &[f32], sr: f32) -> [Coeffs; STRIP_SECTIONS] {
    let [low_cut, low, _, mid, _, high, _] = eq7_filters(v);
    [low_cut, low, mid, high].map(|filter| match filter {
        Some(Eq7Filter::Cut { high, freq, .. }) => {
            let kind = if high { FilterType::HighPass } else { FilterType::LowPass };
            Coeffs::design(kind, freq, std::f32::consts::FRAC_1_SQRT_2, 0.0, sr)
        }
        Some(Eq7Filter::Band { kind: FilterType::Peak, freq, q, gain }) => strip_bell(freq, q, gain, sr),
        Some(Eq7Filter::Band { kind, freq, gain, .. }) => strip_shelf(kind == FilterType::HighShelf, freq, gain, sr),
        _ => Coeffs::IDENTITY,
    })
}

/// Half the angle of a frequency as the filters see it, and its tangent is where they put it.
fn half_angle(freq: f32, sr: f32) -> f64 {
    std::f64::consts::PI * f64::from((freq / sr).clamp(1.0e-6, 0.49))
}

/// A bell that is wide at a small gain and narrows as the gain grows, boost or cut.
fn strip_bell(freq: f32, q: f32, gain_db: f32, sr: f32) -> Coeffs {
    let gain = gain_db.abs();
    let width = (1.0 + half_angle(freq, sr).tan() as f32 / 2.0) * 18.0 / (gain + 3.0);
    // The cookbook's Q is the one halfway up the bell in dB; this one is that of the filter's poles at a boost.
    Coeffs::design(FilterType::Peak, freq, q / width / db_to_gain(gain / 2.0), gain_db, sr)
}

/// A gentle shelf of 6 dB per octave.
fn strip_shelf(high: bool, freq: f32, gain_db: f32, sr: f32) -> Coeffs {
    let k = half_angle(freq, sr).tan();
    let a = 10f64.powf(f64::from(gain_db.abs()) / 20.0);
    let boost = if high { [k + a, k - a] } else { [1.0 + a * k, a * k - 1.0] };
    let flat = [k + 1.0, k - 1.0];
    // A cut undoes the boost.
    let ([b0, b1], [a0, a1]) = if gain_db > 0.0 { (boost, flat) } else { (flat, boost) };
    Coeffs { b0: (b0 / a0) as f32, b1: (b1 / a0) as f32, b2: 0.0, a1: (a1 / a0) as f32, a2: 0.0 }
}

fn design_eq1(v: &[f32], sr: f32) -> [Coeffs; EQ1_SECTIONS] {
    let kind = match val(v, 0).round() as usize {
        1 => FilterType::LowShelf,
        2 => FilterType::HighShelf,
        3 => FilterType::HighPass,
        4 => FilterType::LowPass,
        5 => FilterType::Notch,
        6 => FilterType::BandPass,
        _ => FilterType::Peak,
    };
    let g = val(v, 2);
    let mut c = [Coeffs::IDENTITY; EQ1_SECTIONS];
    if kind == FilterType::Peak && g.abs() < 1e-4 {
        return c;
    }
    if val(v, 8) >= 0.5 {
        return analog_eq1(kind, v, sr);
    }
    c[0] = Coeffs::design(kind, val(v, 1), val(v, 3), g, sr);
    c
}

/// How much of its Q a broad peak keeps at a gain in dB, boost or cut. A stronger one stays broad.
const PEAK_Q_KEPT: [(f32, f32); 9] =
    [(6.0, 1.0), (6.5, 0.896), (7.0, 0.813), (8.0, 0.659), (9.0, 0.628), (10.0, 0.588), (12.0, 0.499), (15.0, 0.406), (18.0, 0.342)];
/// How much of what [`PEAK_Q_KEPT`] takes away a narrow peak gets back at a Q: the highest Q acts as it is set.
const PEAK_Q_BACK: [(f32, f32); 9] =
    [(5.0, 0.0), (6.0, 0.196), (6.5, 0.297), (7.0, 0.383), (8.0, 0.577), (8.5, 0.683), (9.0, 0.770), (9.5, 0.872), (10.0, 1.0)];

/// The two points around `x`, or the last two past the end, and how far along from one to the other it lies.
fn between(points: &[(f32, f32)], x: f32) -> (f32, f32, f32) {
    let mut around = points.windows(2).filter_map(|w| if let [a, b] = w { Some((*a, *b)) } else { None });
    let last = around.clone().next_back();
    let Some(((x0, y0), (x1, y1))) = around.find(|(_, b)| x <= b.0).or(last) else { return (1.0, 1.0, 0.0) };
    (y0, y1, ((x - x0) / (x1 - x0)).max(0.0))
}

/// The Q a peak of this gain gets for the Q it is set to: past 6 dB it widens with the gain, unless it is set narrow.
fn peak_q(q: f32, gain_db: f32) -> f32 {
    let (from, to, t) = between(&PEAK_Q_KEPT, gain_db.abs());
    // Past the last gain it goes on widening at the same rate.
    let kept = from * (to / from).powf(t);
    let (from, to, t) = between(&PEAK_Q_BACK, q);
    let back = (from + (to - from) * t).min(1.0);
    (q * (kept + (1.0 - kept) * back)).max(0.1)
}

/// A high-pass (`high`) or low-pass of the given slope index (6/12/18/24 dB/oct) with the shape of an analog one.
fn analog_cut(slope: usize, high: bool, freq: f32, sr: f32) -> [Coeffs; 4] {
    let (first, second) = if high { (FilterType::HighPass1, FilterType::HighPass) } else { (FilterType::LowPass1, FilterType::LowPass) };
    let one = |kind, q| analog_shape::design(kind, freq, q, 0.0, sr);
    let none = [Coeffs::IDENTITY; 2];
    let [[a, b], [c, d]] = match slope {
        0 => [one(first, 1.0), none],
        2 => [one(first, 1.0), one(second, 1.0)],
        3 => [0.541_196_1, 1.306_563].map(|q| one(second, q)),
        _ => [one(second, std::f32::consts::FRAC_1_SQRT_2), none],
    };
    [a, b, c, d]
}

/// EQ 1-Band's filter of this kind with the shape of an analog one.
fn analog_eq1(kind: FilterType, v: &[f32], sr: f32) -> [Coeffs; EQ1_SECTIONS] {
    let (freq, gain, q) = (val(v, 1), val(v, 2), val(v, 3));
    let none = [Coeffs::IDENTITY; 2];
    let one = |kind, q| analog_shape::design(kind, freq, q, gain, sr);
    let [[a, b], [c, d]] = match kind {
        FilterType::HighPass | FilterType::LowPass => return analog_cut(val(v, 7).round() as usize, kind == FilterType::HighPass, freq, sr),
        FilterType::Notch => [[Coeffs::design(kind, freq, q * NOTCH_Q, 0.0, sr), Coeffs::IDENTITY], none],
        FilterType::LowShelf | FilterType::HighShelf if gain.abs() < 1e-4 => [none; 2],
        FilterType::Peak => [one(kind, peak_q(q, gain)), none],
        _ => [one(kind, q), none],
    };
    [a, b, c, d]
}

/// Frames between two looks at the settings that are on their way.
const CHUNK: usize = 32;

/// Runs the sections one after the other, past those that leave the sound as it is: most bands of an EQ are flat.
fn run_sections<const S: usize>(filt: &mut [Biquad; S], seg: &mut [f32]) {
    if filt.first().is_some_and(Biquad::is_through) {
        // The section would have stopped these.
        seg.iter_mut().filter(|x| !x.is_finite()).for_each(|x| *x = 0.0);
    }
    let mut busy = [Biquad::default(); S];
    let mut count = 0;
    for (b, f) in busy.iter_mut().zip(filt.iter().filter(|f| !f.is_through())) {
        *b = *f;
        count += 1;
    }
    let (busy, _) = busy.split_at_mut(count);
    for x in seg {
        *x = busy.iter_mut().fold(*x, |y, b| b.process_sample(y));
    }
    for (f, b) in filt.iter_mut().filter(|f| !f.is_through()).zip(busy) {
        *f = *b;
    }
}

/// Generic smoothed EQ: `S` cascaded sections designed from the parameter values.
pub struct Eq<const S: usize> {
    info: &'static PluginInfo,
    design: fn(&[f32], f32) -> [Coeffs; S],
    gain_ids: &'static [usize],
    /// The switch that turns the signal upside down.
    invert: Option<usize>,
    p: Params,
    sm: Vec<Smoother>,
    vals: Vec<f32>,
    coeffs: [Coeffs; S],
    filt: Vec<[Biquad; S]>,
    /// The filters as they were before the last switch, heard for `fade` more frames while the new ones come in.
    before: Vec<[Biquad; S]>,
    fade: usize,
    /// A switch was set while a fade was under way: it acts when that fade ends, with one of its own.
    waiting: bool,
    gain: Smoother,
    sr: f32,
}

/// EQ 7-Band.
pub type Eq7 = Eq<EQ7_SECTIONS>;
/// EQ 7-Band with its first filters, as Clip Effects have it: same settings, their own sound.
pub type PlainEq7 = Eq<PLAIN_EQ7_SECTIONS>;
/// EQ 1-Band.
pub type Eq1 = Eq<EQ1_SECTIONS>;

impl Eq7 {
    pub fn new() -> Self {
        Eq::build(&EQ7_INFO, design_eq7, &[0, 22], Some(23))
    }
}

impl PlainEq7 {
    pub fn new() -> Self {
        Eq::build(&EQ7_INFO, design_plain_eq7, &[0, 22], Some(23))
    }
}

impl Default for PlainEq7 {
    fn default() -> Self {
        Self::new()
    }
}

impl Default for Eq7 {
    fn default() -> Self {
        Self::new()
    }
}

impl Eq1 {
    pub fn new() -> Self {
        Eq::build(&EQ1_INFO, design_eq1, &[4, 5], Some(6))
    }
}

impl Default for Eq1 {
    fn default() -> Self {
        Self::new()
    }
}

impl<const S: usize> Eq<S> {
    fn build(info: &'static PluginInfo, design: fn(&[f32], f32) -> [Coeffs; S], gain_ids: &'static [usize], invert: Option<usize>) -> Self {
        let p = Params::new(info.params);
        let sm = info.params.iter().map(|i| Smoother::new(i.default)).collect();
        let vals = info.params.iter().map(|i| i.default).collect();
        let mut eq = Self {
            info,
            design,
            gain_ids,
            invert,
            p,
            sm,
            vals,
            coeffs: [Coeffs::IDENTITY; S],
            filt: Vec::new(),
            before: Vec::new(),
            fade: 0,
            waiting: false,
            gain: Smoother::new(1.0),
            sr: 48_000.0,
        };
        eq.redesign();
        eq
    }

    fn total_gain_db(&self, v: impl Fn(usize) -> f32) -> f32 {
        self.gain_ids.iter().map(|&i| v(i)).sum()
    }

    fn update(&mut self) {
        let (mut snapped, mut switched) = (false, false);
        // Partway through a fade the new filters are heard already, so a step in them would click.
        let fading = self.fade > 0 && self.fade < self.fade_len();
        self.waiting = false;
        for (i, (s, info)) in self.sm.iter_mut().zip(self.info.params).enumerate() {
            // The switches a session could already hold keep the sound they had.
            let fades = matches!(info.unit, Unit::Toggle | Unit::Choice) && self.invert.is_some_and(|first| i > first);
            if fades && fading {
                self.waiting |= self.p.v(i) != s.value();
                continue;
            }
            s.set(self.p.v(i));
            if matches!(info.unit, Unit::Toggle | Unit::Choice) {
                s.snap();
                let changed = self.vals.get(i) != Some(&s.value());
                snapped |= changed;
                switched |= changed && fades;
            }
        }
        // A snapped smoother never settles, so `process` would not redesign for it.
        if snapped {
            if switched && self.fade == 0 {
                // A biquad whose shape changes in one step clicks: the old filters fade out under the new ones.
                // Switches set together (a preset) share the fade the first of them began.
                self.before.copy_from_slice(&self.filt);
                self.fade = self.fade_len();
            }
            self.redesign();
        }
        let g = db_to_gain(self.total_gain_db(|i| self.p.v(i)));
        // An inverted signal is a negative gain, so the switch glides through silence instead of clicking.
        self.gain.set(if self.invert.is_some_and(|i| self.p.on(i)) { -g } else { g });
    }

    fn fade_len(&self) -> usize {
        (self.sr * 0.02) as usize
    }

    fn redesign(&mut self) {
        for (v, s) in self.vals.iter_mut().zip(&self.sm) {
            *v = s.value();
        }
        self.coeffs = (self.design)(&self.vals, self.sr);
        for f in &mut self.filt {
            for (b, c) in f.iter_mut().zip(&self.coeffs) {
                b.coeffs = *c;
            }
        }
    }

    /// Whether nothing rings and no setting is on its way, so silence leaves the EQ as it is.
    fn at_rest(&self) -> bool {
        self.fade == 0
            && !self.waiting
            && self.gain.is_still()
            && self.sm.iter().all(|s| s.is_still_for(CHUNK))
            && self.filt.iter().flatten().all(Biquad::at_rest)
    }

    fn render(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let frames = frames_in(io, frames, self.filt.len());
        let mut pos = 0;
        while pos < frames {
            let n = CHUNK.min(frames - pos);
            if self.sm.iter().any(Smoother::settling) {
                // One that rounding keeps just short of its setting stops moving: the filters are right already.
                let mut moved = false;
                for s in &mut self.sm {
                    let before = s.value();
                    moved |= s.advance(n) != before;
                }
                if moved {
                    self.redesign();
                }
            }
            let mut gains = [0.0f32; CHUNK];
            for g in gains.iter_mut().take(n) {
                *g = self.gain.next();
            }
            let (fade, len) = (self.fade, self.fade_len().max(1) as f32);
            for ((buf, f), before) in io.iter_mut().zip(self.filt.iter_mut()).zip(self.before.iter_mut()) {
                let Some(seg) = buf.get_mut(pos..pos + n) else { continue };
                if fade == 0 {
                    run_sections(f, seg);
                    seg.iter_mut().zip(&gains).for_each(|(x, g)| *x *= g);
                    continue;
                }
                for (i, (x, g)) in seg.iter_mut().zip(&gains).enumerate() {
                    let mut y = *x;
                    for b in f.iter_mut() {
                        y = b.process_sample(y);
                    }
                    let left = fade.saturating_sub(i);
                    if left > 0 {
                        let old = before.iter_mut().fold(*x, |y, b| b.process_sample(y));
                        y += (old - y) * (left as f32 / len);
                    }
                    *x = y * g;
                }
            }
            self.fade = self.fade.saturating_sub(n);
            if self.waiting && self.fade == 0 {
                self.update();
            }
            pos += n;
        }
    }

    /// Magnitude response (dB, including input/output gain) of the current settings.
    pub fn response_db(&self, freqs: &[f32], sample_rate: f32) -> Vec<f32> {
        let coeffs = (self.design)(&(0..self.info.params.len()).map(|i| self.p.v(i)).collect::<Vec<_>>(), sample_rate);
        let g = self.total_gain_db(|i| self.p.v(i));
        freqs.iter().map(|&f| g + coeffs.iter().map(|c| c.magnitude_db(f, sample_rate)).sum::<f32>()).collect()
    }
}

impl<const S: usize> Plugin for Eq<S> {
    fn info(&self) -> &'static PluginInfo {
        self.info
    }

    fn set_param(&mut self, id: &str, value: f32) -> bool {
        if self.p.set(id, value).is_some() {
            self.update();
            true
        } else {
            false
        }
    }

    fn param(&self, id: &str) -> Option<f32> {
        self.p.get(id)
    }

    fn prepare(&mut self, sample_rate: f32, _max_block: usize, channels: usize) {
        self.sr = sane_sr(sample_rate);
        for s in &mut self.sm {
            s.set_time(20.0, self.sr);
        }
        self.gain.set_time(20.0, self.sr);
        self.filt = vec![[Biquad::default(); S]; sane_channels(channels)];
        self.before = self.filt.clone();
        self.fade = 0;
        self.update();
        self.sm.iter_mut().for_each(Smoother::snap);
        self.gain.snap();
        self.redesign();
        self.fade = 0;
    }

    fn reset(&mut self) {
        self.filt.iter_mut().flatten().for_each(Biquad::reset);
        self.fade = 0;
        if self.waiting {
            self.update();
            self.fade = 0;
        }
        self.sm.iter_mut().for_each(Smoother::snap);
        self.gain.snap();
        self.redesign();
    }

    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        // Silence in, nothing left to ring: the buffers hold what it would play.
        if is_silent(io, frames, self.filt.len()) && self.at_rest() {
            self.filt.iter_mut().flatten().for_each(Biquad::reset);
            return;
        }
        self.render(io, frames);
    }
}

fn response_from(
    info: &'static PluginInfo,
    design: &dyn Fn(&[f32], f32) -> Vec<Coeffs>,
    gain_ids: &[usize],
    params: &[(&str, f32)],
    freqs: &[f32],
    sr: f32,
) -> Vec<f32> {
    let mut p = Params::new(info.params);
    for (id, v) in params {
        let _ = p.set(id, *v);
    }
    let vals: Vec<f32> = (0..info.params.len()).map(|i| p.v(i)).collect();
    let coeffs = design(&vals, sr);
    let g: f32 = gain_ids.iter().map(|&i| p.v(i)).sum();
    freqs.iter().map(|&f| g + coeffs.iter().map(|c| c.magnitude_db(f, sr)).sum::<f32>()).collect()
}

/// EQ 7-Band magnitude response in dB at `freqs`, for curve drawing. `params` overrides the
/// defaults by id; unknown ids are ignored.
pub fn eq7_response(params: &[(&str, f32)], freqs: &[f32], sr: f32) -> Vec<f32> {
    response_from(&EQ7_INFO, &|v, sr| design_eq7(v, sr).to_vec(), &[0, 22], params, freqs, sr)
}

/// EQ 1-Band magnitude response in dB at `freqs`.
pub fn eq1_response(params: &[(&str, f32)], freqs: &[f32], sr: f32) -> Vec<f32> {
    response_from(&EQ1_INFO, &|v, sr| design_eq1(v, sr).to_vec(), &[4, 5], params, freqs, sr)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugins::rest_tests::rests_like_the_full_render;
    use crate::util::Rng;

    /// A session saved before `slope` and `shape` has neither: its EQ is the one filter it was, to the last bit.
    #[test]
    fn an_eq_1_band_saved_without_a_shape_keeps_its_sound() {
        let kinds = [
            FilterType::Peak,
            FilterType::LowShelf,
            FilterType::HighShelf,
            FilterType::HighPass,
            FilterType::LowPass,
            FilterType::Notch,
            FilterType::BandPass,
        ];
        let mut rng = Rng::new(7);
        let x: Vec<f32> = (0..4800).map(|_| rng.bipolar() * 0.5).collect();
        for (choice, kind) in kinds.into_iter().enumerate() {
            let mut eq = Eq1::new();
            for (id, v) in [("type", choice as f32), ("freq", 7000.0), ("gain", 9.0), ("q", 3.0)] {
                assert!(eq.set_param(id, v));
            }
            eq.prepare(48_000.0, 512, 1);
            let mut io = [x.clone()];
            eq.process(&mut io, x.len());
            let mut want = x.clone();
            Biquad::design(kind, 7000.0, 3.0, 9.0, 48_000.0).process_block(&mut want);
            assert!(io[0] == want, "{kind:?}");
        }
    }

    #[test]
    fn a_strong_peak_is_wider_than_its_q_and_its_cut_mirrors_it() {
        // An octave below the peak, where a wider one reaches further.
        let side = |shape: f32, gain: f32, q: f32| eq1_response(&[("shape", shape), ("gain", gain), ("q", q)], &[500.0], 48_000.0)[0];
        assert!((side(1.0, 6.0, 1.0) - side(0.0, 6.0, 1.0)).abs() < 0.1, "up to 6 dB the Q is as set");
        assert!(side(1.0, 12.0, 1.0) > side(0.0, 12.0, 1.0) + 1.0);
        assert!((side(1.0, 12.0, 1.0) + side(1.0, -12.0, 1.0)).abs() < 0.01);
        assert!((side(1.0, 12.0, 10.0) - side(0.0, 12.0, 10.0)).abs() < 0.1, "the highest Q stays as narrow");
        assert!(peak_q(2.0, 24.0) < peak_q(2.0, 18.0), "the strongest boost is the widest");
        // Turning either knob never makes the filter jump or turn back.
        for g in 0..240 {
            let g = g as f32 * 0.1;
            assert!((peak_q(1.0, g + 0.1) - peak_q(1.0, g)).abs() < 0.05, "{g} dB");
            assert!((1..100).all(|q| peak_q(q as f32 * 0.1 + 0.1, g) >= peak_q(q as f32 * 0.1, g)), "{g} dB");
        }
    }

    #[test]
    fn eq_7_band_keeps_an_analog_shape_and_its_plain_twin_the_old_one() {
        let at = |params: &[(&str, f32)], f: f32| eq7_response(params, &[f], 48_000.0)[0];
        // Two octaves above a 12 dB per octave cut, next to the end of the scale.
        let cut = [("lpf_on", 1.0), ("lpf_freq", 5000.0)];
        assert!((at(&cut, 20_000.0) + 24.0).abs() < 1.0);
        let strong = [("mid_gain", 12.0)];
        assert!((at(&strong, 500.0) - eq1_response(&[("shape", 1.0), ("gain", 12.0)], &[500.0], 48_000.0)[0]).abs() < 0.01);
        // The lowest cut is where it is set.
        let low = [("hpf_on", 1.0), ("hpf_freq", 10.0)];
        assert!((at(&low, 10.0) + 3.0).abs() < 0.2);

        let mut rng = Rng::new(7);
        let x: Vec<f32> = (0..4800).map(|_| rng.bipolar() * 0.5).collect();
        for (set, kind, [freq, q, gain]) in [
            (&[("mid_freq", 7000.0), ("mid_gain", 12.0), ("mid_q", 3.0)][..], FilterType::Peak, [7000.0, 3.0, 12.0]),
            (&[("high_shelf_gain", 9.0), ("high_shelf_q", 1.0)], FilterType::HighShelf, [8000.0, 1.0, 9.0]),
            (&[("lpf_on", 1.0), ("lpf_freq", 5000.0)], FilterType::LowPass, [5000.0, std::f32::consts::FRAC_1_SQRT_2, 0.0]),
            (&[("hpf_on", 1.0), ("hpf_type", 1.0), ("hpf_freq", 900.0), ("hpf_q", 2.0)], FilterType::Notch, [900.0, 2.0, 0.0]),
        ] {
            let mut eq = PlainEq7::new();
            set.iter().for_each(|&(id, v)| assert!(eq.set_param(id, v)));
            eq.prepare(48_000.0, 512, 1);
            let mut io = [x.clone()];
            eq.process(&mut io, x.len());
            let mut want = x.clone();
            Biquad::design(kind, freq, q, gain, 48_000.0).process_block(&mut want);
            assert!(io[0] == want, "{kind:?}");
        }
    }

    #[test]
    fn the_channel_strips_eq_has_gentle_shelves_and_bells_that_narrow_with_their_gain() {
        let at = |set: &[(&str, f32)], f: f32| {
            let mut eq = strip_eq();
            set.iter().for_each(|&(id, v)| assert!(eq.set_param(id, v)));
            eq.response_db(&[f], 48_000.0)[0]
        };
        for (gain, freq, far, side) in [("low_shelf_gain", "low_shelf_freq", 20.0, 4000.0), ("high_shelf_gain", "high_shelf_freq", 20_000.0, 250.0)] {
            let boost = |f| at(&[(gain, 12.0), (freq, 1000.0)], f);
            assert!((boost(far) - 12.0).abs() < 0.1 && boost(1000.0) > 9.0, "{gain} is past halfway at its frequency");
            assert!((1.0..3.0).contains(&boost(side)), "{gain} still reaches two octaves out");
            assert!((boost(side) + at(&[(gain, -12.0), (freq, 1000.0)], side)).abs() < 0.01, "{gain}: a cut mirrors the boost");
        }
        // How much of its gain a bell has an octave away.
        let reach = |gain: f32| at(&[("mid_gain", gain)], 500.0) / at(&[("mid_gain", gain)], 1000.0);
        let [small, middle, large] = [2.0, 6.0, 18.0].map(reach);
        assert!(small > middle + 0.05 && middle > large + 0.02, "{small} {middle} {large}");
        assert!((reach(12.0) - reach(-12.0)).abs() < 0.001 && (at(&[("mid_gain", -12.0)], 1000.0) + 12.0).abs() < 0.01);
    }

    #[test]
    fn the_notch_of_eq_7_band_is_as_wide_as_its_q_says() {
        for (on, kind, freq, q) in [("hpf_on", "hpf_type", "hpf_freq", "hpf_q"), ("lpf_on", "lpf_type", "lpf_freq", "lpf_q")] {
            for width in [0.5f32, 2.0, 8.0] {
                let set = [(on, 1.0), (kind, 1.0), (freq, 500.0), (q, width)];
                // The edges lie this far from the middle, in octaves as many below as above.
                let side = (0.5 / width).hypot(1.0);
                for edge in [500.0 * (side - 0.5 / width), 500.0 * (side + 0.5 / width)] {
                    let db = eq7_response(&set, &[edge], 48_000.0)[0];
                    assert!((db + 3.0).abs() < 0.1, "{on} Q {width} at {edge} Hz: {db}");
                }
            }
        }
    }

    /// The render as first written: every section for every sample.
    fn every_section<const S: usize>(eq: &mut Eq<S>, io: &mut [Vec<f32>], frames: usize) {
        let frames = frames_in(io, frames, eq.filt.len());
        let mut pos = 0;
        while pos < frames {
            let n = CHUNK.min(frames - pos);
            if eq.sm.iter().any(Smoother::settling) {
                eq.sm.iter_mut().for_each(|s| {
                    s.advance(n);
                });
                eq.redesign();
            }
            let mut gains = [0.0f32; CHUNK];
            for g in gains.iter_mut().take(n) {
                *g = eq.gain.next();
            }
            let (fade, len) = (eq.fade, eq.fade_len().max(1) as f32);
            for ((buf, f), before) in io.iter_mut().zip(eq.filt.iter_mut()).zip(eq.before.iter_mut()) {
                let Some(seg) = buf.get_mut(pos..pos + n) else { continue };
                for (i, (x, g)) in seg.iter_mut().zip(&gains).enumerate() {
                    let mut y = *x;
                    for b in f.iter_mut() {
                        y = b.process_sample(y);
                    }
                    let left = fade.saturating_sub(i);
                    if left > 0 {
                        let old = before.iter_mut().fold(*x, |y, b| b.process_sample(y));
                        y += (old - y) * (left as f32 / len);
                    }
                    *x = y * g;
                }
            }
            eq.fade = eq.fade.saturating_sub(n);
            if eq.waiting && eq.fade == 0 {
                eq.update();
            }
            pos += n;
        }
    }

    fn passing_flat_sections_by_does_not_change_a_sample<const S: usize>(new: fn() -> Eq<S>) {
        let mut rng = Rng::new(7);
        let (mut a, mut b) = (new(), new());
        for eq in [&mut a, &mut b] {
            eq.prepare(48_000.0, 300, 2);
        }
        let params = a.info().params;
        for block in 0..3000usize {
            // Now and then a setting moves, half of the time back to its default: bands go flat and come back.
            if block % 7 == 0 {
                let pick = ((rng.bipolar() + 1.0) * 0.5 * params.len() as f32) as usize;
                if let Some(p) = params.get(pick) {
                    let to = if rng.bipolar() > 0.0 { p.default } else { p.min + (p.max - p.min) * (rng.bipolar() + 1.0) * 0.5 };
                    a.set_param(p.id, to);
                    b.set_param(p.id, to);
                }
            }
            let mut x: Vec<Vec<f32>> = (0..2).map(|_| (0..300).map(|_| rng.bipolar() * 0.5).collect()).collect();
            if block % 50 == 0 {
                x[0][block % 300] = [f32::NAN, f32::INFINITY][block / 50 % 2];
            }
            let mut y = x.clone();
            a.process(&mut x, 300);
            every_section(&mut b, &mut y, 300);
            assert_eq!(x, y, "block {block}");
        }
    }

    #[test]
    fn flat_sections_are_passed_by_without_changing_a_sample() {
        passing_flat_sections_by_does_not_change_a_sample(Eq7::new);
        passing_flat_sections_by_does_not_change_a_sample(PlainEq7::new);
        passing_flat_sections_by_does_not_change_a_sample(Eq1::new);
    }

    #[test]
    fn resting_on_silence_does_not_change_the_sound() {
        rests_like_the_full_render(Eq7::new, Eq::render, Eq::at_rest);
        rests_like_the_full_render(Eq1::new, Eq::render, Eq::at_rest);
    }
}
