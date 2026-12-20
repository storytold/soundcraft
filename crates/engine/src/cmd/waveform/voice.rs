//! Stereo-linked voice levelling and timeline-aligned sidechain ducking.
use super::{ClipId, EDIT, Result, Session, Value, bad};
use soundcraft_dsp::{db_to_gain, gain_to_db};

fn setting(p: &Value, k: &str, default: f32, range: std::ops::RangeInclusive<f32>) -> Result<f32> {
    if p.get(k).is_none() {
        return Ok(default);
    }
    p[k].as_f64().map(|n| n as f32).filter(|v| range.contains(v)).ok_or_else(|| bad(EDIT, format!("Invalid {k}")))
}

fn envelope(key: &[Vec<f32>], rate: u32, p: &Value, duck: bool) -> Result<Vec<f32>> {
    let threshold = setting(p, "threshold", -40.0, -80.0..=-10.0)?;
    let target = setting(p, "target", -18.0, -36.0..=-6.0)?;
    let depth = setting(p, "depth", 12.0, 1.0..=36.0)?;
    let release = setting(p, "release_ms", 300.0, 30.0..=2000.0)?;
    let step = (rate as usize / 100).max(1);
    let mut gain = 1.0;
    let mut hold = 0;
    let mut values = Vec::with_capacity(key[0].len());
    for start in (0..key[0].len()).step_by(step) {
        let end = (start + step).min(key[0].len());
        let rms = key.iter().map(|ch| ch[start..end].iter().map(|v| v * v).sum::<f32>() / (end - start) as f32).fold(0.0_f32, f32::max).sqrt();
        let db = gain_to_db(rms);
        let desired = if duck {
            if db >= threshold {
                hold = 12;
            }
            if hold > 0 {
                hold -= 1;
                -depth
            } else {
                0.0
            }
        } else if db < threshold {
            0.0
        } else {
            (target - db).clamp(-18.0, 12.0)
        };
        let next = db_to_gain(desired);
        let tau = if next < gain && (duck || db >= threshold || next < 1.) { 0.008 } else { release / 1000.0 };
        let k = 1.0 - (-1.0 / (tau * rate as f32)).exp();
        for _ in start..end {
            gain += (next - gain) * k;
            values.push(gain);
        }
    }
    Ok(values)
}

pub(super) fn process(
    s: &Session,
    id: ClipId,
    p: &Value,
    channels: &mut [Vec<f32>],
    range: std::ops::Range<usize>,
    channel: Option<usize>,
    edges: (bool, bool),
) -> Result<()> {
    let duck = p["operation"] == "duck";
    let key = if duck {
        let side = ClipId(p["dialogue"].as_u64().filter(|v| *v != id.0).ok_or_else(|| bad(EDIT, "Select a different dialogue clip"))?);
        let (_, music) = s.find_clip(id).ok_or_else(|| bad(EDIT, "Missing target"))?;
        let (_, voice) = s.find_clip(side).ok_or_else(|| bad(EDIT, "Missing dialogue"))?;
        let start = music.start.saturating_add(range.start as i64);
        let left = start.max(voice.start);
        let right = music.start.saturating_add(range.end as i64).min(voice.end());
        if right <= left {
            return Err(bad(EDIT, "Dialogue does not overlap this range"));
        }
        let mut view = s.clone();
        let v = view.find_clip_mut(side).ok_or_else(|| bad(EDIT, "Missing dialogue"))?;
        v.trim_end_to(right);
        v.trim_start_to(left);
        let mut data = super::samples(&view, side)?;
        for ch in &mut data {
            ch.resize(range.len(), 0.0);
            ch.rotate_right((left - start) as usize);
        }
        data
    } else {
        channels.iter().map(|ch| ch[range.clone()].to_vec()).collect()
    };
    let detector = if let Some(ch) = channel.filter(|_| !duck) { &key[ch..=ch] } else { &key[..] };
    let mut gains = envelope(detector, s.sample_rate.hz(), p, duck)?;
    if !duck {
        for (j, g) in gains.iter_mut().enumerate() {
            let peak = key.iter().enumerate().filter(|(i, _)| channel.is_none_or(|c| c == *i)).map(|(_, ch)| ch[j].abs()).fold(0f32, f32::max);
            if peak * *g > 0.85 {
                *g = (0.85 + 0.13 * ((peak * *g - 0.85) / 0.13).tanh()) / peak;
            }
        }
    }
    for (i, ch) in channels.iter_mut().enumerate() {
        if channel.is_some_and(|c| c != i) {
            continue;
        }
        let dry = ch[range.clone()].to_vec();
        for (x, g) in ch[range.clone()].iter_mut().zip(&gains) {
            *x *= g;
        }

        super::blend_edges(&mut ch[range.clone()], &dry, edges.0, edges.1, s.sample_rate.hz());
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn waveform_duck_releases_after_speech_and_leaves_silence_alone() {
        let mut voice = vec![0.0; 96000];
        voice[12000..24000].fill(0.2);
        let gains = envelope(&[voice], 48000, &serde_json::json!({}), true).unwrap();
        assert_eq!(gains[5000], 1.0);
        assert!(gains[21000] < 0.26);
        assert!(gains[95000] > 0.97);
    }
}
