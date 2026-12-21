use super::{ClipId, EDIT, Engine, MAX_SAMPLES, Result, Session, Value, bad, clip_id, json};
use craft_audio::AudioBuffer;

pub const PAGE: usize = MAX_SAMPLES / 2;

/// Inspection only. Never commit this copy of the session.
pub fn browse(s: &Session, id: ClipId, index: usize) -> Result<Session> {
    let mut scratch = s.clone();
    super::super::clip::clear_warp(&mut scratch, id);
    page(&scratch, id, index)
}
/// A temporary view of a long clip. Only a successful edit installs these splits.
pub fn page(s: &Session, id: ClipId, index: usize) -> Result<Session> {
    let (track, c) = s.find_clip(id).ok_or_else(|| bad(EDIT, "Missing clip"))?;
    let n = usize::try_from(c.length).unwrap_or_default();
    let a = index.checked_mul(PAGE).filter(|a| *a < n).ok_or_else(|| bad(EDIT, "Invalid page"))?;
    let b = a.saturating_add(PAGE).min(n);
    let mut out = s.clone();
    super::super::clip::detach_baked_warp(&mut out, id);
    if a == 0 && b == n {
        return Ok(out);
    }
    if !c.is_audio() || c.stretch != 1.0 {
        return Err(bad(EDIT, "Expected unstretched audio"));
    }
    let time = crate::edit::TimeCtx { tempo: &s.tempo, sr: s.sample_rate };
    let mut center = c.clone();
    let mut pieces = Vec::new();
    if a > 0 {
        let (mut left, mut right) =
            crate::edit::split_clip(c, c.start.saturating_add(a as i64), out.new_clip_id(), time).ok_or_else(|| bad(EDIT, "Invalid page start"))?;
        std::mem::swap(&mut left.id, &mut right.id);
        pieces.push(left);
        center = right;
    }
    if b < n {
        let (mid, right) = crate::edit::split_clip(&center, c.start.saturating_add(b as i64), out.new_clip_id(), time)
            .ok_or_else(|| bad(EDIT, "Invalid page end"))?;
        pieces.push(right);
        center = mid;
    }
    let prefix = format!("clip_fx.{}.", id.0);
    for piece in &pieces {
        if let Some(&bpm) = s.edit.values.get(&format!("clip.bpm.{}", id.0)) {
            out.edit.values.insert(format!("clip.bpm.{}", piece.id.0), bpm);
        }
        if s.edit.flag(&format!("clip_fx.bypass.{}", id.0)) {
            out.edit.set_flag(&format!("clip_fx.bypass.{}", piece.id.0), true);
        }
        map_warp(&mut out, id, piece, c.length)?;
        for (k, v) in &s.edit.values {
            if let Some(name) = k.strip_prefix(&prefix) {
                out.edit.values.insert(format!("clip_fx.{}.{name}", piece.id.0), *v);
            }
        }
    }
    map_warp(&mut out, id, &center, c.length)?;
    out.edit.values.remove(&format!("clip.len0.{}", id.0));
    let pl = out.track_mut(track).and_then(|t| t.playlist_mut()).ok_or_else(|| bad(EDIT, "No playlist"))?;
    // Keep the layer position of the original among overlapping clips.
    let index = pl.clips.iter().position(|v| v.id == id).ok_or_else(|| bad(EDIT, "Missing clip"))?;
    pieces.push(center);
    pieces.sort_by_key(|v| v.start);
    pl.clips.splice(index..=index, pieces);

    Ok(out)
}

// Keep the full mapping alongside each visible interval. A later trim
// can extend either handle, even after a save and reload.
pub(super) fn map_warp(s: &mut Session, id: ClipId, piece: &soundcraft_model::Clip, render_length: i64) -> Result<()> {
    let Some(map) = super::super::clip::WarpMap::read(s, id, render_length)? else { return Ok(()) };
    let (off, len) = map.mapped_span(piece, true)?;
    for key in ["split_at", "split_frames"] {
        s.edit.values.remove(&format!("elastic.{}.{key}", piece.id.0));
    }
    if map.span(piece).is_err()
        && let soundcraft_model::ClipContent::Audio { offset, .. } = piece.content
    {
        s.edit.values.insert(format!("elastic.{}.split_at", piece.id.0), offset as f64);
        s.edit.values.insert(format!("elastic.{}.split_frames", piece.id.0), piece.length as f64);
    }
    let source = piece.source().ok_or_else(|| bad(EDIT, "Missing rendered source"))?;
    for (part, val) in [
        ("src", map.source.0 as f64),
        ("off", off as f64),
        ("len", len as f64),
        ("ratio", map.ratio),
        ("anchor", map.anchor as f64),
        ("render", source.0 as f64),
        ("base_off", map.offset as f64),
        ("base_len", map.length as f64),
    ] {
        s.edit.values.insert(format!("elastic.{}.{part}", piece.id.0), val);
    }
    Ok(())
}

pub(super) fn interval(s: &Session, p: &Value) -> Result<AudioBuffer> {
    interval_context(s, p, 0).map(|v| v.0)
}
pub(super) fn interval_context(s: &Session, p: &Value, context: usize) -> Result<(AudioBuffer, usize, usize)> {
    read_interval(s, p, context, None)
}
pub(super) fn interval_cancellable(s: &Session, p: &Value, check: &dyn Fn() -> Result<()>) -> Result<AudioBuffer> {
    read_interval(s, p, 0, Some(check)).map(|v| v.0)
}
fn read_interval(s: &Session, p: &Value, context: usize, check: Option<&dyn Fn() -> Result<()>>) -> Result<(AudioBuffer, usize, usize)> {
    let id = clip_id(p, EDIT)?;
    let (_, c) = s.find_clip(id).ok_or_else(|| bad(EDIT, "Missing clip"))?;
    let soundcraft_model::ClipContent::Audio { source, offset } = c.content else {
        return Err(bad(EDIT, "Expected audio"));
    };
    if c.stretch != 1.0 {
        return Err(bad(EDIT, "Consolidate stretched audio first"));
    }
    let audio = s.pool.get(source).ok_or_else(|| bad(EDIT, "Offline audio"))?;
    let base = page_number(p)?.checked_mul(PAGE).filter(|a| *a < c.length as usize).ok_or_else(|| bad(EDIT, "Invalid page"))?;
    let n = PAGE.min(c.length as usize - base);
    let pos = |key: &str, default: usize| match p.get(key) {
        None => Ok(default),
        Some(x) => x.as_u64().and_then(|v| usize::try_from(v).ok()).ok_or_else(|| bad(EDIT, "Invalid endpoint")),
    };
    let (a, b) = (pos("start", 0)?, pos("end", n)?);
    if a >= b || b > n || audio.buffer.sample_rate != s.sample_rate.hz() {
        return Err(bad(EDIT, "Invalid selection"));
    }
    let at = usize::try_from(offset)
        .ok()
        .and_then(|v| v.checked_add(base + a))
        .filter(|v| v.saturating_add(b - a) <= soundcraft_mix::source_frames(audio))
        .ok_or_else(|| bad(EDIT, "Invalid offset"))?;
    let stream = soundcraft_mix::streamed(audio);
    if let Some(st) = &stream {
        super::authorize_stream(st)?;
    }
    let count = stream.as_ref().map_or_else(|| audio.buffer.channels.len(), |st| st.channels());
    if !(1..=2).contains(&count) {
        return Err(bad(EDIT, "Expected mono or stereo"));
    }
    let left = context.min(base + a);
    let right = context.min(c.length as usize - base - b).min(soundcraft_mix::source_frames(audio) - at - (b - a));
    let len = b - a + left + right;
    let channels = if let Some(check) = check.filter(|_| stream.is_some()) {
        // A selection may span an entire page. Check for cancellation between disk reads.
        let mut out: Vec<_> = (0..count).map(|_| Vec::with_capacity(len)).collect();
        for offset in (0..len).step_by(soundcraft_mix::STREAM_BLOCK) {
            check()?;
            let n = soundcraft_mix::STREAM_BLOCK.min(len - offset);
            let block = soundcraft_mix::source_span(audio, at - left + offset, n).map_err(|m| bad(EDIT, m))?;
            if block.len() != count || block.iter().any(|c| c.len() != n) {
                return Err(bad(EDIT, "Invalid source audio"));
            }
            for (dst, src) in out.iter_mut().zip(block) {
                dst.extend(src);
            }
        }
        out
    } else {
        soundcraft_mix::source_span(audio, at - left, len).map_err(|m| bad(EDIT, m))?
    };
    if let Some(check) = check {
        check()?;
    }
    if channels.len() != count || channels.iter().any(|c| c.len() != len || c.iter().any(|x| !x.is_finite())) {
        return Err(bad(EDIT, "Invalid source audio"));
    }
    Ok((AudioBuffer { sample_rate: s.sample_rate.hz(), channels }, left, b - a))
}
pub(super) fn page_number(p: &Value) -> Result<usize> {
    match p.get("page") {
        None => Ok(0),
        Some(v) => v.as_u64().and_then(|n| usize::try_from(n).ok()).ok_or_else(|| bad(EDIT, "Invalid page")),
    }
}
pub(super) fn copy(e: &mut Engine, p: &Value) -> Result<Value> {
    if crate::file_access::current().is_some_and(|r| !r.is_local()) {
        return Err(bad(EDIT, "Copy waveform samples locally"));
    }
    if p["start"].as_u64().is_none() || p["end"].as_u64().is_none() {
        return Err(bad(EDIT, "Select both endpoints"));
    }
    let data = interval(e.session(), p)?;
    let frames = data.channels[0].len();
    e.wave_copy = Some(std::sync::Arc::new(data));
    // Invalidate queued paste requests that observed the previous samples.
    e.wave_copy_generation = e.wave_copy_generation.wrapping_add(1);
    Ok(json!({"frames":frames}))
}

pub(super) fn save(e: &mut Engine, p: &Value) -> Result<Value> {
    let path = p["path"].as_str().ok_or_else(|| bad(EDIT, "Specify a new WAV path"))?;
    let dest = std::path::Path::new(path);
    if !dest.extension().is_some_and(|x| x.eq_ignore_ascii_case("wav")) {
        return Err(bad(EDIT, "Use a .wav extension"));
    }
    if !cfg!(target_arch = "wasm32") {
        crate::io::preflight_wave(dest)?;
    }
    if p["start"].as_u64().is_none() || p["end"].as_u64().is_none() {
        return Err(bad(EDIT, "Select both endpoints"));
    }
    let data = interval(e.session(), p)?;
    let (published, warning) = crate::io::save_new_wave(dest, &data)?;
    if let Some(msg) = warning {
        return Ok(json!({"path":published.to_string_lossy(),"requested_path":path,"frames":data.channels[0].len(),"export_warning":msg}));
    }
    if cfg!(target_arch = "wasm32") {
        return Ok(json!({"download_requested":true,"frames":data.channels[0].len()}));
    }
    Ok(json!({"path":path,"frames":data.channels[0].len()}))
}

pub(super) fn write_new(path: &std::path::Path, data: &AudioBuffer) -> Result<Option<String>> {
    if !path.extension().is_some_and(|x| x.eq_ignore_ascii_case("wav")) {
        return Err(bad(EDIT, "Use a .wav extension"));
    }
    crate::io::save_new_wave(path, data).map(|(_, warning)| warning)
}

pub(super) fn splice(e: &mut Engine, _p: &Value, op: &str, channels: &mut [Vec<f32>], range: std::ops::Range<usize>) -> Result<()> {
    let n = channels[0].len();
    if op == "paste" {
        if crate::file_access::current().is_some_and(|r| !r.is_local()) {
            return Err(bad(EDIT, "Paste waveform samples locally"));
        }
        let copy = e
            .wave_copy
            .as_ref()
            .filter(|v| v.sample_rate == e.session().sample_rate.hz() && v.channels.len() == channels.len())
            .ok_or_else(|| bad(EDIT, "Copy audio with matching channels and sample rate first"))?;
        let new_len = n - range.len() + copy.channels[0].len();
        if new_len > PAGE {
            return Err(bad(EDIT, "Paste exceeds the page size"));
        }
        for (ch, src) in channels.iter_mut().zip(&copy.channels) {
            ch.splice(range.clone(), src.iter().copied());
        }
    } else {
        if range.len() == n {
            return Err(bad(EDIT, "Keep at least one sample"));
        }
        if op == "cut" {
            if crate::file_access::current().is_some_and(|r| !r.is_local()) {
                return Err(bad(EDIT, "Cut waveform samples locally"));
            }
            e.wave_copy = Some(std::sync::Arc::new(AudioBuffer {
                sample_rate: e.session().sample_rate.hz(),
                channels: channels.iter().map(|ch| ch[range.clone()].to_vec()).collect(),
            }));
        }
        for ch in channels {
            ch.drain(range.clone());
        }
    }
    Ok(())
}

#[test]
fn waveform_page_split_keeps_overlapping_clips_in_their_original_layers() {
    use soundcraft_model::{ChannelFormat, Clip, SourceId, TrackKind};
    let mut s = Session::default();
    let track = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let len = 3 * PAGE as i64;
    // The front layer starts earliest. Sorting the playlist by time would
    // move it behind the edited clip and change which clip is picked.
    let back = Clip::audio(s.new_clip_id(), "back", SourceId(1), 0, 20, len);
    let target = Clip::audio(s.new_clip_id(), "target", SourceId(2), 0, 10, len);
    let front = Clip::audio(s.new_clip_id(), "front", SourceId(3), 0, 0, len);
    s.track_mut(track).unwrap().playlist_mut().unwrap().clips = vec![back.clone(), target.clone(), front.clone()];

    let view = page(&s, target.id, 1).unwrap();
    let clips = view.track(track).unwrap().clips();
    assert_eq!(clips.first(), Some(&back));
    assert_eq!(clips.last(), Some(&front));
    let parts = &clips[1..clips.len() - 1];
    assert_eq!(parts.len(), 3);
    assert_eq!(parts[1].id, target.id);
    assert!(parts.iter().all(|c| c.source() == target.source()));
    assert!(parts.windows(2).all(|pair| pair[0].end() == pair[1].start));
}
