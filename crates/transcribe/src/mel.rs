//! The picture of the sound Whisper looks at: 80 bands from 0 to 8 kHz on the mel scale, every 10 ms.

use rustfft::num_complex::Complex;
use rustfft::{Fft, FftPlanner};
use std::sync::Arc;

pub const BANDS: usize = 80;
const N: usize = 400;
const BINS: usize = N / 2 + 1;

pub struct Mel {
    fft: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    /// `BANDS` rows of `BINS` weights.
    bands: Vec<f32>,
}

/// Slaney's mel scale: straight up to 1 kHz, then logarithmic.
fn hz(mel: f64) -> f64 {
    if mel < 15.0 { mel * 200.0 / 3.0 } else { 1000.0 * ((mel - 15.0) * 6.4f64.ln() / 27.0).exp() }
}

impl Mel {
    pub fn new() -> Self {
        let window = (0..N).map(|i| (0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / N as f64).cos()) as f32).collect();
        // 8 kHz on that scale.
        let top = 15.0 + 8f64.ln() * 27.0 / 6.4f64.ln();
        let edge = |i: usize| hz(top * i as f64 / (BANDS + 1) as f64);
        let mut bands = Vec::with_capacity(BANDS * BINS);
        for b in 0..BANDS {
            let (low, mid, high) = (edge(b), edge(b + 1), edge(b + 2));
            bands.extend((0..BINS).map(|k| {
                let f = k as f64 * 40.0;
                let w = ((f - low) / (mid - low)).min((high - f) / (high - mid)).max(0.0);
                (w * 2.0 / (high - low)) as f32
            }));
        }
        Self { fft: FftPlanner::new().plan_fft_forward(N), window, bands }
    }

    /// `frames` columns of `sound`, silence after its end; band by band.
    pub fn of(&self, sound: &[f32], frames: usize) -> Vec<f32> {
        // Each column is centered on its time; before the beginning the sound is mirrored.
        let at = |i: isize| sound.get(i.unsigned_abs()).copied().unwrap_or(0.0);
        let mut out = vec![0.0f32; BANDS * frames];
        let mut buffer = vec![Complex::default(); N];
        let mut scratch = vec![Complex::default(); self.fft.get_inplace_scratch_len()];
        for t in 0..frames {
            let start = (t * super::HOP) as isize - (N / 2) as isize;
            for (i, (x, w)) in buffer.iter_mut().zip(&self.window).enumerate() {
                *x = Complex::new(at(start + i as isize) * w, 0.0);
            }
            self.fft.process_with_scratch(&mut buffer, &mut scratch);
            for (weights, row) in self.bands.chunks(BINS).zip(out.chunks_mut(frames)) {
                let power: f32 = buffer.iter().zip(weights).map(|(x, w)| x.norm_sqr() * w).sum();
                if let Some(v) = row.get_mut(t) {
                    *v = power.max(1e-10).log10();
                }
            }
        }
        let floor = out.iter().copied().fold(f32::NEG_INFINITY, f32::max) - 8.0;
        out.iter_mut().for_each(|x| *x = (x.max(floor) + 4.0) / 4.0);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tone_lights_its_band() {
        let mel = Mel::new();
        let tone: Vec<f32> = (0..16_000).map(|i| (std::f32::consts::TAU * 1000.0 * i as f32 / 16_000.0).sin() * 0.5).collect();
        let out = mel.of(&tone, 100);
        let brightest = (0..BANDS).max_by(|a, b| out[a * 100 + 50].total_cmp(&out[b * 100 + 50])).unwrap();
        // 1 kHz is 15 of 45.2 mel: band 27.
        assert!((26..=27).contains(&brightest), "{brightest}");
    }
}
