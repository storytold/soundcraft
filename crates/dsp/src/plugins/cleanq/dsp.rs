//! The CleanQ engine: a 24-band dynamic parametric EQ.
//!
//! Author @s0lidr0ck. CleanQ is their own work: they wrote it in their own repository and bring it
//! here from there (s0lidr0ck/FreeDAWm at fbe3471, `crates/dsp/src/plugins/fs/cleanq/
//! clean_q_dsp.rs`), under Apache-2.0 OR MIT.
//!
//! - 24 band slots, zero latency (IIR only, no lookahead, no FIR)
//! - 7 types: Bell, Low Shelf, High Shelf, Low Cut, High Cut, Notch, Band Pass
//! - 5 places: Stereo, Left, Right, Mid, Side
//! - 8 slopes: 6, 12, 18, 24, 36, 48, 72, 96 dB/oct (Butterworth cascade, up to 8 biquads a band)
//! - per-band dynamic EQ on Bell and the two shelves: own detector band-pass, threshold and range
//! - solo (hear one band's region), phase invert, output trim, auto-gain compensation
//!
//! The packing: the engine keeps the FreeDAWm version's compact layout of 127 values, five fields packed
//! into each band's `mode` value as a base-N integer and threshold + range into `dyn`. The plugin
//! wrapper packs its unpacked parameters before they get here (`pack_for_dsp` in `cleanq.rs`).
//!
//! Notes on the arithmetic (kept as the FreeDAWm version has it):
//! - Everything runs in `f64`; the knob values are `f32`.
//! - `(v * 1679.0f32 + 0.5f32) as i32`: float maths, then a truncating cast that saturates for
//!   out-of-range values; the wrapper clamps every value into its range first anyway.
//! - `f64::round` rounds half away from zero.
//! - `clamp_t` returns `v` for NaN (both comparisons false), as written.
//! - The outputs back to a view (`auto_gain_db`, `dyn_offset_db`) are plain fields the owning
//!   plugin reads after `process`.

use std::f64::consts::PI;

// ------------------------------------------------------------------ shape
pub const NUM_BANDS: usize = 24;
pub const KEYS_PER_BAND: usize = 5; // mode, freq, gain, q, dyn
pub const NUM_GLOBALS: usize = 7;
pub const NUM_PARAMS: usize = NUM_GLOBALS + NUM_BANDS * KEYS_PER_BAND; // 127
pub const MAX_SECTIONS: usize = 8;

// The packed layout.
pub const P_OUT_GAIN: usize = 0;
pub const P_BYPASS: usize = 1;
pub const P_INVERT: usize = 2;
pub const P_SOLO: usize = 3;
pub const P_AUTO_GAIN: usize = 4;
pub const P_DYN_ATTACK: usize = 5;
pub const P_DYN_RELEASE: usize = 6;
pub const P_FIRST_BAND: usize = NUM_GLOBALS;

// Per-band keys, in packing order.
pub const K_MODE: usize = 0;
pub const K_FREQ: usize = 1;
pub const K_GAIN: usize = 2;
pub const K_Q: usize = 3;
pub const K_DYN: usize = 4;

/// Packed parameter index for one band field.
pub const fn band_param(slot: usize, key: usize) -> usize {
    P_FIRST_BAND + slot * KEYS_PER_BAND + key
}

/// Natural log to dB: `20 / ln(10)`.
pub const LN_TO_DB: f64 = 8.685889638065035;

// ------------------------------------------------------------------ the field tables
pub const TYPE_BELL: i32 = 0;
pub const TYPE_LOW_SHELF: i32 = 1;
pub const TYPE_HIGH_SHELF: i32 = 2;
pub const TYPE_LOW_CUT: i32 = 3;
pub const TYPE_HIGH_CUT: i32 = 4;
pub const TYPE_NOTCH: i32 = 5;
pub const TYPE_BAND_PASS: i32 = 6;
pub const NUM_TYPES: i32 = 7;

pub const PLACE_STEREO: i32 = 0;
pub const PLACE_LEFT: i32 = 1;
pub const PLACE_RIGHT: i32 = 2;
pub const PLACE_MID: i32 = 3;
pub const PLACE_SIDE: i32 = 4;
pub const NUM_PLACES: i32 = 5;

/// Whether a band placed at `place` changes the sound on one channel (`mono`) or two. On one
/// channel the side signal is silent, so a Side band changes nothing there; every other place
/// acts on it (Left and Right as Stereo, see [`CleanQDsp::set_mono`]).
pub fn place_heard(place: i32, mono: bool) -> bool {
    !(mono && place == PLACE_SIDE)
}

pub const ON_FREE: i32 = 0;
pub const ON_BYPASSED: i32 = 1;
pub const ON_ACTIVE: i32 = 2;
pub const NUM_ON_STATES: i32 = 3;

pub const NUM_SLOPES: i32 = 8;

/// `v < lo ? lo : (v > hi ? hi : v)`.
#[inline]
pub(crate) fn clamp_t<T: PartialOrd>(v: T, lo: T, hi: T) -> T {
    if v < lo {
        lo
    } else if v > hi {
        hi
    } else {
        v
    }
}

/// Slope index -> filter order.
pub fn slope_to_order(si: i32) -> i32 {
    match si {
        i32::MIN..=0 => 1,
        1 => 2,
        2 => 3,
        3 => 4,
        4 => 6,
        5 => 8,
        6 => 12,
        _ => 16,
    }
}

// ------------------------------------------------------------------ pack / unpack
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModeFields {
    pub on: i32,
    pub type_: i32,
    pub place: i32,
    pub slope: i32,
    pub dyn_: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DynFields {
    pub threshold_db: f64,
    pub range_db: f64,
}

pub fn pack_mode(m: &ModeFields) -> f32 {
    let on = clamp_t(m.on, 0, NUM_ON_STATES - 1);
    let type_ = clamp_t(m.type_, 0, NUM_TYPES - 1);
    let place = clamp_t(m.place, 0, NUM_PLACES - 1);
    let slope = clamp_t(m.slope, 0, NUM_SLOPES - 1);
    (on + 3 * type_ + 21 * place + 105 * slope + 840 * i32::from(m.dyn_)) as f32 / 1679.0f32
}

pub fn unpack_mode(v: f32) -> ModeFields {
    let n = clamp_t((v * 1679.0f32 + 0.5f32) as i32, 0, 1679);
    ModeFields { on: n % 3, type_: (n / 3) % 7, place: (n / 21) % 5, slope: (n / 105) % 8, dyn_: ((n / 840) % 2) == 1 }
}

pub fn pack_dyn(d: &DynFields) -> f32 {
    let thr = clamp_t(d.threshold_db, -60.0, 0.0);
    let rng = clamp_t(d.range_db, -30.0, 30.0);
    let t = ((thr + 60.0) / 0.5).round() as i32;
    let r = ((rng + 30.0) / 0.5).round() as i32;
    (t * 121 + r) as f32 / 14640.0f32
}

pub fn unpack_dyn(v: f32) -> DynFields {
    let n = clamp_t((v * 14640.0f32 + 0.5f32) as i32, 0, 14640);
    DynFields { threshold_db: f64::from(n / 121) * 0.5 - 60.0, range_db: f64::from(n % 121) * 0.5 - 30.0 }
}

// ------------------------------------------------------------------ knob -> unit maps
/// 10 Hz .. 20 kHz.
pub fn knob_to_freq(v: f32) -> f64 {
    10.0 * 2000.0f64.powf(f64::from(v))
}
/// -30 .. +30 dB.
pub fn knob_to_gain_db(v: f32) -> f64 {
    (f64::from(v) - 0.5) * 60.0
}
/// 0.025 .. 40.
pub fn knob_to_q(v: f32) -> f64 {
    0.025 * 1600.0f64.powf(f64::from(v))
}
/// 0.1 .. 500 ms.
pub fn knob_to_attack_ms(v: f32) -> f64 {
    0.1 * 5000.0f64.powf(f64::from(v))
}
/// 5 .. 5000 ms.
pub fn knob_to_release_ms(v: f32) -> f64 {
    5.0 * 1000.0f64.powf(f64::from(v))
}
/// -24 .. +24 dB.
pub fn knob_to_out_db(v: f32) -> f64 {
    (f64::from(v) - 0.5) * 48.0
}

pub fn freq_to_knob(f: f64) -> f32 {
    ((f / 10.0).ln() / 2000.0f64.ln()) as f32
}
pub fn gain_to_knob(g: f64) -> f32 {
    (g / 60.0 + 0.5) as f32
}
pub fn q_to_knob(q: f64) -> f32 {
    ((q / 0.025).ln() / 1600.0f64.ln()) as f32
}
pub fn attack_to_knob(ms: f64) -> f32 {
    ((ms / 0.1).ln() / 5000.0f64.ln()) as f32
}
pub fn release_to_knob(ms: f64) -> f32 {
    ((ms / 5.0).ln() / 1000.0f64.ln()) as f32
}
pub fn out_db_to_knob(db: f64) -> f32 {
    (db / 48.0 + 0.5) as f32
}

// ------------------------------------------------------------------ types
/// Coefficients only. Kept apart from the delay line so a re-design can overwrite the
/// coefficients without clobbering the filter's state.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Coeffs {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}

#[derive(Debug, Clone, Copy, Default)]
struct Biquad {
    c: Coeffs,
    z1l: f64,
    z2l: f64,
    z1r: f64,
    z2r: f64,
}

#[derive(Debug, Clone, Copy)]
struct Band {
    p_mode: f32,
    p_freq: f32,
    p_gain: f32,
    p_q: f32,
    p_dyn_pack: f32,

    dirty: bool,
    place: i32,
    used: bool,
    was_used: bool,
    active: bool,
    type_: i32,
    order: i32,
    last_type: i32,
    last_order: i32,
    /// The place the filter state was last fed in; a change clears the channels it feeds anew.
    last_place: i32,

    freq_t: f64,
    gain_t: f64,
    q_t: f64,
    freq_s: f64,
    gain_s: f64,
    q_s: f64,
    last_f: f64,
    last_g: f64,
    last_q: f64,

    dyn_: bool,
    thr: f64,
    range: f64,
    att_c: f64,
    rel_c: f64,
    env: f64,
    dyn_off: f64,

    n_sec: i32,
    has_first: bool,
    sec: [Biquad; MAX_SECTIONS],
    fb0: f64,
    fb1: f64,
    fa1: f64,
    fz_l: f64,
    fz_r: f64,
    det: Biquad,
}

impl Default for Band {
    fn default() -> Self {
        Band {
            p_mode: 0.0,
            p_freq: 0.5,
            p_gain: 0.5,
            p_q: 0.5,
            p_dyn_pack: 0.665527,
            dirty: true,
            place: 0,
            used: false,
            was_used: false,
            active: false,
            type_: 0,
            order: 1,
            last_type: -1,
            last_order: -1,
            last_place: -1,
            freq_t: 0.0,
            gain_t: 0.0,
            q_t: 0.0,
            freq_s: 1000.0,
            gain_s: 0.0,
            q_s: 1.0,
            last_f: 0.0,
            last_g: 0.0,
            last_q: 0.0,
            dyn_: false,
            thr: 0.0,
            range: 0.0,
            att_c: 0.0,
            rel_c: 0.0,
            env: 0.0,
            dyn_off: 0.0,
            n_sec: 1,
            has_first: false,
            sec: [Biquad::default(); MAX_SECTIONS],
            fb0: 0.0,
            fb1: 0.0,
            fa1: 0.0,
            fz_l: 0.0,
            fz_r: 0.0,
            det: Biquad::default(),
        }
    }
}

/// One band's filter, designed from plain values. Both the audio path and the drawn curve go
/// through here, so the picture cannot drift away from the sound. `order` comes from
/// `slope_to_order()`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Design {
    pub sec: [Coeffs; MAX_SECTIONS],
    pub n_sec: i32,
    pub has_first: bool,
    pub fb0: f64,
    pub fb1: f64,
    pub fa1: f64,
}

impl Default for Design {
    fn default() -> Self {
        Design { sec: [Coeffs::default(); MAX_SECTIONS], n_sec: 1, has_first: false, fb0: 0.0, fb1: 0.0, fa1: 0.0 }
    }
}

// ------------------------------------------------------------------ coefficients
fn set_bq(s: &mut Coeffs, b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) {
    s.b0 = b0 / a0;
    s.b1 = b1 / a0;
    s.b2 = b2 / a0;
    s.a1 = a1 / a0;
    s.a2 = a2 / a0;
}

fn clear_bq(s: &mut Biquad) {
    s.z1l = 0.0;
    s.z2l = 0.0;
    s.z1r = 0.0;
    s.z2r = 0.0;
}

fn clear_band(b: &mut Band) {
    for s in &mut b.sec {
        clear_bq(s);
    }
    clear_bq(&mut b.det);
    b.fz_l = 0.0;
    b.fz_r = 0.0;
}

/// What feeds a band's left and right filter states in a place (`run_band`): 0 nothing, 1 the
/// left input, 2 the right, 3 mid, 4 side.
fn filter_feeds(place: i32) -> [u8; 2] {
    match place {
        PLACE_STEREO => [1, 2],
        PLACE_LEFT => [1, 0],
        PLACE_RIGHT => [0, 2],
        PLACE_MID => [3, 0],
        _ => [4, 0],
    }
}

/// What feeds a band's left and right detector states in a place (`run_band`), coded as
/// [`filter_feeds`].
fn detector_feeds(place: i32) -> [u8; 2] {
    match place {
        PLACE_STEREO => [1, 2],
        PLACE_LEFT => [1, 1],
        PLACE_RIGHT => [2, 2],
        PLACE_MID => [3, 3],
        _ => [4, 4],
    }
}

/// What feeds the solo filter's left and right states in a place (`process_sample`), coded as
/// [`filter_feeds`], with 5 for the negated side the right channel hears.
fn solo_feeds(place: i32) -> [u8; 2] {
    match place {
        PLACE_STEREO => [1, 2],
        PLACE_LEFT => [1, 0],
        PLACE_RIGHT => [0, 2],
        PLACE_MID => [3, 3],
        _ => [4, 5],
    }
}

/// On a change of the soloed band's place, clears the solo filter's channels whose feed changes,
/// as [`clear_changed_feeds`] does for the band's own filter.
fn clear_changed_solo_feeds(s: &mut Biquad, from: i32, to: i32) {
    let (f0, f1) = (solo_feeds(from), solo_feeds(to));
    if f0[0] != f1[0] {
        s.z1l = 0.0;
        s.z2l = 0.0;
    }
    if f0[1] != f1[1] {
        s.z1r = 0.0;
        s.z2r = 0.0;
    }
}

/// On a change of place, clears each channel's state whose feed changes and keeps the rest: a
/// channel the band stops feeding would resume a stale tail when fed again, while one it still
/// feeds goes on without a drop or restart.
fn clear_changed_feeds(b: &mut Band, from: i32, to: i32) {
    let (f0, f1) = (filter_feeds(from), filter_feeds(to));
    if f0[0] != f1[0] {
        for s in &mut b.sec {
            s.z1l = 0.0;
            s.z2l = 0.0;
        }
        b.fz_l = 0.0;
    }
    if f0[1] != f1[1] {
        for s in &mut b.sec {
            s.z1r = 0.0;
            s.z2r = 0.0;
        }
        b.fz_r = 0.0;
    }
    let (d0, d1) = (detector_feeds(from), detector_feeds(to));
    if d0[0] != d1[0] {
        b.det.z1l = 0.0;
        b.det.z2l = 0.0;
    }
    if d0[1] != d1[1] {
        b.det.z1r = 0.0;
        b.det.z2r = 0.0;
    }
}

/// Which bell or shelf [`matched`] designs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Matched {
    Peak,
    LowShelf,
    HighShelf,
}

/// A bell or shelf designed to follow its analog prototype all the way to Nyquist (after
/// M. Vicanek, "Matched Second Order Digital Filters", 2016): poles matched to the analog ones
/// (impulse invariance), zeros chosen so the magnitude equals the analog one at DC, at the centre
/// `w0` (rad/sample) and at Nyquist. The bilinear transform instead pins the gain at Nyquist to
/// the gain at analog infinity, so a bell or shelf high up at 44.1 or 48 kHz narrows and loses gain
/// on its top side ("cramping").
///
/// The analog prototypes, with `a` = 10^(dB/40): bell `(s² + s·a/q + 1)/(s² + s/(a·q) + 1)`, low
/// shelf `a·(s² + s·√a/q + a)/(a·s² + s·√a/q + 1)`,
/// high shelf `a·(a·s² + s·√a/q + 1)/(s² + s·√a/q + a)`, so a design low down matches the
/// bilinear one. `(b0, b1, b2, a1, a2)` with `a0 = 1`;
/// `None` where the matched poles would sit at or past Nyquist (a high shelf near the top
/// boosting): the bilinear design is used there.
fn matched(kind: Matched, w0: f64, q: f64, a: f64) -> Option<[f64; 5]> {
    if !(w0.is_finite() && q.is_finite() && a.is_finite()) || w0 <= 0.0 || w0 >= PI || q <= 0.0 || a <= 0.0 {
        return None;
    }
    let ra = a.sqrt();
    // The analog poles (natural frequency, relative to w0, and damping) and |H|² at Ω (relative).
    let (wn, zeta) = match kind {
        Matched::Peak => (1.0, 1.0 / (2.0 * a * q)),
        Matched::LowShelf => (1.0 / ra, 1.0 / (2.0 * q)),
        Matched::HighShelf => (ra, 1.0 / (2.0 * q)),
    };
    let mag2 = |w: f64| {
        let o = w / w0;
        let o2 = o * o;
        let x = a * o2 / (q * q);
        match kind {
            Matched::Peak => {
                let d = (1.0 - o2) * (1.0 - o2);
                (d + (a * o / q).powi(2)) / (d + (o / (a * q)).powi(2))
            }
            Matched::LowShelf => a * a * ((a - o2).powi(2) + x) / ((1.0 - a * o2).powi(2) + x),
            Matched::HighShelf => a * a * ((1.0 - a * o2).powi(2) + x) / ((a - o2).powi(2) + x),
        }
    };
    let wp = wn * w0;
    if wp >= 0.95 * PI {
        return None;
    }
    let r = (-zeta * wp).exp();
    let a1 = if zeta < 1.0 { -2.0 * r * (wp * (1.0 - zeta * zeta).sqrt()).cos() } else { -2.0 * r * (wp * (zeta * zeta - 1.0).sqrt()).cosh() };
    let a2 = r * r;
    // |B(e^jw)|² = B0·φ0 + B1·φ1 + B2·φ2 with φ1 = sin²(w/2), φ0 = 1 - φ1, φ2 = 4·φ0·φ1, and the same
    // for the poles (A0 = (1 + a1 + a2)², A1 = (1 - a1 + a2)², A2 = -4·a2).
    let (big_a0, big_a1, big_a2) = ((1.0 + a1 + a2).powi(2), (1.0 - a1 + a2).powi(2), -4.0 * a2);
    let p1 = (w0 / 2.0).sin().powi(2);
    let p0 = 1.0 - p1;
    let p2 = 4.0 * p0 * p1;
    let b0_ = big_a0 * mag2(0.0);
    let b1_ = big_a1 * mag2(PI);
    let b2_ = (mag2(w0) * (big_a0 * p0 + big_a1 * p1 + big_a2 * p2) - b0_ * p0 - b1_ * p1) / p2;
    let (s0, s1) = (b0_.max(0.0).sqrt(), b1_.max(0.0).sqrt());
    let w = 0.5 * (s0 + s1);
    // A negative discriminant means no real zeros meet all three gains (a deep, narrow cut high
    // up): the bilinear design, exact at the centre, is used instead.
    let disc = w * w + b2_;
    if disc < 0.0 {
        return None;
    }
    let b0 = 0.5 * (w + disc.sqrt());
    if b0.abs() < 1e-12 {
        return None;
    }
    let out = [b0, 0.5 * (s0 - s1), -b2_ / (4.0 * b0), a1, a2];
    if !out.iter().all(|v| v.is_finite()) {
        return None;
    }
    // Rounding can still leave the centre short when the constraints barely fit; keep the design
    // only where it lands on the analog gain there.
    let [b0, b1, b2, a1, a2] = out;
    let got = cascade_mag_db([Coeffs { b0, b1, b2, a1, a2 }].into_iter(), 1, None, w0);
    let want = 10.0 * mag2(w0).log10();
    ((got - want).abs() < 0.05).then_some(out)
}

/// Designs one band: `type_` from the `TYPE_*` table, `order` from [`slope_to_order`] (used by
/// the cuts only), gain in dB (bells and shelves), `q`, at sample rate `fs`.
pub fn design_filter(type_: i32, order: i32, freq_hz: f64, gain_db: f64, q: f64, fs: f64) -> Design {
    let mut d = Design::default();

    let f = freq_hz.min(fs * 0.49);
    let w0 = 2.0 * PI * f / fs;
    let c = w0.cos();
    let sn = w0.sin();

    // Bells and shelves follow their analog shape up to Nyquist ([`matched`]) rather than the
    // bilinear (cookbook) design, which narrows them and takes gain off their top side near 20 kHz
    // at 44.1 and 48 kHz. Low down the two agree; where no matched design exists (a shelf whose
    // poles would pass Nyquist) the bilinear one is used.
    let a = 10.0f64.powf(gain_db / 40.0);
    let shelf = if type_ == TYPE_LOW_SHELF { Matched::LowShelf } else { Matched::HighShelf };
    if type_ == TYPE_BELL
        && let Some([b0, b1, b2, a1, a2]) = matched(Matched::Peak, w0, q, a)
    {
        set_bq(&mut d.sec[0], b0, b1, b2, 1.0, a1, a2);
    } else if (type_ == TYPE_LOW_SHELF || type_ == TYPE_HIGH_SHELF)
        && let Some([b0, b1, b2, a1, a2]) = matched(shelf, w0, clamp_t(q, 0.1, 4.0), a)
    {
        set_bq(&mut d.sec[0], b0, b1, b2, 1.0, a1, a2);
    } else if type_ == TYPE_BELL {
        let alpha = sn / (2.0 * q);
        set_bq(&mut d.sec[0], 1.0 + alpha * a, -2.0 * c, 1.0 - alpha * a, 1.0 + alpha / a, -2.0 * c, 1.0 - alpha / a);
    } else if type_ == TYPE_LOW_SHELF || type_ == TYPE_HIGH_SHELF {
        bilinear_shelf(&mut d.sec[0], type_ == TYPE_LOW_SHELF, a, c, sn, q);
    } else if type_ == TYPE_LOW_CUT || type_ == TYPE_HIGH_CUT {
        butterworth(&mut d, type_ == TYPE_LOW_CUT, order, w0, c, sn, q);
    } else if type_ == TYPE_NOTCH {
        let alpha = sn / (2.0 * q);
        set_bq(&mut d.sec[0], 1.0, -2.0 * c, 1.0, 1.0 + alpha, -2.0 * c, 1.0 - alpha);
    } else {
        // band pass, 0 dB peak
        let alpha = sn / (2.0 * q);
        set_bq(&mut d.sec[0], alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * c, 1.0 - alpha);
    }

    d
}

/// The bilinear (cookbook) shelf, where no matched design exists.
fn bilinear_shelf(s: &mut Coeffs, low: bool, a: f64, c: f64, sn: f64, q: f64) {
    let qq = clamp_t(q, 0.1, 4.0);
    let alpha = sn / (2.0 * qq);
    let s_a = 2.0 * a.sqrt() * alpha;

    if low {
        set_bq(
            s,
            a * ((a + 1.0) - (a - 1.0) * c + s_a),
            2.0 * a * ((a - 1.0) - (a + 1.0) * c),
            a * ((a + 1.0) - (a - 1.0) * c - s_a),
            (a + 1.0) + (a - 1.0) * c + s_a,
            -2.0 * ((a - 1.0) + (a + 1.0) * c),
            (a + 1.0) + (a - 1.0) * c - s_a,
        );
    } else {
        set_bq(
            s,
            a * ((a + 1.0) + (a - 1.0) * c + s_a),
            -2.0 * a * ((a - 1.0) + (a + 1.0) * c),
            a * ((a + 1.0) + (a - 1.0) * c - s_a),
            (a + 1.0) - (a - 1.0) * c + s_a,
            2.0 * ((a - 1.0) - (a + 1.0) * c),
            (a + 1.0) - (a - 1.0) * c - s_a,
        );
    }
}

/// Butterworth cascade of `order`: one first-order section when odd, then second-order pairs. `q`
/// scales the last pair's Q relative to 1/√2 (a resonant corner).
fn butterworth(d: &mut Design, is_hp: bool, order: i32, w0: f64, c: f64, sn: f64, q: f64) {
    let n = order.max(1);
    let odd = (n % 2) == 1;
    let pairs = n / 2;
    let q_scale = clamp_t(q, 0.1, 12.0) / std::f64::consts::FRAC_1_SQRT_2;

    if odd {
        let k = (w0 * 0.5).tan();
        d.has_first = true;
        d.fa1 = (k - 1.0) / (k + 1.0);

        if is_hp {
            d.fb0 = 1.0 / (1.0 + k);
            d.fb1 = -d.fb0;
        } else {
            d.fb0 = k / (1.0 + k);
            d.fb1 = d.fb0;
        }
    }

    d.n_sec = pairs;

    for (ki, s) in d.sec.iter_mut().enumerate().take(pairs.max(0) as usize) {
        let ki = ki as i32;
        let mut qk = if odd {
            1.0 / (2.0 * (f64::from(ki + 1) * PI / f64::from(n)).cos())
        } else {
            1.0 / (2.0 * (f64::from(2 * ki + 1) * PI / f64::from(2 * n)).cos())
        };

        if ki == pairs - 1 {
            qk *= q_scale;
        }

        let alpha = sn / (2.0 * qk);

        if is_hp {
            set_bq(s, (1.0 + c) * 0.5, -(1.0 + c), (1.0 + c) * 0.5, 1.0 + alpha, -2.0 * c, 1.0 - alpha);
        } else {
            set_bq(s, (1.0 - c) * 0.5, 1.0 - c, (1.0 - c) * 0.5, 1.0 + alpha, -2.0 * c, 1.0 - alpha);
        }
    }
}

fn section_mag(s: &Coeffs, c1: f64, s1: f64, c2: f64, s2: f64) -> f64 {
    let nr = s.b0 + s.b1 * c1 + s.b2 * c2;
    let ni = s.b1 * s1 + s.b2 * s2;
    let dr = 1.0 + s.a1 * c1 + s.a2 * c2;
    let di = s.a1 * s1 + s.a2 * s2;
    ((nr * nr + ni * ni) / den_or_floor(dr * dr + di * di)).sqrt()
}

fn first_order_mag(b0: f64, b1: f64, a1: f64, c1: f64, s1: f64) -> f64 {
    let nr = b0 + b1 * c1;
    let ni = b1 * s1;
    let dr = 1.0 + a1 * c1;
    let di = a1 * s1;
    ((nr * nr + ni * ni) / den_or_floor(dr * dr + di * di)).sqrt()
}

/// A squared denominator magnitude as it is, unless it is zero, NaN or too small to divide by.
/// A narrow, low bell at 768 kHz has a valid one below 1e-20 at its centre, so that floor would
/// misread its gain there.
fn den_or_floor(den: f64) -> f64 {
    if den >= f64::MIN_POSITIVE { den } else { 1.0e-20 }
}

/// |H| in dB of a cascade (`n_sec` second-order sections, an optional first-order one) at
/// angular frequency `w` (radians per sample).
fn cascade_mag_db(sec: impl Iterator<Item = Coeffs>, n_sec: i32, first: Option<(f64, f64, f64)>, w: f64) -> f64 {
    let (c1, s1) = (w.cos(), -w.sin());
    let (c2, s2) = ((2.0 * w).cos(), -(2.0 * w).sin());
    let mut mag = 1.0;

    for s in sec.take(n_sec.max(0) as usize) {
        mag *= section_mag(&s, c1, s1, c2, s2);
    }

    if let Some((b0, b1, a1)) = first {
        mag *= first_order_mag(b0, b1, a1, c1, s1);
    }

    20.0 * mag.max(1.0e-9).log10()
}

/// |H| in dB of a designed filter at angular frequency `w` (radians per sample).
pub fn magnitude_db(d: &Design, w: f64) -> f64 {
    cascade_mag_db(d.sec.iter().copied(), d.n_sec, d.has_first.then_some((d.fb0, d.fb1, d.fa1)), w)
}

/// The band's response from its LIVE (smoothed) coefficients: what auto gain measures.
fn band_mag_db(b: &Band, w: f64) -> f64 {
    cascade_mag_db(b.sec.iter().map(|s| s.c), b.n_sec, b.has_first.then_some((b.fb0, b.fb1, b.fa1)), w)
}

// ------------------------------------------------------------------ per sample
#[inline]
fn run_l(s: &mut Biquad, x: f64) -> f64 {
    let y = s.c.b0 * x + s.z1l;
    s.z1l = s.c.b1 * x - s.c.a1 * y + s.z2l;
    s.z2l = s.c.b2 * x - s.c.a2 * y;
    y
}

#[inline]
fn run_r(s: &mut Biquad, x: f64) -> f64 {
    let y = s.c.b0 * x + s.z1r;
    s.z1r = s.c.b1 * x - s.c.a1 * y + s.z2r;
    s.z2r = s.c.b2 * x - s.c.a2 * y;
    y
}

#[inline]
fn detect(b: &mut Band, xl: f64, xr: f64) {
    let dl = run_l(&mut b.det, xl);
    let dr = run_r(&mut b.det, xr);
    let lvl = dl.abs().max(dr.abs());

    if lvl > b.env {
        b.env = lvl + b.att_c * (b.env - lvl);
    } else {
        b.env = lvl + b.rel_c * (b.env - lvl);
    }
}

#[inline]
fn process_l(b: &mut Band, x: f64) -> f64 {
    let mut y = x;

    if b.has_first {
        let o = b.fb0 * y + b.fz_l;
        b.fz_l = b.fb1 * y - b.fa1 * o;
        y = o;
    }

    for s in b.sec.iter_mut().take(b.n_sec.max(0) as usize) {
        y = run_l(s, y);
    }

    y
}

#[inline]
fn process_r(b: &mut Band, x: f64) -> f64 {
    let mut y = x;

    if b.has_first {
        let o = b.fb0 * y + b.fz_r;
        b.fz_r = b.fb1 * y - b.fa1 * o;
        y = o;
    }

    for s in b.sec.iter_mut().take(b.n_sec.max(0) as usize) {
        y = run_r(s, y);
    }

    y
}

/// Runs one band on a stereo sample: its detector (dynamic bells and shelves) on the input
/// `(xl, xr)`, then its filter on the running signal `(l, r)` in its place.
#[inline]
fn run_band(b: &mut Band, xl: f64, xr: f64, l: &mut f64, r: &mut f64) {
    let pl = b.place;

    if b.dyn_ && b.type_ <= TYPE_HIGH_SHELF {
        if pl == PLACE_MID {
            let m = (xl + xr) * 0.5;
            detect(b, m, m);
        } else if pl == PLACE_SIDE {
            let s = (xl - xr) * 0.5;
            detect(b, s, s);
        } else if pl == PLACE_LEFT {
            detect(b, xl, xl);
        } else if pl == PLACE_RIGHT {
            detect(b, xr, xr);
        } else {
            detect(b, xl, xr);
        }
    }

    // A bypassed band's filter keeps running on the signal it would get, its output unused, so
    // switching the band back on carries no tail from before the bypass.
    let (nl, nr) = if pl == PLACE_STEREO {
        (process_l(b, *l), process_r(b, *r))
    } else if pl == PLACE_LEFT {
        (process_l(b, *l), *r)
    } else if pl == PLACE_RIGHT {
        (*l, process_r(b, *r))
    } else {
        let mut m = (*l + *r) * 0.5;
        let mut s = (*l - *r) * 0.5;

        if pl == PLACE_MID {
            m = process_l(b, m);
        } else {
            s = process_l(b, s);
        }

        (m + s, m - s)
    };

    if b.active {
        *l = nl;
        *r = nr;
    }
}

/// The CleanQ engine. Fixed-size state only: nothing here allocates after construction.
pub struct CleanQDsp {
    // ---- outputs back to a view
    /// The auto-gain compensation target in dB (published every 24000 samples); the audio glides to it.
    pub auto_gain_db: f32,
    /// Per-band dynamic offset in dB, for the moving node in a graph (published every 1024).
    pub dyn_offset_db: [f32; NUM_BANDS],

    fs: f64,
    bands: [Band; NUM_BANDS],

    p_out: f32,
    p_bypass_p: f32,
    p_invert_p: f32,
    p_solo_p: f32,
    p_auto_p: f32,
    p_att: f32,
    p_rel: f32,
    auto_counter: i32,

    auto_s: f64,
    auto_db: f64,
    solo_slot: i32,
    solo_last: i32,
    /// The slot the solo filter was last designed for, -1 when none is valid (the selected band is
    /// off, or nothing was designed yet).
    solo_designed: i32,
    /// The place of the band the solo filter was last designed for, kept while the solo fades out.
    solo_place: i32,
    invert_s: f64,
    solo_mix: f64,
    solo_f: f64,
    solo_q: f64,
    solo_bq: Biquad,
    out_gain_s: f64,
    bypass_s: f64,
    /// The bands are decoded for one channel (see [`CleanQDsp::set_mono`]).
    mono: bool,

    ctl_counter: i32,
    dyn_counter: i32,
    sr_counter: i32,
}

impl Default for CleanQDsp {
    fn default() -> Self {
        Self::new()
    }
}

impl CleanQDsp {
    /// A new engine, prepared at 48 kHz.
    pub fn new() -> Self {
        let mut d = CleanQDsp {
            auto_gain_db: 0.0,
            dyn_offset_db: [0.0; NUM_BANDS],
            fs: 48000.0,
            bands: [Band::default(); NUM_BANDS],
            p_out: 0.5,
            p_bypass_p: 0.0,
            p_invert_p: 0.0,
            p_solo_p: 0.0,
            p_auto_p: 0.0,
            p_att: 0.540725,
            p_rel: 0.433677,
            auto_counter: 0,
            auto_s: 1.0,
            auto_db: 0.0,
            solo_slot: -1,
            solo_last: -1,
            solo_designed: -1,
            solo_place: PLACE_STEREO,
            invert_s: 1.0,
            solo_mix: 0.0,
            solo_f: 1000.0,
            solo_q: 1.0,
            solo_bq: Biquad::default(),
            out_gain_s: 1.0,
            bypass_s: 0.0,
            mono: false,
            ctl_counter: 0,
            dyn_counter: 0,
            sr_counter: 0,
        };
        d.prepare(48000.0);
        d
    }

    // ------------------------------------------------------------------ events
    /// Stores one packed value (see the `P_*` and [`band_param`] layout).
    pub fn set_parameter(&mut self, index: usize, v: f32) {
        match index {
            P_OUT_GAIN => self.p_out = v,
            P_BYPASS => self.p_bypass_p = v,
            P_INVERT => self.p_invert_p = v,
            P_SOLO => self.p_solo_p = v,
            P_AUTO_GAIN => self.p_auto_p = v,
            P_DYN_ATTACK => {
                self.p_att = v;
                for b in &mut self.bands {
                    b.dirty = true;
                }
            }
            P_DYN_RELEASE => {
                self.p_rel = v;
                for b in &mut self.bands {
                    b.dirty = true;
                }
            }
            _ if (P_FIRST_BAND..NUM_PARAMS).contains(&index) => {
                let slot = (index - P_FIRST_BAND) / KEYS_PER_BAND;
                let key = (index - P_FIRST_BAND) % KEYS_PER_BAND;
                self.set_p(slot, key, v);
            }
            _ => {}
        }
    }

    fn set_p(&mut self, slot: usize, k: usize, v: f32) {
        let Some(b) = self.bands.get_mut(slot) else { return };

        match k {
            K_MODE => b.p_mode = v,
            K_FREQ => b.p_freq = v,
            K_GAIN => b.p_gain = v,
            K_Q => b.p_q = v,
            _ => b.p_dyn_pack = v,
        }

        b.dirty = true;
    }

    /// Whether the bands are decoded for one channel (see [`CleanQDsp::set_mono`]).
    pub fn mono(&self) -> bool {
        self.mono
    }

    /// Decodes the bands for one channel (`mono`) or two. On one channel that channel is both
    /// sides, so a band placed Left or Right works as Stereo. A change takes effect at the next
    /// control step, or at once through [`CleanQDsp::reset_live`].
    pub fn set_mono(&mut self, mono: bool) {
        if mono != self.mono {
            self.mono = mono;
            for b in &mut self.bands {
                b.dirty = true;
            }
        }
    }

    // ------------------------------------------------------------------ init
    /// Resets every band and smoother; the bands' knob values go back to their defaults too, so
    /// the owner pushes every value again before the next block. The global knob values are kept.
    pub fn prepare(&mut self, sample_rate: f64) {
        self.fs = if sample_rate > 0.0 { sample_rate } else { 48000.0 };

        for b in &mut self.bands {
            *b = Band::default();
        }

        self.auto_s = 1.0;
        self.auto_db = 0.0;
        self.auto_counter = 0;
        self.solo_slot = -1;
        self.solo_last = -1;
        self.solo_designed = -1;
        self.solo_place = PLACE_STEREO;
        self.solo_f = 1000.0;
        self.solo_q = 1.0;
        self.solo_mix = 0.0;
        self.invert_s = 1.0;
        self.out_gain_s = 1.0;
        self.bypass_s = 0.0;
        clear_bq(&mut self.solo_bq);
        self.ctl_counter = 0;
        self.dyn_counter = 0;
        self.sr_counter = 0;

        self.dyn_offset_db = [0.0; NUM_BANDS];
        self.auto_gain_db = 0.0;
    }

    // ------------------------------------------------------------------ the curve, for drawing
    /// |H| in dB of one band at angular frequency w, from the live coefficients.
    pub fn band_magnitude_db(&self, slot: usize, w: f64) -> f64 {
        self.bands.get(slot).map_or(0.0, |b| band_mag_db(b, w))
    }

    /// The live transport reset: clears all audio state (every band's filter and detector lines,
    /// envelopes, the solo filter) and seeds every glide at its current target, so nothing
    /// re-glides from defaults and two resets of the same settings render alike. The knob values
    /// (`p*`) are kept and must already be pushed. `sample_rate` may differ from the current one
    /// (a live re-prepare). No allocation.
    pub fn reset_live(&mut self, sample_rate: f64) {
        self.fs = if sample_rate > 0.0 { sample_rate } else { 48000.0 };
        let (fs, p_att, p_rel, mono) = (self.fs, self.p_att, self.p_rel, self.mono);
        for b in &mut self.bands {
            // Every value derived again from the knobs, as `map_params` does when dirty.
            Self::map_params(fs, p_att, p_rel, mono, b);
            clear_band(b);
            b.env = 0.0;
            b.dyn_off = 0.0;
            if !b.used {
                b.was_used = false;
                b.last_type = -1;
                b.last_order = -1;
                b.last_place = -1;
                continue;
            }
            // At target: with the envelope cleared the dynamic offset is 0 (`control_band`).
            b.freq_s = b.freq_t;
            b.q_s = b.q_t;
            b.gain_s = clamp_t(b.gain_t, -36.0, 36.0);
            b.was_used = true;
            b.last_type = b.type_;
            b.last_order = b.order;
            b.last_place = b.place;
            Self::compute_coefs(fs, b);
        }

        self.bypass_s = if self.p_bypass_p > 0.5f32 { 1.0 } else { 0.0 };
        self.invert_s = if self.p_invert_p > 0.5f32 { -1.0 } else { 1.0 };
        self.out_gain_s = (knob_to_out_db(self.p_out) / LN_TO_DB).exp();

        // Solo, as `control` sets it, at its target.
        self.solo_slot = self.solo_slot_from_knob();
        clear_bq(&mut self.solo_bq);
        self.solo_mix = 0.0;
        self.solo_designed = -1;
        if let Some(&Band { used: true, freq_s, q_s, place, .. }) = usize::try_from(self.solo_slot).ok().and_then(|s| self.bands.get(s)) {
            self.solo_mix = 1.0;
            self.solo_place = place;
            self.solo_f = freq_s;
            self.solo_q = q_s;
            self.design_solo();
            self.solo_designed = self.solo_slot;
        }
        self.solo_last = self.solo_slot;

        // Auto gain measured from the seeded curve, at its target; its counter restarts.
        if self.p_auto_p > 0.5f32 {
            self.auto_db = clamp_t(-self.curve_mean_db(), -24.0, 24.0);
            self.auto_counter = 0;
            self.auto_s = 10.0f64.powf(self.auto_db / 20.0);
        } else {
            self.auto_db = 0.0;
            self.auto_counter = 127;
            self.auto_s = 1.0;
        }

        self.ctl_counter = 0;
        self.dyn_counter = 0;
        self.sr_counter = 0;
        self.dyn_offset_db = [0.0; NUM_BANDS];
        self.auto_gain_db = self.auto_db as f32;
    }

    // ------------------------------------------------------------------ main
    /// In place on the first `num_channels` buffers. The bands and the solo act on the first two
    /// (with one channel the right input is the left; see [`CleanQDsp::set_mono`]); the output stage (trim, invert, auto gain,
    /// bypass) also applies to any further channels, so a surround strip keeps its balance.
    /// Frames run up to `num_samples` or the longest channel; a channel shorter than that reads
    /// as the other one of the pair past its end (as silence beyond the pair) and is not written there.
    pub fn process(&mut self, io: &mut [Vec<f32>], num_channels: usize, num_samples: usize) {
        let nc = num_channels.min(io.len());
        let n = num_samples.min(io.iter().take(nc).map(Vec::len).max().unwrap_or(0));
        let (pair, extra) = io.split_at_mut(nc.min(2));
        let extra = &mut extra[..nc.saturating_sub(2)];
        let Some((first, rest)) = pair.split_first_mut() else { return };
        let ch_l: &mut [f32] = first.as_mut_slice();
        let mut ch_r: Option<&mut [f32]> = rest.first_mut().map(Vec::as_mut_slice);

        for i in 0..n {
            self.ctl_counter += 1;
            if self.ctl_counter >= 16 {
                self.ctl_counter = 0;
                self.control();
            }

            let l_in = ch_l.get(i).copied();
            let r_in = ch_r.as_deref().and_then(|r| r.get(i).copied());
            let xl = f64::from(l_in.or(r_in).unwrap_or(0.0));
            let xr = f64::from(r_in.or(l_in).unwrap_or(0.0));
            let (yl, yr) = self.process_sample(xl, xr);

            if let Some(v) = ch_l.get_mut(i) {
                *v = yl as f32;
            }
            if let Some(v) = ch_r.as_deref_mut().and_then(|r| r.get_mut(i)) {
                *v = yr as f32;
            }

            if !extra.is_empty() {
                let k = self.out_gain_s * self.invert_s * self.auto_s * (1.0 - self.bypass_s) + self.bypass_s;
                for ch in extra.iter_mut() {
                    if let Some(v) = ch.get_mut(i) {
                        *v = (f64::from(*v) * k) as f32;
                    }
                }
            }

            self.dyn_counter += 1;
            if self.dyn_counter >= 1024 {
                self.dyn_counter = 0;
                self.publish_dynamics();
            }

            self.sr_counter -= 1;
            if self.sr_counter <= 0 {
                self.sr_counter = 24000;
                self.auto_gain_db = self.auto_db as f32;
            }
        }
    }

    /// One stereo sample through every band, the solo, the output stage and the bypass blend.
    #[inline]
    fn process_sample(&mut self, xl: f64, xr: f64) -> (f64, f64) {
        let mut l = xl;
        let mut r = xr;

        for b in &mut self.bands {
            if b.used {
                run_band(b, xl, xr, &mut l, &mut r);
            }
        }

        if self.solo_mix > 0.001 {
            // Solo: hear only the band's region of the input
            let mut sl = xl;
            let mut sr = xr;
            // The soloed band's place, kept while the solo fades out after it is released.
            let spl = self.solo_place;

            if spl == PLACE_MID {
                let m = (xl + xr) * 0.5;
                sl = m;
                sr = m;
            } else if spl == PLACE_SIDE {
                let s = (xl - xr) * 0.5;
                sl = s;
                sr = -s;
            } else if spl == PLACE_LEFT {
                sr = 0.0;
            } else if spl == PLACE_RIGHT {
                sl = 0.0;
            }

            sl = run_l(&mut self.solo_bq, sl);
            sr = run_r(&mut self.solo_bq, sr);

            l = l * (1.0 - self.solo_mix) + sl * self.solo_mix;
            r = r * (1.0 - self.solo_mix) + sr * self.solo_mix;
        }

        l = l * self.out_gain_s * self.invert_s * self.auto_s;
        r = r * self.out_gain_s * self.invert_s * self.auto_s;

        let wet = 1.0 - self.bypass_s;
        (l * wet + xl * self.bypass_s, r * wet + xr * self.bypass_s)
    }

    // ------------------------------------------------------------------ mapping
    /// Decodes a band's knob values. Takes the globals it reads instead of `self`, so a band can
    /// be borrowed alone. On one channel (`mono`) a band placed Left or Right works as Stereo: the
    /// right output is not written there, so a Right band would do nothing and its solo be silent.
    fn map_params(fs: f64, p_att: f32, p_rel: f32, mono: bool, b: &mut Band) {
        let m = unpack_mode(b.p_mode);
        b.used = m.on >= ON_BYPASSED;
        b.active = m.on == ON_ACTIVE;
        b.type_ = m.type_;
        b.place = if mono && (m.place == PLACE_LEFT || m.place == PLACE_RIGHT) { PLACE_STEREO } else { m.place };
        b.order = slope_to_order(m.slope);

        let d = unpack_dyn(b.p_dyn_pack);

        b.freq_t = knob_to_freq(b.p_freq);
        b.gain_t = knob_to_gain_db(b.p_gain);
        b.q_t = knob_to_q(b.p_q);

        b.dyn_ = m.dyn_;
        b.thr = d.threshold_db;
        b.range = d.range_db;

        let att_ms = knob_to_attack_ms(p_att);
        let rel_ms = knob_to_release_ms(p_rel);
        b.att_c = (-1.0 / (att_ms * 0.001 * fs)).exp();
        b.rel_c = (-1.0 / (rel_ms * 0.001 * fs)).exp();

        if !b.dyn_ {
            b.dyn_off = 0.0;
        }

        b.dirty = false;
    }

    fn compute_coefs(fs: f64, b: &mut Band) {
        let d = design_filter(b.type_, b.order, b.freq_s, b.gain_s, b.q_s, fs);

        b.n_sec = d.n_sec;
        b.has_first = d.has_first;
        b.fb0 = d.fb0;
        b.fb1 = d.fb1;
        b.fa1 = d.fa1;

        // coefficients only -- the delay lines keep running
        for (s, c) in b.sec.iter_mut().zip(d.sec.iter()) {
            s.c = *c;
        }

        // Detector: band pass around the band, for dynamic mode
        let f = b.freq_s.min(fs * 0.49);
        let w0 = 2.0 * PI * f / fs;
        let dq = clamp_t(b.q_s, 0.3, 12.0);
        let da = w0.sin() / (2.0 * dq);
        set_bq(&mut b.det.c, da, 0.0, -da, 1.0 + da, -2.0 * w0.cos(), 1.0 - da);

        b.last_f = b.freq_s;
        b.last_g = b.gain_s;
        b.last_q = b.q_s;
    }

    // ------------------------------------------------------------------ control rate (every 16 samples)
    fn control_band(fs: f64, p_att: f32, p_rel: f32, mono: bool, b: &mut Band) {
        if b.dirty {
            Self::map_params(fs, p_att, p_rel, mono, b);
        }

        if !b.used {
            b.was_used = false;
            return;
        }

        let mut force = false;

        if !b.was_used || b.type_ != b.last_type || b.order != b.last_order {
            if !b.was_used {
                b.freq_s = b.freq_t;
                b.q_s = b.q_t;
                b.gain_s = b.gain_t;
                b.env = 0.0;
                b.dyn_off = 0.0;
            }

            clear_band(b);
            b.was_used = true;
            b.last_type = b.type_;
            b.last_order = b.order;
            b.last_place = b.place;
            force = true;
        } else if b.place != b.last_place {
            clear_changed_feeds(b, b.last_place, b.place);
            b.last_place = b.place;
        }

        // Dynamics off (or a type without them): the detector and envelope rest at silence, so
        // switching dynamics back on starts from the signal then, not a level heard before.
        if !(b.dyn_ && b.type_ <= TYPE_HIGH_SHELF) {
            b.env = 0.0;
            clear_bq(&mut b.det);
        }

        let mut g = b.gain_t;

        if b.dyn_ && b.type_ <= TYPE_HIGH_SHELF {
            // The offset fades in over the 6 dB above the threshold: none below it, the full range
            // from 6 dB over.
            let env_db = LN_TO_DB * (b.env + 1.0e-9).ln();
            let over = env_db - b.thr;
            let amt = clamp_t(over / 6.0, 0.0, 1.0);
            b.dyn_off = b.range * amt;
            g += b.dyn_off;
        }

        g = clamp_t(g, -36.0, 36.0);

        let k = 0.25;
        b.gain_s = b.gain_s + (g - b.gain_s) * k;
        b.freq_s = (b.freq_s.ln() + (b.freq_t.ln() - b.freq_s.ln()) * k).exp();
        b.q_s = (b.q_s.ln() + (b.q_t.ln() - b.q_s.ln()) * k).exp();

        if force
            || (b.gain_s - b.last_g).abs() > 0.001
            || (b.freq_s - b.last_f).abs() > b.last_f * 1.0e-5
            || (b.q_s - b.last_q).abs() > b.last_q * 1.0e-5
        {
            Self::compute_coefs(fs, b);
        }
    }

    /// Mean curve gain in dB over 32 log-spaced points, 20 Hz .. 20 kHz (equal weight per
    /// octave = pink).
    fn curve_mean_db(&self) -> f64 {
        let mut sum = 0.0;
        let mut count = 0.0;

        for n in 0..32 {
            let f = 20.0 * 1000.0f64.powf(f64::from(n) / 31.0);

            if f < self.fs * 0.45 {
                let w = 2.0 * PI * f / self.fs;
                let mut g = 0.0;

                for b in &self.bands {
                    if b.used && b.active && place_heard(b.place, self.mono) {
                        g += band_mag_db(b, w);
                    }
                }

                sum += g;
                count += 1.0;
            }
        }

        if count > 0.0 { sum / count } else { 0.0 }
    }

    /// The solo knob (slot / 24, 0 = none) as a slot index, -1 for none. `saturating_sub` keeps a
    /// hostile value (a huge negative solo) from overflowing.
    fn solo_slot_from_knob(&self) -> i32 {
        ((self.p_solo_p * 24.0f32 + 0.5f32) as i32).saturating_sub(1).min(NUM_BANDS as i32 - 1)
    }

    /// The solo band pass, around the soloed band's smoothed frequency and Q.
    fn design_solo(&mut self) {
        let w0 = 2.0 * PI * self.solo_f.min(self.fs * 0.49) / self.fs;
        let sq = clamp_t(self.solo_q, 0.3, 40.0);
        let al = w0.sin() / (2.0 * sq);
        set_bq(&mut self.solo_bq.c, al, 0.0, -al, 1.0 + al, -2.0 * w0.cos(), 1.0 - al);
    }

    fn control(&mut self) {
        let (fs, p_att, p_rel, mono) = (self.fs, self.p_att, self.p_rel, self.mono);
        for b in &mut self.bands {
            Self::control_band(fs, p_att, p_rel, mono, b);
        }

        let byp_target = if self.p_bypass_p > 0.5f32 { 1.0 } else { 0.0 };
        self.bypass_s = self.bypass_s + (byp_target - self.bypass_s) * 0.25;

        let inv_t = if self.p_invert_p > 0.5f32 { -1.0 } else { 1.0 };
        self.invert_s = self.invert_s + (inv_t - self.invert_s) * 0.25;

        self.solo_slot = self.solo_slot_from_knob();

        let mut solo_t = 0.0;

        // Only the fields used, not a copy of the whole band.
        if let Some(&Band { used: true, freq_s, q_s, place, .. }) = usize::try_from(self.solo_slot).ok().and_then(|s| self.bands.get(s)) {
            solo_t = 1.0;

            // Designed for this slot or not, rather than "selected last tick": a band soloed
            // while off and switched on later still gets its filter.
            let fresh = self.solo_slot != self.solo_designed;
            if !fresh && place != self.solo_place {
                clear_changed_solo_feeds(&mut self.solo_bq, self.solo_place, place);
            }
            self.solo_place = place;
            if fresh || (freq_s - self.solo_f).abs() > self.solo_f * 1.0e-4 || (q_s - self.solo_q).abs() > self.solo_q * 1.0e-4 {
                self.solo_f = freq_s;
                self.solo_q = q_s;
                self.design_solo();
                if fresh {
                    clear_bq(&mut self.solo_bq);
                }
                self.solo_designed = self.solo_slot;
            }
        } else {
            // No band soloed, or the soloed band is off: keep the coefficients for the fade out,
            // but design (and clear) the filter afresh when a band is soloed again.
            self.solo_designed = -1;
        }

        self.solo_last = self.solo_slot;
        self.solo_mix = self.solo_mix + (solo_t - self.solo_mix) * 0.25;

        let mut auto_t = 1.0;

        if self.p_auto_p > 0.5f32 {
            self.auto_counter += 1;
            if self.auto_counter >= 128 {
                // every 2048 samples
                self.auto_counter = 0;
                self.auto_db = clamp_t(-self.curve_mean_db(), -24.0, 24.0);
            }

            auto_t = 10.0f64.powf(self.auto_db / 20.0);
        } else {
            self.auto_db = 0.0;
            self.auto_counter = 127;
        }

        self.auto_s = self.auto_s + (auto_t - self.auto_s) * 0.05;

        let out_t = (knob_to_out_db(self.p_out) / LN_TO_DB).exp();
        self.out_gain_s = self.out_gain_s + (out_t - self.out_gain_s) * 0.25;
    }

    /// Publishes every dynamic band's offset.
    fn publish_dynamics(&mut self) {
        for (o, b) in self.dyn_offset_db.iter_mut().zip(self.bands.iter()) {
            *o = if b.used && b.dyn_ && b.type_ <= TYPE_HIGH_SHELF { clamp_t(b.dyn_off, -99.0, 99.0) as f32 } else { 0.0 };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_and_unpack_round_trip() {
        for on in 0..3 {
            for type_ in 0..7 {
                for place in 0..5 {
                    for slope in 0..8 {
                        for dyn_ in [false, true] {
                            let m = ModeFields { on, type_, place, slope, dyn_ };
                            assert_eq!(unpack_mode(pack_mode(&m)), m);
                        }
                    }
                }
            }
        }
        let d = unpack_dyn(pack_dyn(&DynFields { threshold_db: -24.0, range_db: -6.0 }));
        assert_eq!((d.threshold_db, d.range_db), (-24.0, -6.0));
    }

    #[test]
    fn bells_and_shelves_reach_their_gain_at_the_centre_however_high() {
        // A deep, narrow cut high up (−30 dB, 15 kHz, Q 4 at 48 kHz) has no matched design that
        // meets every constraint; it must still cut by what was asked rather than by about half.
        for fs in [44100.0, 48000.0, 96000.0] {
            for f in [100.0, 1000.0, 8000.0, 15000.0, 19000.0] {
                for q in [0.1, 0.7, 4.0, 18.0, 40.0] {
                    for g in [-30.0, -12.0, -3.0, 3.0, 12.0, 30.0] {
                        let w = 2.0 * PI * f / fs;
                        let bell = magnitude_db(&design_filter(TYPE_BELL, 1, f, g, q, fs), w);
                        assert!((bell - g).abs() < 0.1, "bell {g} dB at {f} Hz, Q {q}, {fs} Hz: {bell}");
                        for t in [TYPE_LOW_SHELF, TYPE_HIGH_SHELF] {
                            let shelf = magnitude_db(&design_filter(t, 1, f, g, q, fs), w);
                            assert!((shelf - g / 2.0).abs() < 0.1, "shelf {t} {g} dB at {f} Hz, Q {q}, {fs} Hz: {shelf}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn butterworth_cut_is_minus_3_db_at_the_corner_for_every_slope() {
        let fs = 48000.0;
        let w = 2.0 * PI * 1000.0 / fs;
        for si in 0..8 {
            for t in [TYPE_LOW_CUT, TYPE_HIGH_CUT] {
                let d = design_filter(t, slope_to_order(si), 1000.0, 0.0, std::f64::consts::FRAC_1_SQRT_2, fs);
                let db = magnitude_db(&d, w);
                assert!((db + 3.0103).abs() < 0.05, "slope {si} type {t}: {db}");
            }
        }
    }

    /// A bell high up keeps to the analog bell, where a bilinear design squeezes it against
    /// Nyquist.
    #[test]
    fn a_bell_up_high_keeps_its_analog_shape() {
        let fs = 48_000.0;
        let (f0, q, db) = (15_000.0, 0.7, 9.0);
        let a = 10f64.powf(db / 40.0);
        let analog = |f: f64| {
            let o = f / f0;
            let d = (1.0 - o * o).powi(2);
            10.0 * ((d + (a * o / q).powi(2)) / (d + (o / (a * q)).powi(2))).log10()
        };
        let d = design_filter(TYPE_BELL, 2, f0, db, q, fs);
        for f in [10_000.0, 15_000.0, 18_000.0, 20_000.0] {
            let w = 2.0 * PI * f / fs;
            let off = (magnitude_db(&d, w) - analog(f)).abs();
            assert!(off < 1.0, "{f} Hz: {off:.2} dB off the analog bell");
        }
    }

    /// A narrow bell low down reads its gain at its centre at the fastest rates too, where its
    /// squared denominator there is far below 1e-20 (the curve, auto gain and the matched check use it).
    #[test]
    fn a_narrow_low_bell_reads_its_gain_at_high_rates() {
        for fs in [768_000.0, 1_536_000.0] {
            for db in [12.0, 30.0] {
                let d = design_filter(TYPE_BELL, 2, 10.0, db, 40.0, fs);
                let got = magnitude_db(&d, 2.0 * PI * 10.0 / fs);
                assert!((got - db).abs() < 0.1, "{fs} Hz, {db} dB bell at 10 Hz, Q 40: reads {got:.2} dB at its centre");
            }
        }
    }

    /// One band's mode, packed.
    fn mode(on: i32, type_: i32, place: i32) -> f32 {
        pack_mode(&ModeFields { on, type_, place, slope: 0, dyn_: false })
    }

    /// A stereo block through the engine; returns the two output channels.
    fn run(d: &mut CleanQDsp, l: &[f32], r: &[f32]) -> (Vec<f32>, Vec<f32>) {
        let mut io = vec![l.to_vec(), r.to_vec()];
        d.process(&mut io, 2, l.len());
        let r = io.pop().unwrap_or_default();
        (io.pop().unwrap_or_default(), r)
    }

    /// A band bypassed while it rings, held bypassed on silence, then switched on again on
    /// silence, stays silent: its filter does not pick up the tail it had when it was bypassed.
    #[test]
    fn a_band_switched_back_on_does_not_resume_an_old_tail() {
        let mut d = CleanQDsp::new();
        d.set_parameter(band_param(0, K_FREQ), freq_to_knob(1000.0));
        d.set_parameter(band_param(0, K_GAIN), gain_to_knob(18.0));
        d.set_parameter(band_param(0, K_Q), q_to_knob(30.0));
        d.set_parameter(band_param(0, K_MODE), mode(ON_ACTIVE, TYPE_BELL, PLACE_STEREO));
        let zeros = vec![0.0f32; 4800];
        run(&mut d, &zeros, &zeros); // settle the glides
        let mut imp = vec![0.0f32; 480];
        imp[0] = 1.0;
        let (ring, _) = run(&mut d, &imp, &imp);
        assert!(ring[400..].iter().any(|v| v.abs() > 1.0e-3), "the band rings after the impulse");

        d.set_parameter(band_param(0, K_MODE), mode(ON_BYPASSED, TYPE_BELL, PLACE_STEREO));
        for _ in 0..30 {
            run(&mut d, &zeros, &zeros); // three seconds bypassed
        }
        d.set_parameter(band_param(0, K_MODE), mode(ON_ACTIVE, TYPE_BELL, PLACE_STEREO));
        let (l, r) = run(&mut d, &zeros, &zeros);
        let peak = l.iter().chain(&r).fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak < 1.0e-6, "silence after switching the band back on, got a peak of {peak}");
    }

    /// A band whose place changes stops feeding one channel's filter state; going back to the old
    /// place must not resume that channel's tail. A stereo bell rung on the left, bypassed and
    /// moved to the right over silence, then put back to stereo and switched on, stays silent.
    #[test]
    fn a_band_moved_back_to_its_place_does_not_resume_an_old_tail() {
        let mut d = CleanQDsp::new();
        d.set_parameter(band_param(0, K_FREQ), freq_to_knob(1000.0));
        d.set_parameter(band_param(0, K_GAIN), gain_to_knob(18.0));
        d.set_parameter(band_param(0, K_Q), q_to_knob(30.0));
        d.set_parameter(band_param(0, K_MODE), mode(ON_ACTIVE, TYPE_BELL, PLACE_STEREO));
        let zeros = vec![0.0f32; 4800];
        run(&mut d, &zeros, &zeros); // settle the glides
        let mut imp = vec![0.0f32; 480];
        imp[0] = 1.0;
        let (ring, _) = run(&mut d, &imp, &zeros[..480]);
        assert!(ring[400..].iter().any(|v| v.abs() > 1.0e-3), "the band rings on the left after the impulse");

        d.set_parameter(band_param(0, K_MODE), mode(ON_BYPASSED, TYPE_BELL, PLACE_RIGHT));
        for _ in 0..30 {
            run(&mut d, &zeros, &zeros); // three seconds bypassed, on the right
        }
        d.set_parameter(band_param(0, K_MODE), mode(ON_ACTIVE, TYPE_BELL, PLACE_STEREO));
        let (l, r) = run(&mut d, &zeros, &zeros);
        let peak = l.iter().chain(&r).fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak < 1.0e-6, "silence after moving the band back and switching it on, got a peak of {peak}");
    }

    /// A place change keeps the state of a channel the band still feeds: a steep high cut settled
    /// on a low tone in the right channel and moved from stereo to the right goes on exactly as if
    /// it had stayed stereo there, with no drop or restart.
    #[test]
    fn a_new_place_keeps_a_channel_the_band_still_feeds() {
        let right_out = |move_to_right: bool| {
            let mut d = CleanQDsp::new();
            d.set_parameter(band_param(0, K_FREQ), freq_to_knob(100.0));
            d.set_parameter(band_param(0, K_Q), q_to_knob(std::f64::consts::FRAC_1_SQRT_2));
            let steep = |place| pack_mode(&ModeFields { on: ON_ACTIVE, type_: TYPE_HIGH_CUT, place, slope: 7, dyn_: false });
            d.set_parameter(band_param(0, K_MODE), steep(PLACE_STEREO));
            let tone: Vec<f32> = (0..48_000).map(|i| (2.0 * PI * 50.0 * f64::from(i) / 48_000.0).sin() as f32).collect();
            let zeros = vec![0.0f32; tone.len()];
            run(&mut d, &zeros, &tone); // a second to settle
            if move_to_right {
                d.set_parameter(band_param(0, K_MODE), steep(PLACE_RIGHT));
            }
            run(&mut d, &zeros[..4800], &tone[..4800]).1
        };
        let (moved, stayed) = (right_out(true), right_out(false));
        assert!(stayed.iter().any(|v| v.abs() > 0.5), "the tone passes the cut");
        for (i, (a, b)) in moved.iter().zip(&stayed).enumerate() {
            assert!((a - b).abs() < 1.0e-6, "sample {i}: {a} moved to the right, {b} left in stereo");
        }
    }

    /// A soloed band whose place changes clears the solo filter's channels whose input changes,
    /// as its own filter does: a band soloed on the left, rung there and moved to the right on
    /// silence, goes quiet instead of ringing out its left solo tail.
    #[test]
    fn a_soloed_band_moved_to_a_new_place_does_not_ring_an_old_solo_tail() {
        let mut d = CleanQDsp::new();
        d.set_parameter(band_param(0, K_FREQ), freq_to_knob(1000.0));
        d.set_parameter(band_param(0, K_Q), q_to_knob(30.0));
        d.set_parameter(band_param(0, K_MODE), mode(ON_ACTIVE, TYPE_BELL, PLACE_LEFT));
        d.set_parameter(P_SOLO, 1.0 / 24.0);
        let zeros = vec![0.0f32; 4800];
        run(&mut d, &zeros, &zeros); // settle the glides and the solo fade
        let mut imp = vec![0.0f32; 480];
        imp[0] = 1.0;
        let (ring, _) = run(&mut d, &imp, &zeros[..480]);
        assert!(ring[400..].iter().any(|v| v.abs() > 1.0e-3), "the solo filter rings on the left after the impulse");

        d.set_parameter(band_param(0, K_MODE), mode(ON_ACTIVE, TYPE_BELL, PLACE_RIGHT));
        let (l, r) = run(&mut d, &zeros[..480], &zeros[..480]);
        // The new place takes hold at the next control tick, every 16 samples.
        let peak = l[32..].iter().chain(&r[32..]).fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(peak < 1.0e-6, "silence once the soloed band moves to the right, got a peak of {peak}");
    }

    /// While a solo fades out after it is released, the fading signal keeps the soloed band's
    /// place: with band 2 soloed on the right and band 1 placed left, a left-only input gives a
    /// left output that is only the dry signal returning, the same as with band 1 placed right.
    #[test]
    fn a_released_solo_keeps_its_band_s_place_while_it_fades() {
        let left_out = |band1_place: i32| {
            let mut d = CleanQDsp::new();
            d.set_parameter(band_param(0, K_MODE), mode(ON_FREE, TYPE_BELL, band1_place));
            d.set_parameter(band_param(1, K_FREQ), freq_to_knob(1000.0));
            d.set_parameter(band_param(1, K_MODE), mode(ON_ACTIVE, TYPE_BELL, PLACE_RIGHT));
            d.set_parameter(P_SOLO, 2.0 / 24.0);
            let tone: Vec<f32> = (0..4800).map(|i| (2.0 * PI * 1000.0 * f64::from(i) / 48_000.0).sin() as f32).collect();
            let zeros = vec![0.0f32; tone.len()];
            run(&mut d, &tone, &zeros);
            d.set_parameter(P_SOLO, 0.0);
            run(&mut d, &tone[..480], &zeros[..480]).0
        };
        let (wrong_side, right_side) = (left_out(PLACE_LEFT), left_out(PLACE_RIGHT));
        assert!(right_side.iter().any(|v| v.abs() > 0.1), "the dry signal returns on the left");
        for (i, (a, b)) in wrong_side.iter().zip(&right_side).enumerate() {
            assert!((a - b).abs() < 1.0e-6, "sample {i}: {a} with band 1 on the left, {b} with it on the right");
        }
    }
}
