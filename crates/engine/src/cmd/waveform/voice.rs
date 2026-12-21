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

/// Follow the mixer's source positions, without clip gain, fades, effects or
/// other clips on the track. Only the overlap drives the detector.
fn dialogue_key(s: &Session, side: ClipId, start: i64, len: usize) -> Result<Vec<Vec<f32>>> {
    let (_, voice) = s.find_clip(side).ok_or_else(|| bad(EDIT, "Missing dialogue"))?;
    let left = start.max(voice.start);
    let right = start.saturating_add(len as i64).min(voice.end());
    if right <= left {
        return Err(bad(EDIT, "Dialogue does not overlap this range"));
    }
    let super::ClipContent::Audio { source, offset } = voice.content else { return Err(bad(EDIT, "Select one audio clip")) };
    if !voice.stretch.is_finite() || voice.stretch <= 0.0 || offset < 0 {
        return Err(bad(EDIT, "Invalid dialogue offset or stretch"));
    }
    let audio = s.pool.get(source).ok_or_else(|| bad(EDIT, "The clip audio is offline"))?;
    let (rate, channels, frames) = super::dimensions(audio);
    if !(1..=2).contains(&channels) || len > super::MAX_SAMPLES / channels {
        return Err(bad(EDIT, "Choose a shorter mono or stereo dialogue selection"));
    }
    if let Some(stream) = soundcraft_mix::streamed(audio) {
        super::authorize_stream(&stream)?;
    }
    let stretch = if (voice.stretch - 1.0).abs() < 1e-9 { 1.0 } else { voice.stretch };
    let at = |i: usize| offset as f64 + (left - voice.start + i as i64) as f64 / stretch;
    let count = (right - left) as usize;
    if rate != s.sample_rate.hz() || at(count - 1) >= frames as f64 {
        return Err(bad(EDIT, "The clip does not match the available audio"));
    }
    let mut key = vec![vec![0.0; len]; channels];
    // A short sped-up selection can span many source frames. Bound each
    // decode and keep the original fractional phase across block boundaries.
    let step = ((soundcraft_mix::STREAM_BLOCK * 32) as f64 * stretch).max(1.0) as usize;
    for first in (0..count).step_by(step) {
        let end = first.saturating_add(step).min(count);
        let begin = at(first).floor() as usize;
        let n = (at(end - 1).ceil() as usize).min(frames - 1) - begin + 1;
        let data = soundcraft_mix::source_span(audio, begin, n).map_err(|msg| bad(EDIT, msg))?;
        if data.len() != channels || data.iter().any(|ch| ch.len() != n || ch.iter().any(|v| !v.is_finite())) {
            return Err(bad(EDIT, "Incomplete or invalid clip audio"));
        }
        let out = (left - start) as usize + first;
        for (src, dst) in data.iter().zip(&mut key) {
            if stretch == 1.0 {
                dst[out..out + n].copy_from_slice(src);
                continue;
            }
            for i in first..end {
                let pos = at(i);
                let j = pos.floor() as usize - begin;
                let a = src[j];
                // As in playback, interpolate towards silence at the source end.
                let b = src.get(j + 1).copied().unwrap_or_default();
                let value = a + (b - a) * pos.fract() as f32;
                if !value.is_finite() {
                    return Err(bad(EDIT, "Invalid dialogue sample"));
                }
                dst[out + i - first] = value;
            }
        }
    }
    Ok(key)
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
        dialogue_key(s, side, music.start.saturating_add(range.start as i64), range.len())?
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
    use crate::Engine;
    use craft_audio::AudioBuffer;
    use serde_json::json;
    use soundcraft_model::{ChannelFormat, Clip, FileFormat, TrackKind};

    fn clip(s: &mut Session, samples: Vec<f32>, offset: i64, start: i64) -> ClipId {
        let length = samples.len() as i64 - offset;
        let buffer = AudioBuffer { sample_rate: s.sample_rate.hz(), channels: vec![samples] };
        let src = crate::io::add_source(s, "audio", buffer, None, FileFormat::Wav);
        let track = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let id = s.new_clip_id();
        crate::edit::place_clip(s, track, Clip::audio(id, "audio", src, offset, start, length));
        id
    }

    #[test]
    fn duck_tracks_tempo_conformed_dialogue_in_preview_and_commit() {
        let mut s = Session::default();
        let music = clip(&mut s, vec![0.5; 60_000], 0, 1000);
        let mut speech = vec![0.0; 30_000];
        speech[18_000..].fill(0.5);
        let side = clip(&mut s, speech, 6000, 3000);
        let bpm = s.tempo.tempo_at_tick(0);
        let mut e = Engine::new(s);
        e.execute("clip.conform_to_tempo", &json!({"clips":[side.0], "source_bpm":bpm * 2.0})).unwrap();
        let params = json!({"clip":music.0, "operation":"duck", "dialogue":side.0, "start":2000, "end":52_000});
        let (preview, _) = super::super::monitor(e.session(), &params, "after").unwrap();
        let id = preview.tracks.iter().flat_map(|t| t.clips()).next().unwrap().id;
        let heard = super::super::samples(&preview, id).unwrap();
        // Speech starts 12,000 source frames into the clip, 24,000 frames
        // into this selection. Neither gain nor clip effects feed detection.
        assert_eq!(heard[0][17_000], heard[0][1000]);
        assert!(heard[0][32_000] < heard[0][17_000]);
        e.session_mut().find_clip_mut(side).unwrap().gain_db = -90.0;
        e.session_mut().edit.values.insert(format!("clip_fx.{}.gain", side.0), -90.0);
        e.execute(EDIT, &params).unwrap();
        let applied = super::super::samples(e.session(), music).unwrap();
        assert_eq!(applied[0][2000..52_000], heard[0]);
    }

    #[test]
    fn dialogue_interpolates_from_the_original_offset_and_pads_only_the_overlap() {
        let mut s = Session::default();
        let side = clip(&mut s, vec![1.0, 1.0, 0.0, 0.5, 1.0], 2, 100);
        assert_eq!(dialogue_key(&s, side, 99, 5).unwrap()[0], [0.0, 0.0, 0.5, 1.0, 0.0]);
        let v = s.find_clip_mut(side).unwrap();
        v.stretch = 2.0;
        v.length = 6;
        assert_eq!(dialogue_key(&s, side, 101, 6).unwrap()[0], [0.25, 0.5, 0.75, 1.0, 0.5, 0.0]);
        let v = s.find_clip_mut(side).unwrap();
        v.stretch = 0.5;
        v.length = 2;
        assert_eq!(dialogue_key(&s, side, 99, 4).unwrap()[0], [0.0, 0.0, 1.0, 0.0]);
        assert!(dialogue_key(&s, side, 90, 10).is_err());
        for invalid in [0.0, -0.5, f64::NAN, f64::INFINITY] {
            s.find_clip_mut(side).unwrap().stretch = invalid;
            assert!(dialogue_key(&s, side, 100, 2).is_err());
        }
    }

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
