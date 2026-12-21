use super::{EDIT, Result, Value, bad};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct Slot {
    pub id: String,
    #[serde(default)]
    pub bypass: bool,
    #[serde(default)]
    pub params: BTreeMap<String, f32>,
}

pub fn allowed(info: &soundcraft_dsp::PluginInfo) -> bool {
    info.audiosuite && !info.is_instrument && !soundcraft_dsp::is_generator(info.id)
}

pub fn parse(v: &Value) -> Result<Vec<Slot>> {
    if !v.as_array().is_some_and(|a| (1..=12).contains(&a.len())) {
        return Err(bad(EDIT, "Choose one to twelve effects"));
    }
    let slots: Vec<Slot> = serde_json::from_value(v.clone()).map_err(|e| bad(EDIT, e.to_string()))?;
    for slot in &slots {
        let info = soundcraft_dsp::plugin_info(&slot.id).filter(|i| allowed(i)).ok_or_else(|| bad(EDIT, "Unsupported rack effect"))?;
        for (k, v) in &slot.params {
            if !info.param(k).is_some_and(|p| (p.min..=p.max).contains(v)) {
                return Err(bad(EDIT, format!("Invalid parameter {k}")));
            }
        }
    }
    Ok(slots)
}

pub(super) fn run(audio: &mut [Vec<f32>], rate: u32, slots: &[Slot]) -> Result<()> {
    for slot in slots.iter().filter(|s| !s.bypass) {
        let mut pl = soundcraft_dsp::create(&slot.id).ok_or_else(|| bad(EDIT, "Effect unavailable"))?;
        pl.prepare(rate as f32, 1024, audio.len());
        for (k, &v) in &slot.params {
            pl.set_param(k, v);
        }
        let output = soundcraft_dsp::offline::render_checked(audio, pl.as_mut(), rate as f32).map_err(|why| bad(EDIT, why))?;
        for (dst, src) in audio.iter_mut().zip(output) {
            *dst = src;
        }
        if audio.iter().flatten().any(|v| !v.is_finite()) {
            return Err(bad(EDIT, "Invalid effect output"));
        }
    }
    Ok(())
}

pub(super) fn apply(channels: &mut [Vec<f32>], range: std::ops::Range<usize>, channel: Option<usize>, rate: u32, p: &Value) -> Result<()> {
    let slots = parse(&p["rack"])?;
    if let Some(i) = channel
        && slots.iter().all(|slot| slot.bypass || matches!(slot.id.as_str(), "gain" | "invert"))
    {
        let mut audio = [channels[i][range.clone()].to_vec()];
        run(&mut audio, rate, &slots)?;
        if audio[0].len() != range.len() {
            return Err(bad(EDIT, "Rack changed duration"));
        }
        channels[i][range].copy_from_slice(&audio[0]);
        return Ok(());
    }
    let mut audio: Vec<_> = channels.iter().map(|ch| ch[range.clone()].to_vec()).collect();
    run(&mut audio, rate, &slots)?;
    for (i, (dst, src)) in channels.iter_mut().zip(audio).enumerate() {
        if channel.is_none_or(|c| c == i) {
            if src.len() != range.len() {
                return Err(bad(EDIT, "Rack changed duration"));
            }
            dst[range.clone()].copy_from_slice(&src);
        }
    }
    Ok(())
}
/// Update only the isolated monitor track. Its sample storage is shared
/// across snapshots, so moving a slider never renders the selection again.
pub fn live(session: &mut soundcraft_model::Session, value: &Value) -> Result<()> {
    use soundcraft_model::{ChannelFormat, TrackKind};
    let slots = parse(value)?;
    let track = match session.tracks.as_mut_slice() {
        [track] => track,
        [track, master] if master.kind == TrackKind::Master => track,
        _ => return Err(bad(EDIT, "Expected a single preview track")),
    };
    let [clip] = track.clips() else { return Err(bad(EDIT, "Expected a single preview clip")) };
    let gain_db = clip.gain_db;
    let id = clip.id;
    let inserts = &mut track.mixer.inserts;
    if slots.len() > inserts.len() {
        return Err(bad(EDIT, format!("Live preview supports up to {} inserts", inserts.len())));
    }
    inserts.fill(None);
    for (dest, slot) in inserts.iter_mut().zip(slots) {
        let mut insert = soundcraft_model::Insert::new(&slot.id);
        insert.bypass = slot.bypass;
        if let Some(info) = soundcraft_dsp::plugin_info(&slot.id) {
            for p in info.params {
                insert.params.insert(p.id.to_string(), slot.params.get(p.id).copied().unwrap_or(p.default));
            }
        }
        *dest = Some(insert);
    }
    // Apply renders raw samples, then the clip gain. Use the isolated
    // monitor's master fader so all inserts stay available and boosts
    // above the audio track fader's +12 dB ceiling survive.
    if gain_db != 0. {
        let master = session.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
        session.track_mut(master).ok_or_else(|| bad(EDIT, "Missing preview master"))?.mixer.volume_db = gain_db;
        session.find_clip_mut(id).ok_or_else(|| bad(EDIT, "Missing preview clip"))?.gain_db = 0.;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn waveform_rack_rejects_nonfinite_output() {
        let mut audio = vec![vec![1e38; 32]];
        assert!(apply(&mut audio, 0..32, None, 48000, &json!({"rack":[{"id":"gain","params":{"gain":24}}]})).is_err());
        assert_eq!(audio[0][0], 1e38);
    }
    #[test]
    fn waveform_rack_honors_bypass_range_and_channel() {
        let mut data = vec![vec![0.4; 10]; 2];
        apply(&mut data, 2..8, Some(0), 48000, &json!({"rack":[{"id":"invert"},{"id":"invert","bypass":true}]})).unwrap();
        assert_eq!(data[0][3], -0.4);
        assert_eq!(data[0][1], 0.4);
        assert_eq!(data[1][3], 0.4);
        assert!(parse(&json!([{"id":"gain","params":{"gain":90}}])).is_err());
    }
}
