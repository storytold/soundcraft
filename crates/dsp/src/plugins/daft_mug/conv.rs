//! A pad's convolution reverb: the response cut into blocks of 512 samples, each a spectrum worked
//! out once. The wet sound comes one block late, the dry one at once.

use crate::SampleSource;
use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};
use std::sync::Arc;

const B: usize = 512;
const N: usize = 2 * B;
const BINS: usize = B + 1;
/// A longer response is cut here, with a short fade.
const MAX_SECS: f64 = 4.0;

/// A response ready to convolve with, at one sample rate. Two pads can share it.
pub(super) struct Kernel {
    parts: usize,
    frames: usize,
    /// One channel, or two.
    spectra: Vec<Vec<Complex32>>,
    forward: Arc<dyn Fft<f32>>,
    inverse: Arc<dyn Fft<f32>>,
}

/// `src` at another rate and no longer than `out` frames, between two samples where that falls so.
fn resampled(src: &[f32], ratio: f64, out: usize) -> Vec<f32> {
    let last = src.len().saturating_sub(1);
    let v = |i: usize| src.get(i).copied().filter(|x| x.is_finite()).unwrap_or(0.0);
    (0..out)
        .map(|i| {
            let p = i as f64 * ratio;
            let a = (p as usize).min(last);
            let f = (p - a as f64) as f32;
            v(a) * (1.0 - f) + v((a + 1).min(last)) * f
        })
        .collect()
}

impl Kernel {
    /// Works a response out. `None` without one that sounds. Allocates and takes a while.
    pub(super) fn new(source: &dyn SampleSource, sr: f64) -> Option<Arc<Self>> {
        let frames = source.frames();
        let rate = f64::from(source.sample_rate());
        if frames < 2 || !(rate.is_finite() && rate > 0.0 && sr > 0.0) {
            return None;
        }
        let ratio = rate / sr;
        let whole = ((frames - 1) as f64 / ratio) as usize + 1;
        let out = whole.min((MAX_SECS * sr) as usize);
        let mut channels: Vec<Vec<f32>> =
            (0..2).filter_map(|c| source.channel(c)).map(|c| resampled(c.get(..frames).unwrap_or(c), ratio, out)).collect();
        if whole > out {
            let fade = out.min((0.05 * sr) as usize);
            for c in &mut channels {
                c.iter_mut().rev().take(fade).enumerate().for_each(|(i, x)| *x *= i as f32 / fade as f32);
            }
        }
        // As loud whatever the file: the louder channel has an energy of one.
        let energy = |c: &Vec<f32>| c.iter().map(|x| f64::from(*x) * f64::from(*x)).sum::<f64>();
        let level = channels.iter().map(energy).fold(0.0, f64::max).sqrt();
        if level < 1.0e-12 {
            return None;
        }
        let scale = (1.0 / level) as f32;
        let mut planner = FftPlanner::new();
        let (forward, inverse) = (planner.plan_fft_forward(N), planner.plan_fft_inverse(N));
        let spectra = channels
            .iter()
            .map(|c| {
                c.chunks(B)
                    .flat_map(|part| {
                        let mut buf = vec![Complex32::default(); N];
                        buf.iter_mut().zip(part).for_each(|(b, x)| b.re = x * scale);
                        forward.process(&mut buf);
                        buf.truncate(BINS);
                        buf
                    })
                    .collect()
            })
            .collect();
        Some(Arc::new(Self { parts: out.div_ceil(B), frames: out, spectra, forward, inverse }))
    }
}

struct Channel {
    /// The spectra of the blocks that came in, as many as the response has parts.
    past: Vec<Complex32>,
    input: Vec<f32>,
    before: Vec<f32>,
    out: Vec<f32>,
    head: usize,
    pos: usize,
}

/// A response being played on one pad.
pub(super) struct Reverb {
    kernel: Arc<Kernel>,
    ch: [Channel; 2],
    work: Vec<Complex32>,
    sum: Vec<Complex32>,
    scratch: Vec<Complex32>,
    dirty: bool,
}

impl Reverb {
    pub(super) fn new(kernel: Arc<Kernel>) -> Self {
        let ch = || Channel {
            past: vec![Complex32::default(); kernel.parts * BINS],
            input: vec![0.0; B],
            before: vec![0.0; B],
            out: vec![0.0; B],
            head: 0,
            pos: 0,
        };
        let scratch = kernel.forward.get_inplace_scratch_len().max(kernel.inverse.get_inplace_scratch_len());
        let ch = [ch(), ch()];
        Self {
            kernel,
            ch,
            work: vec![Complex32::default(); N],
            sum: vec![Complex32::default(); BINS],
            scratch: vec![Complex32::default(); scratch],
            dirty: false,
        }
    }

    pub(super) fn tail(&self) -> usize {
        self.kernel.frames + B
    }

    pub(super) fn dirty(&self) -> bool {
        self.dirty
    }

    pub(super) fn reset(&mut self) {
        for c in &mut self.ch {
            c.past.fill(Complex32::default());
            c.input.fill(0.0);
            c.before.fill(0.0);
            c.out.fill(0.0);
            c.head = 0;
            c.pos = 0;
        }
        self.dirty = false;
    }

    /// The wet sound of `input` alone.
    pub(super) fn process(&mut self, input: [&[f32]; 2], wet: [&mut [f32]; 2]) {
        self.dirty = true;
        for (c, (input, wet)) in input.into_iter().zip(wet).enumerate() {
            for (x, wet) in input.iter().zip(wet) {
                let ch = &mut self.ch[c];
                *wet = ch.out[ch.pos];
                ch.input[ch.pos] = *x;
                ch.pos += 1;
                if ch.pos == B {
                    ch.pos = 0;
                    self.block(c);
                }
            }
        }
    }

    fn block(&mut self, c: usize) {
        let k = &self.kernel;
        let Some(spectra) = k.spectra.get(c).or(k.spectra.first()) else { return };
        let ch = &mut self.ch[c];
        for (w, x) in self.work.iter_mut().zip(ch.before.iter().chain(&ch.input)) {
            *w = Complex32::new(*x, 0.0);
        }
        std::mem::swap(&mut ch.before, &mut ch.input);
        k.forward.process_with_scratch(&mut self.work, &mut self.scratch);
        ch.head = (ch.head + 1) % k.parts;
        let at = ch.head * BINS;
        ch.past[at..at + BINS].copy_from_slice(&self.work[..BINS]);
        self.sum.fill(Complex32::default());
        for (p, part) in spectra.as_chunks::<BINS>().0.iter().enumerate() {
            let s = (ch.head + k.parts - p) % k.parts * BINS;
            for ((sum, x), h) in self.sum.iter_mut().zip(&ch.past[s..s + BINS]).zip(part) {
                *sum += x * h;
            }
        }
        self.work[..BINS].copy_from_slice(&self.sum);
        for i in 1..B {
            self.work[N - i] = self.sum[i].conj();
        }
        k.inverse.process_with_scratch(&mut self.work, &mut self.scratch);
        for (out, w) in ch.out.iter_mut().zip(&self.work[B..]) {
            *out = w.re / N as f32;
        }
    }
}
