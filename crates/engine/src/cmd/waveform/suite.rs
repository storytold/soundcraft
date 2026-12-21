//! Offline renders. UI jobs use immutable snapshots and install a single undoable edit.
use super::{AudioBuffer, EDIT, Engine, FileFormat, Result, Session, Value, bad, files, json};
use std::sync::Arc;
fn stamp(s: &Session, params: &Value) -> Result<Vec<(u64, std::time::SystemTime)>> {
    let mut stamps = Vec::new();
    for id in ["clip", "reference"].iter().filter_map(|&k| params[k].as_u64()).filter(|&v| v > 0) {
        let audio = s
            .find_clip(soundcraft_model::ClipId(id))
            .and_then(|(_, c)| c.source())
            .and_then(|src| s.pool.get(src))
            .ok_or_else(|| bad(EDIT, "Missing input recording"))?;
        if soundcraft_mix::streamed(audio).is_some() {
            stamps.push(super::stream_stamp(audio).ok_or_else(|| bad(EDIT, "Unable to verify streamed input"))?);
        }
    }
    Ok(stamps)
}
// Bind the render to the decoded selection, even if an external editor
// preserves both file size and timestamp. Use bounded scratch space.
fn sample_digest(channels: &[Vec<f32>], range: std::ops::Range<usize>) -> Result<blake3::Hash> {
    let mut hash = blake3::Hasher::new();
    hash.update(&channels.len().to_le_bytes());
    hash.update(&range.len().to_le_bytes());
    for channel in channels {
        let samples = channel.get(range.clone()).ok_or_else(|| bad(EDIT, "Incomplete input recording"))?;
        for block in samples.chunks(16384) {
            let bytes: Vec<_> = block.iter().copied().flat_map(f32::to_le_bytes).collect();
            hash.update(&bytes);
        }
    }
    Ok(hash.finalize())
}

pub struct Render {
    input_digest: Option<blake3::Hash>,
    reference_digest: Option<blake3::Hash>,
    stamps: Vec<(u64, std::time::SystemTime)>,
    pub(super) staged: Option<crate::io::StagedWave>,
    serial: u64,
    source: Arc<Session>,
    params: Value,
    pub report: Value,
    pub(super) audio: Vec<Vec<f32>>,
}
impl Render {
    fn verify_reference(&self) -> Result<()> {
        if let Some(expected) = self.reference_digest {
            let live = super::master::reference(&self.source, &self.params)?.ok_or_else(|| bad(EDIT, "Missing reference"))?;
            if sample_digest(&live.channels, 0..live.channels[0].len())? != expected {
                return Err(bad(EDIT, "Reference changed during processing"));
            }
        }
        Ok(())
    }

    pub(super) fn check_master_inputs(&self) -> Result<()> {
        if stamp(&self.source, &self.params)? != self.stamps {
            return Err(bad(EDIT, "Recording changed during processing"));
        }
        if let Some(expected) = self.input_digest {
            let live = files::interval(&self.source, &self.params)?;
            if sample_digest(&live.channels, 0..live.channels[0].len())? != expected {
                return Err(bad(EDIT, "Recording changed during processing"));
            }
        }
        self.verify_reference()
    }

    pub(super) fn sample_rate(&self) -> u32 {
        self.source.sample_rate.hz()
    }
    pub fn current(&self, e: &Engine) -> bool {
        self.session_matches(e) && stamp(e.session(), &self.params).ok().as_ref() == Some(&self.stamps)
    }

    /// Check only live session state. Master delivery checks the files on its worker.
    pub fn session_matches(&self, e: &Engine) -> bool {
        if self.serial != e.session_serial() || e.transport.recording {
            return false;
        }
        if Arc::ptr_eq(&self.source, &e.session_arc()) {
            return true;
        }
        let current = e.session();
        let same = |id: u64| {
            let id = soundcraft_model::ClipId(id);
            let Some((track, c)) = self.source.find_clip(id) else { return false };
            let Some((now, clip)) = current.find_clip(id) else { return false };
            track == now
                && c == clip
                && c.source().is_some_and(|src| self.source.pool.get(src).zip(current.pool.get(src)).is_some_and(|(a, b)| Arc::ptr_eq(a, b)))
        };
        self.source.sample_rate == current.sample_rate
            && self.params["clip"].as_u64().is_some_and(same)
            && self.params["reference"].as_u64().is_none_or(|id| id == 0 || same(id))
    }
    pub fn install(self, e: &mut Engine) -> Result<Value> {
        if !self.current(e) {
            return Err(bad(EDIT, "Audio changed during processing"));
        }
        let p = self.params.clone();
        e.wave_render = Some(self);
        let r = e.execute("clip.wave_process", &p);
        e.wave_render = None;
        r
    }
    pub fn preview(self) -> Result<(Session, soundcraft_time::Range)> {
        use soundcraft_model::{ChannelFormat, Clip, TrackKind};
        let mut s = Session { sample_rate: self.source.sample_rate, ..Session::default() };
        let id = super::clip_id(&self.params, EDIT)?;
        let (_, original) = self.source.find_clip(id).ok_or_else(|| bad(EDIT, "Missing clip"))?;
        let at = original
            .start
            .saturating_add((files::page_number(&self.params)? * files::PAGE) as i64)
            .saturating_add(self.params["start"].as_i64().unwrap_or_default());
        let len = self.audio[0].len() as i64;
        let format = if self.audio.len() == 1 { ChannelFormat::Mono } else { ChannelFormat::Stereo };
        let rate = s.sample_rate.hz();
        let src = crate::io::add_source(&mut s, "Preview", AudioBuffer { sample_rate: rate, channels: self.audio }, None, FileFormat::Wav);
        let tid = s.add_track(TrackKind::Audio, format, None);
        let id = s.new_clip_id();
        let mut preview = Clip::audio(id, "Preview", src, 0, at, len);
        preview.gain_db = original.gain_db;
        crate::edit::place_clip(&mut s, tid, preview);
        Ok((s, soundcraft_time::Range::new(at, at.saturating_add(len))))
    }
}

pub fn prepare(serial: u64, source: Arc<Session>, params: Value, cancel: impl Fn() -> bool) -> Result<Render> {
    if crate::file_access::current().is_some_and(|r| !r.is_local()) {
        return Err(bad(EDIT, "Start the local processor outside automation"));
    }
    if params.get("channel").is_some_and(|v| v != "both") {
        return Err(bad(EDIT, "Studio processes all channels"));
    }
    if cancel() {
        return Err(bad(EDIT, "Cancelled"));
    }
    let stamps = stamp(&source, &params)?;
    let input = files::interval(&source, &params)?;
    if cancel() {
        return Err(bad(EDIT, "Cancelled"));
    }
    if input.sample_rate < 8000 || input.sample_rate > 192000 || input.channels[0].len() < 128 {
        return Err(bad(EDIT, "Select at least 128 samples at 8 to 192 kHz"));
    }
    let mut reference_digest = None;
    let mut config = params.clone();
    if params["tool"] == "master"
        && let Some(data) = super::master::reference(&source, &params)?
    {
        if cancel() {
            return Err(bad(EDIT, "Cancelled"));
        }
        if !stamps.is_empty() {
            reference_digest = Some(sample_digest(&data.channels, 0..data.channels[0].len())?);
        }
        config["profile"] = process(&data, &json!({"tool":"master"}), &cancel)?.0["profile"].clone();
    }
    if cancel() {
        return Err(bad(EDIT, "Cancelled"));
    }
    let (mut report, mut audio) = process(&input, &config, &cancel)?;
    if params["tool"] == "master" {
        if cancel() {
            return Err(bad(EDIT, "Cancelled"));
        }
        super::master::level(&mut audio, input.sample_rate, &params, &mut report)?;
    }
    if cancel() {
        return Err(bad(EDIT, "Cancelled"));
    }
    if stamps != stamp(&source, &params)? {
        return Err(bad(EDIT, "Recording changed during processing"));
    }
    let input_digest = (!stamps.is_empty()).then(|| sample_digest(&input.channels, 0..input.channels[0].len())).transpose()?;
    Ok(Render { input_digest, reference_digest, stamps, staged: None, serial, source, params, report, audio })
}

#[cfg(not(any(windows, unix)))]
fn process(_: &AudioBuffer, _: &Value, _: impl Fn() -> bool) -> Result<(Value, Vec<Vec<f32>>)> {
    Err(bad(EDIT, "Requires desktop processing"))
}
#[cfg(any(windows, unix))]
fn process(input: &AudioBuffer, p: &Value, cancel: impl Fn() -> bool) -> Result<(Value, Vec<Vec<f32>>)> {
    if cancel() {
        return Err(bad(EDIT, "Cancelled"));
    }
    let script = match p["tool"].as_str() {
        Some("studio_voice") => include_str!("studio_voice.py"),
        Some("word_cuts") => include_str!("word_cuts.py"),
        Some("arrange") => concat!(include_str!("studio_voice.py"), "\n", include_str!("arrange.py")),
        Some("tune") => include_str!("tune.py"),
        Some("essential") => concat!(include_str!("studio_voice.py"), "\n", include_str!("essential.py")),
        Some("master") => include_str!("master.py"),
        _ => return Err(bad(EDIT, "Unknown audio tool")),
    };
    if p["tool"] == "arrange" {
        let refs: Vec<_> = input.channels.iter().map(Vec::as_slice).collect();
        let grid = soundcraft_dsp::spectral_edit::beats::detect(&refs, input.sample_rate)
            .ok_or_else(|| bad(EDIT, "Select several bars with a clear pulse"))?;
        let (first, m) = grid.meter.unwrap_or((0, 4));
        let mut bars: Vec<_> = grid.beats.iter().skip(first).step_by(m).copied().collect();
        let end = input.channels[0].len();
        if let Some(&last) = bars.last() {
            let step = grid.beats.windows(2).last().map_or(0, |p| p[1] - p[0]);
            if grid.beats.iter().filter(|&&b| b >= last).count() == m && (end - last).abs_diff(m * step) < step / 4 {
                bars.push(end);
            }
        }
        let mut config = p.clone();
        config["bars"] = json!(bars);
        if cancel() {
            return Err(bad(EDIT, "Cancelled"));
        }
        let (report, audio) = crate::io::neural::render(input, &config, script, &cancel)?;
        let n = report["target"]
            .as_u64()
            .filter(|v| *v > 0 && *v <= super::MAX_SAMPLES as u64 / input.channels.len() as u64)
            .ok_or_else(|| bad(EDIT, "Invalid arrangement length"))?;
        let ratio = n as f64 / audio[0].len() as f64;
        if !(0.1..=10.).contains(&ratio) {
            return Err(bad(EDIT, "Arrangement outside stretch range"));
        }
        if p["plan_only"] == true || n == audio[0].len() as u64 {
            return Ok((report, audio));
        }
        let mut fitted =
            soundcraft_dsp::offline::stretch_cancellable(&audio, ratio, input.sample_rate as f32, cancel).ok_or_else(|| bad(EDIT, "Cancelled"))?;
        // Crossfade to the end of the actual route. WSOLA can otherwise
        // choose an earlier, equally quiet region for the final search.
        for (src, dst) in audio.iter().zip(&mut fitted) {
            let width = src.len().min(dst.len()).min(input.sample_rate as usize / 100);
            let base = dst.len() - width;
            for j in 0..width {
                let w = (j + 1) as f32 / width as f32;
                dst[base + j] = dst[base + j] * (1. - w) + src[src.len() - width + j] * w;
            }
        }
        return Ok((report, fitted));
    }
    if cancel() {
        return Err(bad(EDIT, "Cancelled"));
    }
    crate::io::neural::render(input, p, script, cancel)
}

pub(super) fn analyze(e: &mut Engine, p: &Value) -> Result<Value> {
    let mut request = p.clone();
    request["plan_only"] = json!(true);
    Ok(prepare(e.session_serial(), e.session_arc(), request, synchronous_deadline())?.report)
}
pub(super) fn commit(e: &mut Engine, p: &Value) -> Result<Value> {
    if e.transport.recording {
        return Err(bad(EDIT, "Stop recording first"));
    }
    if !matches!((p["start"].as_i64(),p["end"].as_i64()),(Some(a),Some(b)) if a>=0 && b>a) {
        return Err(bad(EDIT, "Select a nonempty interval"));
    }
    let id = super::clip_id(p, EDIT)?;
    if e.session().find_clip(id).is_some_and(|(_, clip)| crate::edit::locked(clip)) {
        return Err(bad(EDIT, "Locked clip"));
    }
    if p["plan_only"] == true {
        return Err(bad(EDIT, "Cannot install a plan"));
    }
    let job = match e.wave_render.take() {
        Some(job) => job,
        None => prepare(e.session_serial(), e.session_arc(), p.clone(), synchronous_deadline())?,
    };
    if p["tool"] == "studio_voice" && p["amount"].as_f64() == Some(0.) {
        return Ok(json!({"clip":id.0,"frames":job.audio[0].len(),"report":job.report,"unchanged":true}));
    }
    let report = job.report.clone();
    let frames = job.audio[0].len();
    let mut local = p.clone();
    local["operation"] = json!("prepared");
    e.wave_render = Some(job);
    let result = super::edit(e, &local);
    e.wave_render = None;
    let mut v = result?;
    v["report"] = report;
    v["frames"] = json!(frames);
    Ok(v)
}
pub(super) fn replace(e: &mut Engine, channels: &mut [Vec<f32>], range: std::ops::Range<usize>) -> Result<()> {
    let job = e.wave_render.take().ok_or_else(|| bad(EDIT, "Render missing"))?;
    // Compare the exact frames about to be replaced, not a second read.
    if let Some(expected) = job.input_digest
        && sample_digest(channels, range.clone())? != expected
    {
        return Err(bad(EDIT, "Recording changed during processing"));
    }
    job.verify_reference()?;
    let frames = job.audio[0].len();
    if job.audio.len() != channels.len() || channels[0].len() - range.len() + frames > super::MAX_SAMPLES / channels.len() {
        return Err(bad(EDIT, "Output exceeds waveform capacity"));
    }
    for (ch, out) in channels.iter_mut().zip(job.audio) {
        ch.splice(range.clone(), out);
    }
    Ok(())
}

// Synchronous automation shares the dispatch loop. Leave headroom for the reply.
// Background jobs use their own cancellation token instead.
fn synchronous_deadline() -> impl Fn() -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    let start = std::time::Instant::now();
    move || {
        #[cfg(not(target_arch = "wasm32"))]
        {
            start.elapsed() >= std::time::Duration::from_secs(80)
        }
        #[cfg(target_arch = "wasm32")]
        {
            false
        }
    }
}

#[cfg(test)]
mod input_tests {
    use super::*;

    #[test]
    fn delayed_render_checks_the_selected_frames_before_splicing() -> Result<()> {
        let mut e = Engine::default();
        let mut channels = vec![vec![0.1, 0.2, 0.3], vec![0.4, 0.5, 0.6]];
        let expected = sample_digest(&[vec![0.2], vec![0.5]], 0..1)?;
        assert_eq!(sample_digest(&channels, 1..2)?, expected);
        e.wave_render = Some(Render {
            input_digest: Some(expected),
            reference_digest: None,
            staged: None,
            stamps: Vec::new(),
            serial: e.session_serial(),
            source: e.session_arc(),
            params: json!({}),
            report: Value::Null,
            audio: vec![vec![0.9], vec![0.8]],
        });
        channels[1][1] = 0.7;
        let before = channels.clone();
        assert!(replace(&mut e, &mut channels, 1..2).is_err());
        assert_eq!(channels, before);
        Ok(())
    }
}
