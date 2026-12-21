//! Audio-derived grid inferred from multiband energy attacks, independent of session tempo.
mod adaptive;
pub struct Grid {
    /// Local BPM per interval. Empty for constant tempo.
    pub tempo: Vec<f64>,
    pub bpm: f64,
    pub confidence: f32,
    pub beats: Vec<usize>,
    /// An extra closing boundary after the last supported beat.
    pub inferred_end: bool,
    /// Index of the first accented beat and number of beats per bar, if clear.
    pub meter: Option<(usize, usize)>,
}
fn attacks(audio: &[&[f32]], hop: usize) -> Vec<f32> {
    let mut flux = vec![0f32; audio[0].len().div_ceil(hop)];
    for ch in audio {
        let mut prev = [0f32; 3];
        let (mut low, mut mid) = (0., 0.);
        for (out, block) in flux.iter_mut().zip(ch.chunks(hop)) {
            let mut energy = [0f32; 3];
            for &x in block {
                low += 0.025 * (x - low);
                mid += 0.25 * (x - mid);
                for (e, v) in energy.iter_mut().zip([low, mid - low, x - mid]) {
                    *e += v * v;
                }
            }
            for (last, e) in prev.iter_mut().zip(energy) {
                let rms = (e / hop as f32).sqrt();
                *out += (rms - *last).max(0.);
                *last = rms.max(*last * 0.86);
            }
        }
    }
    // Do not let one edit transient set the threshold for the entire song.
    let mut peaks = [0.0f32; 5];
    for &v in &flux {
        if v > peaks[0] {
            peaks[0] = v;
            peaks.sort_unstable_by(f32::total_cmp);
        }
    }
    let peak = if peaks[0] > 0. { peaks[0] * 2. } else { peaks[4] };
    for x in &mut flux {
        *x = x.min(peak);
        if *x < peak * 0.035 {
            *x = 0.;
        }
    }
    flux
}
fn accent(strength: &[f32]) -> Option<(usize, usize)> {
    let mut best = 0.18;
    let mut result = None;
    for m in [3, 4] {
        if strength.len() < m * 2 {
            continue;
        }
        let avg: Vec<_> = (0..m)
            .map(|p| {
                let iter = strength[p..].iter().step_by(m);
                iter.clone().sum::<f32>() / iter.count() as f32
            })
            .collect();
        for (i, &v) in avg.iter().enumerate() {
            let next = avg.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, x)| *x).fold(0., f32::max);
            let score = (v - next) / (v + 1e-8);
            // Accents twelve beats apart support both meters. Require a pair
            // separated by one actual bar before comparing the phase averages.
            let strong = next * 1.1;
            if !strength[i..].windows(m + 1).step_by(m).any(|pair| pair[0] > strong && pair[m] > strong) {
                continue;
            }
            if (score - best).abs() < 0.0001 && result.is_some() {
                result = None;
            } else if score > best {
                best = score;
                result = Some((i, m));
            }
        }
    }
    result
}
pub fn detect(audio: &[&[f32]], rate: u32) -> Option<Grid> {
    let n = audio.first()?.len();
    if rate < 1000 || n == 0 || audio.iter().any(|c| c.len() != n) {
        return None;
    }
    let hop = (rate as usize / 200).max(1);
    let fps = rate as f64 / hop as f64;
    let x = attacks(audio, hop);
    let power = x.iter().map(|v| v * v).sum::<f32>();
    if !power.is_finite() || power < 1e-8 {
        return None;
    }
    if let Some(mut grid) = adaptive::follow(&x, rate, hop) {
        if let [.., a, b] = grid.beats.as_slice() {
            let tail = &grid.beats[grid.beats.len().saturating_sub(6)..];
            let period = b - a;
            let stable = tail.windows(2).all(|p| (p[1] - p[0]).abs_diff(period) <= hop * 2);
            let fitted = if stable { (b - tail[0]) / (tail.len() - 1) } else { period };
            let (first, m) = grid.meter.unwrap_or((0, 4));
            let closure = grid.beats.len() > first && (grid.beats.len() - first).is_multiple_of(m);
            let end = b + fitted;
            let snap = end.abs_diff(n) <= hop || (b + period).abs_diff(n) <= hop;
            if *b < n && (snap || (closure && end < n)) {
                let at = if snap { n } else { end };
                grid.inferred_end = true;
                grid.beats.push(at);
                grid.tempo = adaptive::tempi(&grid.beats, rate);
                grid.bpm = 60. * rate as f64 * (grid.beats.len() - 1) as f64 / (at - grid.beats[0]) as f64;
            }
        }
        return Some(grid);
    }
    let correlation = |lag: usize| x.iter().zip(x.iter().skip(lag)).map(|(a, b)| a * b).sum::<f32>() / power;
    let scores: Vec<_> = (0..=(fps * 1.04) as usize).map(correlation).collect();
    let weight = |i: usize| scores[i] + 0.85 * (scores[i - 1] + scores[i + 1]) + 0.45 * (scores[i - 2] + scores[i + 2]);
    let lag = ((fps * 0.30) as usize..=fps as usize).max_by(|&a, &b| weight(a).total_cmp(&weight(b)))?;
    let third = lag / 3;
    let lag = if (third as f64) >= fps * 0.30 && weight(third) > 0.62 * weight(lag) { third } else { lag };
    let half = lag / 2;
    let lag = if (half as f64) >= fps * 0.30 && weight(half) > 0.62 * weight(lag) && ((lag as f64) >= fps * 0.78 || weight(half) > 0.92 * weight(lag))
    {
        half
    } else {
        lag
    };
    let confidence = weight(lag).min(1.);
    if confidence < 0.24 {
        return None;
    }
    let mut phase = vec![0f32; lag];
    for (i, v) in x.iter().enumerate() {
        phase[i % lag] += v;
    }
    let start = (0..lag).max_by(|&a, &b| phase[a].total_cmp(&phase[b]))?;
    // Follow nearby attacks and regress their positions to avoid accumulating hop rounding.
    // A peak a few bins before the phase wraps can represent an attack
    // at sample zero when the period is a fractional number of hops.
    let phase_start = if lag - start <= lag / 8 && x.iter().take(lag / 8 + 1).any(|v| *v > 0.) { 0 } else { start };
    let first = x.iter().position(|v| *v > 0.)?;
    // Hop rounding can shift the folded pulse away from the opening
    // downbeat. Compare complete tracks so a weak pickup cannot hide a
    // sustained pulse with a different phase.
    let track = |mut pos: usize| {
        let radius = lag / 8;
        while pos + radius < first {
            pos += lag;
        }
        let mut hits = Vec::new();
        let mut strength = Vec::new();
        while pos.saturating_sub(radius) < x.len() {
            let a = pos.saturating_sub(radius);
            let b = (pos + radius + 1).min(x.len());
            let i = (a..b).max_by(|&i, &j| x[i].total_cmp(&x[j]))?;
            if x[i] > 0. {
                hits.push((strength.len() as f64, i as f64));
                pos = i;
            }
            if !hits.is_empty() {
                strength.push(x[i]);
            }
            pos += lag;
        }
        strength.truncate(hits.last()?.0 as usize + 1);
        if hits.len() < 5 || hits.len() * 2 < strength.len() {
            return None;
        }
        Some((strength.iter().sum::<f32>(), hits, strength))
    };
    let (_, hits, strength) = [first, phase_start].into_iter().filter_map(track).max_by(|a, b| a.0.total_cmp(&b.0))?;
    let supported = strength.len();
    let count = hits.len() as f64;
    let mean = hits.iter().map(|p| p.0).sum::<f64>() / count;
    let step = hits.iter().map(|(i, t)| (i - mean) * t).sum::<f64>() / hits.iter().map(|(i, _)| (i - mean).powi(2)).sum::<f64>();
    let offset = hits.iter().map(|(i, t)| t - step * i).sum::<f64>() / count;
    let mut beats: Vec<_> = (0..strength.len()).map(|i| ((offset + i as f64 * step) * hop as f64).round() as usize).take_while(|i| *i < n).collect();
    // A fitted final point can overshoot even when the last measured
    // onset is inside the clip. Snap only the missing point, never
    // replace an in-range beat or count this one as synthetic.
    if beats.len() + 1 == supported {
        let fit = ((offset + (supported - 1) as f64 * step) * hop as f64).round() as usize;
        let observed = hits.last()?.1 as usize * hop;
        let last = if fit.abs_diff(n) <= hop { n } else { observed };
        if last <= n && beats.last().is_some_and(|b| *b < last) {
            beats.push(last);
        }
    }
    if beats.windows(2).any(|v| v[0] >= v[1]) {
        return None;
    }
    let nearest = ((n as f64 / hop as f64 - offset) / step).round();
    let boundary = ((offset + nearest * step) * hop as f64).round() as usize;
    if nearest == supported as f64 && boundary.abs_diff(n) <= hop && beats.len() == supported {
        beats.push(boundary.min(n));
    }
    let meter = accent(&strength);
    let (first, m) = meter.unwrap_or((0, 4));
    if supported > first && (supported - first).is_multiple_of(m) && beats.len() == supported {
        let end = ((offset + supported as f64 * step) * hop as f64).round() as usize;
        if end < n && beats.last().is_some_and(|b| *b < end) {
            beats.push(end);
        }
    }
    Some(Grid { inferred_end: beats.len() > supported, tempo: Vec::new(), bpm: 60. * fps / step, confidence, beats, meter })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sparse_accents_need_evidence_for_the_bar_length() {
        let mut pulse = [0.4; 24];
        pulse[0] = 1.;
        pulse[12] = 1.;
        assert_eq!(accent(&pulse), None);
        for meter in [3, 4] {
            let mut regular = pulse;
            regular.iter_mut().step_by(meter).for_each(|beat| *beat = 1.);
            assert_eq!(accent(&regular), Some((0, meter)));
        }
    }

    #[test]
    fn short_pickup_does_not_hide_the_main_pulse() {
        let mut x = vec![0.; 1650 * 240 + 1];
        for i in 0..16 {
            x[(50 + 100 * i) * 240] = 1.;
        }
        for i in 0..4 {
            x[100 * i * 240] = 0.25;
        }
        let grid = detect(&[&x], 48000).unwrap();
        assert!(grid.beats[0].abs_diff(50 * 240) <= 240);
        assert!(grid.inferred_end);
        assert_eq!(grid.beats.len() - 1, 16);
    }
    #[test]
    fn waveform_leading_silence_and_exclusive_bar_end() {
        let mut x = vec![0.; 480000 + 192000];
        for i in 0..8 {
            x[480000 + i * 24000] = if i % 4 == 0 { 1. } else { 0.6 };
        }
        let grid = detect(&[&x], 48000).unwrap();
        assert_eq!(grid.beats[0], 480000);
        assert_eq!(grid.beats.last(), Some(&x.len()));
        assert_eq!(grid.meter, Some((0, 4)));
        assert_eq!(accent(&[1., 0.4, 0.4, 0.4, 0.4, 0.4, 0.4, 0.4]), None);
        let mut x = vec![0.; 20 * 19200];
        for i in 0..20 {
            x[i * 19200] = if i % 2 == 0 { 1. } else { 0.4 };
        }
        assert!((detect(&[&x], 48000).unwrap().bpm - 150.).abs() < 1.);
        let mut x = vec![0.; 16 * 34560];
        for i in 0..16 {
            x[i * 34560] = 1.;
            x[i * 34560 + 17280] = 0.5;
        }
        assert!((detect(&[&x], 48000).unwrap().bpm - 83.333).abs() < 1.);
    }
    #[test]
    fn waveform_tempo_steps_and_ramps_keep_phase() {
        for periods in [
            vec![24000; 8].into_iter().chain(vec![25040; 8]).collect(),
            vec![24000; 8].into_iter().chain(vec![32000; 8]).chain(vec![19200; 8]).collect::<Vec<_>>(),
            (0..24).map(|i| 32000 - 500 * i).collect(),
        ] {
            let mut x = vec![0.; periods.iter().sum::<usize>() + 7200];
            let mut at = 6000;
            let mut expected = vec![at];
            for (i, p) in periods.iter().enumerate() {
                x[at] = if i % 4 == 0 { 1. } else { 0.65 };
                x[at + p / 2] = 0.1;
                at += p;
                expected.push(at);
            }
            x[at] = 1.;
            let g = detect(&[&x], 48000).unwrap();
            assert_eq!(g.meter, Some((0, 4)));
            assert_eq!(g.beats.len(), expected.len());
            assert_eq!(g.tempo.len(), periods.len());
            for (a, b) in g.beats.iter().zip(expected) {
                assert!(a.abs_diff(b) < 240, "{a} {b}");
            }
            for (p, bpm) in periods.iter().zip(g.tempo) {
                assert!((bpm - 2880000. / *p as f64).abs() < 2.);
            }
        }
    }
    #[test]
    fn fractional_period_preserves_first_downbeat() {
        let mut x = vec![0.; 270000];
        for i in 0..12 {
            x[22500 * i] = if i % 4 == 0 { 1. } else { 0.4 };
        }
        let g = detect(&[&x], 48000).unwrap();
        assert!(g.beats[0] < 240);
        assert_eq!(g.meter, Some((0, 4)));
    }
    #[test]
    fn accented_bars_and_leading_silence() {
        for (bpm, meter) in [(90., 3), (120., 4), (140., 4)] {
            let mut x = vec![0.; (16. * 48000. * 60. / bpm) as usize];
            for i in 0..16 {
                let t = 6000 + (i as f64 * 48000. * 60. / bpm) as usize;
                x[t] = if i % meter == 0 { 1. } else { 0.4 };
                x[t + 4000] = 0.08;
            }
            let g = detect(&[&x], 48000).unwrap();
            assert!(g.tempo.is_empty());
            assert!((g.bpm - bpm).abs() < 0.3, "{}", g.bpm);
            assert_eq!(g.meter, Some((0, meter)));
            assert!(g.beats[0].abs_diff(6000) < 260);
        }
        assert!(detect(&[&[0.; 96000]], 48000).is_none());
    }
}
