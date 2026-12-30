//! Correlate the three returns away from both audio callbacks. Offsets refer to
//! callback delivery of frame zero. The result includes the two device queues.
use super::{Captured, Emitted, Profile, Route};
use std::time::Instant;

pub(super) const WIDTH: usize = 127;
pub(super) const COUNT: usize = 3;
// Two 8192-frame periods at 44.1 kHz already take 372 ms.
pub(super) const MAX_RETURN_MS: usize = 400;

/// Three distinct bipolar codes at about −30 dBFS peak. Build on the control thread.
pub(super) fn codes() -> [[f32; WIDTH]; COUNT] {
    let mut seed = 0x5234_061du32;
    std::array::from_fn(|_| {
        std::array::from_fn(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            if seed >> 31 == 0 { -0.03125 } else { 0.03125 }
        })
    })
}

fn seconds(a: Instant, b: Instant) -> f64 {
    if a >= b { (a - b).as_secs_f64() } else { -(b - a).as_secs_f64() }
}

fn arrival(rx: &Captured, code: &[f32; WIDTH], sent: Instant, hz: u32, period: usize) -> Result<(u32, f64), &'static str> {
    let rate = f64::from(hz);
    let limit = MAX_RETURN_MS as f64 * rate / 1000.0;
    // The winning sample and two neighbours on each side can describe the same
    // peak. Six candidates always include the strongest match outside that group.
    // Decide which are neighbours only after the final peak is known.
    const RADIUS: usize = 2;
    const KEEP: usize = 2 * RADIUS + 2;
    let mut peaks = [(0.0_f64, 0_u32, 0_usize); KEEP];
    // The reference has constant magnitude. A normalized match is independent of gain.
    // A second distinct return with a comparable score makes the cable path ambiguous.
    for (i, t) in rx.times.iter().enumerate() {
        let base = seconds(*t, sent) * rate;
        if base + (period as f64) < 0.0 || base > limit + 0.5 {
            continue;
        }
        for j in 0..period {
            let delay = (base + j as f64).round();
            if !(0.0..=limit).contains(&delay) {
                continue;
            }
            let at = i * period + j;
            let Some(samples) = rx.samples.get(at..at + WIDTH) else { break };
            let (mut dot, mut power) = (0.0, 0.0);
            for (&sample, &expected) in samples.iter().zip(code) {
                let x = f64::from(sample);
                dot += x * f64::from(expected);
                power += x * x;
            }
            // A return quieter than −72 dBFS cannot establish a usable path.
            let score = if power < WIDTH as f64 * 0.00025_f64.powi(2) { 0.0 } else { 32.0 * dot / (WIDTH as f64 * power).sqrt() };
            if score.abs() > peaks[KEEP - 1].0.abs() {
                let rank = peaks.partition_point(|p| p.0.abs() >= score.abs());
                peaks[rank..].rotate_right(1);
                peaks[rank] = (score, delay as u32, at);
            }
        }
    }
    let best = peaks[0];
    if best.0.abs() < 0.55 {
        return Err("No clear loopback return. Check the cable and input level.");
    }
    if peaks.iter().any(|p| p.2.abs_diff(best.2) > RADIUS && p.0.abs() > best.0.abs() * 0.75) {
        return Err("Two similar returns. Disconnect any second path and try again.");
    }
    Ok((best.1, best.0))
}

pub(super) fn analyze(route: Route, rx: Captured, tx: Emitted) -> Result<Profile, &'static str> {
    if tx.frame < tx.spacing * (COUNT - 1) + WIDTH {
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
