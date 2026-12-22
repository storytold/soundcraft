//! Edits in clip-relative samples before mixer processing. The clip keeps its id,
//! gain envelope and fades. A sample edit creates private media for this clip.
use super::{CommandSpec, always, bad, clip_id};
use crate::{Engine, Result, cmd};
use craft_audio::AudioBuffer;
use serde_json::{Value, json};
use soundcraft_dsp::spectral_edit::{self, Change, Shape};
use soundcraft_model::{ClipContent, ClipId, FileFormat, Session};

const EDIT: &str = "clip.waveform_edit";
const MAX_SAMPLES: usize = 1 << 24;

pub fn specs() -> Vec<CommandSpec> {
    vec![cmd!(
        "clip.waveform_edit",
        "Edit Waveform",
        [],
        None,
        "{clip, start, end, channel?, operation: gain|silence|reverse|fade_in|fade_out|trim|band|repair, db?, low_hz?, high_hz?, points?, additional?, brush_ms?, brush_hz?, strength?} — clip-relative sample range [start, end). Band and gain require db (-96..24). Band and repair use frequency limits or [sample, Hz] points. Repair strength 0..1.",
        always,
        edit
    )]
}

/// Read only this clip, excluding other clips even when they overlap.
pub fn samples(s: &Session, id: ClipId) -> Result<Vec<Vec<f32>>> {
    read_range(s, id, None)
}
fn read_range(s: &Session, id: ClipId, range: Option<std::ops::Range<usize>>) -> Result<Vec<Vec<f32>>> {
    let (_, c) = s.find_clip(id).ok_or_else(|| bad(EDIT, "Select one audio clip"))?;
    let ClipContent::Audio { source, offset } = c.content else { return Err(bad(EDIT, "Select one audio clip")) };
    if c.stretch != 1.0 {
        return Err(bad(EDIT, "Consolidate stretched audio before editing its samples"));
    }
    let audio = s.pool.get(source).ok_or_else(|| bad(EDIT, "The clip audio is offline"))?;
    let n = usize::try_from(c.length).unwrap_or_default();
    let channels = soundcraft_mix::streamed(audio).map_or_else(|| audio.buffer.channels.len(), |st| st.channels());
    if n == 0 || !(1..=2).contains(&channels) || n > MAX_SAMPLES / channels {
        return Err(bad(EDIT, "Choose a shorter mono or stereo clip (up to 16,777,216 samples across channels)"));
    }
    let at = usize::try_from(offset).map_err(|_| bad(EDIT, "Invalid clip offset"))?;
    if at.saturating_add(n) > soundcraft_mix::source_frames(audio) || audio.buffer.sample_rate != s.sample_rate.hz() {
        return Err(bad(EDIT, "The clip does not match the available audio"));
    }
    if let Some(stream) = soundcraft_mix::streamed(audio) {
        authorize_stream(&stream)?;
    }
    let range = range.unwrap_or(0..n);
    if range.is_empty() || range.end > n {
        return Err(bad(EDIT, "Invalid preview range"));
    }
    let n = range.len();
    let data = soundcraft_mix::source_span(audio, at + range.start, n).map_err(|msg| bad(EDIT, msg))?;
    if data.len() != channels || data.iter().any(|ch| ch.len() != n || ch.iter().any(|v| !v.is_finite())) {
        return Err(bad(EDIT, "Incomplete or invalid clip audio"));
    }
    Ok(data)
}

fn selection_shape(p: &Value, range: std::ops::Range<usize>, rate: u32) -> Result<Shape> {
    let main = shape(p, range.clone(), rate)?;
    let selection = if let Some(more) = p.get("additional") {
        let paths = more.as_array().filter(|v| v.len() <= 8).ok_or_else(|| bad(EDIT, "At most eight additional selections"))?;
        let mut shapes = vec![main];
        for points in paths {
            shapes.push(shape(&json!({"points":points}), range.clone(), rate)?);
        }
        Shape::Union(shapes)
    } else {
        main
    };
    if !selection.has_frequency_extent() {
        return Err(bad(EDIT, "Draw a wider spectral selection"));
    }
    Ok(selection)
}

fn shape(p: &Value, range: std::ops::Range<usize>, rate: u32) -> Result<Shape> {
    let nyquist = rate as f64 * 0.5;
    let Some(path) = p.get("points") else {
        let (lo, hi) = (p["low_hz"].as_f64().unwrap_or(-1.0), p["high_hz"].as_f64().unwrap_or(-1.0));
        if lo < 0.0 || lo as f32 >= hi as f32 || hi > nyquist || p.get("brush_hz").is_some() || p.get("brush_ms").is_some() {
            return Err(bad(EDIT, "Invalid frequency interval"));
        }
        return Ok(Shape::Band(lo as f32, hi as f32));
    };
    let path = path.as_array().filter(|v| (1..=1024).contains(&v.len())).ok_or_else(|| bad(EDIT, "Supply 1 to 1024 spectral points"))?;
    let mut points = Vec::with_capacity(path.len());
    for pair in path {
        let (x, y): (usize, f64) = serde_json::from_value(pair.clone()).map_err(|_| bad(EDIT, "Expected [sample, Hz]"))?;
        if x < range.start || x > range.end || !(0.0..=nyquist).contains(&y) {
            return Err(bad(EDIT, "Point outside spectral range"));
        }
        points.push((x, y as f32));
    }
    if p.get("brush_hz").is_some() || p.get("brush_ms").is_some() {
        let hz = p["brush_hz"].as_f64().unwrap_or_default();
        let ms = p["brush_ms"].as_f64().unwrap_or_default();
        if !(1.0..=nyquist).contains(&hz) || !(1.0..=500.0).contains(&ms) || p["operation"] != "repair" {
            return Err(bad(EDIT, "Repair brush requires positive radii in milliseconds and Hz"));
        }
        return Ok(Shape::Brush { points, hz: hz as f32, samples: (ms * rate as f64 / 1000.0).round() as usize });
    }
    if points.len() < 3 {
        return Err(bad(EDIT, "A lasso needs at least three points"));
    }
    Ok(Shape::Lasso(points))
}

fn selected_channel(p: &Value, count: usize) -> Result<Option<usize>> {
    match p["channel"].as_str() {
        None if p.get("channel").is_none() => Ok(None),
        Some("both") => Ok(None),
        Some("left") => Ok(Some(0)),
        Some("right") if count == 2 => Ok(Some(1)),
        _ => Err(bad(EDIT, "Unavailable channel")),
    }
}

/// Render the selected interval in isolation. Preview uses the same edit path as commit.
pub fn monitor(s: &Session, p: &Value, mode: &str) -> Result<(Session, soundcraft_time::Range)> {
    use soundcraft_model::{ChannelFormat, Clip, TrackKind};
    let id = clip_id(p, EDIT)?;
    let (_, clip) = s.find_clip(id).ok_or_else(|| bad(EDIT, "Missing clip"))?;
    let pos = |key: &str| p[key].as_u64().and_then(|v| usize::try_from(v).ok()).ok_or_else(|| bad(EDIT, "Invalid preview range"));
    let range = pos("start")?..pos("end")?;
    let origin = range.start;
    let mut data = read_range(s, id, (mode == "before").then(|| range.clone()))?;
    let range = if mode == "before" { 0..range.len() } else { range };
    if range.is_empty() || range.end > data[0].len() {
        return Err(bad(EDIT, "Invalid preview range"));
    }
    let selected = selected_channel(p, data.len())?;
    match mode {
        "before" => {}
        "solo" => {
            let area = selection_shape(p, range.clone(), s.sample_rate.hz())?;
            for ch in &mut data {
                let dry = ch[range.clone()].to_vec();
                spectral_edit::process(ch, range.clone(), s.sample_rate.hz(), &area, Change::Gain(0.0)).map_err(|m| bad(EDIT, m))?;
                for (x, y) in ch[range.clone()].iter_mut().zip(dry) {
                    *x = y - *x;
                }
            }
        }
        "after" | "difference" => {
            let mut scratch = Engine::new(s.clone());
            if let Some(c) = scratch.session_mut().find_clip_mut(id) {
                c.time_locked = false;
                c.edit_locked = false;
            }
            edit(&mut scratch, p)?;
            let processed = samples(scratch.session(), id)?;
            if processed[0].len() != data[0].len() {
                return Err(bad(EDIT, "Preview requires a length-preserving edit"));
            }
            if mode == "after" {
                data = processed;
            } else {
                for (x, y) in data.iter_mut().flatten().zip(processed.into_iter().flatten()) {
                    *x -= y;
                }
            }
        }
        _ => return Err(bad(EDIT, "Invalid preview mode")),
    }
    let channels: Vec<_> =
        data.into_iter().enumerate().filter(|(i, _)| selected.is_none_or(|c| c == *i)).map(|(_, ch)| ch[range.clone()].to_vec()).collect();
    if channels.iter().flatten().any(|x| !x.is_finite()) {
        return Err(bad(EDIT, "Non-finite preview audio"));
    }
    let mut out = Session { sample_rate: s.sample_rate, ..Session::default() };
    let format = if channels.len() == 1 { ChannelFormat::Mono } else { ChannelFormat::Stereo };
    let src = crate::io::add_source(&mut out, "Preview", AudioBuffer { sample_rate: s.sample_rate.hz(), channels }, None, FileFormat::Wav);
    let track = out.add_track(TrackKind::Audio, format, None);
    let start = clip.start.saturating_add(origin as i64);
    let len = range.len() as i64;
    let new_id = out.new_clip_id();
    let mut preview = Clip::audio(new_id, "Preview", src, 0, start, len);
    preview.gain_db = clip.gain_db;
    crate::edit::place_clip(&mut out, track, preview);
    Ok((out, soundcraft_time::Range::new(start, start.saturating_add(len))))
}

pub(super) fn authorize_stream(stream: &soundcraft_mix::StreamedAudio) -> Result<()> {
    if crate::file_access::current().is_some() {
        #[cfg(any(unix, windows))]
        {
            let (origin, handle) = stream.read_identity().ok_or_else(|| bad(EDIT, "Reopen the recording before using it in automation"))?;
            let path = crate::io::checked_stream_path(origin)?;
            if !matches!(crate::io::verify_export(handle, &path), Ok(true)) {
                return Err(bad(EDIT, "Reopen the recording before using it in automation"));
            }
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = stream;
            return Err(bad(EDIT, "Open this recording locally"));
        }
    }
    Ok(())
}

fn edit(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = clip_id(p, EDIT)?;
    let s = e.session();
    let (_, clip) = s.find_clip(id).ok_or_else(|| bad(EDIT, "Select one audio clip"))?;
    if e.transport.recording || crate::edit::locked(clip) || !clip.is_audio() {
        return Err(bad(EDIT, "Stop recording and select an unlocked audio clip"));
    }
    let pos = |key: &str| p[key].as_i64().ok_or_else(|| bad(EDIT, format!("Missing sample position {key}")));
    let (a, b) = (pos("start")?, pos("end")?);
    if a < 0 || a >= b || b > clip.length {
        return Err(bad(EDIT, "Select a nonempty interval inside the clip"));
    }
    let op = p["operation"].as_str().unwrap_or_default();
    if op == "trim" {
        let start = clip.start.checked_add(a).ok_or_else(|| bad(EDIT, "Invalid trim start"))?;
        let end = clip.start.checked_add(b).ok_or_else(|| bad(EDIT, "Invalid trim end"))?;
        let mut staged = s.clone();
        super::clip::detach_baked_warp(&mut staged, id);
        if a == 0 && b == clip.length {
            return Ok(json!({"clip":id.0,"frames":b-a,"unchanged":true}));
        }
        super::clip::normalize_legacy(&mut staged, id, clip.length)?;
        let total = super::clip::source_frames(s, clip)?;
        let ClipContent::Audio { source, offset } = clip.content else {
            return Err(bad(EDIT, "Missing source"));
        };
        let origin = super::clip::trim_origin(s, clip);
        let (base, delta) = origin.unwrap_or((offset, 0));
        let at = |x: i64| base.saturating_add(soundcraft_time::to_samples(delta.saturating_add(x) as f64 / clip.stretch));
        let left = at(a);
        let end_source = offset.saturating_add(total);
        let (stop, frame) = origin.and_then(|_| super::clip::trim_endpoint(s, id)).unwrap_or((delta.saturating_add(clip.length), end_source));
        let right = if b == clip.length {
            end_source
        } else if delta.saturating_add(b) == stop {
            frame.min(end_source)
        } else {
            at(b).min(end_source)
        };
        let frames = right.saturating_sub(left);
        if frames <= 0 {
            return Err(bad(EDIT, "Trim has no source samples"));
        }
        let c = staged.find_clip_mut(id).ok_or_else(|| bad(EDIT, "Clip unavailable"))?;
        c.trim_end_to(end);
        c.trim_start_to(start);
        c.content = ClipContent::Audio { source, offset: left };
        let piece = c.clone();
        let key = format!("clip.len0.{}", id.0);
        if piece.stretch != 1. {
            staged.edit.values.insert(key, frames as f64);
            for (k, x) in [
                ("source", source.0 as f64),
                ("offset", left as f64),
                ("length", piece.length as f64),
                ("rate", piece.stretch),
                ("base", base as f64),
                ("delta", delta.saturating_add(a) as f64),
                ("end", stop as f64),
                ("frame", frame as f64),
            ] {
                staged.edit.values.insert(format!("wave_trim.{}.{k}", id.0), x);
            }
        } else {
            staged.edit.values.remove(&key);
        }
        if let Some(map) = super::clip::WarpMap::read(&staged, id, clip.length)? {
            map.span(&piece)?;
        }

        *e.session_mut() = staged;
        return Ok(json!({"clip":id.0,"frames":b-a}));
    }
    let rate = s.sample_rate.hz();
    let gain = if matches!(op, "gain" | "band") {
        let db = p["db"].as_f64().filter(|v| (-96.0..=24.0).contains(v)).ok_or_else(|| bad(EDIT, "Invalid gain"))? as f32;
        if !(-96.0..=24.0).contains(&db) {
            return Err(bad(EDIT, "Gain must be between -96 and +24 dB"));
        }
        soundcraft_dsp::db_to_gain(db)
    } else {
        1.0
    };
    let range = a as usize..b as usize;
    let spectral = if matches!(op, "band" | "repair") {
        let area = selection_shape(p, range.clone(), rate)?;
        let change = if op == "repair" {
            let strength = match p.get("strength") {
                None => 1.,
                Some(v) => v.as_f64().filter(|x| (0.0..=1.0).contains(x)).ok_or_else(|| bad(EDIT, "Invalid repair strength"))? as f32,
            };
            Change::Repair(strength)
        } else {
            Change::Gain(gain)
        };
        Some((area, change))
    } else {
        None
    };
    let mut channels = samples(s, id)?;
    let dry = matches!(op, "gain" | "fade_in" | "fade_out" | "reverse" | "silence" | "band" | "repair")
        .then(|| channels.iter().map(|c| c[a as usize..b as usize].to_vec()).collect::<Vec<_>>());
    let channel = selected_channel(p, channels.len())?;
    if let Some((_, Change::Repair(0.))) = &spectral {
        return Ok(json!({"clip":id.0,"frames":b-a,"unchanged":true}));
    }
    for (index, ch) in channels.iter_mut().enumerate() {
        if channel.is_some_and(|c| c != index) {
            continue;
        }
        if let Some((area, change)) = &spectral {
            spectral_edit::process(ch, range.clone(), rate, area, *change).map_err(|msg| bad(EDIT, msg))?;
            continue;
        }
        let x = &mut ch[range.clone()];
        match op {
            "gain" => x.iter_mut().for_each(|v| *v *= gain),
            "silence" => x.fill(0.0),
            "reverse" => x.reverse(),
            "fade_in" | "fade_out" => {
                let last = x.len() - 1;
                for (i, v) in x.iter_mut().enumerate() {
                    let step = if op == "fade_in" { i } else { last - i };
                    *v *= step as f32 / last.max(1) as f32;
                }
            }
            _ => return Err(bad(EDIT, "Unknown waveform operation")),
        }
    }
    if let Some(reference) = dry
        && channels.iter().zip(reference).all(|(c, old)| c[a as usize..b as usize] == old)
    {
        return Ok(json!({"clip":id.0,"frames":b-a,"unchanged":true}));
    }
    if channels.iter().flatten().any(|x| !x.is_finite()) {
        return Err(bad(EDIT, "Non-finite audio after edit"));
    }
    let name = format!("{}-edit", clip.name);
    let s = e.session_mut();
    let old = s.find_clip(id).and_then(|(_, c)| match c.content {
        ClipContent::Audio { source, .. } => Some(source),
        _ => None,
    });
    let source = crate::io::add_source(s, &name, AudioBuffer { sample_rate: rate, channels }, None, FileFormat::Wav);
    let c = s.find_clip_mut(id).ok_or_else(|| bad(EDIT, "Clip unavailable"))?;
    c.content = ClipContent::Audio { source, offset: 0 };
    let input = s
        .edit
        .values
        .get(&format!("elastic.{}.src", id.0))
        .copied()
        .filter(|n| n.is_finite() && n.fract() == 0. && *n >= 0. && *n <= (1_u64 << 53) as f64)
        .map(|n| soundcraft_model::SourceId(n as u64));
    super::clip::clear_warp(s, id);
    s.edit.values.remove(&format!("clip.len0.{}", id.0));
    s.edit.values.insert(format!("wave_private.{}", source.0), 1.);
    retire_private(e, old);
    retire_private(e, input);
    Ok(json!({"clip":id.0,"source":source.0,"frames":b-a}))
}

// A baked render replaces the source under an existing clip ID. Detach
// its obsolete mapping in the same undo step. Explicit Clip Gain Render
// keeps its original in the Clip List even after all siblings are gone.
pub(crate) fn retire_replaced_warps(e: &mut Engine, before: &Session, command: &str) {
    let s = e.session();
    if !before.edit.values.keys().any(|k| k.starts_with("elastic.") && k.ends_with(".src")) {
        return;
    }
    let index = |doc: &Session| doc.all_clips().filter_map(|c| Some((c.id, c.source()?))).collect::<std::collections::BTreeMap<_, _>>();
    let old = index(before);
    let mut stale = Vec::new();
    let mut displaced = std::collections::BTreeSet::new();
    for c in s.all_clips() {
        let id = c.id;
        if let Some(&prior) = old.get(&id)
            && c.source() != Some(prior)
            && before.edit.values.get(&format!("elastic.{}.render", id.0)) == Some(&(prior.0 as f64))
        {
            displaced.insert(prior);
        }
        let key = format!("elastic.{}.src", id.0);
        // A staged edit may have removed the mapping before this hook.
        // Only collect the exact input released by that transition.
        if !s.edit.values.contains_key(&key)
            && let Some(&src) = before.edit.values.get(&key)
            && src.is_finite()
            && src.fract() == 0.
            && src >= 0.
            && src <= (1_u64 << 53) as f64
        {
            displaced.insert(soundcraft_model::SourceId(src as u64));
        }
        if let (Some(a), Some(b), Some(src)) = (old.get(&id), c.source(), s.edit.values.get(&key))
            && before.edit.values.get(&key) == Some(src)
            && *a != b
            && s.edit.values.get(&format!("elastic.{}.render", id.0)) != Some(&(b.0 as f64))
        {
            let source = (src.is_finite() && src.fract() == 0. && *src >= 0. && *src <= (1_u64 << 53) as f64).then_some(*src as u64);
            stale.push((id, source));
        }
    }
    for (id, source) in stale {
        let s = e.session_mut();
        super::clip::clear_warp(s, id);
        let Some(source) = source else { continue };
        if command == "clip.gain_render" {
            s.edit.values.remove(&format!("wave_private.{source}"));
        } else {
            displaced.insert(soundcraft_model::SourceId(source));
        }
    }
    for source in displaced {
        retire_private(e, Some(source));
    }
}

// History swaps the document but leaves the timeline clipboard in place.
pub(crate) fn carry_clipboard(e: &mut Engine, from: &Session) {
    if e.clipboard.audio_detached {
        return;
    }
    let ids: std::collections::BTreeSet<_> = e
        .clipboard
        .tracks
        .iter()
        .flatten()
        .filter_map(|c| match c.content {
            ClipContent::Audio { source, .. } => Some(source),
            _ => None,
        })
        .collect();
    for id in ids {
        if let (Some(src), Some(audio)) = (from.source(id), from.pool.get(id)) {
            e.clipboard.retained_audio.entry(id).or_insert_with(|| {
                crate::ClipboardAudio(
                    src.name.clone(),
                    std::sync::Arc::clone(audio),
                    Vec::new(),
                    crate::file_access::current().as_ref().map(std::sync::Arc::downgrade),
                    crate::file_access::current().is_some_and(|r| r.is_local()),
                    None,
                )
            });
        }
    }
}

// A numeric source ID and the shape alone can also match a different project.
#[cfg(test)]
pub(crate) fn matching_audio(a: &soundcraft_model::SourceAudio, b: &soundcraft_model::SourceAudio) -> bool {
    for audio in [a, b] {
        if let Some(stream) = soundcraft_mix::streamed(audio)
            && authorize_stream(&stream).is_err()
        {
            return false;
        }
    }
    if a.buffer.sample_rate != b.buffer.sample_rate {
        return false;
    }
    if soundcraft_mix::streamed(a).is_some() || soundcraft_mix::streamed(b).is_some() {
        return audio_digest(a, Some(b)).is_some();
    }
    a.buffer.channels == b.buffer.channels
}
fn dimensions(a: &soundcraft_model::SourceAudio) -> (u32, usize, usize) {
    (a.buffer.sample_rate, soundcraft_mix::streamed(a).map_or_else(|| a.buffer.channels.len(), |st| st.channels()), soundcraft_mix::source_frames(a))
}

// The digest comes from decoded samples on the open handle. A file can
// change in place without its length, timestamp or identity changing.
// A decoder and the WAV encoder can divide identical audio into different
// blocks. Keep channel hashes independent of those block boundaries.
pub(crate) struct SampleDigest {
    channels: Vec<blake3::Hasher>,
    frames: usize,
    rate: u32,
}
impl SampleDigest {
    pub(crate) fn new(rate: u32, channels: usize) -> Self {
        Self { channels: (0..channels).map(|_| blake3::Hasher::new()).collect(), frames: 0, rate }
    }
    pub(crate) fn update(&mut self, block: &[Vec<f32>]) -> Option<()> {
        let n = block.first()?.len();
        if block.len() != self.channels.len() || block.iter().any(|c| c.len() != n) {
            return None;
        }
        self.frames = self.frames.checked_add(n)?;
        let mut bytes = Vec::with_capacity(n.checked_mul(4)?);
        for (hash, ch) in self.channels.iter_mut().zip(block) {
            bytes.clear();
            // Sample comparison treats the two signs of silence as equal.
            bytes.extend(ch.iter().flat_map(|&x| if x == 0. { 0f32.to_le_bytes() } else { x.to_le_bytes() }));
            hash.update(&bytes);
        }
        Some(())
    }
    pub(crate) fn finish(self, n: usize) -> Option<blake3::Hash> {
        if self.frames != n || n == 0 || self.channels.is_empty() {
            return None;
        }
        let mut h = blake3::Hasher::new();
        h.update(&self.rate.to_le_bytes());
        h.update(&self.channels.len().to_le_bytes());
        h.update(&n.to_le_bytes());
        for ch in self.channels {
            h.update(ch.finalize().as_bytes());
        }
        Some(h.finalize())
    }
}

#[test]
fn copy_digest_is_independent_of_decoder_packet_sizes() {
    let mut split = SampleDigest::new(48000, 2);
    split.update(&[vec![1.0], vec![0.0]]).unwrap();
    split.update(&[vec![0.25, 0.5], vec![0.75, 0.5]]).unwrap();
    let mut whole = SampleDigest::new(48000, 2);
    whole.update(&[vec![1.0, 0.25, 0.5], vec![-0.0, 0.75, 0.5]]).unwrap();
    let digest = whole.finish(3).unwrap();
    assert_eq!(split.finish(3), Some(digest));
    let mut changed = SampleDigest::new(48000, 2);
    changed.update(&[vec![1.0, 0.25, 0.5], vec![0.0, 0.75, 0.6]]).unwrap();
    assert_ne!(changed.finish(3), Some(digest));
}

fn audio_digest(a: &soundcraft_model::SourceAudio, other: Option<&soundcraft_model::SourceAudio>) -> Option<blake3::Hash> {
    digest_until(a, other, &|| false)
}
fn digest_until(
    a: &soundcraft_model::SourceAudio,
    other: Option<&soundcraft_model::SourceAudio>,
    cancelled: &dyn Fn() -> bool,
) -> Option<blake3::Hash> {
    let dims = dimensions(a);
    if other.is_some_and(|b| dimensions(b) != dims) {
        return None;
    }
    let (_, channels, n) = dims;
    if n == 0 || channels == 0 {
        return None;
    }
    let mut digest = SampleDigest::new(a.buffer.sample_rate, channels);
    if other.is_none()
        && let Some(st) = soundcraft_mix::streamed(a)
    {
        st.for_each_block(&mut |block| {
            if cancelled() {
                return Err("Paste cancelled".into());
            }
            digest.update(block).ok_or_else(|| "Invalid recording block".to_owned())
        })
        .ok()?;
    } else {
        for at in (0..n).step_by(65536) {
            if cancelled() {
                return None;
            }
            let len = (n - at).min(65536);
            let block = soundcraft_mix::source_span(a, at, len).ok()?;
            if let Some(b) = other
                && block != soundcraft_mix::source_span(b, at, len).ok()?
            {
                return None;
            }
            digest.update(&block)?;
        }
    }
    digest.finish(n)
}

// Compare against samples observed during encoding. Never trust a new
// pathname, a size or a timestamp as proof that the WAV still matches.
pub(crate) fn check_saved_copy(a: &std::sync::Arc<soundcraft_model::SourceAudio>, digest: blake3::Hash) -> Option<crate::VerifiedStream> {
    if let Some(st) = soundcraft_mix::streamed(a) {
        authorize_stream(&st).ok()?;
    }
    (audio_digest(a, None) == Some(digest)).then(|| crate::VerifiedStream {
        audio: std::sync::Arc::downgrade(a),
        digest,
        snapshot: Default::default(),
    })
}
pub(crate) fn verified_copy(
    original: &soundcraft_model::SourceAudio,
    a: &std::sync::Arc<soundcraft_model::SourceAudio>,
) -> Option<crate::VerifiedStream> {
    verify_until(original, a, &|| false)
}
fn verify_until(
    original: &soundcraft_model::SourceAudio,
    a: &std::sync::Arc<soundcraft_model::SourceAudio>,
    cancelled: &dyn Fn() -> bool,
) -> Option<crate::VerifiedStream> {
    if let Some(st) = soundcraft_mix::streamed(original) {
        // Personal Save As can compare a handle it already owns after a rename.
        // Scoped automation must still prove the path and the backing identity.
        if crate::file_access::current().is_some_and(|r| r.is_local()) {
            crate::file_access::check_read(st.path()).ok()?;
        } else {
            authorize_stream(&st).ok()?;
        }
    }
    if let Some(st) = soundcraft_mix::streamed(a) {
        authorize_stream(&st).ok()?;
    }
    let digest = digest_until(original, Some(a), cancelled)?;
    Some(crate::VerifiedStream { audio: std::sync::Arc::downgrade(a), digest, snapshot: Default::default() })
}
#[cfg(not(any(unix, windows)))]
fn stream_stamp(_: &soundcraft_model::SourceAudio) -> Option<(u64, std::time::SystemTime)> {
    None
}
#[cfg(any(unix, windows))]
fn stream_stamp(audio: &soundcraft_model::SourceAudio) -> Option<(u64, std::time::SystemTime)> {
    let st = soundcraft_mix::streamed(audio)?;
    let meta = st.backing_file()?.metadata().ok()?;
    Some((meta.len(), meta.modified().ok()?))
}
fn resolve_audio(
    s: &Session,
    id: soundcraft_model::SourceId,
    media: &mut crate::ClipboardAudio,
    detached: bool,
    cancelled: &dyn Fn() -> bool,
) -> Result<()> {
    let ids = || std::iter::once(id).chain(media.2.iter().rev().map(|(key, _)| *key));
    if media.5.is_none() && !detached && s.pool.get(id).is_some_and(|a| std::sync::Arc::ptr_eq(a, &media.1)) {
        if let Some(stream) = soundcraft_mix::streamed(&media.1) {
            authorize_stream(&stream)?;
        }
        return Ok(());
    }
    if let Some(roots) = crate::file_access::current()
        && !ids().any(|key| s.pool.get(key).is_some_and(|a| media.knows(a)))
        && !detached
        && !(media.4 && roots.is_local())
        && !media
            .3
            .as_ref()
            .and_then(std::sync::Weak::upgrade)
            .is_some_and(|owner| std::sync::Arc::ptr_eq(&owner, &roots) || (owner.is_local() && roots.is_local()))
    {
        return Err(bad("edit.paste", "Copy the recording again in this session"));
    }
    // A proof survives reopening a saved copy. Compare only authorized
    // candidates against that proof, including a promoted primary handle.
    if let Some(known) = &media.5 {
        let mut tried = std::collections::BTreeSet::new();
        let matches = |a: &std::sync::Arc<soundcraft_model::SourceAudio>| {
            if let Some(st) = soundcraft_mix::streamed(a)
                && authorize_stream(&st).is_err()
            {
                return false;
            }
            dimensions(a) == dimensions(&media.1) && digest_until(a, None, cancelled) == Some(known.digest)
        };
        let preferred = ids().filter_map(|k| s.pool.get(k)).filter(|a| std::ptr::eq(known.audio.as_ptr(), std::sync::Arc::as_ptr(a)));
        let candidates = preferred.chain(ids().filter_map(|k| s.pool.get(k)));
        let found = candidates.filter(|a| tried.insert(std::sync::Arc::as_ptr(a))).find(|a| matches(a));
        if let Some(a) = found {
            media.1 = a.clone();
        } else if detached || ids().filter_map(|k| s.pool.get(k)).any(|a| media.knows(a)) || !matches(&media.1) {
            return Err(bad("edit.paste", "Clipboard recording changed or unavailable. Copy again."));
        }
    } else if let Some(audio) = ids().filter_map(|key| s.pool.get(key)).find(|a| {
        std::sync::Arc::ptr_eq(a, &media.1)
            || (media.knows(a) && soundcraft_mix::streamed(a).is_none() && soundcraft_mix::streamed(&media.1).is_none())
    }) {
        media.1 = audio.clone();
    } else if detached || ids().filter_map(|key| s.pool.get(key)).any(|a| media.knows(a)) {
        let mismatch = || bad("edit.paste", "Audio belongs to a different session. Copy it again in this session.");
        if let Some(st) = soundcraft_mix::streamed(&media.1) {
            authorize_stream(&st)?;
        }
        let mut tried = std::collections::BTreeSet::new();
        let (audio, proof) = ids()
            .filter(|key| tried.insert(*key))
            .filter_map(|key| s.pool.get(key))
            .find_map(|a| verify_until(&media.1, a, cancelled).map(|proof| (a, proof)))
            .ok_or_else(mismatch)?;
        media.5 = Some(proof);
        media.1 = audio.clone();
    }
    if let Some(stream) = soundcraft_mix::streamed(&media.1) {
        authorize_stream(&stream)?;
    }
    Ok(())
}

pub(crate) struct CheckedRecording {
    media: crate::ClipboardAudio,
    stamp: Option<(u64, std::time::SystemTime)>,
    snapshot: Option<std::sync::Arc<soundcraft_model::SourceAudio>>,
}
#[cfg(any(unix, windows))]
impl CheckedRecording {
    fn prepare(
        s: &Session,
        id: soundcraft_model::SourceId,
        mut media: crate::ClipboardAudio,
        detached: bool,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Self> {
        use std::sync::Arc;
        // A stamp can veto a change, never authorize one. Capture it before
        // reading, including aliases that resolve_audio may subsequently select.
        let stamps = std::iter::once(id)
            .chain(media.2.iter().map(|(key, _)| *key))
            .filter_map(|key| s.pool.get(key))
            .chain(std::iter::once(&media.1))
            .map(|a| (Arc::as_ptr(a), stream_stamp(a)))
            .collect::<Vec<_>>();
        resolve_audio(s, id, &mut media, detached, cancelled)?;
        let stamp = stamps.iter().find(|(ptr, _)| *ptr == Arc::as_ptr(&media.1)).and_then(|(_, value)| *value);
        let mut snapshot = None;
        if let Some(proof) = &mut media.5
            && let Some(stream) = soundcraft_mix::streamed(&media.1)
        {
            let audio = match proof.snapshot.upgrade() {
                Some(audio) => audio,
                None => crate::io::paste_snapshot(&stream, media.1.buffer.sample_rate, proof.digest, cancelled)?,
            };
            proof.snapshot = Arc::downgrade(&audio);
            snapshot = Some(audio);
        }
        Ok(Self { media, stamp, snapshot })
    }
}
pub(crate) type PasteChecks = std::collections::BTreeMap<soundcraft_model::SourceId, Result<CheckedRecording>>;

/// Dropping the receiving window cancels reads, encoding and indexing.
#[cfg(any(windows, unix))]
pub struct PendingPasteReceiver {
    receiver: std::sync::mpsc::Receiver<PendingPaste>,
    cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
}
#[cfg(any(windows, unix))]
impl PendingPasteReceiver {
    pub fn channel() -> (std::sync::mpsc::Sender<PendingPaste>, Self) {
        let (sender, receiver) = std::sync::mpsc::channel();
        (sender, Self { receiver, cancelled: Default::default() })
    }
    pub fn recv(&self) -> std::result::Result<PendingPaste, std::sync::mpsc::RecvError> {
        self.receiver.recv()
    }
    pub fn try_recv(&self) -> std::result::Result<PendingPaste, std::sync::mpsc::TryRecvError> {
        self.receiver.try_recv()
    }
}
#[cfg(any(windows, unix))]
impl Drop for PendingPasteReceiver {
    fn drop(&mut self) {
        self.cancelled.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}
/// A local paste may need to compare two long recordings. Resolve the
/// handles off the UI thread, then hand the result to one command only.
#[cfg(any(windows, unix))]
pub struct PendingPaste {
    source: std::sync::Arc<Session>,
    clipboard: crate::Clipboard,
    path: Option<String>,
    serial: u64,
    revision: u64,
    command: String,
    params: Value,
    checked: PasteChecks,
}
#[cfg(any(windows, unix))]
impl PendingPaste {
    pub fn start(e: &Engine, command: &str, params: &Value) -> std::result::Result<Option<PendingPasteReceiver>, String> {
        if !matches!(command, "edit.paste" | "edit.paste_merge_midi" | "edit.paste_repeat_to_fill") || crate::file_access::current().is_some() {
            return Ok(None);
        }
        if e.clipboard.retained_audio.is_empty() {
            return Ok(None);
        }
        let tracks = super::tracks_required(e, command, params).map_err(|err| err.to_string())?;
        let limit = if command == "edit.paste_repeat_to_fill" {
            let range = super::range_param(e, command, params).map_err(|err| err.to_string())?;
            Some(range.end.saturating_sub(range.start))
        } else {
            None
        };
        let cb = super::edit::paste_subset(e, tracks.len(), limit);
        if !cb.retained_audio.iter().any(|(id, m)| {
            let here = e.session().pool.get(*id);
            let reused = here.is_some_and(|a| std::sync::Arc::ptr_eq(a, &m.1));
            (m.5.is_some() || cb.audio_detached || !reused)
                && (soundcraft_mix::streamed(&m.1).is_some()
                    || here.is_some_and(|a| soundcraft_mix::streamed(a).is_some())
                    || m.2.iter().any(|(key, _)| e.session().pool.get(*key).is_some_and(|a| soundcraft_mix::streamed(a).is_some())))
        }) {
            return Ok(None);
        }
        let mut job = Self {
            source: e.session_arc(),
            clipboard: e.clipboard.clone(),
            path: e.path.clone(),
            serial: e.session_serial(),
            revision: e.paste_revision(),
            command: command.to_owned(),
            params: params.clone(),
            checked: PasteChecks::new(),
        };
        let (tx, rx) = PendingPasteReceiver::channel();
        let stop = rx.cancelled.clone();
        std::thread::Builder::new()
            .spawn(move || {
                let cancelled = || stop.load(std::sync::atomic::Ordering::Relaxed);
                for (id, copy) in cb.retained_audio {
                    if cancelled() {
                        return;
                    }
                    let proof = CheckedRecording::prepare(&job.source, id, copy, job.clipboard.audio_detached, &cancelled);
                    job.checked.insert(id, proof);
                }
                let _ = tx.send(job);
            })
            .map_err(|err| err.to_string())?;
        Ok(Some(rx))
    }

    /// Only a fully specified placement is independent of the current selection.
    /// Compare borrowed document data on revision mismatch, never decode media.
    fn selection_change_is_safe(&self, current: &Session) -> bool {
        let p = &self.params;
        if !p["tracks"].is_array() && p["track"].is_null() {
            return false;
        }
        let explicit = match self.command.as_str() {
            "edit.paste" | "edit.paste_merge_midi" => !p["at"].is_null(),
            "edit.paste_repeat_to_fill" => !p["start"].is_null() && (!p["end"].is_null() || !p["length"].is_null()),
            _ => false,
        };
        let (old, new) = (&self.source.edit, &current.edit);
        explicit
            && (old.selection != new.selection
                || old.timeline_selection != new.timeline_selection
                || old.selected_tracks != new.selected_tracks
                || old.selected_clips != new.selected_clips
                || old.selected_sources != new.selected_sources)
            && crate::dirty::same_except_navigation(&self.source, current)
    }

    pub fn install(self, e: &mut Engine) -> Result<Value> {
        if e.transport.recording
            || crate::file_access::current().is_some()
            || e.session_serial() != self.serial
            || e.path != self.path
            || e.clipboard != self.clipboard
            || (e.paste_revision() != self.revision && !self.selection_change_is_safe(e.session()))
            // View changes copy the session without changing its revision.
            // Check the audio handles themselves, independent of zoom/scroll.
            || self.checked.keys().any(|id| {
                let aliases = self.clipboard.retained_audio[id].2.iter().map(|(key, _)| key);
                std::iter::once(id).chain(aliases).any(|key| {
                    match (self.source.pool.get(*key), e.session().pool.get(*key)) {
                        (None, None) => false,
                        (Some(a), Some(b)) => !std::sync::Arc::ptr_eq(a, b),
                        _ => true,
                    }
                })
            })
        {
            return Err(bad("edit.paste", "Session or clipboard changed. Paste again."));
        }
        e.paste_checks = Some(self.checked);
        let result = e.execute(&self.command, &self.params);
        e.paste_checks = None;
        result
    }
}
pub(super) fn adopt_clipboard(e: &mut Engine, cb: &mut crate::Clipboard) -> Result<()> {
    // Preflight the entire selection before registering even the first source.
    let rate = e.session().sample_rate.hz();
    let mut checked = std::collections::BTreeSet::new();
    for clip in cb.tracks.iter().flatten() {
        let Some(source) = clip.source() else { continue };
        if !checked.insert(source) {
            continue;
        }
        if let Some(media) = cb.retained_audio.get_mut(&source) {
            if let Some(checked) = e.paste_checks.as_mut() {
                let proof = checked.remove(&source).ok_or_else(|| bad("edit.paste", "Missing verified source"))??;
                // A changed stamp can invalidate the worker's result while it waits
                // in the queue. An unchanged stamp alone never proves equality.
                if stream_stamp(&proof.media.1) != proof.stamp {
                    return Err(bad("edit.paste", "Recording changed while pasting. Copy again."));
                }
                *media = proof.media;
                if let Some(snapshot) = proof.snapshot {
                    media.1 = snapshot;
                }
            } else {
                resolve_audio(e.session(), source, media, cb.audio_detached, &|| false)?;
            }
        } else if cb.audio_detached
            || crate::file_access::current()
                .is_some_and(|roots| !roots.is_local() || e.session().source(source).is_none() || e.session().pool.get(source).is_some())
        {
            return Err(bad("edit.paste", "Missing clipboard audio"));
        }
        if let Some(media) = clip.source().and_then(|id| cb.retained_audio.get(&id))
            && media.1.buffer.sample_rate != rate
        {
            return Err(bad("edit.paste", "Clipboard audio uses a different sample rate. Convert it before pasting."));
        }
    }
    let mut remap = std::collections::BTreeMap::new();
    for (old, media) in std::mem::take(&mut cb.retained_audio) {
        if !checked.contains(&old) {
            continue;
        }
        let same = |id| e.session().pool.get(id).is_some_and(|audio| std::sync::Arc::ptr_eq(audio, &media.1));
        let found = if same(old) { Some(old) } else { e.session().sources.iter().map(|s| s.id).find(|id| same(*id)) };
        let id = if let Some(found) = found {
            found
        } else {
            let s = e.session_mut();
            let id = crate::io::adopt_wave_audio(s, &media.0, std::sync::Arc::clone(&media.1));
            s.edit.values.insert(format!("wave_private.{}", id.0), 1.);
            id
        };
        // Keep the proof established during comparison, never a later file stamp.
        if let Some(entry) = e.clipboard.retained_audio.get_mut(&old) {
            if !media.5.as_ref().is_some_and(|p| std::ptr::eq(p.snapshot.as_ptr(), std::sync::Arc::as_ptr(&media.1))) {
                entry.remember(id, &media.1);
            }
            entry.5 = media.5.clone();
        }
        remap.insert(old, id);
        cb.retained_audio.insert(id, media);
    }
    for c in cb.tracks.iter_mut().flatten() {
        if let ClipContent::Audio { source, .. } = &mut c.content
            && let Some(id) = remap.get(source)
        {
            *source = *id;
        }
    }
    Ok(())
}

pub(crate) fn collect_private(e: &mut Engine) {
    let ids: Vec<_> =
        e.session().edit.values.keys().filter_map(|k| k.strip_prefix("wave_private.")?.parse().ok().map(soundcraft_model::SourceId)).collect();
    for id in ids {
        retire_private(e, Some(id));
    }
}

// A reopened recording can have a new decoder for the same open file.
// Keep edit completion free of full stream decodes. Paste still verifies
// the samples on its worker before using any detached recording.
pub(crate) fn same_recording(a: &soundcraft_model::SourceAudio, b: &soundcraft_model::SourceAudio) -> bool {
    if dimensions(a) != dimensions(b) {
        return false;
    }
    match (soundcraft_mix::streamed(a), soundcraft_mix::streamed(b)) {
        (None, None) => a.buffer.channels == b.buffer.channels,
        #[cfg(any(unix, windows))]
        (Some(a), Some(b)) => crate::io::same_backing_file(&a, &b),
        _ => false,
    }
}

fn unplaced_private(s: &Session, id: soundcraft_model::SourceId) -> bool {
    s.edit.values.contains_key(&format!("wave_private.{}", id.0))
        && s.clips_using(id).next().is_none()
        && !s.room_tone.is_some_and(|r| r.source == id)
        && !s.edit.values.iter().any(|(k, v)| {
            *v == id.0 as f64
                && k.starts_with("elastic.")
                && k.ends_with(".src")
                && k.strip_prefix("elastic.")
                    .and_then(|k| k.strip_suffix(".src"))
                    .and_then(|key| key.parse().ok())
                    .is_none_or(|key| s.all_clips().any(|clip| clip.id == ClipId(key)))
        })
}

fn clipboard_owns(e: &Engine, id: soundcraft_model::SourceId) -> bool {
    let cb = &e.clipboard;
    if !cb.audio_detached && !cb.retained_audio.contains_key(&id) && cb.tracks.iter().flatten().any(|c| c.source() == Some(id)) {
        return true;
    }
    (cb.audio_detached || cb.cut_from.is_some())
        && cb.retained_audio.iter().any(|(key, media)| {
            let used = *key == id || media.2.iter().any(|(n, _)| *n == id);
            used && e.session().pool.get(id).is_some_and(|a| media.knows(a) || (cb.audio_detached && same_recording(&media.1, a)))
        })
}

fn forget_private(s: &mut Session, id: soundcraft_model::SourceId) {
    s.edit.values.remove(&format!("wave_private.{}", id.0));
    s.edit.selected_sources.retain(|f| *f != id);
    s.sources.retain(|f| f.id != id);
    s.pool.remove(id);
}

fn retire_private(e: &mut Engine, old: Option<soundcraft_model::SourceId>) {
    if let Some(id) = old
        && unplaced_private(e.session(), id)
        && !clipboard_owns(e, id)
    {
        forget_private(e.session_mut(), id);
    }
}

pub(super) fn remember_cut_media(e: &mut Engine) {
    let s = e.session();
    let pending = e
        .clipboard
        .retained_audio
        .iter()
        .filter_map(|(&id, media)| {
            let a = s.pool.get(id)?;
            (media.knows(a) && s.source(id)?.unsaved && unplaced_private(s, id)).then(|| (id, std::sync::Arc::downgrade(a)))
        })
        .collect::<Vec<_>>();
    e.cut_media.retain(|(_, a)| a.strong_count() > 0);
    for (id, a) in pending {
        if !e.cut_media.iter().any(|(key, old)| id == *key && a.ptr_eq(old)) {
            e.cut_media.push((id, a));
        }
    }
}

/// A plain Copy cannot dirty the document. Omit only unsaved private
/// media released by a previous Cut, and only from the copy being written.
pub(crate) fn session_for_save(e: &Engine) -> std::sync::Arc<Session> {
    let mut saved = e.session_arc();
    for (id, weak) in &e.cut_media {
        if saved.source(*id).is_some_and(|s| s.unsaved)
            && saved.pool.get(*id).is_some_and(|a| std::ptr::eq(weak.as_ptr(), std::sync::Arc::as_ptr(a)))
            && unplaced_private(&saved, *id)
            && !clipboard_owns(e, *id)
        {
            forget_private(std::sync::Arc::make_mut(&mut saved), *id);
        }
    }
    saved
}
#[cfg(test)]
mod tests {
    use super::*;
    use soundcraft_model::{ChannelFormat, Clip, TrackKind};
    #[test]
    fn replacing_an_unsaved_cut_omits_only_the_released_take_on_save() {
        let (mut e, id, _) = fixture();
        let track = e.session().find_clip(id).unwrap().0;
        e.execute(EDIT, &json!({"clip":id.0,"operation":"reverse","start":1,"end":3})).unwrap();
        let src = e.session().find_clip(id).unwrap().1.source().unwrap();
        e.execute("edit.cut", &json!({"tracks":[track.0],"start":100,"end":104})).unwrap();
        assert!(session_for_save(&e).source(src).is_some());
        let before = e.session_arc();
        e.execute("edit.copy", &json!({"tracks":[track.0],"start":200,"end":204})).unwrap();
        assert!(std::sync::Arc::ptr_eq(&before, &e.session_arc()));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Copy.scraft");
        crate::io::save_session(&mut e, path.to_str().unwrap()).unwrap();
        let mut reopened = Engine::default();
        crate::io::open_session(&mut reopened, &path).unwrap();
        assert!(reopened.session().source(src).is_none());
        assert!(e.undo());
        assert_eq!(samples(e.session(), id).unwrap()[0], vec![0.1, 0.3, 0.2, 0.4]);
    }
    #[test]
    #[cfg(any(unix, windows))]
    fn dropping_the_paste_receiver_interrupts_comparison() {
        let (e, id, _) = fixture();
        let src = e.session().find_clip(id).unwrap().1.source().unwrap();
        let audio = e.session().pool.get(src).unwrap();
        let (_tx, rx) = PendingPasteReceiver::channel();
        let stop = rx.cancelled.clone();
        let cancelled = || stop.load(std::sync::atomic::Ordering::Relaxed);
        assert!(digest_until(audio, Some(audio), &cancelled).is_some());
        drop(rx);
        assert!(digest_until(audio, Some(audio), &cancelled).is_none());
    }
    #[test]
    fn gain_render_keeps_its_original_even_after_a_sibling_is_deleted() {
        let (mut e, id, _) = fixture();
        let track = e.session().find_clip(id).unwrap().0;
        e.execute("track.elastic", &json!({"track":track.0,"algorithm":"polyphonic"})).unwrap();
        e.execute(EDIT, &json!({"clip":id.0,"operation":"reverse","start":1,"end":3})).unwrap();
        let src = e.session().find_clip(id).unwrap().1.source().unwrap();
        let p = json!({"clips":[id.0],"ratio":2.});
        e.execute("clip.elastic_properties", &p).unwrap();
        let stale = format!("elastic.{}.src", e.session().next_id + 100);
        assert_ne!(e.session().find_clip(id).unwrap().1.source(), Some(src));
        e.session_mut().edit.values.insert(stale, src.0 as f64);
        e.execute("clip.gain_render", &p).unwrap();
        assert!(!e.session().edit.values.contains_key(&format!("wave_private.{}", src.0)));
        collect_private(&mut e);
        assert!(e.session().source(src).is_some());
        assert!(e.session().pool.get(src).is_some());
    }
    #[test]
    fn sample_edit_retires_an_unshared_warp_input_and_undo_restores_it() {
        let (mut e, id, _) = fixture();
        let track = e.session().find_clip(id).unwrap().0;
        e.execute("track.elastic", &json!({"track":track.0,"algorithm":"polyphonic"})).unwrap();
        let reverse = json!({"clip":id.0,"operation":"reverse","start":1,"end":3});
        e.execute(EDIT, &reverse).unwrap();
        let input = e.session().find_clip(id).unwrap().1.source().unwrap();
        e.execute("clip.elastic_properties", &json!({"clips":[id.0],"ratio":2.})).unwrap();
        let render = e.session().find_clip(id).unwrap().1.source().unwrap();
        assert_ne!(input, render);
        e.execute(EDIT, &reverse).unwrap();
        for src in [input, render] {
            assert!(e.session().source(src).is_none());
            assert!(e.session().pool.get(src).is_none());
        }
        assert!(e.undo());
        e.execute("clip.remove_warp", &json!({"clips":[id.0]})).unwrap();
        assert_eq!(e.session().find_clip(id).unwrap().1.source(), Some(input));
    }
    #[test]
    fn copying_after_cut_preserves_saved_unplaced_audio() {
        let (mut e, id, _) = fixture();
        let track = e.session().find_clip(id).unwrap().0;
        e.execute(EDIT, &json!({"clip":id.0,"operation":"reverse","start":1,"end":3})).unwrap();
        let src = e.session().find_clip(id).unwrap().1.source().unwrap();
        e.execute("edit.cut", &json!({"tracks":[track.0],"start":100,"end":104})).unwrap();
        assert!(e.session().clips_using(src).next().is_none());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Copy.scraft");
        crate::io::save_session(&mut e, path.to_str().unwrap()).unwrap();
        let audio = e.session().pool.get(src).unwrap().clone();
        e.execute("edit.copy", &json!({"tracks":[track.0],"start":200,"end":204})).unwrap();
        assert!(!e.is_dirty());
        assert!(std::sync::Arc::ptr_eq(&audio, e.session().pool.get(src).unwrap()));
        crate::io::save_session(&mut e, path.to_str().unwrap()).unwrap();
        let mut reopened = Engine::default();
        crate::io::open_session(&mut reopened, &path).unwrap();
        assert!(reopened.session().source(src).is_some());
        assert_eq!(audio.buffer.channels, reopened.session().pool.get(src).unwrap().buffer.channels);
    }
    fn fixture() -> (Engine, ClipId, ClipId) {
        let mut s = Session::default();
        let rate = s.sample_rate.hz();
        let source = crate::io::add_source(
            &mut s,
            "pair",
            AudioBuffer { sample_rate: rate, channels: vec![vec![0.9, 0.1, 0.2, 0.3, 0.4]; 2] },
            None,
            FileFormat::Wav,
        );
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let (a, b) = (s.new_clip_id(), s.new_clip_id());
        crate::edit::place_clip(&mut s, t, Clip::audio(a, "first", source, 1, 100, 4));
        crate::edit::place_clip(&mut s, t, Clip::audio(b, "other", source, 1, 200, 4));
        (Engine::new(s), a, b)
    }
    #[test]
    fn waveform_unused_lanes_do_not_transfer_audio_between_documents() {
        let (mut e, id, _) = fixture();
        let c = e.session().find_clip(id).unwrap().1.clone();
        e.clipboard.tracks = vec![vec![], vec![c]];
        let original = e.session_arc();
        carry_clipboard(&mut e, &original);
        assert!(!e.clipboard.retained_audio.is_empty());
        e.replace_session(Session::default());
        let next = e.session().next_id;
        assert!(super::super::edit::clipboard_for_paste(&mut e, 1).is_ok());
        assert_eq!(e.clipboard.tracks.len(), 2);
        assert!(super::super::edit::clipboard_for_paste(&mut e, 2).is_err());
        assert_eq!(e.session().next_id, next);
        let target = e.session_mut().add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Stereo, None);
        let second = e.session_mut().add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Stereo, None);
        e.clipboard.tracks[1][0].start = 100;
        e.execute("edit.paste_repeat_to_fill", &json!({"tracks":[target.0,second.0],"start":0,"end":1})).unwrap();
        assert!(e.session().sources.is_empty());
        let source = original.find_clip(id).unwrap().1.source().unwrap();
        let mut unrelated = Session::default();
        let mut wrong = original.pool.get(source).unwrap().buffer.clone();
        wrong.channels[0][0] += 1.;
        assert_eq!(crate::io::add_source(&mut unrelated, "other", wrong, None, FileFormat::Wav), source);
        e.replace_session(unrelated);
        assert!(super::super::edit::clipboard_for_paste(&mut e, 2).is_err());
        e.replace_session((*original).clone());
        let next = e.session().next_id;
        let cb = super::super::edit::clipboard_for_paste(&mut e, 2).unwrap();
        assert_eq!(cb.tracks[1][0].source(), Some(source));
        assert_eq!(e.session().next_id, next);
        assert!(std::sync::Arc::ptr_eq(e.session().pool.get(source).unwrap(), original.pool.get(source).unwrap()));
    }
    #[test]
    fn waveform_authorized_private_copy_outlives_the_last_edit() {
        let (mut e, id, _) = fixture();
        let t = e.session().find_clip(id).unwrap().0;
        let edit = json!({"clip":id.0,"operation":"reverse","start":1,"end":3});
        e.execute(EDIT, &edit).unwrap();
        let roots = crate::file_access::AutomationRoots::none();
        crate::file_access::confine(Some(&roots), || {
            e.execute("edit.copy", &json!({"tracks":[t.0],"start":100,"end":104})).unwrap();
            e.execute(EDIT, &edit).unwrap();
            e.execute("edit.paste", &json!({"tracks":[t.0],"at":300})).unwrap();
        });
        let pasted = e.session().track(t).unwrap().clips().iter().find(|c| c.start == 300).unwrap();
        assert_eq!(samples(e.session(), pasted.id).unwrap()[0], vec![0.1, 0.3, 0.2, 0.4]);
    }
    #[test]
    fn waveform_clipboard_survives_history_swaps() {
        let (mut e, id, _) = fixture();
        let p = json!({"clip":id.0,"start":1,"end":3,"operation":"reverse"});
        e.execute(EDIT, &p).unwrap();
        e.execute(EDIT, &p).unwrap();
        assert!(e.undo());
        let c = e.session().find_clip(id).unwrap().1.clone();
        let source = match c.content {
            ClipContent::Audio { source, .. } => Some(source),
            _ => None,
        }
        .unwrap();
        e.clipboard.tracks = vec![vec![c]];
        assert!(e.redo());
        assert!(e.session().source(source).is_none());
        assert!(e.clipboard.retained_audio.contains_key(&source));
        assert!(e.undo());
        assert!(e.undo());
        assert!(!e.is_dirty());
        let next = e.session().next_id;
        assert!(e.session().pool.get(source).is_none());
        assert!(next <= source.0);
        let mut cb = e.clipboard.clone();
        adopt_clipboard(&mut e, &mut cb).unwrap();
        assert!(e.session().pool.get(source).is_some());
        e.clipboard = crate::Clipboard::default();
        collect_private(&mut e);
        assert!(e.session().pool.get(source).is_none());
    }
    #[test]
    fn waveform_dry_repair_requires_frequency_extent_across_the_selection() {
        let (mut e, id, _) = fixture();
        let mut p = json!({"clip":id.0,"start":0,"end":3,"operation":"repair","strength":0,"points":[[0,100],[1,100],[2,100]]});
        assert!(monitor(e.session(), &p, "after").is_err());
        assert!(e.execute(EDIT, &p).is_err());
        p["additional"] = json!([[[0, 300], [2, 300], [3, 300]]]);
        assert!(monitor(e.session(), &p, "difference").is_err());
        assert!(e.execute(EDIT, &p).is_err());
        p["additional"] = json!([[[0, 300], [2, 900], [3, 300]]]);
        monitor(e.session(), &p, "after").unwrap();
        assert_eq!(e.execute(EDIT, &p).unwrap()["unchanged"], true);
    }
    #[test]
    fn waveform_dry_repair_needs_no_context_or_document_change() {
        let (mut e, id, _) = fixture();
        let before = e.session_arc();
        let rev = e.revision;
        for strength in [0., 1e-50, -1e-50, 1.000000001] {
            let result = e.execute(EDIT, &json!({"clip":id.0,"start":0,"end":3,"operation":"repair","low_hz":20,"high_hz":2000,"strength":strength}));
            if (0.0..=1.0).contains(&strength) {
                assert_eq!(result.unwrap()["unchanged"], true);
            } else {
                assert!(result.is_err());
            }
        }
        assert!(e.execute(EDIT, &json!({"clip":id.0,"start":2,"end":2,"operation":"trim"})).is_err());
        assert_eq!(rev, e.revision);
        assert!(std::sync::Arc::ptr_eq(&before, &e.session_arc()));
    }
    #[test]
    fn waveform_private_sources_and_warp_keys_follow_commit() {
        let (mut e, id, _) = fixture();
        let k = format!("elastic.{}.src", id.0);
        e.session_mut().edit.values.insert(k.clone(), 1.);
        let count = e.session().sources.len();
        for _ in 0..4 {
            e.execute(EDIT, &json!({"clip":id.0,"start":1,"end":3,"operation":"reverse"})).unwrap();
            assert_eq!(e.session().sources.len(), count + 1);
            assert!(!e.session().edit.values.contains_key(&k));
        }
        assert!(e.undo());
        assert_eq!(samples(e.session(), id).unwrap()[0][1], 0.3);
    }
    #[test]
    fn waveform_edits_keep_shared_audio_and_undo() {
        let (mut e, a, b) = fixture();
        let before = samples(e.session(), a).unwrap();
        e.execute(EDIT, &json!({"clip":a.0,"start":1,"end":3,"operation":"reverse"})).unwrap();
        assert_eq!(samples(e.session(), a).unwrap(), vec![vec![0.1, 0.3, 0.2, 0.4]; 2]);
        assert_eq!(samples(e.session(), b).unwrap(), before);
        assert!(e.undo());
        assert_eq!(samples(e.session(), a).unwrap(), before);
        assert!(e.redo());
        e.execute(EDIT, &json!({"clip":a.0,"start":1,"end":3,"operation":"trim"})).unwrap();
        assert_eq!(samples(e.session(), a).unwrap(), vec![vec![0.3, 0.2]; 2]);
    }
    #[test]
    fn waveform_level_edits_respect_the_interval_on_both_channels() {
        let (mut e, a, _) = fixture();
        for (op, expected) in [
            ("silence", [0.1, 0.0, 0.0, 0.0]),
            ("fade_in", [0.1, 0.0, 0.15, 0.4]),
            ("fade_out", [0.1, 0.2, 0.15, 0.0]),
            ("gain", [0.1, 0.1, 0.15, 0.2]),
        ] {
            e.execute(EDIT, &json!({"clip":a.0,"start":1,"end":4,"operation":op,"db":-6.0206})).unwrap();
            let edited = samples(e.session(), a).unwrap();
            assert_eq!(edited.len(), 2);
            for channel in edited {
                for (value, target) in channel.iter().zip(expected) {
                    assert!((value - target).abs() < 1e-5, "{op}");
                }
            }
            assert!(e.undo());
        }
    }

    #[test]
    fn monitor_and_channel_edits_do_not_leak() {
        let (mut e, id, _) = fixture();
        let p = json!({"clip":id.0,"start":1,"end":3,"operation":"silence","channel":"right"});
        let before = samples(e.session(), id).unwrap();
        let (out, r) = monitor(e.session(), &p, "difference").unwrap();
        let clip = out.tracks.iter().flat_map(|t| t.clips()).next().unwrap();
        assert_eq!(samples(&out, clip.id).unwrap(), vec![vec![0.2, 0.3]]);
        assert_eq!(r.start, 101);
        assert!(!e.can_undo());
        e.execute(EDIT, &p).unwrap();
        let result = samples(e.session(), id).unwrap();
        assert_eq!(result[0], before[0]);
        assert_eq!(result[1], vec![0.1, 0.0, 0.0, 0.4]);
    }

    #[test]
    fn invalid_waveform_edits_are_atomic() {
        let (mut e, a, _) = fixture();
        for params in [
            json!({"end":3,"operation":"repair","points":[[2,300]],"brush_hz":100,"brush_ms":20}),
            json!({"end":3,"operation":"band","points":[[0,100],[2,200],[5,100]],"db":-6}),
            json!({"end":3,"operation":"band","points":[[0,100]],"db":-6}),
            json!({"end":5,"operation":"silence"}),
            json!({"end":2,"operation":"band","low_hz":8,"high_hz":4,"db":-6}),
            json!({"end":3,"operation":"gain","db":99}),
        ] {
            let mut p = params;
            p["clip"] = json!(a.0);
            p["start"] = json!(0);
            assert!(e.execute(EDIT, &p).is_err());
        }
        e.session_mut().find_clip_mut(a).unwrap().edit_locked = true;
        assert!(e.execute(EDIT, &json!({"clip":a.0,"start":0,"end":1,"operation":"silence"})).is_err());
        assert!(!e.can_undo());
    }
}
