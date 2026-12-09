//! Commands that find the tracks using an input or output path (a bus, an output or a hardware
//! input) and select, show or isolate them. The Input and Output selectors' context menu runs them.
use super::{CommandSpec, bad, has_tracks};

use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_model::{BusId, Route, Session, Track, TrackId};
use std::collections::{HashMap, HashSet};

/// Returns the track path command specifications exposed to UI and automation clients.
pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(query "track.path_users", "Tracks Using Path", [], None, "{path: {kind: main} | {kind: bus, id} | {kind: bus, name} | {kind: input, name} | {kind: output, name} | name} — the tracks using an input or output path. A bus is used by a track that feeds it or reads it; a hardware input by tracks with that input; an output by tracks with that output (the first output is the main output). A plain name is read as track.output reads it: main, a bus, else an output path when one has that name, else a hardware input", has_tracks, |e, p| {
            let (_, tracks) = users(e, p, "track.path_users")?;
            Ok(json!({"tracks": tracks}))
        }),
        cmd!(noundo "track.select_using_path", "Select Tracks Using Path", [], None, "{path: {kind: main} | {kind: bus, id} | {kind: bus, name} | {kind: input, name} | {kind: output, name} | name} — the tracks using an input or output path. A bus is used by a track that feeds it or reads it; a hardware input by tracks with that input; an output by tracks with that output (the first output is the main output). A plain name is read as track.output reads it: main, a bus, else an output path when one has that name, else a hardware input", has_tracks, select),
        cmd!(
            "track.show_using_path",
            "Show Tracks Using Path",
            [],
            None,
            "{path: {kind: main} | {kind: bus, id} | {kind: bus, name} | {kind: input, name} | {kind: output, name} | name} — the tracks using an input or output path. A bus is used by a track that feeds it or reads it; a hardware input by tracks with that input; an output by tracks with that output (the first output is the main output). A plain name is read as track.output reads it: main, a bus, else an output path when one has that name, else a hardware input",
            has_tracks,
            |e, p| show(e, p, false)
        ),
        cmd!(
            "track.show_only_using_path",
            "Show Only Tracks Using Path",
            [],
            None,
            "{path: {kind: main} | {kind: bus, id} | {kind: bus, name} | {kind: input, name} | {kind: output, name} | name} — the tracks using an input or output path. A bus is used by a track that feeds it or reads it; a hardware input by tracks with that input; an output by tracks with that output (the first output is the main output). A plain name is read as track.output reads it: main, a bus, else an output path when one has that name, else a hardware input",
            has_tracks,
            |e, p| show(e, p, true)
        ),
    ]
}

/// An input or output path, named so that a bus, a hardware input and an output that share a
/// name stay apart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathRef {
    /// The main output, which is also the first output path.
    Main,
    /// A bus, used on either side.
    Bus(BusId),
    /// A hardware input, used on the input side only.
    Input(String),
    /// An output path, used on the output side only.
    Output(String),
}

impl PathRef {
    /// The path a track's input (`input`) or output selector shows; `None` for no route, for an
    /// instrument's auxiliary output picked as an input, and for the main output on the input side,
    /// which is not an input path.
    pub fn of_route(route: &Route, input: bool) -> Option<Self> {
        match route {
            Route::None | Route::Instrument { .. } => None,
            Route::Main if input => None,
            Route::Main => Some(Self::Main),
            Route::Bus(b) => Some(Self::Bus(*b)),
            Route::Hardware(h) if input => Some(Self::Input(h.clone())),
            Route::Hardware(h) => Some(Self::Output(h.clone())),
        }
    }

    /// The `path` parameter the path commands take for this path.
    pub fn to_param(&self) -> Value {
        match self {
            Self::Main => json!({"kind": "main"}),
            Self::Bus(b) => json!({"kind": "bus", "id": b.0}),
            Self::Input(name) => json!({"kind": "input", "name": name}),
            Self::Output(name) => json!({"kind": "output", "name": name}),
        }
    }

    /// Reads the `path` parameter: the typed object, or a plain name read as `track.output`
    /// reads it, falling back to a hardware input when no output path has that name.
    fn from_param(s: &Session, v: &Value, id: &str) -> Result<Self> {
        if let Some(name) = v.as_str() {
            return match super::track::parse_route(s, name) {
                Route::Hardware(h) if s.outputs.iter().any(|o| o.name.eq_ignore_ascii_case(&h)) => Ok(Self::Output(h)),
                Route::Hardware(h) => Ok(Self::Input(h)),
                route => Self::of_route(&route, false).ok_or_else(|| bad(id, "no track uses `none`: name a bus, an output or an input")),
            };
        }
        let name = || v.get("name").and_then(Value::as_str).map(str::to_string).ok_or_else(|| bad(id, "`path.name` required"));
        match v.get("kind").and_then(Value::as_str) {
            Some("main") => Ok(Self::Main),
            Some("bus") => match v.get("id").and_then(Value::as_u64) {
                Some(n) => s.bus(BusId(n)).map(|b| Self::Bus(b.id)).ok_or_else(|| bad(id, format!("no bus {n}"))),
                None => {
                    let n = name()?;
                    s.bus_by_name(&n).map(|b| Self::Bus(b.id)).ok_or_else(|| bad(id, format!("no bus `{n}`")))
                }
            },
            Some("input") => Ok(Self::Input(name()?)),
            Some("output") => Ok(Self::Output(name()?)),
            _ => Err(bad(id, "`path` is a name or {kind: main|bus|input|output, id?, name?}")),
        }
    }
}

/// Every track using `path`, in session order: a bus on either side, a hardware input on the
/// input side, an output path on the output side. The main output and the first output path,
/// by name, are one path. Names match without regard to case, as the engine looks them up.
pub fn tracks_using_path(s: &Session, path: &PathRef) -> Vec<TrackId> {
    let first = s.outputs.first().map(|o| o.name.as_str());
    let is_main = |name: &str| first.is_some_and(|f| f.eq_ignore_ascii_case(name));
    let main_side = match path {
        PathRef::Main => true,
        PathRef::Output(name) => is_main(name),
        _ => false,
    };
    let uses_output = |r: &Route| match (path, r) {
        (PathRef::Bus(b), Route::Bus(r)) => b == r,
        (_, Route::Main) => main_side,
        (_, Route::Hardware(h)) if main_side => is_main(h),
        (PathRef::Output(name), Route::Hardware(h)) => name.eq_ignore_ascii_case(h),
        _ => false,
    };
    let uses_input = |r: &Route| match (path, r) {
        (PathRef::Bus(b), Route::Bus(r)) => b == r,
        (PathRef::Input(name), Route::Hardware(h)) => name.eq_ignore_ascii_case(h),
        _ => false,
    };
    // A MIDI or instrument track's input is a MIDI device and channel, not an audio path.
    s.tracks.iter().filter(|t| (!t.kind.is_midi() && uses_input(&t.mixer.input)) || uses_output(&t.mixer.output)).map(|t| t.id).collect()
}

/// The `path` parameter, with the tracks using it; an error when no track does.
fn users(e: &Engine, p: &Value, id: &str) -> Result<(PathRef, Vec<TrackId>)> {
    let v = p.get("path").ok_or_else(|| bad(id, "`path` required"))?;
    let s = e.session();
    let path = PathRef::from_param(s, v, id)?;
    let tracks = tracks_using_path(s, &path);
    if tracks.is_empty() {
        return Err(bad(id, format!("no track uses {v}")));
    }
    Ok((path, tracks))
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

/// How far up a track's folder chain reaches, read through `index` so each step is one lookup.
/// `shown` is what `Session::track_shown` answers; `reachable` is whether opening the folders and
/// clearing Hide would show the track, false when the chain does not end within the 64 levels
/// `track_shown` walks (a hostile or very deep file).
struct Reach {
    shown: bool,
    reachable: bool,
}

fn reach(index: &HashMap<TrackId, &Track>, t: &Track, mut on_folder: impl FnMut(&Track)) -> Reach {
    let mut open = true;
    let mut folder = t.folder;
    for _ in 0..64 {
        let Some(parent) = folder.and_then(|id| index.get(&id)) else {
            return Reach { shown: !t.hidden && open, reachable: true };
        };
        on_folder(parent);
        open &= parent.folder_open;
        folder = parent.folder;
    }
    Reach { shown: false, reachable: false }
}

fn index(s: &Session) -> HashMap<TrackId, &Track> {
    s.tracks.iter().map(|t| (t.id, t)).collect()
}

/// What the path's menu needs to know, in one pass over the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PathView {
    /// The number of tracks using the path.
    pub users: usize,
    /// Some track using the path is not shown and Show can show it.
    pub any_hidden: bool,
    /// Some track not using the path is shown.
    pub others_visible: bool,
}

/// The tracks using `path` and how they and the other tracks are shown.
pub fn path_view(s: &Session, path: &PathRef) -> PathView {
    let users: HashSet<TrackId> = tracks_using_path(s, path).into_iter().collect();
    let index = index(s);
    let mut view = PathView { users: users.len(), ..PathView::default() };
    for t in &s.tracks {
        let r = reach(&index, t, |_| {});
        if users.contains(&t.id) {
            view.any_hidden |= !r.shown && r.reachable;
        } else {
            view.others_visible |= r.shown;
        }
    }
    view
}

/// Shows the tracks using the path, opening the folders that hold them; with `only`, also hides
/// every other track, those folders included (a hidden folder that is open still shows its
/// tracks). When every track already looks so, the document is left alone, so a repeated call
/// adds no undo step and keeps the redo history. `not_shown` lists users nested too deep to show.
fn show(e: &mut Engine, p: &Value, only: bool) -> Result<Value> {
    let id = if only { "track.show_only_using_path" } else { "track.show_using_path" };
    let (_, tracks) = users(e, p, id)?;
    let s = e.session();
    let users: HashSet<TrackId> = tracks.iter().copied().collect();
    let index = index(s);
    let mut folders = HashSet::new();
    let mut not_shown = Vec::new();
    for t in tracks.iter().filter_map(|t| index.get(t)) {
        let mut chain = Vec::new();
        if reach(&index, t, |f| chain.push(f.id)).reachable {
            folders.extend(chain);
        } else {
            not_shown.push(t.id);
        }
    }
    let target = |t: &Track| {
        let user = users.contains(&t.id);
        let hidden = if user { false } else { only || t.hidden };
        (hidden, t.folder_open || folders.contains(&t.id))
    };
    let hidden: Vec<TrackId> = s.tracks.iter().filter(|t| only && target(t).0).map(|t| t.id).collect();
    let opened: Vec<TrackId> = s.tracks.iter().filter(|t| !t.folder_open && folders.contains(&t.id)).map(|t| t.id).collect();
    if s.tracks.iter().any(|t| target(t) != (t.hidden, t.folder_open)) {
        for t in &mut e.session_mut().tracks {
            (t.hidden, t.folder_open) = target(t);
        }
    }
    Ok(json!({"tracks": tracks, "hidden": hidden, "opened": opened, "not_shown": not_shown}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn new_track(e: &mut Engine, name: &str, kind: &str) -> u64 {
        e.execute("track.new", &json!({"name": name, "kind": kind})).unwrap()["tracks"][0].as_u64().unwrap()
    }

    fn ids(v: &Value) -> Vec<u64> {
        v["tracks"].as_array().unwrap().iter().filter_map(Value::as_u64).collect()
    }

    fn users(e: &mut Engine, path: Value) -> Vec<u64> {
        ids(&e.execute("track.path_users", &json!({"path": path})).unwrap())
    }

    fn hidden(e: &Engine) -> Vec<u64> {
        e.session().tracks.iter().filter(|t| t.hidden).map(|t| t.id.0).collect()
    }

    /// Kick and Snare feed bus "Drums", the aux Verb reads it, and Vox and Pad go to the main output.
    fn engine() -> (Engine, [u64; 5]) {
        let mut e = Engine::default();
        let ids = ["Kick", "Snare", "Verb", "Vox", "Pad"].map(|n| new_track(&mut e, n, if n == "Verb" { "aux" } else { "audio" }));
        e.execute("track.output", &json!({"tracks": [ids[0], ids[1]], "output": "Drums"})).unwrap();
        e.execute("track.input", &json!({"tracks": [ids[2]], "input": "Drums"})).unwrap();
        e.execute("track.output", &json!({"tracks": [ids[3], ids[4]], "output": "main"})).unwrap();
        (e, ids)
    }

    #[test]
    fn a_bus_is_used_by_the_tracks_feeding_it_and_the_track_reading_it() {
        let (mut e, [kick, snare, verb, ..]) = engine();
        let bus = e.session().bus_by_name("Drums").unwrap().id.0;
        assert_eq!(users(&mut e, json!({"kind": "bus", "id": bus})), [kick, snare, verb]);
        assert_eq!(users(&mut e, json!("drums")), [kick, snare, verb], "a plain name, in any case");
    }

    /// The main output and the first output path, by its name, are one path, in either form.
    #[test]
    fn main_and_the_first_output_are_one_path() {
        let mut e = Engine::default();
        let first = e.session().outputs[0].name.clone();
        e.execute("setup.io", &json!({"action": "rename_output", "name": first, "new_name": "Monitor"})).unwrap();
        let on_main = new_track(&mut e, "A", "audio");
        let by_name = new_track(&mut e, "B", "audio");
        let elsewhere = new_track(&mut e, "C", "audio");
        e.execute("track.output", &json!({"tracks": [on_main], "output": "main"})).unwrap();
        e.execute("track.output", &json!({"tracks": [by_name], "output": "Monitor", "create_bus": false})).unwrap();
        e.execute("track.output", &json!({"tracks": [elsewhere], "output": "none"})).unwrap();
        let s = e.session();
        assert_eq!(s.track(TrackId(on_main)).unwrap().mixer.output, Route::Main);
        assert_eq!(s.track(TrackId(by_name)).unwrap().mixer.output, Route::Hardware("Monitor".into()));
        for path in [json!({"kind": "main"}), json!({"kind": "output", "name": "Monitor"}), json!("main"), json!("monitor")] {
            assert_eq!(users(&mut e, path.clone()), [on_main, by_name], "{path}");
        }
    }

    #[test]
    fn select_picks_exactly_the_tracks_using_the_path() {
        let (mut e, [kick, snare, verb, vox, _]) = engine();
        e.execute("edit.select", &json!({"tracks": [kick, vox], "exact": true})).unwrap();
        e.execute("track.group", &json!({"tracks": [kick, vox]})).unwrap();
        e.execute("track.select_using_path", &json!({"path": "Drums"})).unwrap();
        let selected: Vec<u64> = e.session().edit.selected_tracks.iter().map(|t| t.0).collect();
        assert_eq!(selected, [kick, snare, verb], "an edit group must not pull Vox in");
    }

    /// Show unhides the hidden track using the path and leaves the hidden one that does not.
    #[test]
    fn show_unhides_only_the_tracks_using_the_path_and_undo_restores_them() {
        let (mut e, [kick, _, _, vox, _]) = engine();
        e.execute("track.hide", &json!({"tracks": [kick, vox], "hidden": true})).unwrap();
        e.execute("track.show_using_path", &json!({"path": "Drums"})).unwrap();
        assert_eq!(hidden(&e), [vox]);
        assert!(e.undo());
        assert_eq!(hidden(&e), [kick, vox]);
    }

    /// Show again, with nothing left to show, changes nothing: it adds no undo step, and the
    /// redo history it finds stays.
    #[test]
    fn a_show_that_changes_nothing_adds_no_undo_step_and_keeps_redo() {
        let (mut e, [kick, _, _, vox, _]) = engine();
        e.execute("track.hide", &json!({"tracks": [kick], "hidden": true})).unwrap();
        e.execute("track.show_using_path", &json!({"path": "Drums"})).unwrap();
        e.execute("track.show_using_path", &json!({"path": "Drums"})).unwrap();
        e.execute("track.show_only_using_path", &json!({"path": "Drums"})).unwrap();
        e.execute("track.show_only_using_path", &json!({"path": "Drums"})).unwrap();
        assert!(e.undo());
        assert!(e.undo());
        assert_eq!(hidden(&e), [kick], "two undos reach the state before the first Show");
        // A redo history, then a Show with nothing to do: the redo is still there.
        e.execute("track.show_using_path", &json!({"path": "Drums"})).unwrap();
        e.execute("track.hide", &json!({"tracks": [vox], "hidden": true})).unwrap();
        assert!(e.undo());
        e.execute("track.show_using_path", &json!({"path": "Drums"})).unwrap();
        assert!(e.redo(), "the no-op Show kept the redo history");
        assert_eq!(hidden(&e), [vox]);
    }

    /// A track using the path inside a closed folder, itself in a closed folder, is shown by
    /// opening both folders, and undo closes them again. Show only opens them too but hides
    /// them, as every track not using the path; their tracks still show.
    #[test]
    fn show_opens_the_closed_folders_holding_the_tracks_using_the_path() {
        let (mut e, [kick, snare, verb, _, pad]) = engine();
        let outer = new_track(&mut e, "Outer", "folder");
        let inner = new_track(&mut e, "Inner", "folder");
        let other = new_track(&mut e, "Other", "folder");
        e.execute("track.move_to_folder", &json!({"tracks": [kick], "folder": inner})).unwrap();
        e.execute("track.move_to_folder", &json!({"tracks": [inner], "folder": outer})).unwrap();
        e.execute("track.move_to_folder", &json!({"tracks": [pad], "folder": other})).unwrap();
        for f in [outer, inner, other] {
            e.execute("track.folder_toggle", &json!({"track": f, "open": false})).unwrap();
        }
        let shown = |e: &Engine| -> Vec<u64> { e.session().tracks.iter().filter(|t| e.session().track_shown(t)).map(|t| t.id.0).collect() };
        let open = |e: &Engine, f: u64| e.session().track(TrackId(f)).unwrap().folder_open;
        assert!(!shown(&e).contains(&kick));
        e.execute("track.show_using_path", &json!({"path": "Drums"})).unwrap();
        for t in [kick, snare, verb] {
            assert!(shown(&e).contains(&t), "{t} shown after Show");
        }
        assert!(!open(&e, other), "a folder holding no user stays closed");
        assert!(e.undo());
        assert!(!open(&e, outer) && !open(&e, inner), "undo closes the folders Show opened");
        assert!(!shown(&e).contains(&kick));
        e.execute("track.show_only_using_path", &json!({"path": "Drums"})).unwrap();
        let mut now = shown(&e);
        now.sort_unstable();
        assert_eq!(now, [kick, snare, verb], "Show only shows exactly the tracks using the path");
        assert!(open(&e, outer) && open(&e, inner), "the folders holding Kick are open");
    }

    /// `Session::track_shown` walks 64 folder levels: a track under 63 folders can be shown, one
    /// under 64 cannot. Show reports that one as not shown, and the menu does not offer Show for it.
    #[test]
    fn a_track_nested_too_deep_to_show_is_reported_and_not_offered() {
        let (mut e, [kick, snare, ..]) = engine();
        let folders: Vec<u64> = (0..64).map(|i| new_track(&mut e, &format!("F{i}"), "folder")).collect();
        for pair in folders.windows(2) {
            e.execute("track.move_to_folder", &json!({"tracks": [pair[1]], "folder": pair[0]})).unwrap();
        }
        e.execute("track.move_to_folder", &json!({"tracks": [snare], "folder": folders[62]})).unwrap();
        e.execute("track.move_to_folder", &json!({"tracks": [kick], "folder": folders[63]})).unwrap();
        e.execute("track.folder_toggle", &json!({"track": folders[0], "open": false})).unwrap();
        let r = e.execute("track.show_using_path", &json!({"path": "Drums"})).unwrap();
        let s = e.session();
        assert!(s.track_shown(s.track(TrackId(snare)).unwrap()), "63 folders deep is shown");
        assert_eq!(ids(&json!({"tracks": r["not_shown"]})), [kick], "64 folders deep is reported");
        let bus = s.bus_by_name("Drums").unwrap().id;
        assert!(!path_view(s, &PathRef::Bus(bus)).any_hidden, "Show is not offered for a track it cannot show");
    }

    /// Show only unhides the tracks using the path and hides every other track.
    #[test]
    fn show_only_shows_exactly_the_tracks_using_the_path_and_undo_restores_them() {
        let (mut e, [kick, _, _, vox, pad]) = engine();
        e.execute("track.hide", &json!({"tracks": [kick, vox], "hidden": true})).unwrap();
        e.execute("track.show_only_using_path", &json!({"path": "Drums"})).unwrap();
        assert_eq!(hidden(&e), [vox, pad]);
        assert!(e.undo());
        assert_eq!(hidden(&e), [kick, vox]);
    }

    /// A bus named like a hardware input stays a different path from that input.
    #[test]
    fn a_bus_named_like_a_hardware_input_is_another_path() {
        let mut e = Engine::default();
        let mic = new_track(&mut e, "Mic", "audio");
        e.execute("track.input", &json!({"tracks": [mic], "input": "In 1"})).unwrap();
        e.execute("setup.io", &json!({"action": "create_bus", "name": "In 1"})).unwrap();
        let ret = new_track(&mut e, "Return", "aux");
        e.execute("track.input", &json!({"tracks": [ret], "input": "In 1"})).unwrap();
        let bus = e.session().bus_by_name("In 1").unwrap().id;
        assert_eq!(e.session().track(TrackId(ret)).unwrap().mixer.input, Route::Bus(bus));
        assert_eq!(users(&mut e, json!({"kind": "input", "name": "In 1"})), [mic]);
        assert_eq!(users(&mut e, json!({"kind": "bus", "id": bus.0})), [ret]);
        e.execute("track.show_only_using_path", &json!({"path": {"kind": "input", "name": "In 1"}})).unwrap();
        assert_eq!(hidden(&e), [ret], "isolating the input keeps the track it was opened from");
    }

    /// A hardware input and an output path with the same name are matched on their own side only.
    #[test]
    fn an_input_and_an_output_with_one_name_are_two_paths() {
        let mut e = Engine::default();
        e.execute("setup.io", &json!({"action": "create_output", "name": "In 1", "first_channel": 2})).unwrap();
        let mic = new_track(&mut e, "Mic", "audio");
        let spk = new_track(&mut e, "Speaker", "audio");
        e.execute("track.input", &json!({"tracks": [mic], "input": "In 1"})).unwrap();
        e.execute("track.output", &json!({"tracks": [spk], "output": "In 1", "create_bus": false})).unwrap();
        e.execute("track.input", &json!({"tracks": [spk], "input": "none"})).unwrap();
        e.execute("track.output", &json!({"tracks": [mic], "output": "none"})).unwrap();
        assert_eq!(users(&mut e, json!({"kind": "input", "name": "In 1"})), [mic]);
        assert_eq!(users(&mut e, json!({"kind": "output", "name": "In 1"})), [spk]);
    }

    /// Renaming an output renames it on a track that named it in another case.
    #[test]
    fn renaming_an_output_follows_tracks_that_name_it_in_another_case() {
        let mut e = Engine::default();
        e.execute("setup.io", &json!({"action": "create_output", "name": "Monitor", "first_channel": 2})).unwrap();
        let t = new_track(&mut e, "Talkback", "audio");
        e.execute("track.output", &json!({"tracks": [t], "output": "monitor", "create_bus": false})).unwrap();
        e.execute("setup.io", &json!({"action": "rename_output", "name": "Monitor", "new_name": "Studio"})).unwrap();
        assert_eq!(e.session().track(TrackId(t)).unwrap().mixer.output, Route::Hardware("Studio".into()));
        assert_eq!(users(&mut e, json!({"kind": "output", "name": "Studio"})), [t]);
    }

    /// An output cannot be renamed to another output's name, in any case, since tracks naming
    /// either would then share one path; changing only the case of its own name is fine.
    #[test]
    fn renaming_an_output_to_another_outputs_name_is_refused() {
        let mut e = Engine::default();
        let first = e.session().outputs[0].name.clone();
        e.execute("setup.io", &json!({"action": "create_output", "name": "Headphones", "first_channel": 2})).unwrap();
        let before = e.session().outputs.clone();
        let clash = first.to_uppercase();
        assert!(e.execute("setup.io", &json!({"action": "rename_output", "name": "Headphones", "new_name": clash})).is_err());
        assert_eq!(e.session().outputs, before);
        e.execute("setup.io", &json!({"action": "rename_output", "name": "Headphones", "new_name": "HEADPHONES"})).unwrap();
        assert!(e.session().outputs.iter().any(|o| o.name == "HEADPHONES"));
    }

    /// A bus can change only the case of its own name, but not take another bus's name.
    #[test]
    fn a_bus_can_be_renamed_to_its_own_name_in_another_case() {
        let (mut e, [kick, ..]) = engine();
        e.execute("track.output", &json!({"tracks": [kick], "output": "Keys"})).unwrap();
        assert!(e.execute("setup.io", &json!({"action": "rename_bus", "name": "Keys", "new_name": "drums"})).is_err());
        e.execute("setup.io", &json!({"action": "rename_bus", "name": "Drums", "new_name": "DRUMS"})).unwrap();
        assert!(e.session().busses.iter().any(|b| b.name == "DRUMS"), "{:?}", e.session().busses);
    }

    /// A MIDI or instrument track's stored input is not an audio input path; its output still is.
    #[test]
    fn a_midi_tracks_input_does_not_use_an_audio_input() {
        let mut e = Engine::default();
        let mic = new_track(&mut e, "Mic", "audio");
        let synth = new_track(&mut e, "Synth", "instrument");
        e.execute("track.input", &json!({"tracks": [mic, synth], "input": "In 1"})).unwrap();
        e.execute("track.output", &json!({"tracks": [mic, synth], "output": "main"})).unwrap();
        assert_eq!(e.session().track(TrackId(synth)).unwrap().mixer.input, Route::Hardware("In 1".into()));
        assert_eq!(users(&mut e, json!({"kind": "input", "name": "In 1"})), [mic]);
        assert_eq!(users(&mut e, json!({"kind": "main"})), [mic, synth]);
    }

    #[test]
    fn an_unused_missing_or_malformed_path_is_an_error_and_changes_nothing() {
        let (mut e, _) = engine();
        e.execute("setup.io", &json!({"action": "create_bus", "name": "Spare"})).unwrap();
        let before = e.session().clone();
        let paths = [
            json!("Spare"),
            json!("Nowhere"),
            json!("none"),
            json!(""),
            json!({"kind": "bus", "id": 999_999}),
            json!({"kind": "bus", "name": "Nowhere"}),
            json!({"kind": "input"}),
            json!({"kind": "nope", "name": "x"}),
            json!(7),
        ];
        for path in paths {
            assert!(e.execute("track.show_only_using_path", &json!({"path": path})).is_err(), "{path}");
            assert!(e.execute("track.select_using_path", &json!({"path": path})).is_err(), "{path}");
        }
        assert!(e.execute("track.select_using_path", &json!({})).is_err());
        assert_eq!(e.session().tracks, before.tracks);
        assert_eq!(e.session().edit, before.edit);
    }
}
