//! Read-only queries for agents.
use super::{CommandInfo, CommandSpec, always, bad, command_specs, has_tracks, position_param, str_param, track_param};

use crate::cmd;
use serde_json::{Value, json};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(query "session.inspect", "Inspect Session", [], None, "{detail?: summary|full}", always, |e, p| Ok(crate::inspect::session(e, str_param(p, "detail") == Some("full")))),
        cmd!(query "track.inspect", "Inspect Track", [], None, "{track}", has_tracks, |e, p| {
            let t = track_param(e, "track.inspect", p, "track")?.ok_or_else(|| bad("track.inspect", "`track` required"))?;
            crate::inspect::track(e, t).ok_or_else(|| bad("track.inspect", "no such track"))
        }),
        cmd!(query "clip.inspect", "Inspect Clip", [], None, "{clip}", always, |e, p| {
            let id = p.get("clip").and_then(Value::as_u64).ok_or_else(|| bad("clip.inspect", "`clip` id required"))?;
            crate::inspect::clip(e, soundcraft_model::ClipId(id)).ok_or_else(|| bad("clip.inspect", "no such clip"))
        }),
        cmd!(query "engine.commands", "List Commands", [], None, "{filter?}", always, |e, p| {
            let f = str_param(p, "filter").map(str::to_ascii_lowercase);
            let v: Vec<CommandInfo> = command_specs()
                .iter()
                .filter(|c| f.as_ref().is_none_or(|f| c.id.contains(f.as_str()) || c.label.to_ascii_lowercase().contains(f.as_str())))
                .map(|c| c.info(e))
                .collect();
            Ok(json!(v))
        }),
        cmd!(query "engine.history", "Undo History", ["Window"], None, "{}", always, |e, _| Ok(json!({"undo": e.undo_history(), "can_redo": e.can_redo()}))),
        cmd!(query "engine.plugins", "List Plugins", [], None, "{}", always, |_, _| {
            let v: Vec<_> = soundcraft_dsp::plugins().iter().map(|p| json!({"id": p.id, "name": p.name, "category": p.category, "instrument": p.is_instrument, "params": p.params})).collect();
            Ok(json!(v))
        }),
        cmd!(query "engine.parity", "Parity Report", [], None, "{}", always, |_, _| Ok(crate::catalog::parity_json())),
        cmd!(query "session.find", "Find by Name", [], None, "{text, list: tracks|groups|clips} → {matches: [{id, name, file?: true}]} (names that hold the text, in upper or lower case, those that start with it first; list clips takes in whole files, marked file)", always, find),
        cmd!(query "session.format_time", "Format Time", [], None, "{at: samples, format?: bars_beats|min_secs|timecode|feet_frames|samples}", always, |e, p| {
            let at = position_param(e, "session.format_time", p, "at")?.unwrap_or(0);
            let s = e.session();
            let f = str_param(p, "format").and_then(soundcraft_time::TimeFormat::from_id).unwrap_or(s.edit.main_counter);
            Ok(json!({"text": s.format_position(at, f)}))
        }),
        cmd!(query "session.templates", "List Session Templates", [], None, "{folder} → {templates: [{path, name, bpm, meter, sample_rate, tracks: [{name, kind, instrument?}], busses} | {path, name, error}]}", always, |_, p| {
            let folder = str_param(p, "folder").filter(|f| !f.trim().is_empty()).ok_or_else(|| bad("session.templates", "`folder` required"))?;
            Ok(json!({"templates": templates(std::path::Path::new(folder))?}))
        }),
    ]
}

/// Whether `name` holds `needle`, which is in lower case, in upper or lower case. The lists' search boxes and
/// `session.find` go by this one rule.
pub fn name_holds(name: &str, needle: &str) -> bool {
    needle.is_empty() || name.to_lowercase().contains(needle)
}

/// `session.find`: what a list's search box finds, without the box.
fn find(e: &mut crate::Engine, p: &Value) -> crate::Result<Value> {
    let id = "session.find";
    let text = str_param(p, "text").map(|t| t.trim().to_lowercase()).filter(|t| !t.is_empty()).ok_or_else(|| bad(id, "`text` required"))?;
    let s = e.session();
    let row = |id: u64, name: &str| (name.to_owned(), json!({"id": id, "name": name}));
    let rows: Vec<(String, Value)> = match str_param(p, "list") {
        Some("tracks") => s.tracks.iter().map(|t| row(t.id.0, &t.name)).collect(),
        Some("groups") => s.groups.iter().map(|g| row(g.id.0, &g.name)).collect(),
        Some("clips") => {
            let files = s.sources.iter().map(|f| (f.name.clone(), json!({"id": f.id.0, "name": f.name, "file": true})));
            files.chain(s.tracks.iter().flat_map(|t| t.clips()).map(|c| row(c.id.0, &c.name))).collect()
        }
        _ => return Err(bad(id, "`list` must be tracks, groups or clips")),
    };
    let mut found: Vec<(String, Value)> = rows.into_iter().filter(|(name, _)| name_holds(name, &text)).collect();
    found.sort_by_key(|(name, _)| !name.to_lowercase().starts_with(&text));
    Ok(json!({"matches": found.into_iter().map(|(_, v)| v).collect::<Vec<_>>()}))
}

/// The session templates in `folder` for File › New: its regular `.scraft` files with a Unicode name (`session.new`
/// takes the path as text), by name, each with what it starts (tempo, meter, tracks, busses), or why it can't be read.
/// None when the folder isn't there; an error when the read root leaves it out or it is there but can't be listed.
// shortcut: reads every template whole, fine for a folder of stripped templates; page it if folders grow large.
fn templates(folder: &std::path::Path) -> crate::Result<Vec<Value>> {
    let mut files: Vec<(String, String)> = crate::io::folder_files(folder)?
        .into_iter()
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case(soundcraft_model::SESSION_EXTENSION)))
        .filter_map(|p| Some((p.file_stem()?.to_str()?.to_owned(), p.to_str()?.to_owned())))
        .filter(|(name, _)| !name.starts_with('.'))
        .collect();
    // The path breaks ties, so names that differ only in case keep one order on case-sensitive file systems.
    files.sort_by_cached_key(|(name, path)| (name.to_lowercase(), path.clone()));
    Ok(files.into_iter().map(|(name, path)| template_summary(name, path)).collect())
}

/// What the template at `path` starts, as [`templates`] lists it.
fn template_summary(name: String, path: String) -> Value {
    let read = crate::io::read_session_text(&path)
        .and_then(|text| soundcraft_model::Session::from_json(&text).map_err(|err| crate::EngineError::Io(err.to_string())));
    let s = match read {
        Ok(s) => s,
        Err(err) => return json!({"path": path, "name": name, "error": err.to_string()}),
    };
    let meter = s.tempo.meter_at_tick(0);
    let tracks: Vec<Value> = s
        .tracks
        .iter()
        .filter(|t| t.kind != soundcraft_model::TrackKind::Master)
        .map(|t| json!({"name": t.name, "kind": t.kind, "instrument": t.instrument.as_ref().map(|i| &i.plugin)}))
        .collect();
    json!({
        "path": path,
        "name": name,
        "bpm": s.tempo.tempo_at_tick(0),
        "meter": format!("{}/{}", meter.numerator, meter.denominator),
        "sample_rate": s.sample_rate.hz(),
        "tracks": tracks,
        "busses": s.busses.iter().map(|b| &b.name).collect::<Vec<_>>(),
    })
}

#[cfg(test)]
mod tests {
    use crate::Engine;
    use serde_json::json;

    #[test]
    fn templates_lists_the_folders_sessions_by_name_and_says_why_one_cannot_be_read() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::create_dir_all(dir.join("folder.scraft")).unwrap();
        let mut e = Engine::default();
        e.execute("event.tempo", &json!({"bpm": 150.0, "at": 0})).unwrap();
        e.execute("track.new", &json!({"name": "Kick", "kind": "instrument"})).unwrap();
        e.execute("session.save_template", &json!({"path": dir.join("hard techno.scraft").to_string_lossy()})).unwrap();
        e.execute("session.save_template", &json!({"path": dir.join("Ambient.scraft").to_string_lossy()})).unwrap();
        std::fs::copy(dir.join("Ambient.scraft"), dir.join("Loud.SCRAFT")).unwrap();
        std::fs::write(dir.join("Broken.scraft"), b"not a session").unwrap();
        std::fs::write(dir.join("notes.txt"), b"not a template").unwrap();

        let r = e.execute("session.templates", &json!({"folder": dir.to_string_lossy()})).unwrap();
        let list = r["templates"].as_array().unwrap();
        let names: Vec<&str> = list.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(
            names,
            ["Ambient", "Broken", "hard techno", "Loud"],
            "sessions only, whatever the extension's case, by name; a folder is no template"
        );
        assert!(list[1]["error"].is_string(), "the unreadable one says why");
        let hard = &list[2];
        assert!((hard["bpm"].as_f64().unwrap() - 150.0).abs() < 1e-6);
        assert!(hard["tracks"].as_array().unwrap().iter().any(|t| t["name"] == "Kick"));

        let gone = e.execute("session.templates", &json!({"folder": dir.join("missing").to_string_lossy()})).unwrap();
        assert!(gone["templates"].as_array().unwrap().is_empty(), "no folder, no templates");
        let file = e.execute("session.templates", &json!({"folder": dir.join("notes.txt").to_string_lossy()}));
        assert!(file.is_err(), "a file in place of the folder is an error, not an empty list: {file:?}");
    }

    #[cfg(unix)]
    #[test]
    fn templates_say_why_a_folder_that_cannot_be_listed_is_not_listed() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("denied");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o000)).unwrap();
        // The owner of a folder, root above all, may still read it: nothing to show then.
        let r = std::fs::read_dir(&dir).is_err().then(|| Engine::default().execute("session.templates", &json!({"folder": dir.to_string_lossy()})));
        // Readable again first, so the temp dir is removed even when the assert fails.
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        if let Some(r) = r {
            assert!(r.is_err(), "an unreadable folder is an error, not an empty list: {r:?}");
        }
    }
}
