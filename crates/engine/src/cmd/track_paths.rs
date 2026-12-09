//! Commands that find the tracks using an input or output path (a bus, an output or a hardware
//! input) and select, show or isolate them. The Input and Output selectors' context menu runs them.
use super::{CommandSpec, bad, has_tracks, str_param};

use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_model::{Route, Session, TrackId};

/// Returns the track path command specifications exposed to UI and automation clients.
pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(query "track.path_users", "Tracks Using Path", [], None, "{path: main|bus name|output name|hardware input name (as track.input and track.output take them)} — a track uses the path when its input or its output is that path", has_tracks, |e, p| {
            let (_, tracks) = users(e, p, "track.path_users")?;
            Ok(json!({"tracks": tracks}))
        }),
        cmd!(noundo "track.select_using_path", "Select Tracks Using Path", [], None, "{path: main|bus name|output name|hardware input name (as track.input and track.output take them)} — a track uses the path when its input or its output is that path", has_tracks, select),
        cmd!(
            "track.show_using_path",
            "Show Tracks Using Path",
            [],
            None,
            "{path: main|bus name|output name|hardware input name (as track.input and track.output take them)} — a track uses the path when its input or its output is that path",
            has_tracks,
            |e, p| show(e, p, false)
        ),
        cmd!(
            "track.show_only_using_path",
            "Show Only Tracks Using Path",
            [],
            None,
            "{path: main|bus name|output name|hardware input name (as track.input and track.output take them)} — a track uses the path when its input or its output is that path",
            has_tracks,
            |e, p| show(e, p, true)
        ),
    ]
}

/// Every track whose input or output is `path`, in session order. The main output is the same
/// path as the first output by name; `Route::None` is used by no track.
pub fn tracks_using_route(s: &Session, path: &Route) -> Vec<TrackId> {
    if *path == Route::None {
        return Vec::new();
    }
    let main = s.outputs.first().map(|o| o.name.as_str());
    let same = |r: &Route| match (r, path) {
        (Route::Main, Route::Hardware(h)) | (Route::Hardware(h), Route::Main) => main.is_some_and(|m| m.eq_ignore_ascii_case(h)),
        (Route::Hardware(a), Route::Hardware(b)) => a.eq_ignore_ascii_case(b),
        (a, b) => a == b,
    };
    s.tracks.iter().filter(|t| same(&t.mixer.input) || same(&t.mixer.output)).map(|t| t.id).collect()
}

/// The `path` parameter as a route, with the tracks using it; an error when no track does.
fn users(e: &Engine, p: &Value, id: &str) -> Result<(Route, Vec<TrackId>)> {
    let name = str_param(p, "path").ok_or_else(|| bad(id, "`path` required"))?;
    let s = e.session();
    let route = super::track::parse_route(s, name);
    if route == Route::None {
        return Err(bad(id, "no track uses `none`: name a bus, an output or an input"));
    }
    let tracks = tracks_using_route(s, &route);
    if tracks.is_empty() {
        return Err(bad(id, format!("no track uses `{name}`")));
    }
    Ok((route, tracks))
}

/// Selects exactly the tracks using the path; edit groups do not add their other members.
fn select(e: &mut Engine, p: &Value) -> Result<Value> {
    let (_, tracks) = users(e, p, "track.select_using_path")?;
    let mut ed = e.session().edit.clone();
    ed.selected_tracks = tracks.clone();
    if ed != e.session().edit {
        e.session_mut().edit = ed;
    }
    Ok(json!({"tracks": tracks}))
}

/// Shows the tracks using the path; with `only`, also hides every other track.
fn show(e: &mut Engine, p: &Value, only: bool) -> Result<Value> {
    let id = if only { "track.show_only_using_path" } else { "track.show_using_path" };
    let (_, tracks) = users(e, p, id)?;
    let mut hidden = Vec::new();
    for t in &mut e.session_mut().tracks {
        let shown = tracks.contains(&t.id);
        if shown {
            t.hidden = false;
        } else if only {
            t.hidden = true;
            hidden.push(t.id);
        }
    }
    Ok(json!({"tracks": tracks, "hidden": hidden}))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A session with a bus fed by two tracks and read by an aux, plus a track on the main output.
    fn engine() -> (Engine, [u64; 4]) {
        let mut e = Engine::default();
        let mut new = |name: &str, kind: &str| e.execute("track.new", &json!({"name": name, "kind": kind})).unwrap()["tracks"][0].as_u64().unwrap();
        let ids = [new("Kick", "audio"), new("Snare", "audio"), new("Verb", "aux"), new("Vox", "audio")];
        e.execute("track.output", &json!({"tracks": [ids[0], ids[1]], "output": "Drums"})).unwrap();
        e.execute("track.input", &json!({"tracks": [ids[2]], "input": "Drums"})).unwrap();
        e.execute("track.output", &json!({"tracks": [ids[3]], "output": "main"})).unwrap();
        (e, ids)
    }

    fn ids(v: &Value) -> Vec<u64> {
        v["tracks"].as_array().unwrap().iter().filter_map(Value::as_u64).collect()
    }

    #[test]
    fn a_bus_is_used_by_the_tracks_feeding_it_and_the_track_reading_it() {
        let (mut e, [kick, snare, verb, vox]) = engine();
        let users = ids(&e.execute("track.path_users", &json!({"path": "drums"})).unwrap());
        assert_eq!(users, [kick, snare, verb]);
        let main = ids(&e.execute("track.path_users", &json!({"path": "main"})).unwrap());
        assert!(main.contains(&vox) && !main.contains(&kick), "{main:?}");
        let by_name = e.session().outputs.first().map(|o| o.name.clone());
        if let Some(name) = by_name {
            assert_eq!(ids(&e.execute("track.path_users", &json!({"path": name})).unwrap()), main, "the first output is the main path");
        }
    }

    #[test]
    fn select_picks_exactly_the_tracks_using_the_path() {
        let (mut e, [kick, snare, verb, vox]) = engine();
        e.execute("edit.select", &json!({"tracks": [kick, vox], "exact": true})).unwrap();
        e.execute("track.group", &json!({"tracks": [kick, vox]})).unwrap();
        e.execute("track.select_using_path", &json!({"path": "Drums"})).unwrap();
        let selected: Vec<u64> = e.session().edit.selected_tracks.iter().map(|t| t.0).collect();
        assert_eq!(selected, [kick, snare, verb], "an edit group must not pull Vox in");
    }

    #[test]
    fn show_only_hides_the_rest_and_undo_brings_them_back() {
        let (mut e, [kick, _, _, vox]) = engine();
        e.execute("track.hide", &json!({"tracks": [kick], "hidden": true})).unwrap();
        e.execute("track.show_using_path", &json!({"path": "Drums"})).unwrap();
        assert!(e.session().tracks.iter().all(|t| !t.hidden), "showing unhides Kick and hides nothing");
        e.execute("track.show_only_using_path", &json!({"path": "Drums"})).unwrap();
        let hidden: Vec<u64> = e.session().tracks.iter().filter(|t| t.hidden).map(|t| t.id.0).collect();
        assert_eq!(hidden, [vox]);
        assert!(e.undo());
        assert!(e.session().tracks.iter().all(|t| !t.hidden));
    }

    #[test]
    fn an_unused_or_missing_path_is_an_error_and_changes_nothing() {
        let (mut e, _) = engine();
        e.execute("setup.io", &json!({"action": "create_bus", "name": "Spare"})).unwrap();
        let before = e.session().clone();
        for path in ["Spare", "Nowhere", "none", ""] {
            assert!(e.execute("track.show_only_using_path", &json!({"path": path})).is_err(), "{path}");
            assert!(e.execute("track.select_using_path", &json!({"path": path})).is_err(), "{path}");
        }
        assert!(e.execute("track.select_using_path", &json!({})).is_err());
        assert_eq!(e.session().tracks, before.tracks);
        assert_eq!(e.session().edit, before.edit);
    }
}
