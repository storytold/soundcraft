use super::{EDIT, Result, Session, Value, bad, files};
use soundcraft_dsp::spectral_edit::profile::Profile;

pub(super) fn separate(s: &Session, p: &Value, channels: &mut [Vec<f32>], range: std::ops::Range<usize>, channel: Option<usize>) -> Result<()> {
    let mut source = files::interval(s, &p["reference"])?;
    if let Some(ch) = super::selected_channel(&p["reference"], source.channels.len())? {
        source.channels = vec![source.channels.swap_remove(ch)];
    }
    let strength = p["amount"].as_f64().filter(|v| (0.0..=1.0).contains(v)).ok_or_else(|| bad(EDIT, "Set amount between 0 and 1"))?;
    let stereo = channels.len() == 2 && source.channels.len() == 2;
    for (i, ch) in channels.iter_mut().enumerate() {
        if channel.is_none_or(|c| c == i) {
            let example = if stereo { &source.channels[i..=i] } else { &source.channels[..] };
            let profile = match Profile::learn(example) {
                Ok(profile) => profile,
                Err("The reference is silent") if stereo && Profile::learn(&source.channels[1 - i..=1 - i]).is_ok() => {
                    if p["operation"] == "extract" {
                        ch[range.clone()].fill(0.);
                    }
                    continue;
                }
                Err(m) => return Err(bad(EDIT, m)),
            };
            profile.extract(&mut ch[range.clone()], p["operation"] == "extract", strength as f32);
        }
    }
    Ok(())
}

/// Search the same seam on every channel. The two sides differ by exactly
/// the requested number of frames. A cosine crossfade preserves the duration.
pub(super) fn fit(channels: &mut [Vec<f32>], range: std::ops::Range<usize>, target: usize, rate: u32) -> Result<()> {
    let n = range.len();
    let fade = (rate as usize / 25).max(16);
    if n < fade * 4 || target < fade * 3 || target > 2 * n - fade * 3 || target == n || channels[0].len() - n + target > files::PAGE {
        return Err(bad(EDIT, "Choose a different duration with at least 120 ms for a transition, below twice the length and within one page"));
    }
    let skip = n.saturating_sub(target);
    let repeat = target.saturating_sub(n);
    let room = n - skip - repeat - fade;
    let mut best = (f64::INFINITY, 0);
    for off in (fade..=room - fade).step_by((room / 1500).max(1)) {
        let a = range.start + off + repeat;
        let b = range.start + off + skip;
        let mut err = 0.0;
        for ch in channels.iter() {
            for j in (0..fade).step_by(4) {
                let diff = ch[a + j] as f64 - ch[b + j] as f64;
                err += diff * diff;
            }
        }
        if err < best.0 {
            best = (err, off);
        }
    }
    let a = range.start + best.1 + repeat;
    let b = range.start + best.1 + skip;
    for ch in channels {
        let mut out = Vec::with_capacity(ch.len() - n + target);
        out.extend_from_slice(&ch[..a]);
        for j in 0..fade {
            let w = 0.5 - 0.5 * (std::f32::consts::PI * j as f32 / (fade - 1) as f32).cos();
            out.push(ch[a + j] * (1.0 - w) + ch[b + j] * w);
        }
        out.extend_from_slice(&ch[b + fade..]);
        *ch = out;
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn waveform_remix_matches_duration_on_both_channels() {
        for n in [24000, 72000] {
            let mut x = vec![vec![0.2; 48002], vec![-0.2; 48002]];
            x[0][0] = 1.0;
            x[1][48001] = 0.7;
            fit(&mut x, 1..48001, n, 48000).unwrap();
            assert_eq!(x[0].len(), n + 2);
            assert_eq!(x[0][0], 1.0);
            assert_eq!(x[1][n + 1], 0.7);
            assert!(x[0][1..=n].iter().all(|v| (*v - 0.2).abs() < 1e-6));
        }
    }
}
