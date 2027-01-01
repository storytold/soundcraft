//! Filters that keep the shape of their analog prototype up to 20 kHz. The bilinear transform behind [`Coeffs::design`]
//! squeezes everything above into the last octave below half the sample rate, so a filter up there gets too narrow and a
//! cut too steep.
//!
//! The level of an analog filter is a ratio of polynomials in the square of the frequency, `w²`. A digital filter's is one
//! in `x = sin²(w/2)`. Here `w²` is replaced by a ratio `4x(1 + ax)/(1 + bx)` that follows it closely up to 20 kHz, so each
//! root of the prototype becomes two roots in `x`: one where the bilinear transform would have it, and one out of the way
//! that corrects the shape. Every second-order prototype thus takes two sections.

use rustfft::num_complex::Complex;

use crate::biquad::{Coeffs, FilterType};
use crate::util::sane_sr;

type C = Complex<f64>;

/// The highest frequency whose place is matched.
const TOP_HZ: f64 = 20_000.0;

const fn real(re: f64) -> C {
    C::new(re, 0.0)
}

/// `w²` in terms of `x = sin²(w/2)`, for one sample rate.
struct Warp {
    a: f64,
    b: f64,
}

fn place(w: f64) -> f64 {
    (w / 2.0).sin().powi(2)
}

impl Warp {
    /// Exact at two frequencies, the top and one below it; in between the error stays small.
    fn new(sr: f64) -> Self {
        let top = (std::f64::consts::TAU * TOP_HZ / sr).min(std::f64::consts::PI * 0.96);
        let [(x1, y1), (x2, y2)] = [top * 0.75, top].map(|w| {
            let x = place(w);
            (x, w * w / (4.0 * x))
        });
        // (1 + ax) = y(1 + bx) at both.
        let b = ((y1 - 1.0) / x1 - (y2 - 1.0) / x2) / (y2 - y1);
        Self { a: (y1 - 1.0) / x1 + b * y1, b }
    }

    fn square(&self, x: f64) -> f64 {
        4.0 * x * (1.0 + self.a * x) / (1.0 + self.b * x)
    }

    /// The two places with this `w²`: the one it stands for, and the other, well outside 0 to 1. `None` is infinity.
    fn places(&self, square: Option<C>) -> [Option<C>; 2] {
        let Some(u) = square else { return [Some(real(-1.0 / self.b)), None] };
        // 4a x² + (4 - bu) x - u = 0
        let mid = real(4.0) - u * self.b;
        let sum = mid + (mid * mid + u * (16.0 * self.a)).sqrt();
        [Some(u * 2.0 / sum), Some(-sum / (8.0 * self.a))]
    }
}

/// The root in `z` inside the unit circle for a place.
fn root(x: Option<C>) -> C {
    let Some(x) = x else { return real(0.0) };
    let (c, s) = (real(1.0) - x * 2.0, (-x * (real(1.0) - x)).sqrt() * 2.0);
    let (p, q) = (c + s, c - s);
    if p.norm_sqr() <= q.norm_sqr() { p } else { q }
}

/// `1 + c1 z⁻¹ + c2 z⁻²` with these two roots, which are real or a conjugate pair.
fn pair([p, q]: [C; 2]) -> [f64; 2] {
    [-(p + q).re, (p * q).re]
}

fn level([c1, c2]: [f64; 2], w: f64) -> f64 {
    (real(1.0) + C::cis(-w) * c1 + C::cis(-2.0 * w) * c2).norm()
}

/// An analog filter: the numerator's and the denominator's, from `s²` down, with its frequency at 1.
#[derive(Clone, Copy)]
struct Prototype {
    num: [f64; 3],
    den: [f64; 3],
}

impl Prototype {
    fn new(kind: FilterType, q: f64, gain_db: f64) -> Self {
        let a = 10f64.powf(gain_db / 40.0);
        let (r, s) = (1.0 / q, a.sqrt() / q);
        let (num, den) = match kind {
            FilterType::LowPass => ([0.0, 0.0, 1.0], [1.0, r, 1.0]),
            FilterType::HighPass => ([1.0, 0.0, 0.0], [1.0, r, 1.0]),
            FilterType::BandPass => ([0.0, r, 0.0], [1.0, r, 1.0]),
            FilterType::Notch => ([1.0, 0.0, 1.0], [1.0, r, 1.0]),
            FilterType::AllPass => ([1.0, -r, 1.0], [1.0, r, 1.0]),
            FilterType::Peak => ([1.0, r * a, 1.0], [1.0, r / a, 1.0]),
            FilterType::LowShelf => ([a, a * s, a * a], [a, s, 1.0]),
            FilterType::HighShelf => ([a * a, a * s, a], [1.0, s, a]),
            FilterType::LowPass1 => ([0.0, 0.0, 1.0], [0.0, 1.0, 1.0]),
            FilterType::HighPass1 => ([0.0, 1.0, 0.0], [0.0, 1.0, 1.0]),
        };
        Self { num, den }
    }

    /// Where the square of the level of `n` is zero, in `w²`; `None` for a root that is not there.
    fn squares([n2, n1, n0]: [f64; 3]) -> [Option<C>; 2] {
        if n2 == 0.0 {
            return [(n1 != 0.0).then(|| real(-(n0 / n1).powi(2))), None];
        }
        let (half, product) = (((n1 / n2).powi(2) - 2.0 * n0 / n2) / 2.0, (n0 / n2).powi(2));
        if half == 0.0 && product == 0.0 {
            return [Some(real(0.0)); 2];
        }
        // u² + 2·half·u + product = 0
        let root = real(half * half - product).sqrt();
        let far = if half >= 0.0 { real(-half) - root } else { real(-half) + root };
        [Some(real(product) / far), Some(far)]
    }

    fn level_at(&self, w: f64) -> f64 {
        let at = |[n2, n1, n0]: [f64; 3]| C::new(n0 - n2 * w * w, n1 * w).norm();
        at(self.num) / at(self.den)
    }
}

/// The sections of `kind` with the level of its analog prototype, which is exact at `freq`. The inputs are kept in the
/// ranges [`Coeffs::design`] keeps them in, and the frequency above 20 Hz. A first-order filter leaves its second section empty.
pub(crate) fn design(kind: FilterType, freq: f32, q: f32, gain_db: f32, sample_rate: f32) -> [Coeffs; 2] {
    let sr = f64::from(sane_sr(sample_rate));
    let f = if freq.is_finite() { f64::from(freq).clamp(20.0, sr * 0.49) } else { 1000.0 };
    let q = if q.is_finite() { f64::from(q).clamp(0.025, 100.0) } else { std::f64::consts::FRAC_1_SQRT_2 };
    let g = if gain_db.is_finite() { f64::from(gain_db).clamp(-48.0, 48.0) } else { 0.0 };
    let (proto, warp) = (Prototype::new(kind, q, g), Warp::new(sr));
    let w0 = std::f64::consts::TAU * f / sr;
    let unit = warp.square(place(w0));
    let first_order = matches!(kind, FilterType::LowPass1 | FilterType::HighPass1);

    // The sections' own roots, then the corrections'.
    let roots = |poly| {
        let [p, q] = Prototype::squares(poly).map(|u| warp.places(u.map(|u| u * unit)).map(root));
        if first_order { [pair(p), [0.0; 2]] } else { [pair([p[0], q[0]]), pair([p[1], q[1]])] }
    };
    let (mut num, den) = (roots(proto.num), roots(proto.den));
    if kind == FilterType::Notch {
        // On the unit circle, where rounding must not move it.
        num[0] = [-2.0 * w0.cos(), 1.0];
    }
    // The level is set where the filter has one: at its own frequency for those that stop the lows.
    let (at, wanted) = match kind {
        FilterType::HighPass | FilterType::HighPass1 | FilterType::BandPass => (w0, proto.level_at(1.0)),
        _ => (0.0, proto.level_at(0.0)),
    };
    let [near, far] = [0, 1].map(|i| level(den[i], at) / level(num[i], at));
    let section = |gain: f64, [n1, n2]: [f64; 2], [d1, d2]: [f64; 2]| Coeffs {
        b0: gain as f32,
        b1: (gain * n1) as f32,
        b2: (gain * n2) as f32,
        a1: d1 as f32,
        a2: d2 as f32,
    };
    let c = [section(near * wanted, num[0], den[0]), section(far, num[1], den[1])];
    if c.iter().flat_map(|c| [c.b0, c.b1, c.b2, c.a1, c.a2]).all(f32::is_finite) { c } else { [Coeffs::IDENTITY; 2] }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every kind at low, middle and high frequencies and at several widths and gains, against the analog formula.
    #[test]
    fn filters_keep_their_analog_shape_up_to_20_khz() {
        use FilterType::{BandPass, HighPass, HighPass1, HighShelf, LowPass, LowPass1, LowShelf, Notch, Peak};
        let db = |level: f64| 20.0 * level.max(1e-9).log10();
        // 20 kHz lies so near half of 44.1 kHz that less of the shape is right there.
        for (sr, off) in [(44_100.0f32, 0.75), (48_000.0, 0.4), (96_000.0, 0.1)] {
            for kind in [LowPass, HighPass, BandPass, Notch, Peak, LowShelf, HighShelf, LowPass1, HighPass1] {
                for (freq, q, gain) in
                    [200.0f32, 1000.0, 5000.0, 12_000.0].into_iter().flat_map(|f| [(0.1, 12.0), (0.707, -12.0), (2.0, 18.0)].map(|(q, g)| (f, q, g)))
                {
                    let (c, proto) = (design(kind, freq, q, gain, sr), Prototype::new(kind, f64::from(q), f64::from(gain)));
                    for i in 0..=60 {
                        let f = 20.0 * 1000f32.powf(i as f32 / 60.0);
                        let want = db(proto.level_at(f64::from(f / freq)));
                        let got = f64::from(c[0].magnitude_db(f, sr) + c[1].magnitude_db(f, sr));
                        // Nothing to hear that far down, where a notch is as steep as can be.
                        if want > -40.0 {
                            assert!((got - want).abs() < off, "{kind:?} {freq} Hz Q {q} {gain} dB at {f} Hz, {sr}: {got}, not {want}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn hostile_settings_give_a_stable_filter() {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.0, -1.0, 1e30] {
            for sr in [0.0, 8000.0, 22_050.0, 44_100.0, 192_000.0] {
                for kind in [FilterType::LowPass, FilterType::HighPass1, FilterType::Notch, FilterType::Peak, FilterType::HighShelf] {
                    for [f, q, g] in [[bad, 1.0, 6.0], [20_000.0, bad, 6.0], [20_000.0, 10.0, bad]] {
                        for c in design(kind, f, q, g, sr) {
                            // Both poles are inside the unit circle.
                            assert!(c.a2.abs() < 1.0 && c.a1.abs() < 1.0 + c.a2, "{kind:?} {f} {q} {g} {sr}: {c:?}");
                        }
                    }
                }
            }
        }
    }
}
