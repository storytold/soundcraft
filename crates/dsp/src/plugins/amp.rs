//! Guitar Amp: a preamp of three valve-like stages, tone controls, a power stage and a speaker cabinet.
//!
//! It models no particular amplifier. The parts are the textbook ones: soft clipping, off centre for even
//! harmonics, with a high-pass between the stages as a coupling capacitor makes it, and second-order filters
//! for the tone controls and the cabinet. The values are our own choices, not measured from a product.
//!
//! Clipping makes overtones far above what the sample rate holds, which would fold back as notes that aren't
//! there. So everything that clips runs at several times the sample rate ([`Over`]).

use crate::biquad::{Biquad, Coeffs, FilterType};
use crate::params::{Params, choice, lin, param_plumbing};
use crate::util::{Smoother, Switch, flush, frames_in, sane_channels, sane_sr};
use crate::{Category, ParamInfo, Plugin, PluginInfo, Unit, db_to_gain};

static PARAMS: [ParamInfo; 9] = [
    // A guitar straight into an interface can be far below full scale, and how hard the stages clip follows it.
    lin("input", "Input", -12.0, 36.0, 0.0, Unit::Db),
    choice("voice", "Voice", &["Clean", "Crunch", "Lead"], 1),
    lin("gain", "Gain", 0.0, 10.0, 5.0, Unit::None),
    lin("bass", "Bass", 0.0, 10.0, 5.0, Unit::None),
    lin("mid", "Mid", 0.0, 10.0, 5.0, Unit::None),
    lin("treble", "Treble", 0.0, 10.0, 5.0, Unit::None),
    lin("presence", "Presence", 0.0, 10.0, 5.0, Unit::None),
    choice("cabinet", "Cabinet", &["Off", "Open Back", "Closed Back"], 2),
    lin("output", "Output", -36.0, 12.0, 0.0, Unit::Db),
];

pub static AMP_INFO: PluginInfo = PluginInfo {
    id: "guitar_amp",
    name: "Guitar Amp",
    short_name: "Amp",
    category: Category::Harmonic,
    params: &PARAMS,
    is_instrument: false,
    audiosuite: true,
};

/// What makes a voice: the gain of each stage in dB, at Gain 0 and what Gain 10 adds, how far off centre the
/// stages clip, how much of the lows goes in, and the level in dB it is brought back to, given as the gains are.
struct Voice {
    stages: [(f32, f32); STAGES],
    bias: f32,
    lows: f32,
    level: (f32, f32),
}

const STAGES: usize = 3;

static VOICES: [Voice; 3] = [
    Voice { stages: [(-6.0, 16.0), (0.0, 4.0), (0.0, 0.0)], bias: 0.10, lows: 0.9, level: (4.0, -8.0) },
    Voice { stages: [(6.0, 20.0), (4.0, 10.0), (0.0, 4.0)], bias: 0.25, lows: 0.6, level: (-10.5, -5.0) },
    Voice { stages: [(16.0, 16.0), (10.0, 10.0), (4.0, 6.0)], bias: 0.30, lows: 0.35, level: (-16.0, 0.0) },
];

/// Below this the voice decides how much goes into the first stage: lows clip into mud.
const LOWS_HZ: f32 = 220.0;
/// The high-pass between two stages.
const COUPLING_HZ: f32 = 35.0;
/// Below what a guitar plays, so that only the offset goes.
const BLOCKING_HZ: f32 = 12.0;
/// The low-pass after each stage.
const STAGE_TOP_HZ: f32 = 9_000.0;

/// A cabinet: its filters, as type, frequency, Q and gain.
type Cabinet = [(FilterType, f32, f32, f32); 6];

/// One 12-inch speaker, open at the back: lighter in the lows, with a bright edge.
const OPEN: Cabinet = [
    (FilterType::HighPass, 90.0, 0.8, 0.0),
    (FilterType::Peak, 130.0, 1.2, 2.5),
    (FilterType::Peak, 450.0, 0.9, -3.0),
    (FilterType::Peak, 2_600.0, 1.1, 5.0),
    (FilterType::LowPass, 5_200.0, 0.9, 0.0),
    (FilterType::LowPass, 6_500.0, 0.6, 0.0),
];
/// Four of them in a closed box: a push in the lows and less of the highest treble.
const CLOSED: Cabinet = [
    (FilterType::HighPass, 70.0, 0.9, 0.0),
    (FilterType::Peak, 110.0, 1.3, 4.5),
    (FilterType::Peak, 400.0, 0.8, -4.0),
    (FilterType::Peak, 2_200.0, 1.0, 4.0),
    (FilterType::LowPass, 4_400.0, 0.9, 0.0),
    (FilterType::LowPass, 5_500.0, 0.6, 0.0),
];

/// The most that goes in, above what a full-scale guitar reaches with Input at its top. The amp's own clipping comes
/// after the upsampling: a limit met before it would fold overtones back.
const MOST: f32 = 256.0;

/// Samples the up- and downsampling take together.
const OVER_LATENCY: usize = 24;

/// The low-pass between the sample rate and `factor` times it, used on the way up and on the way down.
struct Over {
    factor: usize,
    /// On the way down.
    taps: Vec<f32>,
    /// On the way up: the taps each of the `factor` samples made of one is worked out with.
    up: Vec<Vec<f32>>,
}

/// The sum of the products, in lanes the compiler can take several at a time of.
fn dot(a: &[f32], b: &[f32]) -> f32 {
    const LANES: usize = 8;
    let mut sums = [0.0f32; LANES];
    let ((xs, x_rest), (ys, y_rest)) = (a.as_chunks::<LANES>(), b.as_chunks::<LANES>());
    for (x, y) in xs.iter().zip(ys) {
        for ((s, x), y) in sums.iter_mut().zip(x).zip(y) {
            *s += x * y;
        }
    }
    sums.iter().sum::<f32>() + x_rest.iter().zip(y_rest).map(|(x, y)| x * y).sum::<f32>()
}

/// Clips softly to ±1: a fraction close to `tanh`, flat where it gets there.
fn soft(x: f32) -> f32 {
    let x = x.clamp(-3.0, 3.0);
    x * (27.0 + x * x) / (27.0 + 9.0 * x * x)
}

impl Over {
    fn new(sr: f32) -> Self {
        // 44.1 and 48 kHz run at four times, twice that at twice, and more as it is.
        let factor = if sr < 80_000.0 {
            4
        } else if sr < 160_000.0 {
            2
        } else {
            1
        };
        let half = (factor * OVER_LATENCY / 2) as f64;
        let weight = |i: usize| {
            let d = i as f64 - half;
            let x = std::f64::consts::PI * d / factor as f64;
            let sinc = if d == 0.0 { 1.0 } else { x.sin() / x };
            sinc * crate::offline::bessel_i0(8.0 * (1.0 - (d / half).powi(2)).max(0.0).sqrt())
        };
        let taps: Vec<f64> = (0..=factor * OVER_LATENCY).map(weight).collect();
        let sum: f64 = taps.iter().sum();
        // Padded to the same length, so that all go through `dot` alike.
        let phase = |k: usize| {
            let mut row: Vec<f32> = taps.iter().skip(k).step_by(factor).map(|t| (t / sum) as f32 * factor as f32).collect();
            row.resize(OVER_LATENCY + 1, 0.0);
            row
        };
        Self { factor, up: (0..factor).map(phase).collect(), taps: taps.iter().map(|t| (t / sum) as f32).collect() }
    }

    /// Passes `x` through `stage` at the higher rate, [`OVER_LATENCY`] samples late.
    fn run(&self, c: &mut Channel, x: f32, mut stage: impl FnMut(&mut Channel, f32) -> f32) -> f32 {
        c.up.push(x);
        let mut out = 0.0;
        for (phase, taps) in self.up.iter().enumerate() {
            let y = stage(c, dot(c.up.latest(), taps));
            c.down.push(y);
            // The first of them stands at `x`'s own time; the others lie between it and the next.
            if phase == 0 {
                out = dot(c.down.latest(), &self.taps);
            }
        }
        out
    }
}

/// The latest samples in one run, however far they have come: each is written twice.
#[derive(Default)]
struct History {
    buf: Vec<f32>,
    at: usize,
}

impl History {
    fn new(len: usize) -> Self {
        Self { buf: vec![0.0; 2 * len.max(1)], at: 0 }
    }

    fn push(&mut self, x: f32) {
        let len = self.buf.len() / 2;
        self.at = if self.at == 0 { len - 1 } else { self.at - 1 };
        for i in [self.at, self.at + len] {
            if let Some(slot) = self.buf.get_mut(i) {
                *slot = x;
            }
        }
    }

    /// The newest first.
    fn latest(&self) -> &[f32] {
        self.buf.get(self.at..self.at + self.buf.len() / 2).unwrap_or(&[])
    }
}

/// The filter coefficients of the clipping part, for its rate.
#[derive(Clone, Copy, Default)]
struct Rates {
    lows: f32,
    coupling: f32,
    top: f32,
}

/// One channel's state.
struct Channel {
    up: History,
    down: History,
    /// The lows going in, and per stage what the high-pass takes away and what the low-pass holds.
    lows: f32,
    dc: [f32; STAGES],
    top: [f32; STAGES],
    tone: [Biquad; 3],
    presence: Biquad,
    /// The offset the last clip gives a lopsided wave.
    offset: f32,
    cabinets: [[Biquad; 6]; 2],
}

impl Channel {
    fn new(over: &Over, sr: f32) -> Self {
        let cabinet = |c: &Cabinet| c.map(|(kind, f, q, db)| Biquad::design(kind, f, q, db, sr));
        Self {
            up: History::new(OVER_LATENCY + 1),
            down: History::new(over.taps.len()),
            lows: 0.0,
            dc: [0.0; STAGES],
            top: [0.0; STAGES],
            tone: std::array::from_fn(|_| Biquad::new(Coeffs::IDENTITY)),
            presence: Biquad::new(Coeffs::IDENTITY),
            offset: 0.0,
            cabinets: [cabinet(&OPEN), cabinet(&CLOSED)],
        }
    }

    fn reset(&mut self) {
        self.up.buf.fill(0.0);
        self.down.buf.fill(0.0);
        (self.lows, self.offset, self.dc, self.top) = (0.0, 0.0, [0.0; STAGES], [0.0; STAGES]);
        self.tone.iter_mut().chain([&mut self.presence]).chain(self.cabinets.iter_mut().flatten()).for_each(Biquad::reset);
    }

    /// One sample through everything that clips, at the higher rate.
    fn clip(&mut self, x: f32, set: &Setting, r: Rates) -> f32 {
        self.lows = flush(x + (self.lows - x) * r.lows);
        let mut y = x - self.lows * (1.0 - set.lows);
        // What a stage gives at rest is taken off, so that silence stays silence.
        let (mut bias, mut rest) = (set.bias, soft(set.bias));
        for ((gain, dc), top) in set.gains.iter().zip(&mut self.dc).zip(&mut self.top) {
            // The stages take turns at which side they clip harder, as valves that turn the signal over do.
            y = soft(gain * y + bias) - rest;
            *dc = flush(y + (*dc - y) * r.coupling);
            *top = flush(y - *dc + (*top - y + *dc) * r.top);
            y = *top;
            (bias, rest) = (-bias, -rest);
        }
        for f in &mut self.tone {
            y = f.process_sample(y);
        }
        soft(1.4 * y)
    }
}

/// The smoothed settings for one sample.
struct Setting {
    gains: [f32; STAGES],
    bias: f32,
    lows: f32,
}

/// See the module.
pub struct GuitarAmp {
    p: Params,
    sr: f32,
    over: Over,
    rates: Rates,
    /// The pole that takes the offset off what comes out, at the plain rate.
    blocking: f32,
    channels: Vec<Channel>,
    /// The gain of each stage in dB, so that it moves evenly.
    gains: [Smoother; STAGES],
    bias: Smoother,
    lows: Smoother,
    level: Smoother,
    input: Smoother,
    /// Bass, Mid, Treble and Presence.
    knobs: [Smoother; 4],
    cabinet: Switch,
    /// Samples until the tone filters follow their knobs again.
    due: usize,
}

/// Samples between two steps of a tone filter that moves.
const TONE_STEP: usize = 16;

impl Default for GuitarAmp {
    fn default() -> Self {
        Self::new()
    }
}

impl GuitarAmp {
    pub fn new() -> Self {
        let mut a = Self {
            p: Params::new(&PARAMS),
            sr: 48_000.0,
            over: Over::new(48_000.0),
            rates: Rates::default(),
            blocking: 0.0,
            channels: Vec::new(),
            gains: std::array::from_fn(|_| Smoother::new(0.0)),
            bias: Smoother::new(0.0),
            lows: Smoother::new(1.0),
            level: Smoother::new(1.0),
            input: Smoother::new(1.0),
            knobs: std::array::from_fn(|_| Smoother::new(5.0)),
            cabinet: Switch::new(),
            due: 0,
        };
        a.update();
        a
    }

    fn update(&mut self) {
        let Some(voice) = VOICES.get(self.p.choice(1)) else { return };
        let gain = self.p.v(2) / 10.0;
        for (s, (from, adds)) in self.gains.iter_mut().zip(voice.stages) {
            s.set(from + adds * gain);
        }
        self.input.set(db_to_gain(self.p.v(0)));
        self.bias.set(voice.bias);
        self.lows.set(voice.lows);
        self.level.set(db_to_gain(voice.level.0 + voice.level.1 * gain + self.p.v(8)));
        for (i, s) in self.knobs.iter_mut().enumerate() {
            s.set(self.p.v(3 + i));
        }
    }

    fn smoothers(&mut self) -> impl Iterator<Item = &mut Smoother> {
        self.gains.iter_mut().chain(&mut self.knobs).chain([&mut self.bias, &mut self.lows, &mut self.level, &mut self.input])
    }

    /// Sets the tone filters from their knobs, which stand flat in the middle.
    fn set_tone(&mut self) {
        let [bass, mid, treble, presence] = [0, 1, 2, 3].map(|i| self.knobs.get(i).map_or(0.0, |k| k.value() - 5.0));
        let rate = self.sr * self.over.factor as f32;
        for c in &mut self.channels {
            let bands = [
                (FilterType::LowShelf, 120.0, 0.7, 2.4 * bass),
                (FilterType::Peak, 650.0, 0.7, 2.0 * mid),
                (FilterType::HighShelf, 2_200.0, 0.7, 2.4 * treble),
            ];
            for (f, (kind, hz, q, db)) in c.tone.iter_mut().zip(bands) {
                f.set(kind, hz, q, db, rate);
            }
            c.presence.set(FilterType::HighShelf, 3_800.0, 0.8, 1.6 * presence, self.sr);
        }
    }
}

impl Plugin for GuitarAmp {
    param_plumbing!(AMP_INFO);

    fn prepare(&mut self, sample_rate: f32, _max_block: usize, channels: usize) {
        self.sr = sane_sr(sample_rate);
        self.over = Over::new(self.sr);
        let rate = self.sr * self.over.factor as f32;
        let pole = |hz: f32| (-std::f32::consts::TAU * hz / rate).exp();
        self.rates = Rates { lows: pole(LOWS_HZ), coupling: pole(COUPLING_HZ), top: pole(STAGE_TOP_HZ) };
        self.blocking = (-std::f32::consts::TAU * BLOCKING_HZ / self.sr).exp();
        self.channels = (0..sane_channels(channels)).map(|_| Channel::new(&self.over, self.sr)).collect();
        let sr = self.sr;
        self.smoothers().for_each(|s| s.set_time(20.0, sr));
        self.cabinet.prepare(self.sr);
        self.update();
        self.reset();
    }

    fn reset(&mut self) {
        self.channels.iter_mut().for_each(Channel::reset);
        self.smoothers().for_each(Smoother::snap);
        self.cabinet.reset();
        self.due = 0;
        self.set_tone();
    }

    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let ch = self.channels.len().min(io.len());
        let frames = frames_in(io, frames, ch);
        let wanted = self.p.choice(7);
        for n in 0..frames {
            let moving = self.knobs.iter().any(Smoother::settling);
            self.knobs.iter_mut().for_each(|k| {
                k.next();
            });
            if moving && self.due == 0 {
                self.due = TONE_STEP;
            }
            if self.due > 0 {
                self.due -= 1;
                if self.due == 0 {
                    self.set_tone();
                }
            }
            let set = Setting { gains: self.gains.each_mut().map(|g| db_to_gain(g.next())), bias: self.bias.next(), lows: self.lows.next() };
            let (input, level) = (self.input.next(), self.level.next());
            self.cabinet.follow(wanted);
            let cabinet = self.cabinet;
            for (buf, c) in io.iter_mut().zip(&mut self.channels) {
                let Some(x) = buf.get_mut(n) else { continue };
                let driven = if x.is_finite() { (*x * input).clamp(-MOST, MOST) } else { 0.0 };
                let y = self.over.run(c, driven, |c, y| c.clip(y, &set, self.rates));
                let y = c.presence.process_sample(y);
                c.offset = flush(y + (c.offset - y) * self.blocking);
                let y = y - c.offset;
                // Both always run, so that a switch finds them ready.
                let [open, closed] = c.cabinets.each_mut().map(|fs| fs.iter_mut().fold(y, |y, f| f.process_sample(y)));
                let pick = |i: usize| [y, open, closed].get(i).copied().unwrap_or(y);
                let y = if cabinet.fading() { cabinet.mix(pick(cabinet.from), pick(cabinet.to)) } else { pick(cabinet.to) };
                *x = y * level;
            }
        }
    }

    fn latency(&self) -> usize {
        OVER_LATENCY
    }

    /// The lowest filters ring for a few cycles.
    fn tail_samples(&self) -> usize {
        OVER_LATENCY + (self.sr * 0.1) as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A click comes out the same on both sides of the latency the amp reports, at every factor.
    #[test]
    fn the_oversampling_takes_the_samples_the_amp_reports() {
        for sr in [48_000.0, 96_000.0, 192_000.0] {
            let over = Over::new(sr);
            let mut c = Channel::new(&over, sr);
            let out: Vec<f32> = (0..=2 * OVER_LATENCY).map(|n| over.run(&mut c, if n == 0 { 1.0 } else { 0.0 }, |_, y| y)).collect();
            for d in 1..OVER_LATENCY {
                let [before, after] = [out[OVER_LATENCY - d], out[OVER_LATENCY + d]];
                assert!((before - after).abs() < 1e-4, "{sr} Hz, {d} samples off: {before} and {after}");
            }
        }
    }
}
