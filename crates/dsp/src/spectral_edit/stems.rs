//! Offline harmonic/percussive separation with shared stereo masks.
//! Local medians distinguish short broadband attacks from sustained partials.
//! Bass and centred midrange are estimates, not instrument recognition.
use super::{Analysis, Complex32, FftPlanner, HOP, SIZE};

fn median(mut a: [f32; 9]) -> f32 {
    *a.select_nth_unstable_by(4, f32::total_cmp).1
}

fn masks(history: &[Vec<f32>], frame: usize, spectra: &[Vec<Complex32>], rate: u32) -> Vec<[f32; 3]> {
    let energy = &history[frame % 9];
    (0..=HOP)
        .map(|k| {
            let persistent = median(std::array::from_fn(|i| (frame + i).checked_sub(4).map_or(0., |idx| history[idx % 9][k])));
            let broad = median(std::array::from_fn(|i| energy[k.saturating_sub(4).min(HOP - 8) + i]));
            let attack = broad.min(energy[k]);
            let drum = attack.powi(2) / (attack.powi(2) + persistent.powi(2) + 1e-16);
            let hz = k as f32 * rate as f32 / SIZE as f32;
            let bass = (1. - drum) / (1. + (hz / 165.).powi(6));
            let l = spectra[0][k];
            let r = spectra[spectra.len() - 1][k];
            let centre = ((l + r).norm_sqr() / (2. * (l.norm_sqr() + r.norm_sqr()) + 1e-16)).clamp(0., 1.);
            let voice = (1. - drum - bass) * centre.powi(4) / (1. + (hz / 5200.).powi(4));
            [voice, drum, bass]
        })
        .collect()
}

/// Voice, drums, bass, residual. Memory for analysis is independent of duration.
pub fn separate(input: &[Vec<f32>], rate: u32, cancel: impl Fn() -> bool) -> Option<[Vec<Vec<f32>>; 4]> {
    let n = input.first()?.len();
    if cancel() || n == 0 || input.len() > 2 || rate == 0 || input.iter().any(|c| c.len() != n) {
        return None;
    }
    let mut output = std::array::from_fn(|_| vec![vec![0.; n]; input.len()]);
    let mut fft = Analysis::default();
    let inv = FftPlanner::new().plan_fft_inverse(SIZE);
    let mut scratch = vec![Complex32::default(); inv.get_inplace_scratch_len()];
    let mut history = vec![vec![0.; HOP + 1]; 9];
    let mut spectra = vec![vec![Complex32::default(); SIZE]; input.len()];
    let frames = n.div_ceil(HOP) + 1;
    for t in 0..frames + 4 {
        if cancel() {
            return None;
        }
        let row = &mut history[t % 9];
        row.fill(0.);
        for ch in input {
            if t >= frames {
                break;
            }
            fft.frame(ch, t * HOP);
            for (v, b) in row.iter_mut().zip(&fft.bins) {
                *v += b.norm();
            }
        }
        let Some(frame) = t.checked_sub(4) else { continue };
        let center = frame * HOP;
        for (ch, s) in input.iter().zip(&mut spectra) {
            fft.frame(ch, center);
            s.copy_from_slice(&fft.bins);
        }
        let gains = masks(&history, frame, &spectra, rate);
        for (c, s) in spectra.iter().enumerate() {
            for (part, dest) in output[..3].iter_mut().enumerate() {
                for (k, b) in fft.bins.iter_mut().enumerate() {
                    *b = s[k] * gains[k.min(SIZE - k)][part];
                }
                inv.process_with_scratch(&mut fft.bins, &mut scratch);
                for (i, b) in fft.bins.iter().enumerate() {
                    if let Some(y) = (center + i).checked_sub(HOP).and_then(|j| dest[c].get_mut(j)) {
                        *y += b.re / SIZE as f32;
                    }
                }
            }
        }
    }
    for (c, ch) in input.iter().enumerate() {
        for (i, &x) in ch.iter().enumerate() {
            if i % 4096 == 0 && cancel() {
                return None;
            }
            output[3][c][i] = x - output[0][c][i] - output[1][c][i] - output[2][c][i];
        }
    }
    for chunk in output.iter().flatten().flat_map(|ch| ch.chunks(4096)) {
        if cancel() || !chunk.iter().all(|v| v.is_finite()) {
            return None;
        }
    }
    (!cancel()).then_some(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reconstructs_and_routes_centre_side_low_and_impulse() {
        let tone = |i: usize, hz: f32| (i as f32 * std::f32::consts::TAU * hz / 48000.).sin() * 0.1;
        let x: Vec<Vec<_>> = [1., -1.]
            .map(|s| (0..48001).map(|i| tone(i, 74.) + tone(i, 440.) + s * tone(i, 880.) + if i == 24000 { 0.7 } else { 0. }).collect())
            .to_vec();
        let y = separate(&x, 48000, || false).unwrap();
        for (c, ch) in x.iter().enumerate() {
            for (i, v) in ch.iter().enumerate() {
                assert!((v - y.iter().map(|p| p[c][i]).sum::<f32>()).abs() < 1e-6);
            }
        }
        for (p, hz) in [(0, 440.), (2, 74.), (3, 880.)] {
            let error = (4000..20000).map(|i| (y[p][0][i] - tone(i, hz)).powi(2)).sum::<f32>() / 16000.;
            assert!(error.sqrt() < 0.015, "{p}: {error}");
        }
        assert!(y[1][0][24000] > 0.5);
        assert!(separate(&x, 48000, || true).is_none());
    }
}
