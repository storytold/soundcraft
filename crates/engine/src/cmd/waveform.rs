//! Edits in clip-relative samples before mixer processing. The clip keeps its id,
//! gain envelope and fades. A sample edit creates private media for this clip.
use super::{CommandSpec, always, bad, clip_id};
use crate::{Engine, Result, cmd};
use craft_audio::AudioBuffer;
use serde_json::{Value, json};
use soundcraft_dsp::spectral_edit::{self, Change, Shape};
use soundcraft_model::{ClipContent, ClipId, FileFormat, Session};

pub mod batch;
mod diagnostics;

/// Only the least-squares fit runs separately. The normal edit command still
/// validates the clip, applies the edge blend and owns undo and journaling.
pub(crate) struct HumFit {
    input: Vec<Vec<f32>>,
    output: Vec<Vec<f32>>,
}

pub struct PreparedHum {
    params: Value,
    serial: u64,
    source: std::sync::Arc<Session>,
    fit: HumFit,
}

impl PreparedHum {
    pub fn prepare(serial: u64, source: std::sync::Arc<Session>, params: Value) -> Result<Self> {
        let hz = match params["operation"].as_str() {
            Some("hum50") => 50.,
            Some("hum60") => 60.,
            _ => return Err(bad(EDIT, "Expected a hum repair")),
        };
        let data = files::interval(&source, &params)?;
        let channel = selected_channel(&params, data.channels.len())?;
        let input = data.channels;
        let mut output = input.clone();
        for (i, x) in output.iter_mut().enumerate() {
            if channel.is_none_or(|ch| ch == i) {
                diagnostics::dehum(x, data.sample_rate, hz);
            }
        }
        Ok(Self { params, serial, source, fit: HumFit { input, output } })
    }

    pub fn install(self, e: &mut Engine) -> Result<Value> {
        let id = clip_id(&self.params, EDIT)?;
        let now = e.session();
        let same = self.source.find_clip(id).zip(now.find_clip(id)).is_some_and(|((t, a), (u, b))| {
            t == u
                && a == b
                && a.source().is_some_and(|src| self.source.pool.get(src).zip(now.pool.get(src)).is_some_and(|(x, y)| std::sync::Arc::ptr_eq(x, y)))
        });
        if self.serial != e.session_serial() || self.source.sample_rate != now.sample_rate || !same {
            return Err(bad(EDIT, "Session changed during hum removal"));
        }
        e.hum_fit = Some(self.fit);
        let result = e.execute(EDIT, &self.params);
        e.hum_fit = None;
        result
    }
}

pub mod files;
mod master;
pub mod rack;
pub mod stems;
pub mod suite;
pub mod unmix;
pub mod voice;
const EDIT: &str = "clip.waveform_edit";
const MAX_SAMPLES: usize = 1 << 24;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "clip.wave_process",
            "Process audio selection",
            [],
            None,
            "{clip,page?,start,end,tool,...} Local processing on all channels",
            always,
            suite::commit
        ),
        cmd!(noundo "clip.wave_analyze","Analyze audio selection",[],None,"{clip,page?,start,end,tool,...} Return processor report",always,suite::analyze),
        cmd!(noundo "clip.wave_scan","Scan waveform",[],None,"{clip,page?,start?,end?} Positions are relative to selection start",always,diagnostics::scan),
        cmd!(noundo "file.wave_batch","Batch quality and WAV export",[],None,"{clips,target_lufs,rack?,dir?} Omit dir for analysis only",super::always,batch::batch),
        cmd!(
            "clip.wave_stems",
            "Separate into four tracks",
            [],
            None,
            "{clip,page?,start?,end?,backend?: dsp|demucs|extended,whole?,six?,gpu?}",
            always,
            stems::split
        ),
        cmd!(noundo "clip.wave_copy","Copy samples",[],None,"{clip,page?,start,end}",always,files::copy),
        cmd!(noundo "file.wave_save","Save selection as WAV",[],None,"{clip,page?,start,end,path} Create a new WAV only",always,files::save),
        cmd!(
            "clip.waveform_edit",
            "Edit Waveform",
            [],
            None,
            "{clip, page?, start, end, channel?, operation: gain|silence|reverse|fade_in|fade_out|trim|band|repair|cut|delete|paste|declick|declip|hum50|hum60|rack|duck|level_voice|extract|restore|remix, db?, rack?, dialogue?, threshold?, target?, depth?, release_ms?, reference?, amount?, frames?, low_hz?, high_hz?, points?, additional?, brush_ms?, brush_hz?, strength?} — page-relative sample range [start, end). Band and gain require db (-96..24). Band and repair use frequency limits or [sample, Hz] points. Repair strength 0..1. Hum removal requires at least 100 ms.",
            always,
            edit
        ),
    ]
}

/// Read only this clip, excluding other clips even when they overlap.
pub fn samples(s: &Session, id: ClipId) -> Result<Vec<Vec<f32>>> {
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
    let data = soundcraft_mix::source_span(audio, at, n).map_err(|msg| bad(EDIT, msg))?;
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
    monitor_inner(s, p, mode, None)
}
pub fn audition(e: &Engine, p: &Value, mode: &str) -> Result<(Session, soundcraft_time::Range)> {
    monitor_inner(e.session(), p, mode, e.wave_copy.clone())
}
fn monitor_inner(original: &Session, p: &Value, mode: &str, copy: Option<std::sync::Arc<AudioBuffer>>) -> Result<(Session, soundcraft_time::Range)> {
    let s = original;
    use soundcraft_model::{ChannelFormat, Clip, TrackKind};
    let id = clip_id(p, EDIT)?;
    if mode == "before" || (matches!(mode, "after" | "difference") && unchanged_operation(p)?) {
        let pos = |k: &str| p[k].as_u64().and_then(|n| usize::try_from(n).ok()).ok_or_else(|| bad(EDIT, "Missing selection"));
        let range = pos("start")?..pos("end")?;
        if mode != "before" && (dry_repair(p) || p["operation"] == "band") {
            selection_shape(p, range.clone(), original.sample_rate.hz())?;
        }
        let mut audio = files::interval(original, p)?;
        if let Some(ch) = selected_channel(p, audio.channels.len())? {
            audio.channels = vec![audio.channels.swap_remove(ch)];
        }
        if mode == "difference" {
            for ch in &mut audio.channels {
                ch.fill(0.);
            }
        }
        let (_, c) = original.find_clip(id).ok_or_else(|| bad(EDIT, "Missing clip"))?;
        let start = c.start.saturating_add((files::page_number(p)? * files::PAGE + range.start) as i64);
        let len = range.len() as i64;
        let format = if audio.channels.len() == 1 { ChannelFormat::Mono } else { ChannelFormat::Stereo };
        let mut out = Session { sample_rate: original.sample_rate, ..Session::default() };
        let src = crate::io::add_source(&mut out, "Preview", audio, None, FileFormat::Wav);
        let track = out.add_track(TrackKind::Audio, format, None);
        let new_id = out.new_clip_id();
        let mut preview = Clip::audio(new_id, "Preview", src, 0, start, len);
        preview.gain_db = c.gain_db;
        crate::edit::place_clip(&mut out, track, preview);
        return Ok((out, soundcraft_time::Range::new(start, start.saturating_add(len))));
    }
    let mut plain;
    let input = if mode == "solo" {
        plain = s.clone();
        super::clip::clear_warp(&mut plain, id);
        &plain
    } else {
        s
    };
    let view = files::page(input, id, files::page_number(p)?)?;
    let s = &view;
    let (_, clip) = s.find_clip(id).ok_or_else(|| bad(EDIT, "Missing clip"))?;
    let pos = |key: &str| p[key].as_u64().and_then(|v| usize::try_from(v).ok()).ok_or_else(|| bad(EDIT, "Invalid preview range"));
    let range = pos("start")?..pos("end")?;
    let mut data = samples(s, id)?;
    if range.is_empty() || range.end > data[0].len() {
        return Err(bad(EDIT, "Invalid preview range"));
    }
    let selected = selected_channel(p, data.len())?;
    match mode {
        "before" => {}
        "solo" => {
            let area = selection_shape(p, range.clone(), s.sample_rate.hz())?;
            for (index, ch) in data.iter_mut().enumerate() {
                let dry = ch[range.clone()].to_vec();
                process_area(original, (id, files::page_number(p)?, index), ch, range.clone(), &area, Change::Gain(0.))?;
                for (x, y) in ch[range.clone()].iter_mut().zip(dry) {
                    *x = y - *x;
                }
            }
        }
        "after" | "difference" => {
            if !dry_repair(p) {
                check_page_fades(original, id, files::page_number(p)?)?;
            }
            let mut scratch = Engine::new(s.clone());
            if let Some(c) = scratch.session_mut().find_clip_mut(id) {
                c.time_locked = false;
                c.edit_locked = false;
            }
            scratch.wave_copy = copy;
            apply(&mut scratch, p, original, files::page_number(p)?)?;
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
    let start = clip.start.saturating_add(range.start as i64);
    let len = range.len() as i64;
    let new_id = out.new_clip_id();
    let mut preview = Clip::audio(new_id, "Preview", src, 0, start, len);
    preview.gain_db = clip.gain_db;
    crate::edit::place_clip(&mut out, track, preview);
    Ok((out, soundcraft_time::Range::new(start, start.saturating_add(len))))
}

fn unchanged_operation(p: &Value) -> Result<bool> {
    Ok(dry_repair(p)
        || (matches!(p["operation"].as_str(), Some("gain" | "band")) && p["db"].as_f64() == Some(0.))
        || (p["operation"] == "rack"
            && rack::parse(&p["rack"])?
                .iter()
                .all(|slot| slot.bypass || (slot.id == "gain" && slot.params.get("gain").copied().unwrap_or_default() == 0.))))
}
fn dry_repair(p: &Value) -> bool {
    p["operation"] == "repair" && p["strength"].as_f64().is_some_and(|x| (0.0..=1.0).contains(&x) && x as f32 == 0.)
}
fn check_page_fades(session: &Session, id: ClipId, page: usize) -> Result<()> {
    if let Some((_, c)) = session.find_clip(id) {
        // A split creates new clip IDs, so the mixer cannot carry filter state across it.
        if c.length > files::PAGE as i64 && !session.edit.flag(&format!("clip_fx.bypass.{}", id.0)) {
            let prefix = format!("clip_fx.{}.", id.0);
            if session.edit.values.keys().filter_map(|k| k.strip_prefix(&prefix)).any(|k| k.starts_with("eq.") || k.starts_with("comp.")) {
                return Err(bad(EDIT, "Bypass or render clip EQ and compression before editing across page boundaries."));
            }
        }
        let start = page.saturating_mul(files::PAGE);
        let end = start.saturating_add(files::PAGE);
        if [start, end]
            .into_iter()
            .any(|at| at > 0 && at < c.length as usize && ((at as i64) < c.fade_in.len || (at as i64) > c.length - c.fade_out.len))
        {
            return Err(bad(EDIT, "A fade crosses a page boundary. Consolidate the clip before editing."));
        }
    }
    Ok(())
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
// Only guard fades that actually touch another clip. Shortening a clean tail
// does not disturb an existing fade-in at the other end.
fn touches_fade(s: &Session, id: ClipId, left: bool, right: bool) -> bool {
    let Some((tid, c)) = s.find_clip(id) else { return false };
    s.track(tid).is_some_and(|t| {
        t.clips().iter().any(|o| {
            let a = o.start.max(c.start);
            let b = o.end().min(c.end());
            if o.id == id || b <= a {
                return false;
            }
            (left && o.start <= c.start && (a < c.start.saturating_add(c.fade_in.len) || b > o.end().saturating_sub(o.fade_out.len)))
                || (right && o.start >= c.start && (b > c.end().saturating_sub(c.fade_out.len) || a < o.start.saturating_add(o.fade_in.len)))
        })
    })
}
fn disturbs_fade(s: &Session, id: ClipId, from: i64, end: Option<i64>, right: bool) -> bool {
    let trim = end.is_some();
    if touches_fade(s, id, trim && from > 0, right) {
        return true;
    }
    let Some((tid, c)) = s.find_clip(id) else { return false };
    if let Some(to) = end {
        let remaining = to - from;
        return (right
            && touches_fade(s, id, true, false)
            && (remaining < c.fade_in.len
                || s.track(tid).is_some_and(|t| {
                    t.clips().iter().any(|o| {
                        o.id != id
                            && o.start <= c.start
                            && o.fade_out.len > 0
                            && o.end().saturating_sub(o.fade_out.len) < c.end()
                            && o.end() > c.start.saturating_add(to)
                    })
                })))
            || (from > 0
                && touches_fade(s, id, false, true)
                && (remaining < c.fade_out.len
                    || s.track(tid).is_some_and(|t| {
                        t.clips().iter().any(|o| {
                            o.id != id && o.start >= c.start && o.start < c.start.saturating_add(from) && o.fade_in.len > 0 && o.end() > o.start
                        })
                    })));
    }
    touches_fade(s, id, true, false)
        && s.track(tid).is_some_and(|t| t.clips().iter().any(|o| o.id != id && o.start <= c.start && o.end() > c.start.saturating_add(from)))
}
fn edit(e: &mut Engine, p: &Value) -> Result<Value> {
    let clipboard = e.wave_copy.clone();
    let result = edit_inner(e, p);
    if result.is_err() {
        e.wave_copy = clipboard;
    }
    result
}
fn edit_inner(e: &mut Engine, p: &Value) -> Result<Value> {
    if e.transport.recording {
        return Err(bad(EDIT, "Stop recording first"));
    }
    let id = clip_id(p, EDIT)?;
    let page = files::page_number(p)?;
    if p["operation"] == "cut" && crate::file_access::current().is_some_and(|r| !r.is_local()) {
        return Err(bad(EDIT, "Cut waveform samples locally"));
    }
    let session = e.session();
    if unchanged_operation(p)? {
        let (_, clip) = session.find_clip(id).ok_or_else(|| bad(EDIT, "Missing clip"))?;
        if crate::edit::locked(clip) {
            return Err(bad(EDIT, "Locked clip"));
        }
        if p["start"].as_u64().is_none() || p["end"].as_u64().is_none() {
            return Err(bad(EDIT, "Missing selection"));
        }
        let audio = files::interval(session, p)?;
        selected_channel(p, audio.channels.len())?;
        let pos = |key: &str| p[key].as_u64().and_then(|v| usize::try_from(v).ok()).ok_or_else(|| bad(EDIT, "Invalid position"));
        let range = pos("start")?..pos("end")?;
        if dry_repair(p) || p["operation"] == "band" {
            selection_shape(p, range.clone(), session.sample_rate.hz())?;
        }
        return Ok(json!({"clip":id.0,"frames":range.len(),"unchanged":true}));
    }
    if e.session().find_clip(id).is_some_and(|(_, c)| c.length <= files::PAGE as i64) && page == 0 {
        return apply(e, p, &e.session_arc(), 0);
    }
    check_page_fades(session, id, page)?;
    let mut staged;
    let input = if p["operation"] == "trim" {
        staged = session.clone();
        super::clip::detach_baked_warp(&mut staged, id);
        &staged
    } else {
        session
    };
    let view = files::page(input, id, page)?;
    // Identify the newly split continuation by id before modifying the page.
    let continuation = if p["tool"] == "word_cuts" {
        view.find_clip(id).and_then(|(tid, mid)| {
            view.track(tid)?.clips().iter().find(|c| c.start == mid.end() && input.find_clip(c.id).is_none()).map(|c| (c.id, mid.end()))
        })
    } else {
        None
    };
    let mut temporary = Engine::new(view.clone());
    *temporary.session_mut() = view;
    temporary.clipboard = e.clipboard.clone();
    temporary.wave_render = e.wave_render.take();
    temporary.wave_copy = e.wave_copy.clone();
    temporary.hum_fit = e.hum_fit.take();
    let mut local = p.clone();
    local["page"] = json!(0);
    let mut result = apply(&mut temporary, &local, e.session(), page)?;
    if p["operation"] == "trim" && result["unchanged"] == true {
        result["unchanged"] = json!(false);
    }
    if result["unchanged"] == true {
        return Ok(result);
    }
    if let Some((next, end)) = continuation
        && let Some((_, mid)) = temporary.session().find_clip(id)
    {
        let new_end = mid.end();
        if new_end < end && touches_fade(temporary.session(), next, true, true) {
            return Err(bad(EDIT, "Resolve overlapping crossfade before moving the continuation"));
        }
        if new_end < end
            && let Some(tail) = temporary.session_mut().find_clip_mut(next)
        {
            tail.start = new_end;
        }
    }
    *e.session_mut() = temporary.session().clone();
    e.wave_copy = temporary.wave_copy;
    Ok(result)
}

fn apply(e: &mut Engine, p: &Value, original: &Session, page: usize) -> Result<Value> {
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
        if disturbs_fade(s, id, a, Some(b), b < clip.length) {
            return Err(bad(EDIT, "Resolve overlapping crossfade before trimming"));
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
        files::map_warp(&mut staged, id, &piece, clip.length)?;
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
    let channel = selected_channel(p, channels.len())?;
    if let Some((_, Change::Repair(0.))) = &spectral {
        return Ok(json!({"clip":id.0,"frames":b-a,"unchanged":true}));
    }
    let compare = matches!(
        op,
        "reverse"
            | "fade_in"
            | "fade_out"
            | "silence"
            | "prepared"
            | "declick"
            | "declip"
            | "rack"
            | "duck"
            | "level_voice"
            | "gain"
            | "band"
            | "hum50"
            | "hum60"
            | "repair"
            | "extract"
            | "restore"
    )
    .then(|| channels.iter().map(|c| c[range.clone()].to_vec()).collect::<Vec<_>>());
    let name = format!("{}-edit", clip.name);
    let previous = clip.length;
    let has_gain = !clip.gain_env.is_empty();
    let crossfade = disturbs_fade(s, id, a, None, true);
    let (track, _) = s.find_clip(id).ok_or_else(|| bad(EDIT, "Missing clip"))?;
    let room = s
        .track(track)
        .into_iter()
        .flat_map(|t| t.clips())
        .filter(|v| v.id != id && v.start >= clip.start)
        .map(|v| v.start.saturating_sub(clip.start))
        .min()
        .unwrap_or(i64::MAX);
    if op == "prepared" {
        suite::replace(e, &mut channels, range)?;
    } else if matches!(op, "extract" | "restore") {
        unmix::separate(original, p, &mut channels, range, channel)?;
    } else if op == "remix" {
        if channel.is_some() && channels.len() > 1 {
            return Err(bad(EDIT, "Fit duration requires both channels"));
        }
        let target = p["frames"].as_u64().and_then(|v| usize::try_from(v).ok()).ok_or_else(|| bad(EDIT, "Missing remix duration"))?;
        unmix::fit(&mut channels, range, target, rate)?;
    } else if matches!(op, "duck" | "level_voice") {
        let edges = (page > 0 || range.start > 0, original.find_clip(id).is_some_and(|(_, c)| page * files::PAGE + range.end < c.length as usize));
        voice::process(s, id, p, &mut channels, range, channel, edges)?;
    } else if op == "rack" {
        rack::apply(&mut channels, range, channel, rate, p)?;
    } else if matches!(op, "cut" | "delete" | "paste") {
        if channel.is_some() && channels.len() > 1 {
            return Err(bad(EDIT, "Splice requires both channels"));
        }
        files::splice(e, p, op, &mut channels, range.clone())?;
    } else {
        for (index, ch) in channels.iter_mut().enumerate() {
            if channel.is_some_and(|c| c != index) {
                continue;
            }
            if let Some((area, change)) = &spectral {
                process_area(original, (id, page, index), ch, range.clone(), area, *change)?;
                continue;
            }
            if matches!(op, "declick" | "declip") {
                restore_transients(original, (id, page, index), ch, range.clone(), op)?;
                continue;
            }
            let last_frame = original.find_clip(id).map_or(ch.len(), |(_, c)| c.length as usize);
            let base = page * files::PAGE;
            let x = &mut ch[range.clone()];
            match op {
                "hum50" | "hum60" => {
                    if x.len() < rate as usize / 10 {
                        return Err(bad(EDIT, "Select at least 100 ms"));
                    }
                    let dry = x.to_vec();
                    if let Some(fit) = &e.hum_fit {
                        // A streamed recording can change behind its open handle.
                        let Some(wet) = fit.output.get(index).filter(|ch| ch.len() == x.len()) else {
                            return Err(bad(EDIT, "Invalid hum repair"));
                        };
                        if fit.input.get(index) != Some(&dry) {
                            return Err(bad(EDIT, "Audio changed during hum removal"));
                        }
                        x.copy_from_slice(wet);
                    } else {
                        diagnostics::dehum(x, rate, if op == "hum50" { 50.0 } else { 60.0 });
                    }
                    blend_edges(x, &dry, base + range.start > 0, base + range.end < last_frame, rate);
                }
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
    }
    if let Some(dry) = compare
        && channels[0].len() as i64 == previous
        && channels.iter().zip(dry).all(|(c, old)| c[a as usize..b as usize] == old)
    {
        return Ok(json!({"clip":id.0,"frames":b-a,"unchanged":true}));
    }
    let len = channels[0].len() as i64;
    if len != previous && crossfade {
        return Err(bad(EDIT, "Resolve overlapping crossfade before changing duration"));
    }
    if len != previous && has_gain {
        return Err(bad(EDIT, "Consolidate clip gain before changing duration"));
    }
    if len > previous && len > room {
        return Err(bad(EDIT, "Not enough space before the next clip"));
    }
    if channels.iter().flatten().any(|x| !x.is_finite()) {
        return Err(bad(EDIT, "Non-finite audio after edit"));
    }

    let s = e.session_mut();
    let old = s.find_clip(id).and_then(|(_, c)| match c.content {
        ClipContent::Audio { source, .. } => Some(source),
        _ => None,
    });
    let source = crate::io::add_source(s, &name, AudioBuffer { sample_rate: rate, channels }, None, FileFormat::Wav);
    let c = s.find_clip_mut(id).ok_or_else(|| bad(EDIT, "Clip unavailable"))?;
    if len < previous {
        c.trim_end_to(c.start.saturating_add(len));
    }
    c.length = len;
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

fn restore_transients(
    original: &Session,
    (id, page, index): (ClipId, usize, usize),
    ch: &mut [f32],
    range: std::ops::Range<usize>,
    op: &str,
) -> Result<()> {
    let (_, clip) = original.find_clip(id).ok_or_else(|| bad(EDIT, "Missing clip"))?;
    let ClipContent::Audio { source, offset } = clip.content else { return Err(bad(EDIT, "Missing source")) };
    let media = original.pool.get(source).ok_or_else(|| bad(EDIT, "Offline audio"))?;
    let start = page * files::PAGE + range.start;
    let a = start.saturating_sub(130);
    let available = soundcraft_mix::source_frames(media).saturating_sub(offset as usize);
    let b = (start + range.len() + 130).min(clip.length as usize).min(available);
    if b < start + range.len() {
        return Err(bad(EDIT, "Missing repair samples"));
    }
    let mut data = soundcraft_mix::source_span(media, offset as usize + a, b - a).map_err(|m| bad(EDIT, m))?;
    let local =
        data.get_mut(index).filter(|v| v.len() == b - a && v.iter().all(|x| x.is_finite())).ok_or_else(|| bad(EDIT, "Missing repair context"))?;
    if op == "declick" {
        diagnostics::declick(local);
    } else {
        diagnostics::declip_range(local, start - a..start - a + range.len());
    }
    ch[range.clone()].copy_from_slice(&local[start - a..start - a + range.len()]);
    Ok(())
}
fn blend_edges(x: &mut [f32], dry: &[f32], left: bool, right: bool, rate: u32) {
    let n = x.len();
    let fade = (rate as usize / 200).min(n / 2).max(1);
    for (j, (v, old)) in x.iter_mut().zip(dry).enumerate() {
        let d = fade.min(if left { j } else { fade }).min(if right { n - 1 - j } else { fade });
        if d < fade {
            *v = *old + (*v - *old) * (d as f32 / fade as f32);
        }
    }
}

fn process_area(
    original: &Session,
    (id, page, index): (ClipId, usize, usize),
    ch: &mut [f32],
    range: std::ops::Range<usize>,
    area: &Shape,
    change: Change,
) -> Result<()> {
    let rate = original.sample_rate.hz();
    let size = spectral_edit::SIZE;
    let base = page * files::PAGE;
    let (_, full) = original.find_clip(id).ok_or_else(|| bad(EDIT, "Missing clip"))?;
    let prefix = if range.start < size { base.min(size) } else { 0 };
    let suffix = if ch.len() - range.end < size { (full.length as usize).saturating_sub(base + ch.len()).min(size) } else { 0 };
    if prefix > 0 || suffix > 0 {
        let ClipContent::Audio { source, offset } = full.content else {
            return Err(bad(EDIT, "Missing source"));
        };
        let audio = original.pool.get(source).ok_or_else(|| bad(EDIT, "Offline audio"))?;
        let start = offset as usize + base;
        let suffix = suffix.min(soundcraft_mix::source_frames(audio).saturating_sub(start.saturating_add(ch.len())));
        let mut padded = Vec::with_capacity(prefix + ch.len() + suffix);
        for (at, n) in [(start - prefix, prefix), (start + ch.len(), suffix)] {
            if at == start + ch.len() {
                padded.extend_from_slice(ch);
            }
            if n > 0 {
                if let Some(stream) = soundcraft_mix::streamed(audio) {
                    authorize_stream(&stream)?;
                }
                let data = soundcraft_mix::source_span(audio, at, n).map_err(|m| bad(EDIT, m))?;
                padded.extend_from_slice(data.get(index).filter(|v| v.len() == n).ok_or_else(|| bad(EDIT, "Incomplete repair context"))?);
            }
        }
        spectral_edit::process_padded(&mut padded, range.start + prefix..range.end + prefix, rate, area, change, prefix).map_err(|m| bad(EDIT, m))?;
        let len = ch.len();
        ch.copy_from_slice(&padded[prefix..prefix + len]);
    } else {
        spectral_edit::process(ch, range.clone(), rate, area, change).map_err(|msg| bad(EDIT, msg))?;
    }
    Ok(())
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
    fn tail_trim_cannot_cut_incoming_crossfade() {
        let (mut e, first, second) = fixture();
        let a = e.session_mut().find_clip_mut(first).unwrap();
        a.length = 6;
        a.fade_out.len = 3;
        let b = e.session_mut().find_clip_mut(second).unwrap();
        b.start = 103;
        b.fade_in.len = 3;
        let revision = e.revision;
        assert!(e.execute(EDIT, &json!({"clip":second.0,"operation":"trim","start":0,"end":2})).is_err());
        assert_eq!(e.revision, revision);
    }
    #[test]
    fn tail_trim_ignores_unfaded_overlap_and_does_not_sum_fades() {
        for length in [2, 6] {
            let (mut e, a, b) = fixture();
            e.session_mut().find_clip_mut(a).unwrap().length = length;
            let target = e.session_mut().find_clip_mut(b).unwrap();
            target.start = 101;
            target.fade_in.len = 3;
            target.fade_out.len = 1;
            e.execute(EDIT, &json!({"clip":b.0,"operation":"trim","start":0,"end":3})).unwrap();
            assert_eq!(e.session().find_clip(b).unwrap().1.fade_in.len, 3);
        }
    }
    #[test]
    fn tail_trim_preserves_an_unrelated_fade_in() {
        let (mut e, first, second) = fixture();
        let a = e.session_mut().find_clip_mut(first).unwrap();
        a.fade_out.len = 1;
        let b = e.session_mut().find_clip_mut(second).unwrap();
        b.start = 103;
        b.fade_in.len = 1;
        let trim = |a, b| json!({"clip":second.0,"operation":"trim","start":a,"end":b});
        assert!(e.execute(EDIT, &trim(1, 4)).is_err());
        e.execute(EDIT, &trim(0, 3)).unwrap();
        let (_, b) = e.session().find_clip(second).unwrap();
        assert_eq!((b.start, b.length, b.fade_in.len), (103, 3, 1));
    }
    #[test]
    fn failed_cut_preserves_sample_clipboard() {
        let (mut e, id, _) = fixture();
        let revision = e.revision;
        e.execute("clip.wave_copy", &json!({"clip":id.0,"start":1,"end":2})).unwrap();
        assert_eq!(e.revision, revision);
        let before = e.wave_copy.clone().unwrap();
        e.session_mut().find_clip_mut(id).unwrap().gain_env.push((0, 0.));
        assert!(e.execute(EDIT, &json!({"clip":id.0,"operation":"cut","start":1,"end":3})).is_err());
        assert!(std::sync::Arc::ptr_eq(&before, e.wave_copy.as_ref().unwrap()));
    }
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
    fn waveform_stale_export_cleans_staging_and_keeps_existing_files() {
        let (mut e, id, _) = fixture();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mix.wav");
        let p = json!({"clip":id.0,"start":1,"end":4});
        let job = stems::prepare(e.session_serial(), e.session_arc(), p.clone(), || false).unwrap().stage_karaoke(&path).unwrap();
        assert!(!path.exists());
        e.execute(EDIT, &json!({"clip":id.0,"operation":"reverse","start":1,"end":3})).unwrap();
        assert!(job.install_with_export(&mut e, Some(&path)).is_err());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        std::fs::write(&path, b"existing").unwrap();
        let job = stems::prepare(e.session_serial(), e.session_arc(), p.clone(), || false).unwrap();
        assert!(job.stage_karaoke(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"existing");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        let late = dir.path().join("late.wav");
        let job = stems::prepare(e.session_serial(), e.session_arc(), p, || false).unwrap().stage_karaoke(&late).unwrap();
        std::fs::write(&late, b"other").unwrap();
        let err = job.install_with_export(&mut e, Some(&late)).unwrap_err();
        assert!(err.to_string().contains(".soundcraft-"));
        assert_eq!(std::fs::read(late).unwrap(), b"other");
    }
    #[test]
    fn waveform_stems_align_undo_and_reject_stale_jobs() {
        let (mut e, a, _) = fixture();
        let p = json!({"clip":a.0,"start":1,"end":4});
        let job = stems::prepare(e.session_serial(), e.session_arc(), p.clone(), || false).unwrap();
        let v = e.execute("clip.wave_stems", &p).unwrap();
        assert_eq!(v["start"], 101);
        assert_eq!(v["stems"].as_array().unwrap().len(), 4);
        assert!(job.install(&mut e).is_err());
        assert!(e.undo());
        assert_eq!(e.session().tracks.len(), 1);
    }
    #[test]
    fn waveform_live_saturation_applies_clip_gain_after_the_rack() {
        let (mut e, id, _) = fixture();
        for db in [-12., 18.] {
            e.session_mut().find_clip_mut(id).unwrap().gain_db = db;
            let p = json!({"clip":id.0,"start":0,"end":4,"operation":"rack","rack":[{"id":"saturator"}]});
            let (mut live, range) = monitor(e.session(), &p, "before").unwrap();
            let (after, _) = monitor(e.session(), &p, "after").unwrap();
            let expected = soundcraft_mix::render_range(&after, range, 64);
            rack::live(&mut live, &json!([{"id":"invert"}])).unwrap();
            rack::live(&mut live, &p["rack"]).unwrap();
            let actual = soundcraft_mix::render_range(&live, range, 64);
            assert!(expected[0].iter().any(|v| v.abs() > 0.01));
            for (a, b) in actual.iter().flatten().zip(expected.iter().flatten()) {
                assert!((a - b).abs() < 1e-5, "live {a}, offline {b}, gain {db} dB");
            }
        }
    }
    #[test]
    fn waveform_live_inserts_follow_bypass_without_editing() {
        let (e, a, _) = fixture();
        let before = samples(e.session(), a).unwrap();
        let (mut preview, r) = monitor(e.session(), &json!({"clip":a.0,"start":0,"end":4}), "before").unwrap();
        let render = |s: &Session| soundcraft_mix::render_range(s, r, 64)[0].clone();
        let dry = render(&preview);
        assert!(dry.iter().any(|v| v.abs() > 0.01));
        rack::live(&mut preview, &json!([{"id":"invert"}])).unwrap();
        for (x, y) in render(&preview).iter().zip(&dry) {
            assert!((x + y).abs() < 1e-5);
        }
        rack::live(&mut preview, &json!([{"id":"invert","bypass":true}])).unwrap();
        assert_eq!(dry, render(&preview));
        assert_eq!(before, samples(e.session(), a).unwrap());
    }
    #[test]
    fn waveform_trim_maps_original_span_once() {
        let (mut e, id, _) = fixture();
        let s = e.session_mut();
        let c = s.find_clip_mut(id).unwrap();
        c.length = files::PAGE as i64 + 2000;
        if let ClipContent::Audio { offset, .. } = &mut c.content {
            *offset = 1000;
        }
        for (k, v) in [("src", 1.), ("off", 13.), ("len", files::PAGE as f64), ("ratio", 2.)] {
            s.edit.values.insert(format!("elastic.{}.{k}", id.0), v);
        }
        let view = files::page(s, id, 1).unwrap();
        let key = |part: &str| format!("elastic.{}.{part}", id.0);
        let base = 13. + (files::PAGE as f64 + 1000.) / 2.;
        assert_eq!(view.edit.values[&key("off")], base);
        assert_eq!(view.edit.values[&key("len")], 1000.);
        e.execute(EDIT, &json!({"clip":id.0,"operation":"trim","page":1,"start":100,"end":500})).unwrap();
        assert_eq!(e.session().edit.values[&key("off")], base + 50.);
        assert_eq!(e.session().edit.values[&key("len")], 200.);
    }
    #[test]
    fn waveform_page_allows_a_single_untouched_tail() {
        let (mut e, id, _) = fixture();
        let s = e.session_mut();
        let c = s.find_clip_mut(id).unwrap();
        c.length = files::PAGE as i64 + 1;
        if let ClipContent::Audio { offset, .. } = &mut c.content {
            *offset = 1;
        }
        for (k, v) in [("src", 1.), ("off", 0.), ("len", files::PAGE as f64 / 2. + 1.), ("ratio", 2.)] {
            s.edit.values.insert(format!("elastic.{}.{k}", id.0), v);
        }
        let view = files::page(s, id, 0).unwrap();
        let tail = view.all_clips().find(|c| c.length == 1).unwrap();
        assert_eq!(view.edit.values[&format!("elastic.{}.len", tail.id.0)], 1.);
    }
    #[test]
    fn waveform_page_keeps_bypass_and_warp() {
        let (mut e, id, _) = fixture();
        let s = e.session_mut();
        let c = s.find_clip_mut(id).unwrap();
        c.length = 2 * files::PAGE as i64;
        if let ClipContent::Audio { offset, .. } = &mut c.content {
            *offset = 0;
        }
        s.edit.set_flag(&format!("clip_fx.bypass.{}", id.0), true);
        for (k, v) in [("src", 1.), ("off", 13.), ("len", files::PAGE as f64)] {
            s.edit.values.insert(format!("elastic.{}.{k}", id.0), v);
        }
        let view = files::page(s, id, 0).unwrap();
        let right = view.tracks.iter().flat_map(|t| t.clips()).find(|c| c.length == files::PAGE as i64 && c.id != id).unwrap();
        assert!(view.edit.flag(&format!("clip_fx.bypass.{}", right.id.0)));
        assert_eq!(view.edit.values[&format!("elastic.{}.off", right.id.0)], 13. + files::PAGE as f64 / 2.);
        assert_eq!(view.edit.values[&format!("elastic.{}.len", right.id.0)], files::PAGE as f64 / 2.);
    }
    #[test]
    fn waveform_declip_skips_nonfinite_samples() {
        let mut x = [0., 0., f32::NAN, 0., 0.];
        diagnostics::declip(&mut x);
        assert!(x[2].is_nan());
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
    fn waveform_page_fallback_is_restorable_but_not_inherited_by_other_handles() {
        let (mut e, id, _) = fixture();
        let s = e.session_mut();
        let c = s.find_clip_mut(id).unwrap();
        let src = c.source().unwrap();
        c.length = 1;
        if let ClipContent::Audio { offset, .. } = &mut c.content {
            *offset = 1;
        }
        let piece = c.clone();
        for (k, v) in [("src", src.0 as f64), ("len", 4.), ("off", 0.), ("ratio", 2.)] {
            s.edit.values.insert(format!("elastic.{}.{k}", id.0), v);
        }
        files::map_warp(s, id, &piece, 8).unwrap();
        let args = json!({"clips":[id.0]});
        assert_eq!(e.execute("clip.remove_warp", &args).unwrap()["restored"], 1);
        assert!(e.undo());
        if let ClipContent::Audio { offset, .. } = &mut e.session_mut().find_clip_mut(id).unwrap().content {
            *offset = 3;
        }
        assert!(e.execute("clip.remove_warp", &args).is_err());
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
    fn waveform_clipboard_replaces_the_selection_and_undo_restores_length() {
        let (mut e, id, _) = fixture();
        let p = json!({"clip":id.0,"start":1,"end":3,"operation":"cut"});
        e.execute(EDIT, &p).unwrap();
        assert_eq!(samples(e.session(), id).unwrap()[0], vec![0.1, 0.4]);
        e.execute(EDIT, &json!({"clip":id.0,"start":1,"end":2,"operation":"paste"})).unwrap();
        assert_eq!(samples(e.session(), id).unwrap()[0], vec![0.1, 0.2, 0.3]);
        assert!(e.undo());
        assert_eq!(samples(e.session(), id).unwrap()[0].len(), 2);
    }

    #[test]
    fn waveform_ranges_are_strict_and_paste_can_be_auditioned() {
        let (mut e, id, _) = fixture();
        for invalid in [json!(-1), json!(false), json!("1"), Value::Null, json!(1.2)] {
            assert!(files::interval(e.session(), &json!({"clip":id.0,"start":invalid})).is_err());
            assert!(files::interval(e.session(), &json!({"clip":id.0,"end":invalid})).is_err());
        }
        files::copy(&mut e, &json!({"clip":id.0,"start":0,"end":2})).unwrap();
        e.session_mut().find_clip_mut(id).unwrap().edit_locked = true;
        let p = json!({"clip":id.0,"start":2,"end":4,"operation":"paste"});
        assert!(audition(&e, &p, "after").is_ok());
        assert!(e.execute(EDIT, &p).is_err());
    }
    #[test]
    fn waveform_pages_preserve_the_original_until_commit() {
        let (mut e, id, _) = fixture();
        e.session_mut().find_clip_mut(id).unwrap().length = files::PAGE as i64 + 123;
        let key = format!("clip_fx.{}.gain", id.0);
        e.session_mut().edit.values.insert(key, 3.);
        let view = files::page(e.session(), id, 1).unwrap();
        let left = view.all_clips().find(|c| c.start == 100).unwrap();
        assert_eq!(view.edit.values.get(&format!("clip_fx.{}.gain", left.id.0)), Some(&3.));
        e.session_mut().find_clip_mut(id).unwrap().fade_out.len = 500;
        assert!(e.execute(EDIT, &json!({"clip":id.0,"page":1,"start":0,"end":8,"operation":"reverse"})).unwrap_err().to_string().contains("fade"));
        let (_, part) = view.find_clip(id).unwrap();
        assert_eq!(part.length, 123);
        assert_eq!(part.start, files::PAGE as i64 + 100);
        assert_eq!(e.session().find_clip(id).unwrap().1.length, files::PAGE as i64 + 123);
        assert!(files::page(e.session(), id, 2).is_err());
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
