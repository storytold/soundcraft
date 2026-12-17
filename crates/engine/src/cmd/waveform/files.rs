use super::{ClipId, EDIT, Engine, MAX_SAMPLES, Result, Session, Value, bad, clip_id, json};
use craft_audio::AudioBuffer;

pub const PAGE: usize = MAX_SAMPLES / 2;

/// A temporary view of a long clip. Only a successful edit installs these splits.
pub fn page(s: &Session, id: ClipId, index: usize) -> Result<Session> {
    let (track, c) = s.find_clip(id).ok_or_else(|| bad(EDIT, "Missing clip"))?;
    let n = usize::try_from(c.length).unwrap_or_default();
    let a = index.checked_mul(PAGE).filter(|a| *a < n).ok_or_else(|| bad(EDIT, "Invalid page"))?;
    let b = (a + PAGE).min(n);
    let mut out = s.clone();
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
        if s.edit.flag(&format!("clip_fx.bypass.{}", id.0)) {
            out.edit.set_flag(&format!("clip_fx.bypass.{}", piece.id.0), true);
        }
        map_warp(&mut out, id, piece, c.length);
        for (k, v) in &s.edit.values {
            if let Some(name) = k.strip_prefix(&prefix) {
                out.edit.values.insert(format!("clip_fx.{}.{name}", piece.id.0), *v);
            }
        }
    }
    map_warp(&mut out, id, &center, c.length);
    let pl = out.track_mut(track).and_then(|t| t.playlist_mut()).ok_or_else(|| bad(EDIT, "No playlist"))?;
    pl.clips.retain(|v| v.id != id);
    pl.clips.extend(pieces);
    pl.clips.push(center);
    pl.sort();
    Ok(out)
}

// Map rendered source coordinates, including trims before this edit. The
// anchor prevents a second page split from applying the same offset twice.
pub(super) fn map_warp(s: &mut Session, id: ClipId, piece: &soundcraft_model::Clip, render_length: i64) {
    let soundcraft_model::ClipContent::Audio { source, offset } = piece.content else { return };
    let read = |part: &str| s.edit.values.get(&format!("elastic.{}.{part}", id.0)).copied();
    let (Some(src), Some(off), Some(len)) = (read("src"), read("off"), read("len")) else { return };
    let ratio = read("ratio").filter(|v| v.is_finite() && *v > 0.).unwrap_or(render_length as f64 / len);
    if !ratio.is_finite() || ratio <= 0. || len < 1. {
        return;
    }
    let anchor = if read("render") == Some(source.0 as f64) { read("anchor").unwrap_or(0.) } else { 0. };
    let start = offset as f64 - anchor;
    let map = |x: f64| (x / ratio).round().clamp(0., len);
    let a = map(start);
    let b = map(start + piece.length as f64);
    for (part, val) in [("src", src), ("off", off + a), ("len", b - a), ("ratio", ratio), ("anchor", offset as f64), ("render", source.0 as f64)] {
        let k = format!("elastic.{}.{part}", piece.id.0);
        if b > a {
            s.edit.values.insert(k, val);
        } else {
            s.edit.values.remove(&k);
        }
    }
}

pub(super) fn interval(s: &Session, p: &Value) -> Result<AudioBuffer> {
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
    let count = soundcraft_mix::streamed(audio).map_or_else(|| audio.buffer.channels.len(), |st| st.channels());
    if !(1..=2).contains(&count) {
        return Err(bad(EDIT, "Expected mono or stereo"));
    }
    let channels = soundcraft_mix::source_span(audio, at, b - a).map_err(|m| bad(EDIT, m))?;
    if channels.len() != count || channels.iter().any(|c| c.len() != b - a || c.iter().any(|x| !x.is_finite())) {
        return Err(bad(EDIT, "Invalid source audio"));
    }
    Ok(AudioBuffer { sample_rate: s.sample_rate.hz(), channels })
}
pub(super) fn page_number(p: &Value) -> Result<usize> {
    match p.get("page") {
        None => Ok(0),
        Some(v) => v.as_u64().and_then(|n| usize::try_from(n).ok()).ok_or_else(|| bad(EDIT, "Invalid page")),
    }
}
pub(super) fn copy(e: &mut Engine, p: &Value) -> Result<Value> {
    let data = interval(e.session(), p)?;
    let frames = data.channels[0].len();
    e.wave_copy = Some(std::sync::Arc::new(data));
    Ok(json!({"frames":frames}))
}

pub(super) fn save(e: &mut Engine, p: &Value) -> Result<Value> {
    let data = interval(e.session(), p)?;
    let path = p["path"].as_str().ok_or_else(|| bad(EDIT, "Specify a new WAV path"))?;
    write_new(std::path::Path::new(path), &data)?;
    Ok(json!({"path":path,"frames":data.channels[0].len()}))
}

pub(super) fn write_new(path: &std::path::Path, data: &AudioBuffer) -> Result<()> {
    if !path.extension().is_some_and(|x| x.eq_ignore_ascii_case("wav")) {
        return Err(bad(EDIT, "Use a .wav extension"));
    }
    crate::io::save_new_wave(path, data)
}

pub(super) fn splice(e: &mut Engine, p: &Value, op: &str, channels: &mut [Vec<f32>], range: std::ops::Range<usize>) -> Result<()> {
    let n = channels[0].len();
    if op == "paste" {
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
            copy(e, p)?;
        }
        for ch in channels {
            ch.drain(range.clone());
        }
    }
    Ok(())
}
