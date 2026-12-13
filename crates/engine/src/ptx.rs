//! `.ptx` boundary: the reusable interchange crate decodes the session structure, while this
//! module confines the media search to user-chosen folders. The import merges the decoded
//! tracks, clips and sources into the destination through the shared AAF merge step, keeping
//! the original media files as external references; the constant session tempo lands on an
//! empty destination. Every skip is reported honestly.
use crate::{EngineError, Result};
use serde_json::{Value, json};
#[cfg(not(target_arch = "wasm32"))]
use soundcraft_interchange::ptx::{PtxOptions, read_ptx};
use soundcraft_model::Session;
#[cfg(not(target_arch = "wasm32"))]
use std::{path::Path, sync::Arc};

fn bad(message: impl Into<String>) -> EngineError {
    EngineError::Io(message.into())
}

/// Read-only analysis: media inventory, dominant sample rate, constant tempo and version, with
/// every skip reported as a warning. Nothing here mutates the session.
pub fn preview(path: &str, media_dir: Option<&str>) -> Result<Value> {
    analyze(path, media_dir)
}

#[cfg(target_arch = "wasm32")]
fn analyze(_: &str, _: Option<&str>) -> Result<Value> {
    Err(bad(".ptx import needs the desktop app: its media files are read from a local folder"))
}

#[cfg(not(target_arch = "wasm32"))]
fn analyze(path: &str, media_dir: Option<&str>) -> Result<Value> {
    let (bytes, stem, session) = crate::io::open_ptx_session(path)?;
    let mut search = crate::io::PtxSearch { roots: crate::io::ptx_search_roots(&session, media_dir)? };
    let options = PtxOptions { default_name: &stem };
    let report = read_ptx(&bytes, &options, &mut search).map_err(|e| bad(e.to_string()))?;
    let sources: Vec<Value> = report
        .plan
        .sources
        .iter()
        .map(|s| json!({"name": s.name, "path": s.path, "channels": s.channels, "frames": s.frames, "sample_rate": s.sample_rate}))
        .collect();
    let skipped = skipped_json(&report);
    Ok(json!({"name": report.plan.name, "sample_rate": report.plan.sample_rate, "version": report.version,
        "tempo": report.tempo,
        "media_total": report.media_total, "media_kept": report.media_kept,
        "tracks": report.track_total, "clips": report.clip_total, "clips_placed": report.clip_imported,
        "plan_tracks": report.plan.tracks.len(), "plan_clips": report.plan.tracks.iter().map(|t| t.clips.len()).sum::<usize>(),
        "plugin_presets": report.plugin_presets, "plugin_names": report.plugin_names, "plugin_state_chunks": report.plugin_state_chunks,
        "skipped": skipped,
        "sources": sources, "warnings": report.plan.warnings}))
}

/// Attaches audio to every source of the incoming session. Everything that streams as PCM plays
/// from its file, whatever its size: the import keeps external references, so a large session
/// must not decide how much memory it may use. Files the streamer cannot open (unknown length or
/// non-PCM) are decoded whole and re-checked against the metadata the plan verified, so a file
/// that changed since the analysis is refused.
#[cfg(not(target_arch = "wasm32"))]
fn decode_sources() -> crate::aaf::Decode {
    const WHOLE_LIMIT: u64 = 512 * 1024 * 1024;
    Box::new(|incoming: &mut Session| {
        let specs: Vec<_> = incoming.sources.iter().map(|s| (s.id, s.path.clone(), s.sample_rate, s.channels, s.frames)).collect();
        let mut whole_bytes = 0u64;
        for (id, path, rate, channels, frames) in specs {
            let p = Path::new(&path);
            crate::file_access::check_read(p).map_err(EngineError::Io)?;
            if let Ok(Some(audio)) = soundcraft_mix::open_streamed(p, rate, 0) {
                incoming.pool.insert(id, audio);
                continue;
            }
            let bytes = crate::io::read_interchange_file(p, WHOLE_LIMIT)?;
            whole_bytes = whole_bytes
                .checked_add(bytes.len() as u64)
                .filter(|n| *n <= WHOLE_LIMIT)
                .ok_or_else(|| bad("decoded media exceeds the import memory limit (512 MiB)"))?;
            let info = craft_audio::probe(&bytes, Some("wav")).map_err(|e| bad(format!("{}: {e}", p.display())))?;
            if (info.sample_rate, info.channels, info.frames) != (rate, channels, frames)
                || soundcraft_model::FileFormat::of(&info) != soundcraft_model::FileFormat::Wav
            {
                return Err(bad(format!("media changed since analysis: {}", p.display())));
            }
            let (_, buffer) = craft_audio::decode(&bytes, Some("wav")).map_err(|e| bad(e.to_string()))?;
            incoming.pool.insert(id, Arc::new(soundcraft_model::SourceAudio::new(buffer)));
        }
        Ok(())
    })
}

/// Imports a session: the decoded tracks, clips and sources merge into the destination as one
/// undoable edit (the shared AAF merge step, keeping the media as external references), and the
/// constant tempo, name and sample rate land on an empty destination. The plan is rebuilt from
/// the file bytes here; nothing the caller passes is trusted.
pub fn import_into(destination: &Session, params: &Value) -> Result<(Session, Value)> {
    import(destination, params)
}

#[cfg(target_arch = "wasm32")]
fn import(_: &Session, _: &Value) -> Result<(Session, Value)> {
    Err(bad(".ptx import needs the desktop app: its media files are read from a local folder"))
}

#[cfg(not(target_arch = "wasm32"))]
fn import(destination: &Session, params: &Value) -> Result<(Session, Value)> {
    let path = params.get("path").and_then(Value::as_str).ok_or_else(|| bad("`path` to the session file is required"))?;
    let media_dir = params.get("media_dir").and_then(Value::as_str);
    let (bytes, stem, session) = crate::io::open_ptx_session(path)?;
    let mut search = crate::io::PtxSearch { roots: crate::io::ptx_search_roots(&session, media_dir)? };
    let options = PtxOptions { default_name: &stem };
    let report = read_ptx(&bytes, &options, &mut search).map_err(|e| bad(e.to_string()))?;
    let skipped = skipped_json(&report);
    let (version, media_total, media_kept) = (report.version, report.media_total, report.media_kept);
    let (track_total, clip_total, clip_imported) = (report.track_total, report.clip_total, report.clip_imported);
    let (plugin_presets, plugin_names, plugin_state_chunks) = (report.plugin_presets, report.plugin_names.clone(), report.plugin_state_chunks);
    let built = soundcraft_interchange::build_session(report.plan).map_err(|e| bad(e.to_string()))?;
    let empty = destination.tracks.is_empty() && destination.sources.is_empty();
    let tempo = report.tempo;
    let (mut target, mut out) = crate::aaf::finish(destination, "relative", 0, "link", true, built, decode_sources())?;
    // The constant tempo is part of the session shell: it lands on an empty destination only.
    let mut tempo_applied = false;
    if let Some(bpm) = tempo {
        if empty {
            match target.tempo.set_tempo(0, bpm) {
                Ok(()) => tempo_applied = true,
                Err(e) => push_warning(&mut out, format!("the session tempo of {bpm} BPM was not applied: {e}")),
            }
        } else {
            push_warning(&mut out, format!("the session tempo of {bpm} BPM was not applied: the destination session is not empty"));
        }
    }
    let tracks_merged = out["tracks"].as_array().map_or(0, |a| a.len());
    out["name"] = json!(target.name);
    out["sample_rate"] = json!(target.sample_rate.hz());
    out["version"] = json!(version);
    out["tempo"] = json!(tempo);
    out["tempo_applied"] = json!(tempo_applied);
    out["media_total"] = json!(media_total);
    out["media_kept"] = json!(media_kept);
    out["clips"] = json!(clip_total);
    out["clips_placed"] = json!(clip_imported);
    out["plugin_presets"] = json!(plugin_presets);
    out["plugin_names"] = json!(plugin_names);
    out["plugin_state_chunks"] = json!(plugin_state_chunks);
    out["skipped"] = skipped;
    out["tracks_decoded"] = json!(track_total);
    out["tracks_merged"] = json!(tracks_merged);
    out["sources_merged"] = json!(out["sources"]);
    Ok((target, out))
}

/// Everything the plan did not keep, per category: media that is missing, invalid or off-rate,
/// and clip records by skip reason. Nothing is dropped silently.
fn skipped_json(report: &soundcraft_interchange::ptx::PtxReport) -> Value {
    let sk = &report.clips_skipped;
    json!({
        "media_missing": report.media_missing,
        "media_invalid": report.media_invalid,
        "media_rate_skipped": report.media_rate_skipped,
        "clips_unassigned": sk.unassigned,
        "clips_on_excluded_track": sk.on_excluded_track,
        "clips_no_media": sk.no_media,
        "clips_unverified": sk.unverified,
        "clips_channel_mismatch": sk.channel_mismatch,
        "clips_overflow": sk.overflow,
        "clips_source_pool": sk.source_pool,
        "clips_comp_alternative": sk.comp_alternative,
        "clips_unrecognized": sk.unrecognized,
        "clips_muted": sk.muted,
        "clips_fade": sk.fade,
        "clips_tick_position": sk.tick_position,
        "clips_group": sk.group,
        "clips_alternate_playlist": sk.alternate_playlist,
        "clips_orphan_playlist": sk.orphan_playlist,
        "clips_pair_duplicate": sk.pair_duplicate,
    })
}

fn push_warning(out: &mut Value, line: String) {
    if let Some(warnings) = out.get_mut("warnings").and_then(Value::as_array_mut) {
        warnings.push(Value::String(line));
    }
}
