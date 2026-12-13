//! AAF boundary: the reusable interchange crate constructs the source document, then this module
//! verifies and decodes media and maps new tracks into the destination as one undoable edit.
#[cfg(not(target_arch = "wasm32"))]
mod embedded;
use crate::{EngineError, Result};
use serde_json::{Value, json};
use soundcraft_interchange::{Imported, Plan, build_session};
use soundcraft_model::{ClipContent, ClipId, Session, SourceAudio, SourceId, TrackId};
use soundcraft_time::MAX_POSITION;
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::Arc,
};

fn bad(message: impl Into<String>) -> EngineError {
    EngineError::Io(message.into())
}

pub fn preview(path: &str, media_dir: &str, composition: Option<&str>) -> Result<Value> {
    #[cfg(not(target_arch = "wasm32"))]
    let chosen = match embedded::analyze(path, media_dir, composition)? {
        embedded::Analysis::Embedded(preview) => return Ok(preview),
        embedded::Analysis::External(chosen) => chosen,
    };
    #[cfg(not(target_arch = "wasm32"))]
    let composition = chosen.as_deref().or(composition);
    let plan = crate::io::read_aaf_plan(path, media_dir, composition)?;
    let parsed: Plan = serde_json::from_value(plan.clone()).map_err(|e| bad(e.to_string()))?;
    let built = build_session(parsed).map_err(|e| bad(e.to_string()))?;
    let s = built.session;
    let tracks: Vec<_> = s
        .tracks
        .iter()
        .enumerate()
        .map(|(index, t)| json!({"index": index, "name": t.name, "channels": t.channels(), "clips": t.clips().len()}))
        .collect();
    Ok(json!({"plan": plan, "name": s.name, "sample_rate": s.sample_rate.hz(), "frame_rate": s.frame_rate.label(),
        "timecode_start": s.timecode_start, "start_timecode": s.format_position(0, soundcraft_time::TimeFormat::Timecode),
        "sources": s.sources.len(), "tracks": tracks, "warnings": built.report.warnings}))
}

/// Reads the decoded audio of an incoming session's sources into its pool. An import builds and
/// checks its tracks first and runs this only after the destination's checks pass.
pub(crate) type Decode = Box<dyn FnOnce(&mut Session) -> Result<()>>;

/// No destination mutation until all options, times and decoded source files have been checked.
/// External WAV sources are confined to the supplied media folder. Embedded sources are
/// read from the original AAF after checking its preview token and automation roots.
/// Source audio is read only after the destination's sample rate and the mapped clip positions
/// are checked, so an import refused for either reads no media.
pub fn import_into(destination: &Session, params: &Value) -> Result<(Session, Value)> {
    let plan_value = params.get("plan").ok_or_else(|| bad("`plan` from file.preview_aaf is required"))?;
    let media = params.get("media").and_then(Value::as_str).unwrap_or("copy");
    if media != "copy" {
        return Err(bad("only copy is supported; external linking is not preserved by Save Session"));
    }
    let mapping = params.get("mapping").and_then(Value::as_str).unwrap_or("absolute");
    if !matches!(mapping, "absolute" | "relative") {
        return Err(bad("mapping must be absolute or relative"));
    }
    let offset = match params.get("offset_samples") {
        None => 0,
        Some(v) => v.as_i64().filter(|n| n.abs_diff(0) <= MAX_POSITION as u64).ok_or_else(|| bad("invalid track offset in samples"))?,
    };
    #[cfg(not(target_arch = "wasm32"))]
    let (built, decode) =
        if let Some(token) = plan_value.get("embedded_aaf") { embedded::import(token, params)? } else { external(plan_value, params)? };
    #[cfg(target_arch = "wasm32")]
    let (built, decode) = external(plan_value, params)?;
    finish(destination, mapping, offset, media, false, built, decode)
}

/// Checks the built tracks against the destination, maps their positions, then reads their audio
/// with `decode` and merges them into a copy of the destination. With `references` the sources
/// keep their external file paths and Save leaves the link instead of copying media into the
/// session folder; without it, the decoded audio becomes part of the session document.
pub(crate) fn finish(
    destination: &Session,
    mapping: &str,
    offset: i64,
    media: &str,
    references: bool,
    built: Imported,
    decode: Decode,
) -> Result<(Session, Value)> {
    let mut incoming = built.session;
    let empty = destination.tracks.is_empty() && destination.sources.is_empty();
    if !empty && incoming.sample_rate != destination.sample_rate {
        return Err(bad(format!(
            "sample rates differ (this session is {} Hz, the incoming file is {} Hz); sample-rate conversion is not implemented",
            destination.sample_rate.hz(),
            incoming.sample_rate.hz()
        )));
    }
    let origin = if empty { incoming.timecode_start } else { destination.timecode_start };
    let shift = if mapping == "absolute" { incoming.timecode_start.checked_sub(origin) } else { Some(0) }
        .and_then(|n| n.checked_add(offset))
        .ok_or_else(|| bad("time mapping overflow"))?;
    for t in &mut incoming.tracks {
        for c in &mut t.playlist_mut().ok_or_else(|| bad("source playlist missing"))?.clips {
            c.start = c
                .start
                .checked_add(shift)
                .filter(|n| *n >= 0 && *n <= MAX_POSITION)
                .ok_or_else(|| bad("mapped clip precedes session start or exceeds time limit; choose relative mapping or another offset"))?;
            if c.start.checked_add(c.length).is_none_or(|n| n > MAX_POSITION) {
                return Err(bad("mapped end exceeds time limit"));
            }
        }
    }
    decode(&mut incoming)?;
    let mut target = destination.clone();
    if empty {
        target.sample_rate = incoming.sample_rate;
        target.frame_rate = incoming.frame_rate;
        target.timecode_start = incoming.timecode_start;
        if target.name == "Untitled" {
            target.name = incoming.name.clone();
        }
    }
    let mut source_ids = HashMap::new();
    for mut src in incoming.sources {
        let old = src.id;
        src.id = SourceId(target.alloc());
        let audio = incoming.pool.get(old).ok_or_else(|| bad("decoded media missing"))?.clone();
        target.pool.insert(src.id, audio);
        source_ids.insert(old, src.id);
        // Without preserved references Save writes the whole decoded source into the
        // destination Audio Files folder; with them the external path stays the link.
        src.unsaved = !references;
        target.sources.push(src);
    }
    let mut track_ids = Vec::new();
    for mut track in incoming.tracks {
        track.id = TrackId(target.alloc());
        track.name = target.unique_track_name(&track.name);
        let name = track.name.clone();
        for playlist in &mut track.playlists {
            playlist.name = name.clone();
            for clip in &mut playlist.clips {
                clip.id = ClipId(target.alloc());
                if let ClipContent::Audio { source, .. } = &mut clip.content {
                    *source = *source_ids.get(source).ok_or_else(|| bad("source mapping missing"))?;
                }
            }
        }
        track_ids.push(track.id);
        target.tracks.push(track);
    }
    let first_clip = target.tracks.iter().filter(|t| track_ids.contains(&t.id)).flat_map(|t| t.clips()).map(|c| c.start).min();
    let report = json!({"first_clip_sample":first_clip,"tracks":track_ids,"sources":source_ids.len(),"warnings":built.report.warnings,"handles":built.report.handles,"mapping":mapping,"shift_samples":shift,"media":media});
    Ok((target, report))
}

fn selection(params: &Value, count: usize) -> Result<HashSet<usize>> {
    let indices = params.get("selected").and_then(Value::as_array).ok_or_else(|| bad("`selected` track indices required"))?;
    let mut selected = HashSet::new();
    for v in indices {
        let n = v.as_u64().and_then(|n| usize::try_from(n).ok()).filter(|n| *n < count).ok_or_else(|| bad("invalid source track index"))?;
        if !selected.insert(n) {
            return Err(bad("duplicate source track selection"));
        }
    }
    if selected.is_empty() {
        return Err(bad("select at least one source track"));
    }
    Ok(selected)
}

/// Builds and checks the selected tracks of an external-WAV plan and returns them with the step that
/// reads their WAVs, which [`finish`] runs after the destination's checks.
fn external(plan_value: &Value, params: &Value) -> Result<(Imported, Decode)> {
    let mut plan: Plan = serde_json::from_value(plan_value.clone()).map_err(|e| bad(e.to_string()))?;
    // The plan comes from the caller, so its media is confined again here, not only at analysis.
    let media_dir = params.get("media_dir").and_then(Value::as_str).ok_or_else(|| bad("`media_dir` used for file.preview_aaf is required"))?;
    crate::file_access::check_read(media_dir).map_err(EngineError::Io)?;
    let selected = selection(params, plan.tracks.len())?;
    let mut i = 0;
    plan.tracks.retain(|_| {
        let keep = selected.contains(&i);
        i += 1;
        keep
    });
    let used: HashSet<String> = plan.tracks.iter().flat_map(|t| t.clips.iter().map(|c| c.source.clone())).collect();
    plan.sources.retain(|s| used.contains(&s.key));
    let built = build_session(plan).map_err(|e| bad(e.to_string()))?;
    let mut total_samples = 0u64;
    for src in &built.session.sources {
        if !Path::new(&src.path).is_absolute() {
            return Err(bad("source paths must be absolute"));
        }
        total_samples = total_samples
            .checked_add(src.frames.saturating_mul(u64::from(src.channels)))
            .filter(|n| *n <= 1 << 27)
            .ok_or_else(|| bad("selected media exceeds the decoded import memory limit (512 MiB)"))?;
        crate::io::check_in_media_dir(Path::new(&src.path), Path::new(media_dir))?;
    }
    let media_dir = media_dir.to_owned();
    let decode: Decode = Box::new(move |incoming: &mut Session| {
        for src in &incoming.sources {
            // Confined again right before the read, in case the folder changed since the check above.
            crate::io::check_in_media_dir(Path::new(&src.path), Path::new(&media_dir))?;
            let bytes = crate::io::read_interchange_file(Path::new(&src.path), 512 * 1024 * 1024)?;
            let info = craft_audio::probe(&bytes, Some("wav")).map_err(|e| bad(e.to_string()))?;
            if (info.sample_rate, info.channels, info.frames) != (src.sample_rate, src.channels, src.frames)
                || soundcraft_model::FileFormat::of(&info) != soundcraft_model::FileFormat::Wav
            {
                return Err(bad(format!("media changed since analysis: {}", src.path)));
            }
            let (_, buffer) = craft_audio::decode(&bytes, Some("wav")).map_err(|e| bad(e.to_string()))?;
            incoming.pool.insert(src.id, Arc::new(SourceAudio::new(buffer)));
        }
        Ok(())
    });
    Ok((built, decode))
}
