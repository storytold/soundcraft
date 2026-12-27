//! Console Color: the light saturation a track picks up in a large analogue console, by a Dry/Wet amount.
//!
//! The curves and the high-pass come from Airwindows' Channel, by Chris Johnson (MIT, see NOTICE): its Spiral and Density
//! saturations, and a capacitor whose size changes with what is on it. Three things are added:
//! - second harmonic, which those symmetrical curves have none of and measurements of such consoles show as the strongest: at
//!   10 % a full-scale tone has it at about -60 dB, as measured;
//! - soft sounds keep their level, so it isn't liked just for being louder;
//! - what the curves add is worked out at a higher sample rate, so that harmonics above what the session's rate can hold are
//!   taken out instead of coming back as wrong notes. That takes a few samples ([`Plugin::latency`]), by which the dry sound
//!   is held back exactly: at 0 % it is untouched.

use crate::params::{Params, lin, param_plumbing};
use crate::util::{DcBlocker, Smoother, frames_in, sane_channels, sane_sr};
use crate::{Category, ParamInfo, Plugin, PluginInfo, Unit, db_to_gain};

static PARAMS: [ParamInfo; 3] = [
    lin("amount", "Dry/Wet", 0.0, 100.0, 50.0, Unit::Percent),
    lin("drive", "Drive", -12.0, 18.0, 0.0, Unit::Db),
    lin("balance", "2nd / 3rd Harmonic", -100.0, 100.0, 0.0, Unit::Percent),
];

pub static INFO: PluginInfo = PluginInfo {
    id: "console_color",
    name: "Console Color",
    short_name: "Color",
    category: Category::Harmonic,
    params: &PARAMS,
    is_instrument: false,
    audiosuite: true,
};

/// Second harmonic, beside the input squared.
const EVEN: f64 = 0.018;
/// The capacitor's corner, as Channel sets it for the console this is after.
const CORNER_HZ: f64 = 17.2;
/// The loudest the curves are asked about: 36 dB over full scale.
const MOST: f64 = 64.0;
/// The longest the dry sound is held back, in samples.
const LONGEST: usize = 4;

/// The all-pass coefficients of the half-band filters: a steep one next to the session's rate, and a gentle one where there
/// is room.
const STEEP: [f64; 6] = [0.068204076045, 0.240270357972, 0.448676235926, 0.641122367146, 0.79999756369, 0.934482235535];
const GENTLE: [f64; 4] = [0.067013490646, 0.246876758233, 0.499129126676, 0.809598426383];

/// Keeps one half of the band of a sound at twice the rate: two chains of all-passes, one for each of two samples.
#[derive(Clone, Copy)]
struct HalfBand<const N: usize> {
    by: [f64; N],
    /// What went into and came out of each all-pass last.
    last: [(f64, f64); N],
}

impl<const N: usize> HalfBand<N> {
    fn new(by: [f64; N]) -> Self {
        Self { by, last: [(0.0, 0.0); N] }
    }

    #[inline]
    fn chain(&mut self, first: usize, mut x: f64) -> f64 {
        for (by, last) in self.by.iter().zip(&mut self.last).skip(first).step_by(2) {
            let y = by * (x - last.1) + last.0;
            *last = (x, y);
            x = y;
        }
        x
    }

    /// One sample made two.
    fn up(&mut self, x: f64) -> [f64; 2] {
        [self.chain(0, x), self.chain(1, x)]
    }

    /// Two samples made one.
    fn down(&mut self, [a, b]: [f64; 2]) -> f64 {
        // The first of the two waits a sample in the other chain, as in `up`.
        0.5 * (self.chain(0, b) + self.chain(1, a))
    }

    fn settle(&mut self) {
        for (x, y) in &mut self.last {
            for v in [x, y] {
                if !(v.abs() > 1e-20 && v.is_finite()) {
                    *v = 0.0;
                }
            }
        }
    }
}

/// How the curves are set, for one sample.
#[derive(Clone, Copy)]
struct Curve {
    drive: f64,
    /// One over it.
    back: f64,
    even: f64,
    odd: f64,
    /// How much of the odd part is Density, the thicker of the two.
    dense: f64,
}

impl Curve {
    fn new(drive: f64, balance: f64) -> Self {
        let (less, more) = (balance.min(0.0), balance.max(0.0));
        let back = 1.0 / drive;
        Self { drive, back, even: EVEN * (1.0 - balance), odd: 1.0 + 0.8 * less, dense: 0.6 + 0.4 * more }
    }

    /// What the console adds to `x`; hardly anything when it is soft.
    #[inline]
    fn adds(&self, x: f64) -> f64 {
        use std::f64::consts::FRAC_PI_2;
        let v = x * self.drive;
        // Density: a sine that ends at its top.
        let d = v.clamp(-1.0, 1.0) * FRAC_PI_2;
        let q = d * d;
        let density =
            v.clamp(-1.0, 1.0) * (1.0 + q * (-1.0 / 6.0 + q * (1.0 / 120.0 + q * (-1.0 / 5040.0 + q * (1.0 / 362_880.0 - q / 39_916_800.0)))));
        // Spiral: sin(y·|y|) / |y|. It ends at its top too, where Channel lets it turn back down a little.
        const SLOPE: f64 = 1.253_314_137_315_5;
        const BACK: f64 = 1.0 / SLOPE;
        const TOP: f64 = 1.079_655;
        let y = (v * SLOPE).clamp(-TOP, TOP);
        let q = (y * y) * (y * y);
        let spiral = y * BACK * (1.0 + q * (-1.0 / 6.0 + q * (1.0 / 120.0 + q * (-1.0 / 5040.0 + q / 362_880.0))));
        let odd = spiral + (density - spiral) * self.dense - v;
        let even = v * v / (1.0 + v * v);
        (odd * self.odd + even * self.even) * self.back
    }
}

/// One channel's filters and what waits in them.
#[derive(Clone)]
struct Lane {
    steep_up: HalfBand<6>,
    steep_down: HalfBand<6>,
    gentle_up: HalfBand<4>,
    gentle_down: HalfBand<4>,
    dc: DcBlocker,
    /// What the capacitor holds.
    held: f64,
    dry: [f32; LONGEST],
}

impl Lane {
    fn new(sr: f32) -> Self {
        Self {
            steep_up: HalfBand::new(STEEP),
            steep_down: HalfBand::new(STEEP),
            gentle_up: HalfBand::new(GENTLE),
            gentle_down: HalfBand::new(GENTLE),
            dc: DcBlocker::new(5.0, sr),
            held: 0.0,
            dry: [0.0; LONGEST],
        }
    }

    /// `curve.adds(x)`, without the harmonics the session's rate can't hold.
    #[inline]
    fn adds(&mut self, x: f64, rate: Rate, curve: &Curve) -> f64 {
        match rate {
            Rate::Low => {
                let twice = self.steep_up.up(x).map(|x| curve.adds(x));
                self.steep_down.down(twice)
            }
            Rate::High => {
                let twice = self.gentle_up.up(x).map(|x| curve.adds(x));
                self.gentle_down.down(twice)
            }
            Rate::Enough => curve.adds(x),
        }
    }
}

/// The session's rate, for the curves: worked out at twice it, with a filter steep enough, or at the rate itself.
#[derive(Clone, Copy, PartialEq)]
enum Rate {
    Low,
    High,
    Enough,
}

impl Rate {
    fn of(sr: f32) -> Self {
        if sr < 60_000.0 {
            Self::Low
        } else if sr < 120_000.0 {
            Self::High
        } else {
            Self::Enough
        }
    }

    /// How many samples the filters take, for most of what is heard.
    fn late(self) -> usize {
        match self {
            Self::Low => 3,
            Self::High => 2,
            Self::Enough => 0,
        }
    }
}

pub struct ConsoleColor {
    p: Params,
    sr: f32,
    lanes: Vec<Lane>,
    amount: Smoother,
    drive: Smoother,
    balance: Smoother,
    /// Nothing has played since the last reset, so it starts as it is set.
    fresh: bool,
    at: usize,
}

impl Default for ConsoleColor {
    fn default() -> Self {
        Self::new()
    }
}

impl ConsoleColor {
    pub fn new() -> Self {
        let mut c = Self {
            p: Params::new(&PARAMS),
            sr: 48_000.0,
            lanes: Vec::new(),
            amount: Smoother::new(0.5),
            drive: Smoother::new(1.0),
            balance: Smoother::new(0.0),
            fresh: true,
            at: 0,
        };
        c.update();
        c
    }

    fn update(&mut self) {
        self.amount.set(self.p.v(0) / 100.0);
        self.drive.set(db_to_gain(self.p.v(1)));
        self.balance.set(self.p.v(2) / 100.0);
    }
}

impl Plugin for ConsoleColor {
    param_plumbing!(INFO);

    fn latency(&self) -> usize {
        Rate::of(self.sr).late()
    }

    fn prepare(&mut self, sample_rate: f32, _max_block: usize, channels: usize) {
        self.sr = sane_sr(sample_rate);
        self.lanes = vec![Lane::new(self.sr); sane_channels(channels)];
        for s in [&mut self.amount, &mut self.drive, &mut self.balance] {
            s.set_time(20.0, self.sr);
        }
        self.update();
        self.reset();
    }

    fn reset(&mut self) {
        let sr = self.sr;
        self.lanes.iter_mut().for_each(|l| *l = Lane::new(sr));
        self.fresh = true;
        self.at = 0;
    }

    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let ch = self.lanes.len().min(io.len());
        let frames = frames_in(io, frames, ch);
        if frames > 0 && std::mem::take(&mut self.fresh) {
            for s in [&mut self.amount, &mut self.drive, &mut self.balance] {
                s.snap();
            }
        }
        let rate = Rate::of(self.sr);
        let late = rate.late();
        let mut curve = Curve::new(f64::from(self.drive.value()), f64::from(self.balance.value()));
        let leak = (std::f64::consts::TAU * CORNER_HZ / f64::from(self.sr)).min(0.5);
        for n in 0..frames {
            let wet = f64::from(self.amount.next());
            if self.drive.settling() || self.balance.settling() {
                curve = Curve::new(f64::from(self.drive.next()), f64::from(self.balance.next()));
            }
            for (buf, l) in io.iter_mut().zip(&mut self.lanes) {
                let Some(out) = buf.get_mut(n) else { continue };
                let x = if out.is_finite() { *out } else { 0.0 };
                l.dry[self.at % LONGEST] = x;
                let dry = l.dry[(self.at + LONGEST - late) % LONGEST];
                // Far over full scale there is only the top of the curves.
                let added = l.adds(f64::from(x).clamp(-MOST, MOST), rate, &curve);
                let added = f64::from(l.dc.process(added as f32));
                // The more there is on the capacitor one way round, the less it lets through.
                let (d, on) = (f64::from(dry), f64::from(dry).clamp(-MOST, MOST));
                l.held += leak * (1.0 - on.clamp(-4.0, 4.0) / 4.0) * (on - l.held);
                *out = if wet > 0.0 { (d + wet * (added - l.held)) as f32 } else { dry };
            }
            self.at = (self.at + 1) % LONGEST;
        }
        for l in &mut self.lanes {
            l.steep_up.settle();
            l.steep_down.settle();
            l.gentle_up.settle();
            l.gentle_down.settle();
            if !(l.held.abs() > 1e-20 && l.held.is_finite()) {
                l.held = 0.0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A second of a sine through it, once it has settled.
    fn played(rate: u32, hz: f64, level: f64, set: &[(&str, f32)]) -> Vec<f64> {
        let mut c = ConsoleColor::new();
        set.iter().for_each(|(id, v)| assert!(c.set_param(id, *v)));
        c.prepare(rate as f32, 512, 1);
        let sine = |i: usize| (level * (std::f64::consts::TAU * hz * i as f64 / f64::from(rate)).sin()) as f32;
        let mut io = vec![(0..rate as usize * 2).map(sine).collect::<Vec<_>>()];
        c.process(&mut io, rate as usize * 2);
        io[0][rate as usize..].iter().map(|x| f64::from(*x)).collect()
    }

    /// How loud `hz`, a whole number, is, in dB beside `level`.
    fn part(x: &[f64], hz: f64, level: f64) -> f64 {
        let w = std::f64::consts::TAU * hz / x.len() as f64;
        let (re, im) = x.iter().enumerate().fold((0.0, 0.0), |(re, im), (i, v)| (re + v * (w * i as f64).cos(), im + v * (w * i as f64).sin()));
        20.0 * ((re * re + im * im).sqrt() * 2.0 / x.len() as f64 / level).max(1e-12).log10()
    }

    #[test]
    fn at_nothing_it_only_waits() {
        for rate in [44_100, 48_000, 96_000, 192_000] {
            let mut c = ConsoleColor::new();
            // Set once it is ready, as a session does.
            c.prepare(rate as f32, 64, 2);
            assert!(c.set_param("amount", 0.0));
            let x: Vec<f32> = (0..500).map(|i| ((i * 7919) % 1000) as f32 / 500.0 - 1.0).collect();
            let mut io = vec![x.clone(), x.clone()];
            c.process(&mut io, 500);
            let late = c.latency();
            assert_eq!(&io[1][late..], &x[..500 - late], "{rate}");
        }
    }

    #[test]
    fn harmonics_are_those_of_a_console_and_grow_with_the_amount() {
        // A tenth of the way, a full-scale tone has what was measured: the second at -60 dB.
        let x = played(48_000, 100.0, 1.0, &[("amount", 10.0)]);
        assert!((part(&x, 200.0, 1.0) + 60.0).abs() < 2.0, "{}", part(&x, 200.0, 1.0));
        // At -12 dBFS: both, softly; more of each with more of it; hardly any when soft.
        let level = 0.25;
        let all = |amount: f32, level: f64| {
            let x = played(48_000, 1000.0, level, &[("amount", amount)]);
            [2.0, 3.0].map(|n| part(&x, 1000.0 * n, level))
        };
        let (half, full, soft) = (all(50.0, level), all(100.0, level), all(100.0, 0.01));
        assert!((-54.0..-44.0).contains(&full[0]) && (-54.0..-42.0).contains(&full[1]), "{full:?}");
        assert!(full.iter().zip(half).all(|(f, h)| (f - h - 6.0).abs() < 0.5), "{half:?} {full:?}");
        assert!(soft[0] < -70.0 && soft[1] < -90.0, "{soft:?}");
        // The balance leans to one or the other.
        let x = played(48_000, 1000.0, level, &[("amount", 100.0), ("balance", -100.0)]);
        assert!(part(&x, 2000.0, level) > full[0] + 5.0 && part(&x, 3000.0, level) < full[1] - 10.0);
        let x = played(48_000, 1000.0, level, &[("amount", 100.0), ("balance", 100.0)]);
        let odd = [2000.0, 3000.0].map(|hz| part(&x, hz, level));
        assert!(odd[0] < full[0] - 15.0 && odd[1] > full[1] + 2.0, "{odd:?} {full:?}");
    }

    #[test]
    fn the_sound_keeps_its_level_and_its_top() {
        for rate in [44_100, 48_000, 96_000, 192_000] {
            for hz in [60.0, 1000.0, 10_000.0, 18_000.0] {
                let x = played(rate, hz, 0.05, &[("amount", 100.0)]);
                assert!(part(&x, hz, 0.05).abs() < 0.4, "{rate} {hz}: {}", part(&x, hz, 0.05));
            }
            // Loud, it rounds the peaks by as much high up as low down.
            let [low, high] = [200.0, 9000.0].map(|hz| part(&played(rate, hz, 0.9, &[("amount", 100.0)]), hz, 0.9));
            assert!((-3.5..-1.0).contains(&low) && (low - high).abs() < 1.2, "{rate}: {low} {high}");
        }
    }

    #[test]
    fn harmonics_too_high_for_the_rate_do_not_come_back() {
        // The third harmonic of 11 kHz is 33 kHz, which would come back at 15 kHz, and the fifth, 55, at 7.
        let x = played(48_000, 11_000.0, 0.7, &[("amount", 100.0)]);
        for wrong in [15_000.0, 7000.0, 4000.0, 19_000.0] {
            assert!(part(&x, wrong, 0.7) < -75.0, "{wrong}: {}", part(&x, wrong, 0.7));
        }
    }

    #[test]
    fn anything_goes_through_without_harm() {
        let mut c = ConsoleColor::new();
        c.prepare(48_000.0, 512, 2);
        assert!(c.set_param("amount", 100.0) && c.set_param("drive", 18.0));
        let mut io = vec![[f32::NAN, f32::INFINITY, 1e30, -1e30, 4.0, -4.0, 0.0, 0.5].repeat(64); 2];
        c.process(&mut io, 512);
        assert!(io.iter().flatten().all(|x| x.is_finite()));
        let mut io = vec![vec![0.0; 96_000]; 2];
        c.process(&mut io, 96_000);
        assert!(io[0][90_000..].iter().all(|x| x.abs() < 1e-3), "silence comes back");
    }
}
