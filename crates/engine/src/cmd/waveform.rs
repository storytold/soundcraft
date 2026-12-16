//! Edits in clip-relative samples before mixer processing. The clip keeps its id,
//! gain envelope and fades. A sample edit creates private media for this clip.
use super::{CommandSpec, bad, clip_id, has_selection};
use crate::{Engine, Result, cmd};
use craft_audio::AudioBuffer;
use serde_json::{Value, json};
use soundcraft_dsp::spectral_edit::{self, Change, Shape};
use soundcraft_model::{ClipContent, ClipId, FileFormat, Session};

pub mod batch;
mod diagnostics;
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
            has_selection,
            suite::commit
        ),
        cmd!(noundo "clip.wave_analyze","Analyze audio selection",[],None,"{clip,page?,start,end,tool,...} Return processor report",has_selection,suite::analyze),
        cmd!(noundo "clip.wave_scan","Scan waveform",[],None,"{clip,page?,start?,end?}",has_selection,diagnostics::scan),
        cmd!(noundo "file.wave_batch","Batch quality and WAV export",[],None,"{clips,target_lufs,rack?,dir?} Omit dir for analysis only",has_selection,batch::batch),
        cmd!(
            "clip.wave_stems",
            "Separate into four tracks",
            [],
            None,
            "{clip,page?,start?,end?,backend?: dsp|demucs|extended,whole?,six?,gpu?}",
            has_selection,
            stems::split
        ),
        cmd!(noundo "clip.wave_copy","Copy samples",[],None,"{clip,page?,start,end}",has_selection,files::copy),
        cmd!(noundo "file.wave_save","Save selection as WAV",[],None,"{clip,page?,start,end,path} Create a new WAV only",has_selection,files::save),
        cmd!(
            "clip.waveform_edit",
            "Edit Waveform",
            [],
            None,
            "{clip, start, end, operation: gain|silence|reverse|fade_in|fade_out|trim|band|repair, db?, low_hz?, high_hz?, points?, brush_ms?, brush_hz?, strength?} — clip-relative sample range [start, end). Band and gain require db (-96..24). Band and repair use frequency limits or [sample, Hz] points. Repair strength 0..1.",
            has_selection,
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
    let data = soundcraft_mix::source_span(audio, at, n).map_err(|msg| bad(EDIT, msg))?;
    if data.len() != channels || data.iter().any(|ch| ch.len() != n || ch.iter().any(|v| !v.is_finite())) {
        return Err(bad(EDIT, "Incomplete or invalid clip audio"));
    }
    Ok(data)
}

fn selection_shape(p: &Value, range: std::ops::Range<usize>, rate: u32) -> Result<Shape> {
    let main = shape(p, range.clone(), rate)?;
    let Some(more) = p.get("additional") else { return Ok(main) };
    let paths = more.as_array().filter(|v| v.len() <= 8).ok_or_else(|| bad(EDIT, "At most eight additional selections"))?;
    let mut shapes = vec![main];
    for points in paths {
        shapes.push(shape(&json!({"points":points}), range.clone(), rate)?);
    }
    Ok(Shape::Union(shapes))
}

fn shape(p: &Value, range: std::ops::Range<usize>, rate: u32) -> Result<Shape> {
    let nyquist = rate as f32 * 0.5;
    let Some(path) = p.get("points") else {
        let (lo, hi) = (p["low_hz"].as_f64().unwrap_or(-1.0) as f32, p["high_hz"].as_f64().unwrap_or(-1.0) as f32);
        if lo < 0.0 || lo >= hi || hi > nyquist || p.get("brush_hz").is_some() || p.get("brush_ms").is_some() {
            return Err(bad(EDIT, "Invalid frequency interval"));
        }
        return Ok(Shape::Band(lo, hi));
    };
    let path = path.as_array().filter(|v| (1..=1024).contains(&v.len())).ok_or_else(|| bad(EDIT, "Supply 1 to 1024 spectral points"))?;
    let mut points = Vec::with_capacity(path.len());
    for pair in path {
        let (x, y): (usize, f32) = serde_json::from_value(pair.clone()).map_err(|_| bad(EDIT, "Expected [sample, Hz]"))?;
        if x < range.start || x > range.end || !(0.0..=nyquist).contains(&y) {
            return Err(bad(EDIT, "Point outside spectral range"));
        }
        points.push((x, y));
    }
    if p.get("brush_hz").is_some() || p.get("brush_ms").is_some() {
        let hz = p["brush_hz"].as_f64().unwrap_or_default() as f32;
        let ms = p["brush_ms"].as_f64().unwrap_or_default() as f32;
        if !(1.0..=nyquist).contains(&hz) || !(1.0..=500.0).contains(&ms) || p["operation"] != "repair" {
            return Err(bad(EDIT, "Repair brush requires positive radii in milliseconds and Hz"));
        }
        return Ok(Shape::Brush { points, hz, samples: (ms * rate as f32 / 1000.0).round() as usize });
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
    let view = files::page(s, id, files::page_number(p)?)?;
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
            apply(&mut scratch, p)?;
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
    let mut out = Session { sample_rate: s.sample_rate, ..Session::default() };
    let format = if channels.len() == 1 { ChannelFormat::Mono } else { ChannelFormat::Stereo };
    let src = crate::io::add_source(&mut out, "Preview", AudioBuffer { sample_rate: s.sample_rate.hz(), channels }, None, FileFormat::Wav);
    let track = out.add_track(TrackKind::Audio, format, None);
    let start = clip.start.saturating_add(range.start as i64);
    let len = range.len() as i64;
    let new_id = out.new_clip_id();
    crate::edit::place_clip(&mut out, track, Clip::audio(new_id, "Preview", src, 0, start, len));
    Ok((out, soundcraft_time::Range::new(start, start.saturating_add(len))))
}

fn edit(e: &mut Engine, p: &Value) -> Result<Value> {
    if e.transport.recording {
        return Err(bad(EDIT, "Stop recording first"));
    }
    let id = clip_id(p, EDIT)?;
    let page = files::page_number(p)?;
    if e.session().find_clip(id).is_some_and(|(_, c)| c.length <= files::PAGE as i64) && page == 0 {
        return apply(e, p);
    }
    let mut temporary = Engine::new(files::page(e.session(), id, page)?);
    temporary.wave_render = e.wave_render.take();
    temporary.wave_copy = e.wave_copy.clone();
    let mut local = p.clone();
    local["page"] = json!(0);
    let result = apply(&mut temporary, &local)?;
    *e.session_mut() = temporary.session().clone();
    e.wave_copy = temporary.wave_copy;
    Ok(result)
}

fn apply(e: &mut Engine, p: &Value) -> Result<Value> {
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
        let c = e.session_mut().find_clip_mut(id).ok_or_else(|| bad(EDIT, "Clip unavailable"))?;
        c.trim_end_to(end);
        c.trim_start_to(start);
        return Ok(json!({"clip":id.0,"frames":b-a}));
    }
    let rate = s.sample_rate.hz();
    let number = |key: &str| p[key].as_f64().map(|v| v as f32).filter(|v| v.is_finite()).ok_or_else(|| bad(EDIT, format!("Invalid {key}")));
    let gain = if matches!(op, "gain" | "band") {
        let db = number("db")?;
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
        let change =
            if op == "repair" { Change::Repair(if p.get("strength").is_some() { number("strength")? } else { 1.0 }) } else { Change::Gain(gain) };
        Some((area, change))
    } else {
        None
    };
    let mut channels = samples(s, id)?;
    let channel = selected_channel(p, channels.len())?;
    let name = format!("{}-edit", clip.name);
    let previous = clip.length;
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
        unmix::separate(s, p, &mut channels, range, channel)?;
    } else if op == "remix" {
        let target = p["frames"].as_u64().and_then(|v| usize::try_from(v).ok()).ok_or_else(|| bad(EDIT, "Missing remix duration"))?;
        unmix::fit(&mut channels, range, target, rate)?;
    } else if matches!(op, "duck" | "level_voice") {
        voice::process(s, id, p, &mut channels, range, channel)?;
    } else if op == "rack" {
        rack::apply(&mut channels, range, channel, rate, p)?;
    } else if matches!(op, "cut" | "delete" | "paste") {
        files::splice(e, p, op, &mut channels, range.clone())?;
    } else {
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
                "declick" => diagnostics::declick(x),
                "declip" => diagnostics::declip(x),
                "hum50" | "hum60" => {
                    if x.len() < rate as usize / 10 {
                        return Err(bad(EDIT, "Select at least 100 ms"));
                    }
                    diagnostics::dehum(x, rate, if op == "hum50" { 50.0 } else { 60.0 });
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
    let len = channels[0].len() as i64;
    if len > previous && len > room {
        return Err(bad(EDIT, "Not enough space before the next clip"));
    }
    if channels.iter().flatten().any(|x| !x.is_finite()) {
        return Err(bad(EDIT, "Non-finite audio after edit"));
    }

    let s = e.session_mut();
    let source = crate::io::add_source(s, &name, AudioBuffer { sample_rate: rate, channels }, None, FileFormat::Wav);
    let c = s.find_clip_mut(id).ok_or_else(|| bad(EDIT, "Clip unavailable"))?;
    if len < previous {
        c.trim_end_to(c.start.saturating_add(len));
    }
    c.length = len;
    c.content = ClipContent::Audio { source, offset: 0 };
    Ok(json!({"clip":id.0,"source":source.0,"frames":b-a}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use soundcraft_model::{ChannelFormat, Clip, TrackKind};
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
    fn waveform_stems_align_undo_and_reject_stale_jobs() {
        let (mut e, a, _) = fixture();
        let p = json!({"clip":a.0,"start":1,"end":4});
        let job = stems::prepare(e.session_arc(), p.clone(), || false).unwrap();
        let v = e.execute("clip.wave_stems", &p).unwrap();
        assert_eq!(v["start"], 101);
        assert_eq!(v["stems"].as_array().unwrap().len(), 4);
        assert!(job.install(&mut e).is_err());
        assert!(e.undo());
        assert_eq!(e.session().tracks.len(), 1);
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
    fn waveform_pages_preserve_the_original_until_commit() {
        let (mut e, id, _) = fixture();
        e.session_mut().find_clip_mut(id).unwrap().length = files::PAGE as i64 + 123;
        let view = files::page(e.session(), id, 1).unwrap();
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
