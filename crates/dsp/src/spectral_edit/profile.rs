//! Supervised by an example region supplied by the editor. Cluster normalized
//! magnitude spectra, then project each mixture frame onto the closest centroid.
//! No external model, training material or network access.
use super::{Analysis, Complex32, FftPlanner, HOP, SIZE};

fn normalize(v: &mut [f32]) -> bool {
    let norm = v.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>().sqrt();
    if !norm.is_finite() || norm < 1e-6 {
        return false;
    }
    for x in v {
        *x = (f64::from(*x) / norm) as f32;
    }
    true
}

fn nearest(centers: &[Vec<f32>], x: &[f32]) -> (usize, f32) {
    let mut best = (0, 0.0);
    for (i, c) in centers.iter().enumerate() {
        let dot = c.iter().zip(x).map(|(a, b)| a * b).sum();
        if dot > best.1 {
            best = (i, dot);
        }
    }
    best
}

pub struct Profile(Vec<Vec<f32>>);
impl Profile {
    pub fn learn(audio: &[Vec<f32>]) -> Result<Self, &'static str> {
        let n = audio.first().map_or(0, Vec::len);
        if audio.iter().any(|ch| ch.len() != n) {
            return Err("Reference channels must have equal length");
        }
        if n < SIZE {
            return Err("Select at least 2048 reference samples");
        }
        let mut a = Analysis::default();
        let mut data = Vec::new();
        // Choose from active hops so isolated events survive long silent gaps.
        let mut active: Vec<_> = (0..n)
            .step_by(HOP)
            .filter(|&i| audio.iter().any(|ch| ch[i..(i + HOP).min(n)].iter().any(|v| *v != 0.)))
            .map(|i| (i + HOP / 2).min(n))
            .collect();
        if active.is_empty() {
            return Err("The reference is silent");
        }
        let representative: Vec<_> = active.chunks(active.len().div_ceil(128).max(1)).map(|bucket| bucket[bucket.len() / 2]).collect();
        if active.len() > 128 {
            // Keep the most energetic hop in each bucket, including short foreground events.
            let energy = |at: usize| {
                let a = at.saturating_sub(HOP / 2);
                audio.iter().flat_map(|ch| &ch[a..(a + HOP).min(n)]).map(|v| v.abs()).fold(0.0_f32, f32::max)
            };
            active = (0..128)
                .map(|i| {
                    let a = i * active.len() / 128;
                    let b = (i + 1) * active.len() / 128;
                    active[a..b].iter().copied().map(|at| (at, energy(at))).max_by(|a, b| a.1.total_cmp(&b.1)).map_or(active[a], |p| p.0)
                })
                .collect();
        }
        active.extend(representative);
        active.sort_unstable();
        active.dedup();
        for at in active.into_iter().chain([0, n - HOP, n]) {
            let mut v = a.magnitudes(audio, at).to_vec();
            if normalize(&mut v) {
                data.push(v);
            }
        }
        if data.is_empty() {
            for at in (0..n).step_by(HOP) {
                let mut v = a.magnitudes(audio, at).to_vec();
                if normalize(&mut v) {
                    data.push(v);
                    if data.len() == 128 {
                        break;
                    }
                }
            }
        }
        if data.is_empty() {
            return Err("The reference is silent");
        }
        let k = data.len().min(6);
        let mut centers: Vec<_> = (0..k).map(|i| data[i * data.len() / k].clone()).collect();
        for _ in 0..6 {
            let mut sums = vec![vec![0.0; HOP + 1]; k];
            for v in &data {
                let (i, _) = nearest(&centers, v);
                for (y, x) in sums[i].iter_mut().zip(v) {
                    *y += x;
                }
            }
            for (c, mut v) in centers.iter_mut().zip(sums) {
                if normalize(&mut v) {
                    *c = v;
                }
            }
        }
        Ok(Self(centers))
    }

    pub fn extract(&self, x: &mut [f32], keep: bool, strength: f32) {
        let mut a = Analysis::default();
        let inverse = FftPlanner::new().plan_fft_inverse(SIZE);
        let mut scratch = vec![Complex32::default(); inverse.get_inplace_scratch_len()];
        let mut dst = vec![0.0; x.len()];
        let mut mags = vec![0.0; HOP + 1];
        for at in (0..x.len() + HOP).step_by(HOP) {
            a.frame(x, at);
            for (m, b) in mags.iter_mut().zip(&a.bins) {
                *m = b.norm();
            }
            mags[0] *= 0.5;
            mags[HOP] *= 0.5;
            let (idx, g) = nearest(&self.0, &mags);
            for (j, b) in a.bins.iter_mut().enumerate() {
                let k = j.min(SIZE - j);
                let ratio = self.0[idx][k] * g / mags[k].max(1e-7);
                *b *= ratio.clamp(0.0, 1.0) * strength;
            }
            inverse.process_with_scratch(&mut a.bins, &mut scratch);
            for (j, b) in a.bins.iter().enumerate() {
                if let Some(y) = (at + j).checked_sub(HOP).and_then(|i| dst.get_mut(i)) {
                    *y += b.re / SIZE as f32;
                }
            }
        }
        for (v, part) in x.iter_mut().zip(dst) {
            *v = if keep { part } else { *v - part };
        }
    }
}
#[cfg(test)]
mod tests {
    #[test]
    fn waveform_sparse_reference_and_unequal_lengths() {
        let mut x = vec![1e-12; 307200];
        x[1536] = 0.5;
        assert!(super::Profile::learn(&[x]).is_ok());
        assert!(super::Profile::learn(&[vec![0.; 4096], vec![0.; 2048]]).is_err());
    }

    use super::*;
    #[test]
    fn waveform_sparse_reference_uses_the_end() {
        let mut x = vec![0.; 2400];
        x[2320] = 0.5;
        assert!(Profile::learn(&[x]).is_ok());
        let mut y = vec![0.; 500000];
        y[2450] = 0.5;
        assert!(Profile::learn(&[y]).is_ok());
    }
    #[test]
    fn waveform_learned_stems_sum_back_and_isolate_the_example() {
        let tone = |k: usize, i: usize| (std::f32::consts::TAU * ((i * k) % SIZE) as f32 / SIZE as f32).sin() * 0.3;
        let a: Vec<_> = (0..8 * SIZE).map(|i| tone(42, i)).collect();
        let mix: Vec<_> = a.iter().enumerate().map(|(i, x)| x + tone(125, i)).collect();
        let profile = Profile::learn(std::slice::from_ref(&a)).unwrap();
        let mut keep = mix.clone();
        let mut rest = mix.clone();
        profile.extract(&mut keep, true, 1.0);
        profile.extract(&mut rest, false, 1.0);
        for i in SIZE..7 * SIZE {
            assert!((keep[i] - a[i]).abs() < 0.001);
            assert!((keep[i] + rest[i] - mix[i]).abs() < 1e-6);
        }
    }
}
