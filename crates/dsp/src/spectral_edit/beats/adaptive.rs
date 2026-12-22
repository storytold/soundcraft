//! Track a pulse through tempo changes using paths of connected onset pairs.
//! Each path remembers its last duration, so a change costs once, not every beat.
use super::{Grid, accent};

#[derive(Clone, Copy)]
struct Link {
    from: usize,
    prev: Option<usize>,
    score: f32,
}

fn peaks(x: &[f32], fps: f64) -> Vec<usize> {
    let mut peaks = Vec::new();
    let radius = (fps * 0.075) as usize;
    for (i, &v) in x.iter().enumerate() {
        if v <= 0. {
            continue;
        }
        if let Some(last) = peaks.last_mut()
            && i - *last < radius
        {
            if v > x[*last] {
                *last = i;
            }
            continue;
        }
        peaks.push(i);
    }
    peaks
}

// A quiet opening can end at a tempo change. Prefer the fitted period if it
// reaches a peak, otherwise require three consistent intervals into the downbeat.
fn opening_period(peak: &[usize], at: usize, fitted: usize, fps: f64) -> usize {
    let earlier = &peak[..peak.partition_point(|p| *p < at)];
    let [.., a, b, c] = earlier else { return fitted };
    let period = at - c;
    if !(0.29..=1.015).contains(&(period as f64 / fps))
        || (c - b).abs_diff(period) > period / 16
        || (b - a).abs_diff(period) > period / 16
        || earlier.iter().rev().take_while(|p| at - **p <= fitted + fitted / 16).any(|p| (at - p).abs_diff(fitted) <= fitted / 16)
    {
        return fitted;
    }
    period
}

fn trace(x: &[f32], fps: f64, peak: &[usize]) -> Vec<usize> {
    let max = x.iter().copied().fold(0., f32::max);
    let mut paths: Vec<Vec<Link>> = vec![Vec::new(); peak.len()];
    let mut best = (0., 0, 0);
    for (i, &end) in peak.iter().enumerate() {
        for j in (0..i).rev() {
            let length = (end - peak[j]) as f64 / fps;
            if length > 1.015 {
                break;
            }
            if length < 0.29 {
                continue;
            }
            let mut choice = Link { from: j, prev: None, score: (x[peak[j]] / max).sqrt() };
            for (k, old) in paths[j].iter().enumerate() {
                let ratio = (end - peak[j]) as f32 / (peak[j] - peak[old.from]) as f32;
                let penalty = (ratio.ln().abs() - 0.025).max(0.) * 2.4;
                let candidate = old.score - penalty.min(1.);
                if candidate > choice.score {
                    choice.score = candidate;
                    choice.prev = Some(k);
                }
            }
            choice.score += (x[end] / max).sqrt() - 0.42;
            if choice.score > best.0 {
                best = (choice.score, i, paths[i].len());
            }
            paths[i].push(choice);
        }
    }
    let (_, mut i, mut k) = best;
    let mut hits = Vec::new();
    if best.0 > 0. {
        hits.push(peak[i]);
        loop {
            let link = paths[i][k];
            i = link.from;
            hits.push(peak[i]);
            let Some(next) = link.prev else { break };
            k = next;
        }
    }
    hits.reverse();
    let mut intro = Vec::new();
    if let [a, b, ..] = hits.as_slice() {
        let mut at = *a;
        let mut step = opening_period(peak, at, b - a, fps);
        while at > 0 && step.saturating_sub(at) <= step / 16 {
            let predicted = at.saturating_sub(step);
            let candidates = &peak[..peak.partition_point(|p| *p < at)];
            let Some(&next) = candidates
                .iter()
                .rev()
                .take_while(|p| **p >= predicted.saturating_sub(step / 16))
                .filter(|p| (0.29..=1.015).contains(&((at - **p) as f64 / fps)))
                .min_by_key(|p| p.abs_diff(predicted))
            else {
                break;
            };
            if (at - next).abs_diff(step) > step / 16 {
                break;
            }
            intro.push(next);
            step = at - next;
            at = next;
        }
    }
    intro.reverse();
    intro.append(&mut hits);
    let mut hits = intro;
    // Carry a coherent pulse through a quiet ending without rewarding off-beats.
    while let [.., a, b] = hits.as_slice() {
        let period = b - a;
        let predicted = b + period;
        let Some(&next) = peak
            .iter()
            .skip(peak.partition_point(|p| *p <= *b))
            .take_while(|p| **p <= predicted + period / 16)
            .filter(|p| (0.29..=1.015).contains(&((**p - b) as f64 / fps)))
            .min_by_key(|p| p.abs_diff(predicted))
        else {
            break;
        };
        if next.abs_diff(predicted) > period / 16 {
            break;
        }
        hits.push(next);
    }
    hits
}

/// Per-interval BPM with single-interval timing jitter suppressed.
pub(super) fn tempi(beats: &[usize], rate: u32) -> Vec<f64> {
    let raw: Vec<_> = beats.windows(2).map(|p| 60. * rate as f64 / (p[1] - p[0]) as f64).collect();
    let mut smooth = raw.clone();
    for (i, v) in raw.windows(3).enumerate() {
        if (0.85..1.15).contains(&(v[1] / v[0])) && (0.85..1.15).contains(&(v[1] / v[2])) {
            smooth[i + 1] = v[1].clamp(v[0].min(v[2]), v[0].max(v[2]));
        }
    }
    smooth
}
pub(super) fn follow(x: &[f32], rate: u32, hop: usize) -> Option<Grid> {
    let fps = rate as f64 / hop as f64;
    let peak = peaks(x, fps);
    if peak.len() < 7 {
        return None;
    }
    let hits = trace(x, fps, &peak);
    if hits.len() < 7 || (hits.last()? - hits.first()?) * 2 < peak.last()? - peak.first()? {
        return None;
    }
    let beats: Vec<_> = hits.iter().map(|i| i * hop).collect();
    let tempo = tempi(&beats, rate);
    let stable = tempo.windows(2).filter(|p| (p[1] / p[0] - 1.).abs() < 0.075).count();
    let confidence = stable as f32 / (tempo.len() - 1) as f32;
    let strength: Vec<_> = hits.iter().map(|&i| x[i]).collect();
    let bpm = 60. * rate as f64 * (beats.len() - 1) as f64 / (beats.last()? - beats.first()?) as f64;
    // Compare sustained local rates, rather than deviations from the global
    // average. Two sections only a few BPM apart can straddle that average.
    let mut low = f64::INFINITY;
    let mut high = 0f64;
    for w in tempo.windows(3) {
        let mean = w.iter().sum::<f64>() / 3.;
        if w.iter().all(|v| (v / mean - 1.).abs() < 0.04) {
            low = low.min(mean);
            high = high.max(mean);
        }
    }
    if confidence < 0.72 || high < 1.025 * low {
        return None;
    }
    Some(Grid { inferred_end: false, bpm, confidence, beats, meter: accent(&strength), tempo })
}

#[cfg(test)]
mod tests {
    #[test]
    fn quiet_opening_survives_a_tempo_change_at_the_first_loud_beat() {
        let mut attacks = vec![0.; 8 * (100 + 133 + 80) + 1];
        let mut expected = vec![0];
        let mut at = 0;
        for period in [100, 133, 80] {
            for _ in 0..8 {
                attacks[at] = if period == 100 { 0.1 } else { 1. };
                at += period;
                expected.push(at);
            }
        }
        attacks[at] = 1.;
        let grid = super::follow(&attacks, 48_000, 240).unwrap();
        assert_eq!(grid.beats, expected.into_iter().map(|hop| hop * 240).collect::<Vec<_>>());
    }
}
