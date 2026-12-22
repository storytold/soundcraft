use super::{AudioBuffer, EDIT, Result, Session, Value, bad, files, json};
use soundcraft_dsp::meter::LoudnessMeter;

fn measure(audio: &[Vec<f32>], rate: u32) -> (f32, f32, Vec<f32>) {
    let mut m = LoudnessMeter::new(rate as f32, audio.len());
    let mut history = Vec::new();
    for a in (0..audio[0].len()).step_by(rate as usize) {
        let end = (a + rate as usize).min(audio[0].len());
        let block: Vec<_> = audio.iter().map(|ch| ch[a..end].to_vec()).collect();
        m.process(&block, end - a);
        history.push(m.momentary_lufs());
    }
    let loudness = m.integrated_lufs();
    // Drain the 12-tap true-peak FIR without extending the loudness measurement.
    m.process(&vec![vec![0.; 12]; audio.len()], 12);
    (loudness, m.true_peak_db(), history)
}
pub(super) fn level(audio: &mut [Vec<f32>], rate: u32, p: &Value, report: &mut Value) -> Result<()> {
    let param = |k: &str, default: f64, min: f64, max: f64| -> Result<f32> {
        match p.get(k) {
            None => Ok(default as f32),
            Some(v) => v.as_f64().filter(|v| (min..=max).contains(v)).map(|v| v as f32).ok_or_else(|| bad(EDIT, format!("Invalid {k}"))),
        }
    };
    let target = param("lufs", -14., -40., -5.)?;
    let peak = param("ceiling", -1., -12., -0.1)?;
    let (l, tp, _) = measure(audio, rate);
    if !(-40. ..=-5.).contains(&target) || !(-12. ..=-0.1).contains(&peak) || l < -70. {
        return Err(bad(EDIT, "Check target, ceiling and audible duration (400 ms minimum)"));
    }
    let gain = soundcraft_dsp::db_to_gain((target - l).min(peak - tp - 0.01).min(24.));
    for v in audio.iter_mut().flatten() {
        *v *= gain;
    }
    let (l, tp, history) = measure(audio, rate);
    report["lufs"] = json!(l);
    report["true_peak"] = json!(tp);
    report["history"] = json!(history);
    report["target_met"] = json!((l - target).abs() < 0.5);
    Ok(())
}
pub(super) fn reference(s: &Session, p: &Value) -> Result<Option<AudioBuffer>> {
    let Some(value) = p.get("reference") else { return Ok(None) };
    let id = value.as_u64().ok_or_else(|| bad(EDIT, "Invalid reference clip ID"))?;
    if id == 0 {
        return Ok(None);
    }
    files::interval(s, &json!({"clip":id})).map(Some)
}
impl super::suite::Render {
    pub fn stage_master(mut self, path: &std::path::Path) -> Result<Self> {
        if !path.extension().is_some_and(|x| x.eq_ignore_ascii_case("wav")) {
            return Err(bad(EDIT, "Use a .wav extension"));
        }
        let data = AudioBuffer { sample_rate: self.sample_rate(), channels: std::mem::take(&mut self.audio) };
        self.staged = Some(crate::io::StagedWave::create(path, &data)?);
        self.audio = data.channels;
        Ok(self)
    }
    pub fn commit_master(&mut self, path: &std::path::Path) -> Result<(std::path::PathBuf, Option<String>)> {
        self.check_master_inputs()?;
        self.staged.take().ok_or_else(|| bad(EDIT, "Missing staged master"))?.publish_to(path)
    }
    pub fn verify_master(self, path: &std::path::Path, warning: Option<String>) -> Result<Value> {
        let rate = self.sample_rate();
        let frames = self.audio[0].len();
        let count = self.audio.len();
        let rendered = AudioBuffer { sample_rate: rate, channels: self.audio };

        let verify = || -> Result<Value> {
            let expected = craft_audio::encode(&rendered, &craft_audio::EncodeOptions::default()).map_err(|e| bad(EDIT, e.to_string()))?;
            let bytes = crate::io::read_master(path, expected.len())?;
            if expected != bytes {
                return Err(bad(EDIT, "WAV verification failed: export content changed"));
            }
            drop(expected);
            let (_, decoded) = craft_audio::decode(&bytes, Some("wav")).map_err(|e| bad(EDIT, e.to_string()))?;
            if decoded.sample_rate != rate
                || decoded.channels.len() != count
                || decoded.channels.iter().any(|c| c.len() != frames || c.iter().any(|v| !v.is_finite()))
            {
                return Err(bad(EDIT, "WAV verification failed"));
            }
            let (l, tp, _) = measure(&decoded.channels, rate);
            Ok(json!({"lufs":l,"true_peak":tp,"frames":frames}))
        };
        let report = verify().map_err(|err| {
            bad(
                EDIT,
                format!(
                    "Master WAV published but verification failed. Inspect the output before retrying. {err} {}",
                    warning.as_deref().unwrap_or_default()
                ),
            )
        })?;
        if let Some(msg) = warning {
            return Err(bad(EDIT, format!("Verified WAV. {msg}")));
        }
        Ok(report)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn waveform_master_flushes_the_final_peak() {
        let mut x = vec![0.; 96000];
        x[95998..].fill(1.);
        assert!(measure(&[x], 48000).1 > 1.);
    }
    #[test]
    fn waveform_master_ceiling_has_priority() {
        let mut x = vec![vec![0.003; 96000]];
        x[0][23000] = 0.95;
        let mut report = json!({});
        level(&mut x, 48000, &json!({"ceiling":-3.}), &mut report).unwrap();
        assert!(report["true_peak"].as_f64().unwrap() <= -3.);
        assert_eq!(report["target_met"], false);
    }
}

#[test]
fn waveform_master_reference_requires_an_integer_id() {
    let s = Session::default();
    for p in [json!({"reference":"13"}), json!({"reference":null}), json!({"reference":-1})] {
        assert!(reference(&s, &p).is_err());
    }
    for p in [json!({}), json!({"reference":0})] {
        assert!(reference(&s, &p).unwrap().is_none());
    }
}
