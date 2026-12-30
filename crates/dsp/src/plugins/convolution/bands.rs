//! What Convolution Reverb does to a response band by band: how long each band rings
//! ([`analyse`]), the response split into its bands ([`Split`]), and how each band's Decay and
//! Level change it ([`Shape`]).

use rustfft::FftPlanner;
use rustfft::num_complex::Complex32;

/// The bands, lowest first.
pub const BANDS: usize = 5;
/// Where one band hands over to the next, in Hz.
pub const CROSSOVERS: [f32; BANDS - 1] = [150.0, 600.0, 2500.0, 6000.0];
/// Each crossover is spread over this many octaves.
const SPREAD: f32 = 0.5;
/// The lines [`analyse`] measures, spread evenly over the bands: this many in each.
pub const LINES_PER_BAND: usize = 5;
/// The pitches the lines cover, in Hz.
const LOWEST: f32 = 40.0;
const HIGHEST: f32 = 16_000.0;
/// The frames of the measurement, and how far apart they begin at 48 kHz.
const FRAME: usize = 2048;
const HOP: usize = 512;
/// At most this many frames are kept of a response: a longer one is measured at wider steps.
const MOST_FRAMES: usize = 1200;
/// How long the filters between the bands are heard to ring, before a sound and after it, in seconds.
const RINGS: f32 = 0.08;
/// The response sets in where it first comes this close to its loudest sample: before that it's a gap.
const ONSET: f32 = 0.1;
/// Nothing is measured below this, against the loudest frame.
const FLOOR_DB: f32 = -90.0;
/// A band that is made to ring longer is raised by no more than this.
const MOST_GAIN: f32 = 100.0;
/// The gains of a stretch this long run in a straight line.
const STEP: usize = 64;

/// How a response rings, as [`analyse`] measured it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Ringing {
    /// How long the response is, in seconds.
    pub seconds: f32,
    /// When it sets in, in seconds. Decay counts from here: a gap before the room is no part of how it rings.
    pub start: f32,
    /// The time each band takes to fall by 60 dB, in seconds; 0 for a band with nothing in it.
    pub decay: [f32; BANDS],
    /// When each band has sunk into the noise at the response's end, in seconds.
    pub end: [f32; BANDS],
    /// The time from one frame of `lines` to the next, in seconds.
    pub step: f32,
    /// How loud each line is over time, in dB below the loudest: lowest pitch first,
    /// [`LINES_PER_BAND`] for each band.
    pub lines: Vec<Vec<f32>>,
}

impl Ringing {
    /// By how many dB band `b` differs from the recording `seconds` into it, when it plays `level` dB louder and rings
    /// `share` times as long.
    pub fn change_db(&self, b: usize, level: f32, share: f32, seconds: f32) -> f32 {
        let bend = self.bend(b, 1.0, share, 1000.0);
        level + bend.rate * bend.after(seconds * 1000.0) * 20.0 / std::f32::consts::LN_10
    }

    fn bend(&self, b: usize, level: f32, share: f32, sr: f32) -> Bend {
        let mut bend = Bend { level, start: self.start * sr, ..EVEN };
        let (Some(&decay), Some(&end)) = (self.decay.get(b), self.end.get(b)) else { return bend };
        if decay > 0.0 && share > 0.0 && (share - 1.0).abs() > 1e-6 {
            bend.rate = -(1000.0_f32.ln()) / (decay * sr) * (1.0 / share - 1.0);
            // Longer raises the band only as far as it can be told from the noise it ends in.
            bend.until = if bend.rate > 0.0 { ((end - self.start).max(0.0) * sr).min(MOST_GAIN.ln() / bend.rate) } else { f32::MAX };
        }
        bend
    }
}

fn sane(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

/// The pitch at the top of line `i`, in Hz.
fn edge(i: usize) -> f32 {
    let (band, within) = (i / LINES_PER_BAND, (i % LINES_PER_BAND) as f32 / LINES_PER_BAND as f32);
    let bound = |b: usize| if b == 0 { LOWEST } else { CROSSOVERS.get(b - 1).copied().unwrap_or(HIGHEST) };
    bound(band) * (bound(band + 1) / bound(band)).powf(within)
}

/// Measures how each band of a response rings. Allocates and transforms: not for the audio thread.
pub fn analyse(channels: &[&[f32]], sample_rate: f32) -> Ringing {
    let frames = channels.iter().map(|c| c.len()).max().unwrap_or(0);
    let lines = BANDS * LINES_PER_BAND;
    if frames == 0 || !sample_rate.is_finite() || sample_rate < 1.0 {
        return Ringing::default();
    }
    let hop = ((HOP as f32 * sample_rate / 48_000.0) as usize).max(1).max(frames.div_ceil(MOST_FRAMES));
    let size = ((FRAME as f32 * sample_rate / 48_000.0) as usize).max(16).next_power_of_two();
    let fft = FftPlanner::<f32>::new().plan_fft_forward(size);
    let mut scratch = vec![Complex32::default(); fft.get_inplace_scratch_len()];
    let mut work = vec![Complex32::default(); size];
    let window: Vec<f32> = (0..size).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / size as f32).cos()).collect();
    let bin = |hz: f32| ((hz * size as f32 / sample_rate) as usize).clamp(1, size / 2);
    let spans: Vec<(usize, usize)> = (0..lines).map(|i| (bin(edge(i)), bin(edge(i + 1)).max(bin(edge(i)) + 1))).collect();
    let mut energy = vec![Vec::new(); lines];
    let mut at = 0;
    while at < frames {
        let mut sums = vec![0.0_f32; lines];
        for channel in channels {
            for (i, (w, shape)) in work.iter_mut().zip(&window).enumerate() {
                // A frame is centred on its time, so the first one holds the direct sound.
                let v = (at + i).checked_sub(size / 2).and_then(|k| channel.get(k)).copied().unwrap_or(0.0);
                *w = Complex32::new(sane(v) * shape, 0.0);
            }
            fft.process_with_scratch(&mut work, &mut scratch);
            for (sum, (from, to)) in sums.iter_mut().zip(&spans) {
                *sum += work.get(*from..*to).unwrap_or_default().iter().map(Complex32::norm_sqr).sum::<f32>();
            }
        }
        energy.iter_mut().zip(sums).for_each(|(line, sum)| line.push(sum));
        at += hop;
    }
    let step = hop as f32 / sample_rate;
    let seconds = frames as f32 / sample_rate;
    let (mut decay, mut end) = ([0.0; BANDS], [seconds; BANDS]);
    for (b, (decay, end)) in decay.iter_mut().zip(&mut end).enumerate() {
        let own = energy.get(b * LINES_PER_BAND..(b + 1) * LINES_PER_BAND).unwrap_or_default();
        let sum: Vec<f32> = (0..own.first().map_or(0, Vec::len)).map(|t| own.iter().filter_map(|l| l.get(t)).sum()).collect();
        if let Some((rings, noise)) = ring_time(&sum, step) {
            (*decay, *end) = (rings, noise.min(seconds));
        }
    }
    let peak = channels.iter().flat_map(|c| c.iter()).map(|v| sane(*v).abs()).fold(0.0, f32::max);
    let onset = channels.iter().filter_map(|c| c.iter().position(|v| peak > 0.0 && sane(*v).abs() >= ONSET * peak)).min().unwrap_or(0);
    let start = onset as f32 / sample_rate;
    let loudest = energy.iter().flatten().copied().fold(0.0, f32::max);
    let db = |e: &f32| if loudest > 0.0 { (10.0 * (e / loudest).max(1e-12).log10()).max(FLOOR_DB) } else { FLOOR_DB };
    Ringing { seconds, start, decay, end, step, lines: energy.iter().map(|l| l.iter().map(db).collect()).collect() }
}

/// The time `energy`, one value every `step` seconds, takes to fall by 60 dB, and when it sinks
/// into the noise at its end. `None` for silence.
pub(super) fn ring_time(energy: &[f32], step: f32) -> Option<(f32, f32)> {
    let (peak, loudest) = energy.iter().copied().enumerate().max_by(|a, b| a.1.total_cmp(&b.1)).filter(|(_, e)| *e > 0.0 && e.is_finite())?;
    let after = energy.get(peak..)?;
    let last = after.get(after.len() - after.len().div_ceil(10)..)?;
    let noise = last.iter().sum::<f32>() / last.len().max(1) as f32;
    let sinks = after.iter().position(|e| *e <= 2.0 * noise).unwrap_or(after.len()).max(1);
    // A straight line through the levels from 3 dB down to a little above the noise.
    let level = |e: f32| 10.0 * (e / loudest).max(1e-12).log10();
    let points: Vec<(f32, f32)> =
        after.iter().take(sinks).enumerate().map(|(i, e)| (i as f32 * step, level(*e))).filter(|(_, l)| (-65.0..=-3.0).contains(l)).collect();
    let mut slope = fall(&points);
    let mut heard = sinks;
    if slope < -0.5 {
        // Many recordings are faded out over noise that is louder than their end. The response stops at the first place
        // that falls by much less than the 12 dB the line falls from one half of a stretch to the other. (Over a
        // shorter one the lowest band, which holds few pitches, is often even by chance.)
        let half = ((12.0 / -slope / step).ceil() as usize).max(3);
        let mean = |part: &[f32]| level(part.iter().sum::<f32>() / part.len().max(1) as f32);
        let flat = after.windows(2 * half).take(sinks).position(|w| {
            let (first, second) = w.split_at(half);
            mean(first) < -20.0 && mean(first) - mean(second) < 3.0
        });
        if let Some(flat) = flat {
            heard = flat.max(1);
            let until: Vec<(f32, f32)> = points.iter().copied().filter(|(t, _)| *t < heard as f32 * step).collect();
            slope = if until.len() >= 3 { fall(&until) } else { slope };
        }
    }
    // Too short or too even for a line: as long as it takes to sink into the noise.
    let ends = (peak + heard) as f32 * step;
    let rings = if points.len() >= 3 && slope < -0.5 { -60.0 / slope } else { sinks as f32 * step };
    Some((rings.clamp(0.02, 60.0), ends))
}

/// The slope of the straight line through `points`.
fn fall(points: &[(f32, f32)]) -> f32 {
    let n = (points.len() as f32).max(1.0);
    let (mt, ml) = (points.iter().map(|p| p.0).sum::<f32>() / n, points.iter().map(|p| p.1).sum::<f32>() / n);
    let (over, under) = points.iter().fold((0.0, 0.0), |(o, u), (t, l)| (o + (t - mt) * (l - ml), u + (t - mt) * (t - mt)));
    if under > 0.0 { over / under } else { 0.0 }
}

/// A response as it is, and its lower bands: the highest band is what these leave.
#[derive(Default)]
pub(super) struct Split {
    pub whole: Vec<f32>,
    lower: [Vec<f32>; BANDS - 1],
}

/// How much of `hz` the bands up to crossover `i` hold: 1 below it, 0 above, with a round shoulder.
fn below(i: usize, hz: f32) -> f32 {
    let Some(at) = CROSSOVERS.get(i) else { return 1.0 };
    let x = ((hz.max(1e-3) / at).log2() / SPREAD + 0.5).clamp(0.0, 1.0);
    0.5 + 0.5 * (std::f32::consts::PI * x).cos()
}

impl Split {
    /// Splits one or two responses at `sr`, a stretch at a time: one transform as long as the response would take several
    /// times as long. Allocates and transforms.
    pub fn new(responses: Vec<Vec<f32>>, sr: f32) -> Vec<Self> {
        let longest = responses.iter().map(Vec::len).max().unwrap_or(0);
        // The filters ring this long before a sound and after it, so a stretch is good without that much at both its ends.
        let room = (RINGS * sr) as usize;
        let size = (8 * room).max(16).next_power_of_two();
        let good = size - 2 * room;
        let mut planner = FftPlanner::<f32>::new();
        let (forward, inverse) = (planner.plan_fft_forward(size), planner.plan_fft_inverse(size));
        let filters: Vec<Vec<f32>> = (0..BANDS - 1)
            .map(|band| {
                let hz = (0..size).map(|i| i.min(size - i) as f32 * sr / size as f32);
                hz.map(|hz| (below(band, hz) - if band == 0 { 0.0 } else { below(band - 1, hz) }) / size as f32).collect()
            })
            .collect();
        let empty = |whole: &Vec<f32>| std::array::from_fn(|_| vec![0.0; whole.len()]);
        let mut out: Vec<Self> = responses.into_iter().map(|whole| Self { lower: empty(&whole), whole }).collect();
        let (mut spectrum, mut part) = (vec![Complex32::default(); size], vec![Complex32::default(); size]);
        // The first stretch begins with what the filters ring before the response.
        for at in (0..longest + room).step_by(good) {
            // Two real signals in one transform: the filters are even, so they stay apart.
            let of = |c: usize, k: usize| out.get(c).and_then(|s| s.whole.get(k)).copied().map_or(0.0, sane);
            for (i, v) in spectrum.iter_mut().enumerate() {
                *v = (at + i).checked_sub(2 * room).map_or(Complex32::default(), |k| Complex32::new(of(0, k), of(1, k)));
            }
            forward.process(&mut spectrum);
            for (band, filter) in filters.iter().enumerate() {
                part.iter_mut().zip(&spectrum).zip(filter).for_each(|((p, v), gain)| *p = *v * *gain);
                inverse.process(&mut part);
                for (c, split) in out.iter_mut().enumerate() {
                    let Some(slot) = split.lower.get_mut(band) else { continue };
                    for (i, v) in part.iter().skip(room).take(good).enumerate() {
                        // What falls before the response begins would be lost, and with it half of each band of a direct
                        // sound at its start: it's folded over.
                        if let Some(slot) = slot.get_mut((at + i).abs_diff(room)) {
                            *slot += if c == 0 { v.re } else { v.im };
                        }
                    }
                }
            }
        }
        out
    }

    /// Writes the response from sample `from` on, as `shape` has it, into `out`. Doesn't allocate.
    pub fn shaped(&self, from: usize, shape: &Shape, out: &mut [Complex32]) {
        for (k, chunk) in out.chunks_mut(STEP).enumerate() {
            let at = from + k * STEP;
            let whole = self.whole.get(at.min(self.whole.len())..).unwrap_or_default();
            let sample = |v: &f32| Complex32::new(sane(*v), 0.0);
            chunk.iter_mut().zip(whole.iter().map(sample).chain(std::iter::repeat(Complex32::default()))).for_each(|(o, v)| *o = v);
            if shape.is_neutral() {
                continue;
            }
            let (top, slope) = shape.gain(BANDS - 1, at);
            chunk.iter_mut().enumerate().for_each(|(i, o)| o.re *= top + slope * i as f32);
            for (b, lower) in self.lower.iter().enumerate() {
                let (gain, rise) = shape.gain(b, at);
                let (gain, rise) = (gain - top, rise - slope);
                let own = lower.get(at.min(lower.len())..).unwrap_or_default();
                for (i, (o, v)) in chunk.iter_mut().zip(own).enumerate() {
                    o.re += v * (gain + rise * i as f32);
                }
            }
        }
    }
}

/// How loud each band plays over the response: `level * exp(rate * t)`, `t` counted from `start` and no further than
/// `until`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Bend {
    level: f32,
    /// Per sample.
    rate: f32,
    start: f32,
    until: f32,
}

impl Bend {
    /// For how long the band has been changed at `t`.
    fn after(&self, t: f32) -> f32 {
        (t - self.start).clamp(0.0, self.until)
    }
}

const EVEN: Bend = Bend { level: 1.0, rate: 0.0, start: 0.0, until: 0.0 };

/// What the bands' controls make of the response.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Shape([Bend; BANDS]);

impl Default for Shape {
    fn default() -> Self {
        Self([EVEN; BANDS])
    }
}

impl Shape {
    /// Has band `b` play at `level` and ring `share` times as long as `ringing` says it does, at `sr`.
    pub fn set(&mut self, b: usize, level: f32, share: f32, ringing: &Ringing, sr: f32) {
        if let Some(bend) = self.0.get_mut(b) {
            *bend = ringing.bend(b, level, share, sr);
        }
    }

    pub fn is_neutral(&self) -> bool {
        self.0.iter().all(|b| b.level == 1.0 && b.rate == 0.0)
    }

    /// The gain of band `b` at sample `at`, and by how much it changes from sample to sample there.
    fn gain(&self, b: usize, at: usize) -> (f32, f32) {
        let Some(bend) = self.0.get(b) else { return (1.0, 0.0) };
        if bend.rate == 0.0 {
            return (bend.level, 0.0);
        }
        let of = |t: f32| bend.level * (bend.rate * bend.after(t)).exp();
        let now = of(at as f32);
        (now, (of((at + STEP) as f32) - now) / STEP as f32)
    }
}
