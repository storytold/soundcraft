//! Offline repairs. The scan reports candidates, not a claim that every
//! transient is a defect. Limits keep control responses bounded.
use super::{Engine, Result, Value, files, json};

fn click(x: &[f32], i: usize) -> bool {
    let (a, b) = (x[i - 1], x[i + 1]);
    let local = (a - x[i - 2]).abs() + (b - x[i + 2]).abs() + (b - a).abs();
    (x[i] - 0.5 * (a + b)).abs() > 0.12 + 3.0 * local
}

#[cfg(test)]
pub(super) fn stats(x: &[f32], rate: u32) -> Value {
    stats_at(x, rate, x, 0)
}
fn stats_at(x: &[f32], rate: u32, context: &[f32], base: usize) -> Value {
    let mut peaks = 0.0_f32;
    let mut power = 0.0_f64;
    let mut clipped = 0;
    let mut clicks = 0;
    let mut positions = Vec::new();
    for (i, &v) in x.iter().enumerate() {
        power += f64::from(v).powi(2);
        peaks = peaks.max(v.abs());
        let spike = base + i >= 2 && base + i + 2 < context.len() && click(context, base + i);
        let full = v.abs() >= 0.999;
        clicks += usize::from(spike);
        clipped += usize::from(full);
        if positions.len() < 64 && (spike || full && (i == 0 || x[i - 1].abs() < 0.999)) {
            positions.push(i);
        }
    }
    let tone = |f: f64| {
        let step = std::f64::consts::TAU * f / rate as f64;
        let (mut a, mut b) = (0.0, 0.0);
        let n = x.len().min(rate as usize * 4);
        let mean = x[..n].iter().map(|v| *v as f64).sum::<f64>() / n.max(1) as f64;
        for (i, &v) in x[..n].iter().enumerate() {
            let (s, c) = (i as f64 * step).sin_cos();
            a += s * (v as f64 - mean);
            b += c * (v as f64 - mean);
        }
        2.0 * a.hypot(b) / n.max(1) as f64
    };
    json!({"peak":peaks,"rms":(power/x.len().max(1) as f64).sqrt(),"clipped":clipped,"clicks":clicks,"positions":positions,"hz50":tone(50.0),"hz60":tone(60.0)})
}

pub(super) fn scan(e: &mut Engine, p: &Value) -> Result<Value> {
    let (data, base, len) = files::interval_context(e.session(), p, 2)?;
    Ok(json!({"channels":data.channels.iter().map(|x|stats_at(&x[base..base+len],data.sample_rate,x,base)).collect::<Vec<_>>()}))
}

pub(super) fn declick(x: &mut [f32]) {
    for i in 2..x.len().saturating_sub(2) {
        if click(x, i) {
            x[i] = (x[i - 1] + x[i + 1]) * 0.5;
        }
    }
}

pub(super) fn declip(x: &mut [f32]) {
    // Short, bounded cubic bridges only. Keep the reconstructed peak below
    // full scale with a smooth local headroom adjustment.
    let mut i = 0;
    while i < x.len() {
        if !x[i].is_finite() || x[i].abs() < 0.999 {
            i += 1;
            continue;
        }
        let start = i;
        let sign = x[i].signum();
        while i < x.len() && x[i] * sign >= 0.999 {
            i += 1;
        }
        if start < 2
            || i + 1 >= x.len()
            || i - start > 128
            || [x[start - 2], x[start - 1], x[i], x[i + 1]].iter().any(|a| !a.is_finite() || a.abs() >= 0.999)
        {
            continue;
        }
        let a = x[start - 1];
        let b = x[i];
        let n = (i - start + 1) as f32;
        let da = ((a - x[start - 2]) * n).clamp(-0.75, 0.75);
        let db = ((x[i + 1] - b) * n).clamp(-0.75, 0.75);
        for (j, v) in x[start..i].iter_mut().enumerate() {
            let t = (j + 1) as f32 / n;
            let u = 1.0 - t;
            let y = a * u * u * (1.0 + 2.0 * t) + b * t * t * (1.0 + 2.0 * u) + t * u * (da * u - db * t);
            let excess = (y.abs() - 0.92).max(0.0);
            *v = y.signum() * (y.abs().min(0.92) + 0.079 * (excess / 0.079).tanh());
        }
    }
}

pub(super) fn dehum(x: &mut [f32], rate: u32, f: f32) {
    // A least-squares sinusoid estimate over the selected interval.
    if x.len() < rate as usize / 10 {
        return;
    }
    let step = std::f64::consts::TAU * f64::from(f) / rate as f64;
    let basis = |i: usize| {
        let (s, c) = (step * i as f64).sin_cos();
        let mut row = [1.; 9];
        let (mut a, mut b) = (s, c);
        for pair in row[1..].as_chunks_mut::<2>().0 {
            pair[0] = a;
            pair[1] = b;
            (a, b) = (a * c + b * s, b * c - a * s);
        }
        row
    };
    // Fit DC and four harmonic pairs jointly, including partial cycles.
    let mut m = [[0f64; 10]; 9];
    for (i, &sample) in x.iter().enumerate() {
        let row = basis(i);
        for (j, r) in m.iter_mut().enumerate() {
            for k in 0..9 {
                r[k] += row[j] * row[k];
            }
            r[9] += row[j] * sample as f64;
        }
    }
    for i in 0..9 {
        let divisor = m[i][i];
        if divisor.abs() < 1e-10 {
            return;
        }
        for v in &mut m[i] {
            *v /= divisor;
        }
        let pivot = m[i];
        for (j, r) in m.iter_mut().enumerate() {
            if i != j {
                let scale = r[i];
                for (v, w) in r.iter_mut().zip(pivot) {
                    *v -= scale * w;
                }
            }
        }
    }
    for (i, v) in x.iter_mut().enumerate() {
        *v -= basis(i).into_iter().zip(&m).skip(1).map(|(x, r)| x * r[9]).sum::<f64>() as f32;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn waveform_hum_preserves_dc() {
        let mut x = vec![0.31; 5033];
        dehum(&mut x, 48000, 60.);
        assert!(x.iter().all(|v| (*v - 0.31).abs() < 1e-6));
    }
    #[test]
    fn waveform_repairs_are_selective() {
        let mut x = vec![0.0; 48000];
        for (i, v) in x.iter_mut().enumerate() {
            *v = 0.2 * (std::f32::consts::TAU * 50.0 * i as f32 / 48000.0).sin();
        }
        x[200] = 0.95;
        assert_eq!(stats(&x, 48000)["clicks"], 1);
        declick(&mut x);
        dehum(&mut x, 48000, 50.0);
        assert!(x.iter().all(|v| v.abs() < 0.001));
        let mut y = [0.6, 0.8, 1.0, 1.0, 1.0, 0.8, 0.6];
        declip(&mut y);
        assert!(y[3] > y[2] && y[3] < 1.0);
        assert_eq!(y[0], 0.6);
    }
}
