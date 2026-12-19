//! Short-time Fourier analysis and band gain for the clip editor.
//! Periodic Hann windows with a half-window hop sum to one. The inverse uses
//! the same grid as the display, with zero padding beyond the clip boundaries.
use rustfft::{Fft, FftPlanner, num_complex::Complex32};
use std::sync::Arc;

pub const SIZE: usize = 2048;
const HOP: usize = SIZE / 2;

pub struct Analysis {
    forward: Arc<dyn Fft<f32>>,
    window: Vec<f32>,
    bins: Vec<Complex32>,
    scratch: Vec<Complex32>,
}

impl Default for Analysis {
    fn default() -> Self {
        let forward = FftPlanner::new().plan_fft_forward(SIZE);
        let window = (0..SIZE).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / SIZE as f32).cos()).collect();
        Self { scratch: vec![Complex32::default(); forward.get_inplace_scratch_len()], forward, window, bins: vec![Complex32::default(); SIZE] }
    }
}

impl Analysis {
    fn frame(&mut self, input: &[f32], center: usize) {
        for (i, (x, w)) in self.bins.iter_mut().zip(&self.window).enumerate() {
            let v = center.checked_add(i).and_then(|n| n.checked_sub(HOP)).and_then(|n| input.get(n)).copied().unwrap_or_default();
            *x = Complex32::new(if v.is_finite() { v * w } else { 0.0 }, 0.0);
        }
        self.forward.process_with_scratch(&mut self.bins, &mut self.scratch);
    }

    /// Maximum channel amplitude per positive-frequency bin. Opposite polarity
    /// stereo channels must remain visible even if their mono sum is silent.
    pub fn magnitudes(&mut self, audio: &[Vec<f32>], center: usize) -> [f32; HOP + 1] {
        let mut peaks = [0.0_f32; HOP + 1];
        for ch in audio {
            self.frame(ch, center);
            for (p, b) in peaks.iter_mut().zip(&self.bins) {
                *p = p.max(b.norm() * (4.0 / SIZE as f32));
            }
        }
        peaks[0] *= 0.5;
        peaks[HOP] *= 0.5;
        peaks
    }
}

/// Apply a frequency mask in the selected sample interval only. Read context on
/// both sides before writing and feather the difference at the time boundaries.
pub fn band_gain(input: &mut [f32], range: std::ops::Range<usize>, rate: u32, hz: (f32, f32), gain: f32) {
    if range.is_empty() || range.end > input.len() || rate == 0 || !gain.is_finite() || gain == 1.0 {
        return;
    }
    let bin = rate as f32 / SIZE as f32;
    let weights: Vec<f32> = (0..SIZE)
        .map(|k| {
            let f = k.min(SIZE - k) as f32 * bin;
            let outside = (hz.0 - f).max(f - hz.1).max(0.0);
            (gain - 1.0) * (1.0 - outside / bin).max(0.0)
        })
        .collect();
    let mut analysis = Analysis::default();
    let inv = FftPlanner::new().plan_fft_inverse(SIZE);
    let mut scratch = vec![Complex32::default(); inv.get_inplace_scratch_len()];
    let mut diff = vec![0.0; range.len()];
    let ramp = (rate as usize / 500).max(1).min(range.len().div_ceil(2));
    for center in (range.start / HOP * HOP..range.end.saturating_add(HOP)).step_by(HOP) {
        analysis.frame(input, center);
        for (b, w) in analysis.bins.iter_mut().zip(&weights) {
            *b *= *w;
        }
        inv.process_with_scratch(&mut analysis.bins, &mut scratch);
        for (i, b) in analysis.bins.iter().enumerate() {
            if let Some(d) = (center + i).checked_sub(HOP + range.start).and_then(|j| diff.get_mut(j)) {
                *d += b.re / SIZE as f32;
            }
        }
    }
    let n = range.len();
    for (i, (sample, d)) in input[range].iter_mut().zip(diff).enumerate() {
        *sample += d * ((i + 1).min(n - i) as f32 / ramp as f32).min(1.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn an_edit_preserves_the_other_tone_and_every_sample_outside() {
        let sine = |k: usize, i: usize| (std::f32::consts::TAU * ((i * k) % SIZE) as f32 / SIZE as f32).sin();
        let mut x: Vec<_> = (0..SIZE * 6).map(|i| 0.5 * (sine(44, i) + sine(201, i))).collect();
        let before = x.clone();
        let mut a = Analysis::default();
        let stereo = vec![x.clone(), x.iter().map(|v| -*v).collect()];
        let peak = a.magnitudes(&stereo, SIZE);
        assert!((peak[44] - 0.5).abs() < 0.001);
        band_gain(&mut x, 501..SIZE * 5, 48000, (900.0, 1200.0), 0.1);
        assert_eq!(before[..501], x[..501]);
        assert_eq!(before[SIZE * 5..], x[SIZE * 5..]);
        let edited = a.magnitudes(&[x], SIZE * 3);
        assert!((edited[44] - 0.05).abs() < 0.001);
        assert!((edited[201] - 0.5).abs() < 0.001);
    }
}
