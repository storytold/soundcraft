//! Correlate the three returns away from both audio callbacks. Offsets refer to
//! callback delivery of frame zero. The result includes the two device queues.
use super::{Captured, Emitted, Profile, Route};
use std::time::Instant;

const STEPS: usize = 127;
pub(super) const COUNT: usize = 3;
// Two 8192-frame periods at 44.1 kHz already take 372 ms.
pub(super) const MAX_RETURN_MS: usize = 400;

/// Each code changes sign at most once every two frames, or four above 96 kHz.
/// That keeps the pulse recognizable between samples and through a converter's
/// low-pass filter. Only the control thread builds the three −30 dBFS signals.
pub(super) fn codes(rate: u32) -> [Vec<f32>; COUNT] {
    let hold = if rate > 96_000 { 4 } else { 2 };
    let mut seed = 0x5234_061du32;
    std::array::from_fn(|_| {
        let mut code = Vec::with_capacity(STEPS * hold);
        for _ in 0..STEPS {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let value = if seed >> 31 == 0 { -0.03125 } else { 0.03125 };
            code.extend(std::iter::repeat_n(value, hold));
        }
        code
    })
}

fn seconds(a: Instant, b: Instant) -> f64 {
    if a >= b { (a - b).as_secs_f64() } else { -(b - a).as_secs_f64() }
}

fn arrival(rx: &Captured, code: &[f32], sent: Instant, hz: u32, period: usize) -> Result<(u32, f64), &'static str> {
    let rate = f64::from(hz);
    let width = code.len() as f64;
    let limit = MAX_RETURN_MS as f64 * rate / 1000.0;
    // Score one step just outside either edge. Otherwise the shoulder of a
    // late pulse can win at exactly 400 ms when the true peak is a frame later.
    let margin = (code.len() / STEPS) as f64;
    // The winning sample and two neighbours on each side can describe the same
    // peak. Six candidates always include the strongest match outside that group.
    // Decide which are neighbours only after the final peak is known.
    const RADIUS: usize = 2;
    const KEEP: usize = 2 * RADIUS + 2;
    let mut peaks = [(0.0_f64, None, 0_usize); KEEP];
    // The reference has constant magnitude. A normalized match is independent of gain.
    // A second distinct return with a comparable score makes the cable path ambiguous.
    for (i, t) in rx.times.iter().enumerate() {
        let base = seconds(*t, sent) * rate;
        if base + (period as f64) < -margin || base > limit + margin + 0.5 {
            continue;
        }
        for j in 0..period {
            let delay = (base + j as f64).round();
            if !(-margin..=limit + margin).contains(&delay) {
                continue;
            }
            let at = i * period + j;
            let Some(samples) = rx.samples.get(at..at + code.len()) else { break };
            let (mut dot, mut power) = (0.0, 0.0);
            for (&sample, &expected) in samples.iter().zip(code) {
                let x = f64::from(sample);
                dot += x * f64::from(expected);
                power += x * x;
            }
            // A return quieter than −72 dBFS cannot establish a usable path.
            let score = if power < width * 0.00025_f64.powi(2) { 0.0 } else { 32.0 * dot / (width * power).sqrt() };
            if score.abs() > peaks[KEEP - 1].0.abs() {
                let rank = peaks.partition_point(|p| p.0.abs() >= score.abs());
                peaks[rank..].rotate_right(1);
                peaks[rank] = (score, (0.0..=limit).contains(&delay).then_some(delay as u32), at);
            }
        }
    }
    let best = peaks[0];
    if best.0.abs() < 0.55 {
        return Err("No clear loopback return. Check the cable and input level.");
    }
    if peaks.iter().any(|p| p.2.abs_diff(best.2) > RADIUS && p.0.abs() > best.0.abs() * 0.75) {
        return Err("A second return was detected. Disconnect any second path and try again.");
    }
    let samples = best.1.ok_or("The loopback peak was outside the measurement window.")?;
    Ok((samples, best.0))
}

pub(super) fn analyze(route: Route, rx: Captured, tx: Emitted) -> Result<Profile, &'static str> {
    if tx.frame < tx.spacing * (COUNT - 1) + tx.codes[COUNT - 1].len() {
        return Err("The output stopped before all three signals could be sent.");
    }
    let mut delays = [0; COUNT];
    let mut weakest = 1.0_f64;
    let mut inverted = None;
    for ((delay, sent), code) in delays.iter_mut().zip(tx.times).zip(&tx.codes) {
        let sent = sent.ok_or("The output stopped before all three signals could be sent.")?;
        let (samples, score) = arrival(&rx, code, sent, route.input.rate, route.input.period)?;
        if inverted.replace(score < 0.0).is_some_and(|prior| prior != (score < 0.0)) {
            return Err("The return changed polarity during measurement.");
        }
        *delay = samples;
        weakest = weakest.min(score.abs());
    }
    let mut sorted = delays;
    sorted.sort_unstable();
    let spread = sorted[2] - sorted[0];
    if spread > route.input.rate / 1000 {
        return Err("The three returns differ by more than 1 ms. Check the clock and try again.");
    }
    Ok(Profile { route, samples: sorted[1], readings: delays, spread, correlation: weakest.min(1.0), inverted: inverted.unwrap_or_default() })
}
