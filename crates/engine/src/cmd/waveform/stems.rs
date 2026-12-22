use super::{AudioBuffer, Engine, FileFormat, Result, Session, Value, bad, clip_id, files, json};
use soundcraft_model::{ChannelFormat, Clip, TrackKind};
use std::sync::Arc;
const ID: &str = "clip.wave_stems";

pub struct Prepared {
    serial: u64,
    source: Arc<Session>,
    params: Value,
    start: i64,
    parts: [Vec<Vec<f32>>; 4],
}

pub fn prepare(serial: u64, source: Arc<Session>, params: Value, cancel: impl Fn() -> bool) -> Result<Prepared> {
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
    Ok(Prepared { serial, source, params, start, parts })
}
impl Prepared {
    pub fn install(self, e: &mut Engine) -> Result<Value> {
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
        e.prepared_stems = Some(self);
        let result = e.execute(ID, &p);
        e.prepared_stems = None;
        result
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
    for (name, channels) in ["Vocals", "Drums", "Bass", "Other"].into_iter().zip(prepared.parts) {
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
    Ok(json!({"stems":ids,"start":start}))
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
