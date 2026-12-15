//! Convolution Reverb: the track convolved with an impulse response loaded from an audio file (the
//! recorded sound of a room, a plate, a spring).
//!
//! The response is split in two. Its first [`BLOCK`] samples are convolved directly, sample by
//! sample, so the reverb adds no latency. The rest is cut into partitions of [`BLOCK`] samples whose
//! spectra are worked out once, when the response is loaded; each block of input is transformed
//! once and multiplied with every partition (uniformly partitioned convolution, overlap-save). A
//! partition that starts `k` blocks into the response is due `k` blocks after its input, so the
//! output of the block to come is ready when the block before it ends.
//!
//! Loading a response and `prepare` allocate and transform; `process` does neither.

use crate::params::{Params, lin};
use crate::util::{Smoother, frames_in, sane_channels, sane_sr};
use crate::{Category, ParamInfo, Plugin, PluginInfo, SampleSource, Unit, db_to_gain};
use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};
use std::sync::Arc;

/// Samples convolved directly, and the length of a partition of the rest.
const BLOCK: usize = 512;
const FFT: usize = 2 * BLOCK;
/// The bins kept of a real signal's spectrum: the others mirror them.
const BINS: usize = BLOCK + 1;
const MAX_PREDELAY_MS: f32 = 250.0;
/// A longer response is cut to this length.
pub const MAX_IMPULSE_SECONDS: f32 = 30.0;
/// Length below 100 % fades the response out over this many partitions, a step a partition.
const FADE_PARTS: usize = 8;
/// The per-sample mix and gain of a stretch of a block are worked out for all channels at once.
const RAMP: usize = 256;

static PARAMS: [ParamInfo; 4] = [
    lin("mix", "Mix", 0.0, 100.0, 25.0, Unit::Percent),
    lin("pre_delay", "Pre-Delay", 0.0, MAX_PREDELAY_MS, 0.0, Unit::Ms),
    lin("length", "Length", 1.0, 100.0, 100.0, Unit::Percent),
    lin("gain", "Reverb Gain", -24.0, 24.0, 0.0, Unit::Db),
];

pub static INFO: PluginInfo = PluginInfo {
    id: "convolution_reverb",
    name: "Convolution Reverb",
    short_name: "Conv",
    category: Category::Reverb,
    params: &PARAMS,
    is_instrument: false,
    // An offline render makes its own instance, which has no response to play.
    audiosuite: false,
};

/// One channel's convolution with one channel of the response.
#[derive(Default)]
struct Lane {
    /// The response's first [`BLOCK`] samples, last first.
    head: Vec<f32>,
    /// The spectra of the partitions after the head, [`BINS`] each, scaled for the inverse transform.
    kernel: Vec<Complex32>,
    /// The last [`BLOCK`] input samples, written twice so that they are always one slice.
    history: Vec<f32>,
    at: usize,
    /// The block before this one and this one so far.
    window: Vec<f32>,
    /// Where in the block the next sample goes.
    pos: usize,
    /// The spectra of the last blocks, [`BINS`] each, one for each partition; `newest` was written last.
    spectra: Vec<Complex32>,
    newest: usize,
    /// What the partitions give for this block.
    tail: Vec<f32>,
    pre: Vec<f32>,
    pre_at: usize,
}

impl Lane {
    fn parts(&self) -> usize {
        self.kernel.len() / BINS
    }

    fn clear(&mut self) {
        for buf in [&mut self.history, &mut self.window, &mut self.tail, &mut self.pre] {
            buf.iter_mut().for_each(|v| *v = 0.0);
        }
        self.spectra.iter_mut().for_each(|v| *v = Complex32::default());
        (self.at, self.pos, self.newest, self.pre_at) = (0, 0, 0, 0);
    }
}

/// The transforms and what they work in, shared by the lanes.
struct Transform {
    forward: Arc<dyn Fft<f32>>,
    inverse: Arc<dyn Fft<f32>>,
    work: Vec<Complex32>,
    scratch: Vec<Complex32>,
}

impl Transform {
    fn new() -> Self {
        let mut planner = FftPlanner::<f32>::new();
        let forward = planner.plan_fft_forward(FFT);
        let inverse = planner.plan_fft_inverse(FFT);
        let scratch = forward.get_inplace_scratch_len().max(inverse.get_inplace_scratch_len());
        Self { forward, inverse, work: vec![Complex32::default(); FFT], scratch: vec![Complex32::default(); scratch] }
    }

    /// The spectrum of `block` (up to [`FFT`] samples, the rest silence) in `self.work`.
    fn spectrum(&mut self, block: &[f32]) {
        self.work.iter_mut().for_each(|v| *v = Complex32::default());
        for (w, x) in self.work.iter_mut().zip(block) {
            w.re = *x;
        }
        self.forward.process_with_scratch(&mut self.work, &mut self.scratch);
    }
}

pub struct ConvolutionReverb {
    p: Params,
    sr: f32,
    ch: usize,
    /// The loaded response as its file has it (one or two channels) and its sample rate.
    impulse: Vec<Vec<f32>>,
    impulse_sr: f32,
    /// The response's length at the session's rate, as it is played.
    frames: usize,
    lanes: Vec<Lane>,
    transform: Transform,
    mix: Smoother,
    gain: Smoother,
    ramp: [(f32, f32); RAMP],
}

impl Default for ConvolutionReverb {
    fn default() -> Self {
        Self::new()
    }
}

impl ConvolutionReverb {
    pub fn new() -> Self {
        let mut r = Self {
            p: Params::new(&PARAMS),
            sr: 48_000.0,
            ch: 0,
            impulse: Vec::new(),
            impulse_sr: 48_000.0,
            frames: 0,
            lanes: Vec::new(),
            transform: Transform::new(),
            mix: Smoother::new(0.0),
            gain: Smoother::new(1.0),
            ramp: [(0.0, 0.0); RAMP],
        };
        r.update();
        r.mix.snap();
        r.gain.snap();
        r
    }

    fn update(&mut self) {
        self.mix.set(self.p.v(0) / 100.0);
        self.gain.set(db_to_gain(self.p.v(3)));
    }

    fn pre_delay(&self) -> usize {
        (self.p.v(1) * 0.001 * self.sr) as usize
    }

    /// How many of `parts` partitions Length lets through.
    fn active(&self, parts: usize) -> usize {
        let wanted = (self.frames as f32 * self.p.v(2) / 100.0) as usize;
        wanted.saturating_sub(BLOCK).div_ceil(BLOCK).min(parts)
    }

    /// The response at the session's rate, at most [`MAX_IMPULSE_SECONDS`] long, scaled so that the
    /// louder of its channels has an energy of 1: noise comes out as loud as it went in, whatever
    /// level the file was recorded at.
    fn fitted(&self) -> Vec<Vec<f32>> {
        let (from, to) = (self.impulse_sr.round() as u32, self.sr.round() as u32);
        let mut taps = if from == to || self.impulse.is_empty() { self.impulse.clone() } else { crate::offline::resample(&self.impulse, from, to) };
        let most = (MAX_IMPULSE_SECONDS * self.sr) as usize;
        let energy = |c: &Vec<f32>| c.iter().map(|v| f64::from(*v) * f64::from(*v)).sum::<f64>();
        taps.iter_mut().for_each(|c| c.truncate(most));
        let loudest = taps.iter().map(energy).fold(0.0, f64::max);
        if loudest <= 0.0 || !loudest.is_finite() {
            return Vec::new();
        }
        let scale = (1.0 / loudest.sqrt()) as f32;
        taps.iter_mut().flatten().for_each(|v| *v *= scale);
        taps
    }

    /// Builds the lanes for the loaded response, the session's rate and the track's channels.
    /// Allocates and transforms: never called from `process`.
    fn rebuild(&mut self) {
        let taps = self.fitted();
        self.frames = taps.iter().map(Vec::len).max().unwrap_or(0);
        let pre = (MAX_PREDELAY_MS * 0.001 * self.sr) as usize + 1;
        let mut lanes = Vec::new();
        for c in 0..if taps.is_empty() { 0 } else { self.ch } {
            // A mono track plays a stereo response as the mean of its sides; other tracks give
            // each channel the response's channel of the same side.
            let response: Vec<f32> = match taps.as_slice() {
                [left, right] if self.ch == 1 => (0..left.len().max(right.len())).map(|i| 0.5 * (tap(left, i) + tap(right, i))).collect(),
                _ => taps.get(c % taps.len()).cloned().unwrap_or_default(),
            };
            let head: Vec<f32> = (0..BLOCK).rev().map(|k| tap(&response, k)).collect();
            let rest = response.get(BLOCK..).unwrap_or_default();
            let mut kernel = Vec::with_capacity(rest.len().div_ceil(BLOCK) * BINS);
            for part in rest.chunks(BLOCK) {
                self.transform.spectrum(part);
                kernel.extend(self.transform.work.iter().take(BINS).map(|v| *v / FFT as f32));
            }
            let spectra = vec![Complex32::default(); kernel.len()];
            lanes.push(Lane {
                head,
                kernel,
                history: vec![0.0; 2 * BLOCK],
                window: vec![0.0; FFT],
                spectra,
                tail: vec![0.0; BLOCK],
                pre: vec![0.0; pre],
                ..Lane::default()
            });
        }
        self.lanes = lanes;
    }
}

fn tap(response: &[f32], k: usize) -> f32 {
    response.get(k).copied().filter(|v| v.is_finite()).unwrap_or(0.0)
}

/// The block is full: keep its spectrum and work out what the partitions give for the next block.
/// `active` partitions are heard, the last of them fading when `fade`.
fn turn(lane: &mut Lane, t: &mut Transform, active: usize, fade: bool) {
    let parts = lane.parts();
    if parts > 0 {
        t.spectrum(&lane.window);
        lane.newest = (lane.newest + 1) % parts;
        let at = lane.newest * BINS;
        if let Some(slot) = lane.spectra.get_mut(at..at + BINS) {
            slot.copy_from_slice(t.work.get(..BINS).unwrap_or_default());
        }
        t.work.iter_mut().for_each(|v| *v = Complex32::default());
        for p in 0..active.min(parts) {
            let level = if fade { ((active - p) as f32 / FADE_PARTS as f32).min(1.0) } else { 1.0 };
            let input = ((lane.newest + parts - p) % parts) * BINS;
            let (Some(x), Some(h)) = (lane.spectra.get(input..input + BINS), lane.kernel.get(p * BINS..(p + 1) * BINS)) else { continue };
            for ((acc, x), h) in t.work.iter_mut().zip(x).zip(h) {
                *acc += *x * *h * level;
            }
        }
        // The other half of a real signal's spectrum mirrors the half that was kept.
        for k in 1..BLOCK {
            let mirrored = t.work.get(k).copied().unwrap_or_default().conj();
            if let Some(v) = t.work.get_mut(FFT - k) {
                *v = mirrored;
            }
        }
        t.inverse.process_with_scratch(&mut t.work, &mut t.scratch);
        for (out, v) in lane.tail.iter_mut().zip(t.work.iter().skip(BLOCK)) {
            *out = v.re;
        }
    }
    lane.window.copy_within(BLOCK.., 0);
    lane.pos = 0;
}

impl Plugin for ConvolutionReverb {
    fn info(&self) -> &'static PluginInfo {
        &INFO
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
        self.ch = sane_channels(channels);
        self.mix.set_time(30.0, self.sr);
        self.gain.set_time(30.0, self.sr);
        self.update();
        self.rebuild();
        self.reset();
    }

    fn reset(&mut self) {
        self.lanes.iter_mut().for_each(Lane::clear);
        self.mix.snap();
        self.gain.snap();
    }

    fn load_impulse(&mut self, impulse: Option<&dyn SampleSource>) -> bool {
        self.impulse = impulse.map_or_else(Vec::new, |s| (0..s.num_channels().min(2)).filter_map(|c| s.channel(c).map(<[f32]>::to_vec)).collect());
        let rate = impulse.map_or(self.sr, |s| s.sample_rate());
        self.impulse_sr = if rate.is_finite() && rate >= 1.0 { rate.min(1_536_000.0) } else { self.sr };
        self.rebuild();
        true
    }

    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        let ch = self.ch.min(io.len()).min(self.lanes.len());
        // Without a response there is no reverb to mix in: the track passes as it is.
        if ch == 0 {
            return;
        }
        let frames = frames_in(io, frames, ch);
        let delay = self.pre_delay();
        let parts = self.lanes.first().map_or(0, Lane::parts);
        let active = self.active(parts);
        let fade = active < parts;
        let mut done = 0;
        while done < frames {
            let n = (frames - done).min(RAMP);
            for slot in self.ramp.iter_mut().take(n) {
                *slot = (self.mix.next(), self.gain.next());
            }
            for (lane, buf) in self.lanes.iter_mut().zip(io.iter_mut()).take(ch) {
                let Some(stretch) = buf.get_mut(done..done + n) else { continue };
                for (x, (mix, gain)) in stretch.iter_mut().zip(self.ramp) {
                    let dry = if x.is_finite() { *x } else { 0.0 };
                    // The newest BLOCK samples, oldest first, against the head, last tap first.
                    for at in [lane.at, lane.at + BLOCK] {
                        if let Some(slot) = lane.history.get_mut(at) {
                            *slot = dry;
                        }
                    }
                    lane.at = (lane.at + 1) % BLOCK;
                    let recent = lane.history.get(lane.at..lane.at + BLOCK).unwrap_or_default();
                    let direct: f32 = recent.iter().zip(&lane.head).map(|(x, h)| x * h).sum();
                    let wet = direct + lane.tail.get(lane.pos).copied().unwrap_or(0.0);
                    if let Some(slot) = lane.window.get_mut(BLOCK + lane.pos) {
                        *slot = dry;
                    }
                    lane.pos += 1;
                    if lane.pos == BLOCK {
                        turn(lane, &mut self.transform, active, fade);
                    }
                    let len = lane.pre.len().max(1);
                    if let Some(slot) = lane.pre.get_mut(lane.pre_at) {
                        *slot = wet;
                    }
                    let wet = lane.pre.get((lane.pre_at + len - delay.min(len - 1)) % len).copied().unwrap_or(0.0);
                    lane.pre_at = (lane.pre_at + 1) % len;
                    *x = dry * (1.0 - mix) + wet * gain * mix;
                }
            }
            done += n;
        }
    }

    fn tail_samples(&self) -> usize {
        let parts = self.lanes.first().map_or(0, Lane::parts);
        if self.lanes.is_empty() { 0 } else { self.pre_delay() + self.frames.min(BLOCK + self.active(parts) * BLOCK) }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::SampleBuffer;
    use crate::util::Rng;

    fn noise(seed: u32, len: usize) -> Vec<f32> {
        let mut rng = Rng::new(seed);
        (0..len).map(|_| rng.bipolar()).collect()
    }

    /// A reverb on a track of `channels`, all wet, playing `impulse` (recorded at `rate`).
    fn reverb(impulse: Vec<Vec<f32>>, rate: f32, channels: usize) -> ConvolutionReverb {
        let mut r = ConvolutionReverb::new();
        r.set_param("mix", 100.0);
        r.load_impulse(Some(&SampleBuffer { sample_rate: rate, channels: impulse }));
        r.prepare(48_000.0, 512, channels);
        r
    }

    /// `input` through `r`, handed over `block` frames at a time.
    fn run(r: &mut ConvolutionReverb, input: &[Vec<f32>], block: usize) -> Vec<Vec<f32>> {
        let mut out: Vec<Vec<f32>> = input.iter().map(|_| Vec::new()).collect();
        let len = input[0].len();
        let mut at = 0;
        while at < len {
            let n = block.min(len - at);
            let mut io: Vec<Vec<f32>> = input.iter().map(|c| c[at..at + n].to_vec()).collect();
            r.process(&mut io, n);
            out.iter_mut().zip(io).for_each(|(o, b)| o.extend(b));
            at += n;
        }
        out
    }

    /// What convolving `x` with `h` gives, worked out the slow way, as long as `x`.
    fn slow(x: &[f32], h: &[f32]) -> Vec<f32> {
        (0..x.len()).map(|n| (0..h.len().min(n + 1)).map(|k| f64::from(h[k]) * f64::from(x[n - k])).sum::<f64>() as f32).collect()
    }

    fn scaled(h: &[f32]) -> Vec<f32> {
        let energy: f64 = h.iter().map(|v| f64::from(*v) * f64::from(*v)).sum();
        h.iter().map(|v| (f64::from(*v) / energy.sqrt()) as f32).collect()
    }

    fn close(a: &[f32], b: &[f32], tolerance: f32) {
        assert_eq!(a.len(), b.len());
        let worst = a.iter().zip(b).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(worst < tolerance, "worst difference {worst}");
    }

    #[test]
    fn a_single_click_at_any_place_in_the_response_delays_the_track_by_that_much_and_no_more() {
        let x = noise(1, 6000);
        // In the directly convolved head, on its edge, in the first partition, on later edges and beyond.
        for delay in [0, 1, 511, 512, 513, 1023, 1024, 1536, 3000] {
            let mut h = vec![0.0; delay + 1];
            h[delay] = 0.5;
            let mut r = reverb(vec![h], 48_000.0, 1);
            let y = run(&mut r, std::slice::from_ref(&x), 512).remove(0);
            let mut want = vec![0.0; delay.min(x.len())];
            want.extend(&x[..x.len() - delay]);
            close(&y, &want, 1e-4);
        }
    }

    #[test]
    fn the_output_is_the_convolution_whatever_the_size_of_the_blocks_it_is_asked_for_in() {
        let x = noise(2, 9000);
        let h: Vec<f32> = noise(3, 2900).iter().enumerate().map(|(i, v)| v * (-(i as f32) / 600.0).exp()).collect();
        let want = slow(&x, &scaled(&h));
        for block in [1, 64, 300, 512, 777, 4096] {
            let mut r = reverb(vec![h.clone()], 48_000.0, 1);
            close(&run(&mut r, std::slice::from_ref(&x), block).remove(0), &want, 2e-3);
        }
    }

    #[test]
    fn a_stereo_response_plays_each_side_on_its_own_side_and_its_mean_on_a_mono_track() {
        let (l, r) = (noise(4, 1500), noise(5, 1500));
        let x = vec![noise(6, 4000), noise(7, 4000)];
        // The louder side has an energy of 1 after loading; both sides keep their balance.
        let energy = |c: &[f32]| c.iter().map(|v| f64::from(*v) * f64::from(*v)).sum::<f64>();
        let scale = (1.0 / energy(&l).max(energy(&r)).sqrt()) as f32;
        let side = |c: &[f32]| c.iter().map(|v| v * scale).collect::<Vec<f32>>();
        let mut stereo = reverb(vec![l.clone(), r.clone()], 48_000.0, 2);
        let y = run(&mut stereo, &x, 512);
        close(&y[0], &slow(&x[0], &side(&l)), 2e-3);
        close(&y[1], &slow(&x[1], &side(&r)), 2e-3);
        // A mono response on a stereo track is the same room on both sides.
        let mut mono_response = reverb(vec![l.clone()], 48_000.0, 2);
        let y = run(&mut mono_response, &x, 512);
        close(&y[1], &slow(&x[1], &scaled(&l)), 2e-3);
        let mut mono_track = reverb(vec![l.clone(), r.clone()], 48_000.0, 1);
        let mean: Vec<f32> = side(&l).iter().zip(side(&r)).map(|(a, b)| 0.5 * (a + b)).collect();
        close(&run(&mut mono_track, &x[..1], 512)[0], &slow(&x[0], &mean), 2e-3);
    }

    #[test]
    fn without_a_response_the_track_passes_as_it_is() {
        let x = noise(8, 2000);
        let mut r = ConvolutionReverb::new();
        r.prepare(48_000.0, 512, 1);
        assert_eq!(run(&mut r, std::slice::from_ref(&x), 512)[0], x);
        assert_eq!(r.tail_samples(), 0);
        // Silence is no response either, and a response can be taken away again.
        let mut r = reverb(vec![vec![0.0; 1000]], 48_000.0, 1);
        assert_eq!(run(&mut r, std::slice::from_ref(&x), 512)[0], x);
        let mut r = reverb(vec![noise(9, 1000)], 48_000.0, 1);
        r.load_impulse(None);
        assert_eq!(run(&mut r, std::slice::from_ref(&x), 512)[0], x);
    }

    #[test]
    fn a_response_recorded_at_another_rate_keeps_its_timing() {
        // A click a tenth of a second into a 96 kHz response is a tenth of a second at 48 kHz too.
        let mut h = vec![0.0; 19_200];
        h[9600] = 1.0;
        let mut r = reverb(vec![h], 96_000.0, 1);
        let mut x = vec![0.0; 9000];
        x[0] = 1.0;
        let y = run(&mut r, &[x], 512).remove(0);
        let peak = y.iter().enumerate().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).unwrap().0;
        assert!((4795..=4805).contains(&peak), "{peak}");
        assert!((9590..=9610).contains(&r.tail_samples()), "{}", r.tail_samples());
    }

    #[test]
    fn mix_gain_pre_delay_and_length_shape_the_reverb() {
        let x = noise(10, 12_000);
        let mut click = vec![0.0; 1];
        click[0] = 1.0;
        // Half dry, half the response 6 dB up, 10 ms late.
        let mut r = reverb(vec![click], 48_000.0, 1);
        r.set_param("mix", 50.0);
        r.set_param("gain", 6.0);
        r.set_param("pre_delay", 10.0);
        r.reset();
        let y = run(&mut r, std::slice::from_ref(&x), 512).remove(0);
        let up = db_to_gain(6.0);
        let want: Vec<f32> = (0..x.len()).map(|n| 0.5 * x[n] + if n >= 480 { 0.5 * up * x[n - 480] } else { 0.0 }).collect();
        close(&y, &want, 1e-4);
        assert_eq!(r.tail_samples(), 480 + 1);

        // A response of steady noise, cut to a quarter: nothing sounds after that quarter.
        let h = noise(11, 8 * 4096);
        let mut r = reverb(vec![h], 48_000.0, 1);
        r.set_param("length", 25.0);
        let mut x = vec![0.0; 3 * 4096 + 512];
        x[0] = 1.0;
        let y = run(&mut r, &[x], 512).remove(0);
        let rms = |s: &[f32]| (s.iter().map(|v| v * v).sum::<f32>() / s.len() as f32).sqrt();
        assert!(rms(&y[..4096]) > 1e-3, "the part that is kept sounds");
        assert_eq!(rms(&y[2 * 4096 + 512..]), 0.0, "the part that is cut does not");
        assert!(r.tail_samples() <= 2 * 4096 + 512, "{}", r.tail_samples());
    }

    #[test]
    fn a_response_longer_than_the_limit_is_cut_to_it() {
        let mut r = ConvolutionReverb::new();
        r.load_impulse(Some(&SampleBuffer { sample_rate: 8000.0, channels: vec![vec![0.01; 8000 * 40]] }));
        r.prepare(8000.0, 512, 1);
        assert_eq!(r.tail_samples(), 8000 * MAX_IMPULSE_SECONDS as usize);
    }
}
