//! JSON views of the session for agents (so they can verify their work without screenshots).

use crate::Engine;
use crate::io::InMemory;
use serde_json::{Value, json};
use soundcraft_model::{Clip, ClipContent, ClipId, Session, Source, SourceAudio, Track, TrackId};
use soundcraft_time::TimeFormat;
use std::sync::Arc;

fn clip_json(e: &Engine, t: TrackId, c: &Clip) -> Value {
    let s = e.session();
    let fmt = |x| s.format_position(x, TimeFormat::MinSecs);
    let mut v = json!({
        "id": c.id, "name": c.name, "start": c.start, "end": c.end(), "length": c.length,
        "start_time": fmt(c.start), "gain_db": c.gain_db, "muted": c.muted,
        "fade_in": c.fade_in.len, "fade_out": c.fade_out.len, "locked": c.edit_locked || c.time_locked,
    });
    match &c.content {
        ClipContent::Audio { source, offset } => {
            v["source"] = json!(source);
            v["offset"] = json!(offset);
        }
        ClipContent::Midi { sequence } => {
            v["notes"] = json!(sequence.notes.len());
            v["past_end"] = json!(crate::cmd::notes_past_end_in(s, t, c));
        }
        ClipContent::Video { source, offset } => {
            v["video"] = json!(source);
            v["offset"] = json!(offset);
        }
    }
    if !c.gain_env.is_empty() {
        v["gain_envelope"] = json!(c.gain_env);
    }
    if soundcraft_mix::clip_gain_bypassed(s, c.id) {
        v["gain_bypassed"] = json!(true);
    }
    v
}

fn track_json(e: &Engine, t: &Track, full: bool) -> Value {
    let inserts: Vec<Value> = t
        .mixer
        .inserts
        .iter()
        .enumerate()
        .filter_map(|(i, x)| {
            x.as_ref().map(|x| json!({"slot": i, "plugin": x.plugin, "bypass": x.bypass, "active": x.active, "params": if full { json!(x.params) } else { Value::Null }}))
        })
        .collect();
    let sends: Vec<Value> = t
        .mixer
        .sends
        .iter()
        .enumerate()
        .filter_map(|(i, x)| {
            x.as_ref().map(|x| json!({"slot": i, "target": x.target, "level_db": x.level_db, "pan": x.pan, "mute": x.mute, "pre_fader": x.pre_fader, "surround": x.surround}))
        })
        .collect();
    let mut v = json!({
        "id": t.id, "name": t.name, "kind": t.kind.id(), "format": t.format.label(),
        "volume_db": t.mixer.volume_db, "pan": t.mixer.pan, "surround": t.mixer.surround, "mute": t.mixer.mute, "solo": t.mixer.solo,
        "record_arm": t.mixer.record_arm, "record_safe": crate::record_safe::is_on(e.session(), t.id), "input": t.mixer.input, "output": t.mixer.output,
        "automation_mode": t.mixer.automation_mode.label(), "inserts": inserts, "sends": sends,
        "clips": t.clips().iter().map(|c| clip_json(e, t.id, c)).collect::<Vec<_>>(),
        "playlist": t.playlist().map(|p| p.name.clone()), "playlists": t.playlists.len(),
        "hidden": t.hidden, "inactive": t.inactive, "view": t.view, "height": t.height.label(), "shown_height": e.shown_height(t).label(),
        "automation": t.automation.iter().filter(|l| !l.points.is_empty()).map(|l| json!({"param": soundcraft_model::auto_param_label(&l.param), "points": if full { json!(l.points) } else { json!(l.points.len()) }})).collect::<Vec<_>>(),
    });
    // An audio track's record level and the level its fader is on now.
    if t.kind == soundcraft_model::TrackKind::Audio {
        v["record_volume_db"] = json!(crate::record_level::record_volume_db(e.session(), t));
        v["fader_level"] = json!(if e.on_record_level(t) { "record" } else { "play" });
    }
    if let Some(i) = &t.instrument {
        v["instrument"] = json!(i.plugin);
    }
    if !t.comments.is_empty() {
        v["comments"] = json!(t.comments);
    }
    v
}

/// Adds how `source` plays to its JSON object `v`: `streamed`, whether it plays from disk; then what
/// its stream holds in memory and any trouble it had, or why its audio is in memory instead.
pub(crate) fn add_playback(v: &mut Value, s: &Session, source: &Source) {
    let (audio, linked) = (s.pool.get(source.id), crate::io::linked(source));
    let stream = audio.and_then(|a| soundcraft_mix::streamed(a));
    v["streamed"] = json!(stream.is_some());
    if let Some(st) = stream {
        v["cache_bytes"] = json!(st.cached_bytes());
        v["overview_bytes"] = json!(st.overview_bytes());
        v["underrun_samples"] = json!(st.misses());
        v["read_failures"] = json!(st.read_failures());
        v["playback_error"] = json!(st.playback_error());
    } else if let Some(audio) = audio {
        let (code, message) = why_in_memory(s, audio, linked);
        v["in_memory"] = json!({"code": code, "message": message});
    }
}

fn why_in_memory(s: &Session, audio: &Arc<SourceAudio>, linked: bool) -> (&'static str, String) {
    if cfg!(target_arch = "wasm32") {
        return ("browser", "The browser version holds all audio in memory.".into());
    }
    if crate::io::is_short(audio) {
        return ("short", "Short audio is held in memory.".into());
    }
    // Sources of one file share its audio, so a plugin on one keeps all of them in memory.
    if s.tracks.iter().flat_map(crate::plugin_sources).any(|id| s.pool.get(id).is_some_and(|a| Arc::ptr_eq(a, audio))) {
        return ("plugin_sample", "A plugin plays this audio as its sample or impulse response, which needs all of it in memory.".into());
    }
    // A linked file stays as it is; the copy a save makes of any other is a WAV at the session's rate.
    let after_save = if linked {
        ""
    } else {
        " Saving an import writes it as a WAV at the session's rate, which plays from disk the next time the session is opened."
    };
    match crate::io::noted(audio) {
        Some(InMemory::Format) => ("format", format!("The file read was not an uncompressed WAV or AIFF, the kinds that play from disk.{after_save}")),
        Some(InMemory::Rate { file, session }) => {
            ("sample_rate", format!("The file is at {file} Hz and was converted to the session's {session} Hz when it was read.{after_save}"))
        }
        None => (
            "not_reopened",
            "This audio was already in memory, so it plays from there. If its file can play from disk, it does once the session is saved and opened again.".into(),
        ),
    }
}

pub fn session(e: &Engine, full: bool) -> Value {
    let s = e.session();
    // Files can list key changes in a different order than the timeline.
    let mut key_signatures = s.key_signatures.iter().collect::<Vec<_>>();
    key_signatures.sort_by_key(|(at, _)| *at);
    json!({
        "name": s.name, "path": e.path, "dirty": e.is_dirty(), "autosave_error": e.recovery.error(), "sample_rate": s.sample_rate.hz(), "bit_depth": s.bit_depth,
        "frame_rate": s.frame_rate.label(), "tempo": s.tempo.tempos(), "meter": s.tempo.meters(), "main_format": s.main_format().label(),
        "key_signatures": key_signatures.into_iter().map(|(at, key)| json!({"at": at, "key": key})).collect::<Vec<_>>(),
        "length_samples": s.content_end(), "comments": s.comments,
        "tracks": s.tracks.iter().map(|t| track_json(e, t, full)).collect::<Vec<_>>(),
        "busses": s.busses.iter().map(|b| json!({"id": b.id, "name": b.name, "format": b.format.label()})).collect::<Vec<_>>(),
        "markers": s.markers.iter().map(|m| json!({"id": m.id, "number": m.number, "name": m.name, "kind": m.kind, "start": m.start, "end": m.end})).collect::<Vec<_>>(),
        "groups": s.groups.iter().map(|g| json!({"id": g.id, "name": g.name, "letter": g.letter, "members": g.members, "active": g.active})).collect::<Vec<_>>(),
        "sources": s.sources.iter().map(|x| {
            let mut v = json!({
                "id": x.id, "name": x.name, "channels": x.channels, "frames": x.frames, "path": x.path,
                "loaded": s.pool.contains(x.id),
            });
            add_playback(&mut v, s, x);
            v
        }).collect::<Vec<_>>(),
        "selection": {"start": s.edit.selection.start, "end": s.edit.selection.end, "tracks": s.edit.selected_tracks, "clips": s.edit.selected_clips},
        "edit_mode": s.edit.edit_mode, "tool": s.edit.tool, "zoom_mode": e.zoom_mode().id(), "grid": s.edit.grid.label(), "nudge": s.edit.nudge.label(),
        "zoom": {"samples_per_px": s.edit.zoom.samples_per_px, "scroll": s.edit.zoom.scroll},
        "transport": e.transport,
        "undo": e.undo_label(), "redo": e.redo_label(),
    })
}

pub fn track(e: &Engine, t: TrackId) -> Option<Value> {
    e.session().track(t).map(|t| track_json(e, t, true))
}

pub fn clip(e: &Engine, id: ClipId) -> Option<Value> {
    e.session().find_clip(id).map(|(t, c)| {
        let mut v = clip_json(e, t, c);
        v["track"] = json!(t);
        if let ClipContent::Midi { sequence } = &c.content {
            v["note_list"] = json!(sequence.notes);
        }
        v
    })
}

/// Plain-text session report (File › Export › Session Info as Text).
pub fn session_text(e: &Engine) -> String {
    let s = e.session();
    let fmt = |x| s.format_position(x, TimeFormat::MinSecs);
    let mut out = String::new();
    out.push_str(&format!("SESSION NAME:\t{}\nSAMPLE RATE:\t{}\nBIT DEPTH:\t{:?}\nTIMECODE FORMAT:\t{}\n# OF AUDIO TRACKS:\t{}\n# OF AUDIO CLIPS:\t{}\n# OF AUDIO FILES:\t{}\n\n",
        s.name, s.sample_rate.hz(), s.bit_depth, s.frame_rate.label(),
        s.tracks.iter().filter(|t| t.kind == soundcraft_model::TrackKind::Audio).count(),
        s.tracks.iter().filter(|t| t.kind == soundcraft_model::TrackKind::Audio).map(|t| t.clips().len()).sum::<usize>(), s.sources.len()));
    out.push_str("F I L E S  I N  S E S S I O N\nFilename\tLocation\n");
    for src in &s.sources {
        out.push_str(&format!("{}\t{}\n", src.name, src.path));
    }
    out.push_str("\nT R A C K  L I S T I N G\n");
    for t in &s.tracks {
        out.push_str(&format!(
            "TRACK NAME:\t{}\nCOMMENTS:\t{}\nSTATE:\t{}{}{}\n",
            t.name,
            t.comments,
            if t.inactive { "Inactive " } else { "" },
            if t.mixer.mute { "Muted " } else { "" },
            if t.mixer.solo { "Solo" } else { "" }
        ));
        out.push_str("CHANNEL\tEVENT\tCLIP NAME\tSTART TIME\tEND TIME\tDURATION\tSTATE\n");
        for (i, c) in t.clips().iter().enumerate() {
            out.push_str(&format!(
                "1\t{}\t{}\t{}\t{}\t{}\t{}\n",
                i + 1,
                c.name,
                fmt(c.start),
                fmt(c.end()),
                fmt(c.length),
                if c.muted { "Muted" } else { "Unmuted" }
            ));
        }
        out.push('\n');
    }
    out.push_str("M A R K E R S  L I S T I N G\n#\tLOCATION\tNAME\n");
    for m in &s.markers {
        out.push_str(&format!("{}\t{}\t{}\n", m.number, fmt(m.start), m.name));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn session_orders_imported_key_signatures_without_reordering_the_document() {
        let mut e = Engine::default();
        let stored = vec![(48000, "E minor".to_string()), (0, "A minor".to_string())];
        e.session_mut().key_signatures = stored.clone();
        for full in [false, true] {
            assert_eq!(session(&e, full)["key_signatures"], json!([{"at": 0, "key": "A minor"}, {"at": 48000, "key": "E minor"}]));
        }
        assert_eq!(e.session().key_signatures, stored);
    }

    #[test]
    fn session_text_counts_only_audio_track_clips() {
        let mut e = Engine::default();
        let t = e.execute("track.new", &json!({"kind": "midi"})).unwrap()["tracks"][0].clone();
        e.execute("midi.new_clip", &json!({"track": t, "start": 0, "length": 48000})).unwrap();
        let text = session_text(&e);
        assert!(text.contains("# OF AUDIO CLIPS:\t0\n"), "{text}");

        let demo = crate::demo::demo_engine();
        let n: usize = demo.session().tracks.iter().filter(|t| t.kind == soundcraft_model::TrackKind::Audio).map(|t| t.clips().len()).sum();
        assert!(session_text(&demo).contains(&format!("# OF AUDIO CLIPS:\t{n}\n")));
    }

    #[test]
    fn the_session_tells_its_comments() {
        let mut e = Engine::default();
        e.execute("session.comments", &json!({"comments": "Mix 2"})).unwrap();
        assert_eq!(session(&e, false)["comments"], "Mix 2");
    }

    #[test]
    fn sources_report_whether_audio_is_loaded() {
        let mut e = crate::demo::demo_engine();
        let before = session(&e, false);
        let sources = before["sources"].as_array().expect("sources");
        assert!(!sources.is_empty());
        assert!(sources.iter().all(|s| s["loaded"] == true), "{sources:?}");

        let id = e.session().sources[0].id;
        assert!(e.session_mut().pool.remove(id).is_some());
        let after = session(&e, false);
        let entry = after["sources"].as_array().unwrap().iter().find(|s| s["id"] == json!(id)).expect("source still listed");
        assert_eq!(entry["loaded"], false, "{entry}");
        assert_eq!(entry["path"], before["sources"][0]["path"], "metadata stays even when unloaded");
    }
}
