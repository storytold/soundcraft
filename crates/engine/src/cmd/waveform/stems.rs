use super::{AudioBuffer, Engine, FileFormat, Result, Session, Value, bad, clip_id, files, json};
use soundcraft_model::{ChannelFormat, Clip, TrackKind};
use std::sync::Arc;
const ID: &str = "clip.wave_stems";

use crate::io::StagedWave as Staged;
pub struct Prepared {
    published: Option<(std::path::PathBuf, Option<String>)>,
    serial: u64,
    source: Arc<Session>,
    params: Value,
    start: i64,
    parts: Vec<Vec<Vec<f32>>>,
    device: String,
    staged: Option<Staged>,
}

pub fn prepare(serial: u64, source: Arc<Session>, params: Value, cancel: impl Fn() -> bool) -> Result<Prepared> {
    #[cfg(any(windows, unix))]
    if params["backend"] == "extended" {
        return extended(serial, source, params, cancel, |_| {});
    }
    let check = || if cancel() { Err(bad(ID, "Separation cancelled")) } else { Ok(()) };
    check()?;
    let data = files::interval_cancellable(&source, &params, &check)?;
    let (_, clip) = source.find_clip(clip_id(&params, ID)?).ok_or_else(|| bad(ID, "Missing clip"))?;
    let offset = files::page_number(&params)? * files::PAGE + params["start"].as_u64().unwrap_or_default() as usize;
    let start = clip.start.checked_add(offset as i64).ok_or_else(|| bad(ID, "Invalid position"))?;
    let parts = match params.get("backend").map(Value::as_str) {
        None | Some(Some("dsp")) => soundcraft_dsp::spectral_edit::stems::separate(&data.channels, data.sample_rate, &cancel)
            .ok_or_else(|| bad(ID, "Separation cancelled or invalid mono/stereo audio"))?,
        #[cfg(any(windows, unix))]
        Some(Some("demucs")) => crate::io::neural::separate(&data, &cancel)?,
        _ => return Err(bad(ID, "Unavailable separation backend")),
    };
    check()?;
    Ok(Prepared { published: None, serial, staged: None, source, params, start, parts: Vec::from(parts), device: "cpu".into() })
}
impl Prepared {
    pub fn install(self, e: &mut Engine) -> Result<Value> {
        self.install_with_export(e, None)
    }
    pub fn validate_install(&self, e: &Engine) -> Result<()> {
        let p = self.params.clone();
        let id = clip_id(&p, ID)?;
        let same = |other: &Session| {
            let Some((track, c)) = self.source.find_clip(id) else { return false };
            let Some(source) = c.source() else { return false };
            other.sample_rate == self.source.sample_rate
                && other.tracks.len() == self.source.tracks.len()
                && other.find_clip(id).is_some_and(|(t, v)| track == t && c == v)
                && self.source.pool.get(source).zip(other.pool.get(source)).is_some_and(|(a, b)| Arc::ptr_eq(a, b))
        };
        if self.serial != e.session_serial() || (!Arc::ptr_eq(&self.source, &e.session_arc()) && !same(e.session())) || e.transport.recording {
            return Err(bad(ID, "Session changed during separation"));
        }
        if crate::file_access::current().is_some_and(|r| !r.is_local()) {
            return Err(bad(ID, "Start separation locally"));
        }
        Ok(())
    }
    pub fn publish_karaoke(mut self, path: &std::path::Path) -> Result<Self> {
        let temp = self.staged.take().ok_or_else(|| bad(ID, "Missing staged karaoke"))?;
        self.published = Some(temp.publish_to(path)?);
        Ok(self)
    }
    pub fn karaoke_publication(&self) -> Option<(&std::path::Path, Option<&str>)> {
        self.published.as_ref().map(|(path, warning)| (path.as_path(), warning.as_deref()))
    }
    pub fn install_with_export(mut self, e: &mut Engine, output: Option<&std::path::Path>) -> Result<Value> {
        let publication = self.published.take();
        let report = |err| match &publication {
            Some((path, warning)) => {
                let warning = warning.as_ref().map_or_else(String::new, |w| format!(" {w}"));
                bad(ID, format!("Karaoke WAV published at {}.{warning} Tracks were not installed. {err}", path.display()))
            }
            None => err,
        };
        self.validate_install(e).map_err(report)?;
        let p = self.params.clone();
        let mut warning = None;
        if let Some(path) = output {
            let temp = self.staged.take().ok_or_else(|| bad(ID, "Missing staged karaoke"))?;
            warning = temp.publish(path)?;
        }

        e.prepared_stems = Some(self);
        let result = e.execute(ID, &p);
        e.prepared_stems = None;
        let mut result = result.map_err(report)?;
        if let Some(msg) = warning.or_else(|| publication.and_then(|(_, w)| w)) {
            result["export_warning"] = json!(msg);
        }
        Ok(result)
    }
}

pub(super) fn split(e: &mut Engine, p: &Value) -> Result<Value> {
    if crate::file_access::current().is_some_and(|r| !r.is_local()) {
        return Err(bad(ID, "Start separation locally"));
    }
    if e.transport.recording {
        return Err(bad(ID, "Stop recording first"));
    }
    let prepared = match e.prepared_stems.take() {
        Some(job) => job,
        None => prepare(e.session_serial(), e.session_arc(), p.clone(), synchronous_deadline())?,
    };
    let start = prepared.start;
    let s = e.session_mut();
    let mut ids = Vec::new();
    for (name, channels) in ["Vocals", "Drums", "Bass", "Other", "Guitar", "Piano"].into_iter().zip(prepared.parts) {
        let format = if channels.len() == 1 { ChannelFormat::Mono } else { ChannelFormat::Stereo };
        let len = channels[0].len() as i64;
        let rate = s.sample_rate.hz();
        let src = crate::io::add_source(s, name, AudioBuffer { sample_rate: rate, channels }, None, FileFormat::Wav);
        let tid = s.add_track(TrackKind::Audio, format, None);
        if let Some(t) = s.track_mut(tid) {
            t.name = name.into();
            t.mixer.mute = true;
        }
        let id = s.new_clip_id();
        crate::edit::place_clip(s, tid, Clip::audio(id, name, src, 0, start, len));
        ids.push(json!({"name":name,"track":tid.0,"clip":id.0}));
    }
    Ok(json!({"stems":ids,"start":start,"device":prepared.device}))
}
#[cfg(any(windows, unix))]
fn environment() -> Option<std::path::PathBuf> {
    let root = std::env::var_os(if cfg!(windows) { "LOCALAPPDATA" } else { "HOME" }).map(std::path::PathBuf::from).filter(|p| p.is_absolute())?;
    Some(root.join(if cfg!(windows) { "SoundCraft/demucs" } else { ".local/share/soundcraft/demucs" }))
}
pub fn models() -> [bool; 3] {
    #[cfg(any(windows, unix))]
    if let Some(dir) = environment() {
        let dir = crate::io::neural::active_pack(dir);
        return ["hdemucs.pt", "six.th", "tiny.pt"].map(|n| crate::io::file_found(dir.join(n)));
    }
    [false; 3]
}
#[cfg(windows)]
pub fn install_pack(pack: &str) -> Result<()> {
    use std::os::windows::process::CommandExt;
    if crate::file_access::current().is_some() {
        return Err(bad(ID, "Start model installation from the local window."));
    }
    let err = || bad(ID, "Setup failed. Check Python 3.12, storage and network, or see docs/audio-tools.md");
    let dir = environment().ok_or_else(err)?;
    if !matches!(pack, "base" | "speech" | "six") {
        return Err(err());
    }
    let py = dir.ancestors().nth(2).ok_or_else(err)?.join("Programs/Python/Python312/python.exe");
    if !crate::io::file_found(&py) {
        return Err(err());
    }
    crate::file_access::check_write(&dir).map_err(crate::EngineError::Io)?;
    let status = std::process::Command::new(py)
        .creation_flags(0x08000000)
        .args(["-I", "-B", "-c", include_str!("install_pack.py")])
        .arg(dir)
        .arg(pack)
        .status()
        .map_err(|_| err())?;
    if status.code() == Some(75) {
        return Err(bad(ID, "Model setup already running. Try again after it finishes."));
    }
    if !status.success() {
        return Err(err());
    }
    Ok(())
}

#[cfg(any(windows, unix))]
pub fn extended(serial: u64, source: Arc<Session>, params: Value, cancel: impl Fn() -> bool, progress: impl Fn(usize)) -> Result<Prepared> {
    let (_, clip) = source.find_clip(clip_id(&params, ID)?).ok_or_else(|| bad(ID, "Missing clip"))?;
    let soundcraft_model::ClipContent::Audio { source: src, offset } = clip.content else { return Err(bad(ID, "Audio required")) };
    let media = source.pool.get(src).ok_or_else(|| bad(ID, "Offline media"))?;
    let rate = source.sample_rate.hz();
    let channels = soundcraft_mix::streamed(media).map_or_else(|| media.buffer.channels.len(), |st| st.channels());
    if ["six", "whole", "gpu"].iter().any(|key| params.get(*key).is_some_and(|v| !v.is_boolean())) {
        return Err(bad(ID, "Expected boolean stem options"));
    }
    if let Some(stream) = soundcraft_mix::streamed(media) {
        super::authorize_stream(&stream)?;
    }
    let whole = params["whole"] == true;
    let page = files::page_number(&params)?.checked_mul(files::PAGE).ok_or_else(|| bad(ID, "Page overflow"))?;
    let length = usize::try_from(clip.length).unwrap_or_default();
    let frame = |k: &str, default: usize| params[k].as_u64().map_or(default, |n| page.saturating_add(n as usize));
    let limit = page.saturating_add(files::PAGE).min(length);
    let (a, b) = if whole {
        (0, length)
    } else {
        if ["start", "end"].iter().any(|k| params.get(*k).is_some_and(|v| v.as_u64().is_none_or(|n| n > files::PAGE as u64))) {
            return Err(bad(ID, "Invalid page endpoint"));
        }
        (frame("start", page), frame("end", limit))
    };
    let n = if params["six"] == true { 6 } else { 4 };
    if clip.stretch != 1.
        || !(1..=2).contains(&channels)
        || media.buffer.sample_rate != rate
        || !(8000..=192000).contains(&rate)
        || b > length
        || a >= b
        || b - a > 268435456 / (n * channels)
    {
        return Err(bad(ID, "Use original-speed mono or stereo within the 1 GiB stem budget"));
    }
    let origin = usize::try_from(offset).ok().and_then(|v| v.checked_add(a)).ok_or_else(|| bad(ID, "Invalid offset"))?;
    let start = clip.start.checked_add(a as i64).ok_or_else(|| bad(ID, "Invalid position"))?;
    if cancel() {
        return Err(bad(ID, "Cancelled"));
    }
    let pack = crate::io::neural::pin_pack()?;
    let mut parts = vec![vec![Vec::<f32>::new(); channels]; n];
    for ch in parts.iter_mut().flatten() {
        ch.try_reserve_exact(b - a).map_err(|_| bad(ID, "Insufficient memory for the selected stems"))?;
    }
    let mut device = String::new();
    let margin = rate as usize / 2;
    let chunk = (rate as usize * 24).min(16777216 / (channels * n) - 2 * margin);
    let mut pos = 0;
    while pos < b - a {
        if cancel() {
            return Err(bad(ID, "Cancelled"));
        }
        let from = pos.saturating_sub(margin);
        let end = (pos + chunk).min(b - a);
        let until = (end + margin).min(b - a);
        let frames = until - from;
        let offset = origin.checked_add(from).ok_or_else(|| bad(ID, "Offset overflow"))?;
        let audio = soundcraft_mix::source_span(media, offset, frames).map_err(|e| bad(ID, e))?;
        if audio.len() != channels || audio.iter().any(|c| c.len() != frames || c.iter().any(|x| !x.is_finite())) {
            return Err(bad(ID, "Invalid input"));
        }
        let input = AudioBuffer { sample_rate: rate, channels: audio };
        let (info, output) = crate::io::neural::render_in_pack(&pack, &input, &params, include_str!("stems_plus.py"), &cancel)?;
        let Some(segment @ ("cpu" | "cuda")) = info["device"].as_str() else { return Err(bad(ID, "Unknown separation device")) };
        if device.is_empty() {
            device.push_str(segment);
        } else if device != segment {
            return Err(bad(ID, "Separation device changed. Retry with a consistent device."));
        }
        if output.len() != channels || output.iter().any(|c| c.len() != n * frames) {
            return Err(bad(ID, "Invalid stem length"));
        }
        for (i, dest) in parts.iter_mut().enumerate() {
            for (ch, src) in dest.iter_mut().zip(&output) {
                let data = &src[i * frames..(i + 1) * frames];
                let overlap = (pos - from).min(margin);
                for (j, &sample) in data[..overlap].iter().enumerate() {
                    let w = j as f32 / overlap as f32;
                    ch[from + j] = ch[from + j] * (1. - w) + sample * w;
                }
                ch.extend_from_slice(&data[pos - from..end - from]);
            }
        }
        pos = end;
        progress(100 * pos / (b - a));
    }
    if cancel() {
        return Err(bad(ID, "Separation cancelled"));
    }
    Ok(Prepared { published: None, serial, staged: None, source, params, start, parts, device })
}
impl Prepared {
    pub fn stage_karaoke(mut self, path: &std::path::Path) -> Result<Self> {
        let mut mix = self.parts[1].clone();
        for part in self.parts.iter().skip(2) {
            for (a, b) in mix.iter_mut().flatten().zip(part.iter().flatten()) {
                *a += b;
            }
        }
        self.staged = Some(Staged::create(path, &AudioBuffer { channels: mix, sample_rate: self.source.sample_rate.hz() })?);
        Ok(self)
    }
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

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn cancelling_stems_stops_reading_the_streamed_selection() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let mut s = Session::default();
    let frames = 3 * soundcraft_mix::STREAM_BLOCK + 13;
    let read = Arc::new(AtomicUsize::new(0));
    let progress = Arc::clone(&read);
    let caller = std::thread::current().id();
    let audio = soundcraft_mix::open_streamed_mono(std::path::Path::new("take.mxf"), s.sample_rate.hz(), frames as u64, move |start, n| {
        if std::thread::current().id() == caller {
            progress.fetch_add(n, Ordering::Relaxed);
        }
        Ok((0..n).map(|i| (start as usize + i) as f32 / frames as f32).collect())
    })
    .unwrap();
    let source = soundcraft_model::SourceId(55);
    s.pool.insert(source, audio);
    let track = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let id = s.new_clip_id();
    crate::edit::place_clip(&mut s, track, Clip::audio(id, "take", source, 0, 0, frames as i64));
    let params = json!({"clip":id.0,"start":5,"end":frames-2});
    let expected = files::interval(&s, &params).unwrap();
    let full = files::interval_cancellable(&s, &params, &|| Ok(())).unwrap();
    assert_eq!(full.channels, expected.channels);
    // Ignore opening, peak building and the uninterrupted reference read.
    read.store(0, Ordering::Relaxed);
    let result = prepare(0, Arc::new(s), params, || read.load(Ordering::Relaxed) > 0);
    assert!(result.is_err());
    assert!((1..expected.channels[0].len()).contains(&read.load(Ordering::Relaxed)));
}
