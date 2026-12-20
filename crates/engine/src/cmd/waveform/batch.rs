//! A batch is an ordered list of independent, non-overwriting exports.
use super::{ClipId, EDIT, Engine, Result, Session, Value, bad, files, json, rack};
use soundcraft_dsp::meter::LoudnessMeter;

fn measure(data: &craft_audio::AudioBuffer) -> (f32, f32) {
    let mut meter = LoudnessMeter::new(data.sample_rate as f32, data.channels.len());
    meter.process(&data.channels, data.channels[0].len());
    let loudness = meter.integrated_lufs();
    // Drain the 12-tap true-peak FIR without extending the loudness measurement.
    meter.process(&vec![vec![0.; 12]; data.channels.len()], 12);
    (loudness, meter.true_peak_db())
}

pub struct Ready {
    download: Option<(std::path::PathBuf, craft_audio::AudioBuffer)>,
    row: Value,
    export: Option<(crate::io::StagedWave, std::path::PathBuf)>,
}
impl Ready {
    pub fn publish(mut self) -> Result<Value> {
        if let Some((path, data)) = self.download {
            files::write_new(&path, &data)?;
            self.row["download_requested"] = json!(true);
        }
        if let Some((temp, path)) = self.export {
            let (published, warning) = temp.publish_to(&path)?;
            if published != path {
                self.row["requested_path"] = json!(path.to_string_lossy());
                self.row["path"] = json!(published.to_string_lossy());
            }
            if let Some(msg) = warning {
                self.row["export_warning"] = json!(msg);
            }
        }
        Ok(self.row)
    }
}
pub fn prepare(s: &Session, p: &Value) -> Result<Ready> {
    let slots = match p.get("rack") {
        None => Vec::new(),
        Some(v) if v.as_array().is_some_and(Vec::is_empty) => Vec::new(),
        Some(v) => rack::parse(v)?,
    };
    let target = p["target_lufs"].as_f64().filter(|v| (-36.0..=-8.0).contains(v)).ok_or_else(|| bad(EDIT, "Invalid target"))? as f32;
    let id = p["clips"][0].as_u64().ok_or_else(|| bad(EDIT, "Missing clip"))?;
    item(s, ClipId(id), p, &slots, target)
}
fn item(s: &Session, id: ClipId, p: &Value, slots: &[rack::Slot], target: f32) -> Result<Ready> {
    let (_, clip) = s.find_clip(id).ok_or_else(|| bad(EDIT, "Missing batch clip"))?;
    if clip.length > files::PAGE as i64 {
        return Err(bad(EDIT, "Split long clips into pages before batch export"));
    }
    let mut name = crate::io::sanitize_name(&clip.name);
    name.truncate(name.floor_char_boundary(220));
    let path = if let Some(dir) = p.get("dir") {
        if !dir.is_string() {
            return Err(bad(EDIT, "Expected a folder name"));
        }
        let folder = if cfg!(target_arch = "wasm32") {
            ""
        } else {
            dir.as_str().filter(|d| !d.trim().is_empty()).ok_or_else(|| bad(EDIT, "Choose a folder"))?
        };
        let path = std::path::Path::new(folder).join(format!("{}-{}.wav", id.0, name));
        if !cfg!(target_arch = "wasm32") {
            crate::io::preflight_wave(&path)?;
        }
        Some(path)
    } else {
        None
    };
    let mut data = files::interval(s, &json!({"clip":id.0}))?;
    let clipped = data.channels.iter().flatten().filter(|v| v.abs() >= 0.999).count();
    rack::run(&mut data.channels, data.sample_rate, slots)?;
    let maximum = data.channels.iter().flatten().fold(0f32, |a, b| a.max(b.abs()));
    let attenuation = maximum.max(1.).log10() * 20.;
    if maximum > 1. {
        for v in data.channels.iter_mut().flatten() {
            *v /= maximum;
        }
    }
    let (lufs, peak) = measure(&data);
    let (lufs, peak) = (lufs + attenuation, peak + attenuation);
    let valid = lufs >= -70.0;
    let mut gain = if valid { (target - lufs).min(24.0) } else { 0.0 }.min(-1.0 - peak);
    for v in data.channels.iter_mut().flatten() {
        *v *= 10.0_f32.powf((gain + attenuation) / 20.);
    }
    let (mut output, mut tp) = measure(&data);
    // Gain can bring quiet sections through the absolute loudness gate.
    for _ in 0..3 {
        if !valid || output < -70. || (output - target).abs() < 0.1 {
            break;
        }
        let delta = (target - output).min(24. - gain).min(-1. - tp);
        if delta.abs() < 0.01 {
            break;
        }
        gain += delta;
        let scale = 10f32.powf(delta / 20.);
        for v in data.channels.iter_mut().flatten() {
            *v *= scale;
        }
        (output, tp) = measure(&data);
    }
    let mut result = json!({"clip":id.0,"name":clip.name,"input_clipped":clipped,"gain_db":gain,"lufs":if output>=-70.{Some(output)}else{None},"true_peak_db":tp,"target_met":output>=-70.&&(output-target).abs()<0.5,"peak_ok":tp<=-0.99});
    let mut export = None;
    let mut download = None;
    if let Some(path) = path {
        if cfg!(target_arch = "wasm32") {
            download = Some((path, data));
        } else {
            result["path"] = json!(path.to_string_lossy());
            export = Some((crate::io::StagedWave::create(&path, &data)?, path));
        }
    }
    Ok(Ready { row: result, export, download })
}

pub(super) fn batch(e: &mut Engine, p: &Value) -> Result<Value> {
    if e.transport.recording {
        return Err(bad(EDIT, "Stop recording first"));
    }
    let ids = p["clips"].as_array().filter(|v| (1..=128).contains(&v.len())).ok_or_else(|| bad(EDIT, "Select 1 to 128 clips"))?;
    if ids.len() > 1 && p.get("dir").is_some() && crate::file_access::current().is_some() {
        return Err(bad(EDIT, "Submit one batch clip at a time through automation"));
    }
    if crate::file_access::current().is_some()
        && ids
            .iter()
            .filter_map(|v| e.session().find_clip(ClipId(v.as_u64()?)))
            .filter(|(_, c)| {
                c.is_audio()
                    && c.stretch == 1.
                    && c.source().and_then(|id| e.session().pool.get(id)).is_some_and(|audio| {
                        let soundcraft_model::ClipContent::Audio { offset, .. } = c.content else { return false };
                        if audio.buffer.sample_rate != e.session().sample_rate.hz()
                            || usize::try_from(offset)
                                .ok()
                                .and_then(|at| at.checked_add(c.length as usize))
                                .is_none_or(|end| end > soundcraft_mix::source_frames(audio))
                            || soundcraft_mix::streamed(audio).is_some_and(|st| super::authorize_stream(&st).is_err())
                        {
                            return false;
                        }
                        (1..=2).contains(&soundcraft_mix::streamed(audio).map_or_else(|| audio.buffer.channels.len(), |st| st.channels()))
                    })
            })
            .map(|(_, c)| c.length)
            .filter(|n| (1..=files::PAGE as i64).contains(n))
            .sum::<i64>()
            > files::PAGE as i64
    {
        return Err(bad(EDIT, "Submit smaller groups of clips for analysis"));
    }
    let slots = match p.get("rack") {
        None => Vec::new(),
        Some(v) if v.as_array().is_some_and(Vec::is_empty) => Vec::new(),
        Some(v) => rack::parse(v)?,
    };
    let target =
        p["target_lufs"].as_f64().filter(|v| (-36.0..=-8.0).contains(v)).ok_or_else(|| bad(EDIT, "Set a target between -36 and -8 LUFS"))? as f32;
    let mut report = Vec::new();
    for id in ids {
        let r = id
            .as_u64()
            .ok_or_else(|| bad(EDIT, "Invalid clip ID"))
            .and_then(|n| item(e.session(), ClipId(n), p, &slots, target).and_then(Ready::publish));
        report.push(r.unwrap_or_else(|e| json!({"clip":id,"error":e.to_string()})));
    }
    Ok(json!({"items":report}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn waveform_meter_flushes_trailing_peak() {
        let mut x = vec![0.; 48000];
        x[47998..].fill(1.);
        assert!(measure(&craft_audio::AudioBuffer { sample_rate: 48000, channels: vec![x] }).1 > 1.);
    }
    #[test]
    fn waveform_meter_distinguishes_silence_from_a_tone() {
        let mut b = craft_audio::AudioBuffer { sample_rate: 48000, channels: vec![vec![0.0; 48000]] };
        assert!(measure(&b).0 < -70.0);
        for (i, x) in b.channels[0].iter_mut().enumerate() {
            *x = 0.25 * (i as f32 * std::f32::consts::TAU / 48.0).sin();
        }
        let (l, p) = measure(&b);
        assert!(l > -17.0 && l < -13.0 && p > -13.0 && p < -11.0);
    }
}
