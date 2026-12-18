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

fn item(s: &Session, id: ClipId, p: &Value, slots: &[rack::Slot], target: f32) -> Result<Value> {
    let (_, clip) = s.find_clip(id).ok_or_else(|| bad(EDIT, "Missing batch clip"))?;
    if clip.length > files::PAGE as i64 {
        return Err(bad(EDIT, "Split long clips into pages before batch export"));
    }
    let mut data = files::interval(s, &json!({"clip":id.0}))?;
    let clipped = data.channels.iter().flatten().filter(|v| v.abs() >= 0.999).count();
    rack::run(&mut data.channels, data.sample_rate, slots)?;
    let (lufs, peak) = measure(&data);
    let valid = lufs >= -70.0;
    let gain = if valid { (target - lufs).min(24.0) } else { 0.0 }.min(-1.0 - peak);
    for v in data.channels.iter_mut().flatten() {
        *v *= 10.0_f32.powf(gain / 20.);
    }
    let (output, tp) = measure(&data);
    let mut result = json!({"clip":id.0,"name":clip.name,"input_clipped":clipped,"gain_db":gain,"lufs":if output>=-70.{Some(output)}else{None},"true_peak_db":tp,"target_met":output>=-70.&&(output-target).abs()<0.5,"peak_ok":tp<=-0.99});
    if let Some(dir) = p.get("dir") {
        let path = std::path::Path::new(if cfg!(target_arch = "wasm32") {
            ""
        } else {
            dir.as_str().filter(|d| !d.trim().is_empty()).ok_or_else(|| bad(EDIT, "Choose a folder"))?
        })
        .join(format!("{}-{}.wav", id.0, crate::io::sanitize_name(&clip.name)));
        if let Some(msg) = files::write_new(&path, &data)? {
            result["export_warning"] = json!(msg);
        }
        if cfg!(target_arch = "wasm32") {
            result["download_requested"] = json!(true);
        } else {
            result["path"] = json!(path.to_string_lossy());
        }
    }
    Ok(result)
}

pub(super) fn batch(e: &mut Engine, p: &Value) -> Result<Value> {
    if e.transport.recording {
        return Err(bad(EDIT, "Stop recording first"));
    }
    let ids = p["clips"].as_array().filter(|v| (1..=128).contains(&v.len())).ok_or_else(|| bad(EDIT, "Select 1 to 128 clips"))?;
    if ids.len() > 1 && p.get("dir").is_some() && crate::file_access::current().is_some() {
        return Err(bad(EDIT, "Submit one batch clip at a time through automation"));
    }
    let slots = match p.get("rack") {
        None => Vec::new(),
        Some(v) => rack::parse(v)?,
    };
    let target =
        p["target_lufs"].as_f64().filter(|v| (-36.0..=-8.0).contains(v)).ok_or_else(|| bad(EDIT, "Set a target between -36 and -8 LUFS"))? as f32;
    let mut report = Vec::new();
    for id in ids {
        let r = id.as_u64().ok_or_else(|| bad(EDIT, "Invalid clip ID")).and_then(|n| item(e.session(), ClipId(n), p, &slots, target));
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
