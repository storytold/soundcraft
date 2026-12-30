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
        cmd!(query "track.path_users", "Tracks Using Path", [], None, "{path: {kind: main} | {kind: bus, id} | {kind: bus, name} | {kind: input, name} | {kind: output, name} | name} — the tracks using an input or output path. A bus is used by a track that feeds it (by its output or a send) or reads it; a hardware input by tracks with that input; an output by tracks with that output (the first output is the main output). A plain name is read as track.output reads it: main, a bus, else an output path when one has that name, else a hardware input", has_tracks, |e, p| {
            let (_, tracks) = users(e, p, "track.path_users")?;
            Ok(json!({"tracks": tracks}))
        }),
        cmd!(noundo "track.select_using_path", "Select Tracks Using Path", [], None, "{path: {kind: main} | {kind: bus, id} | {kind: bus, name} | {kind: input, name} | {kind: output, name} | name} — the tracks using an input or output path. A bus is used by a track that feeds it (by its output or a send) or reads it; a hardware input by tracks with that input; an output by tracks with that output (the first output is the main output). A plain name is read as track.output reads it: main, a bus, else an output path when one has that name, else a hardware input", has_tracks, select),
        cmd!(
            "track.show_using_path",
            "Show Tracks Using Path",
            [],
            None,
            "{path: {kind: main} | {kind: bus, id} | {kind: bus, name} | {kind: input, name} | {kind: output, name} | name} — the tracks using an input or output path. A bus is used by a track that feeds it (by its output or a send) or reads it; a hardware input by tracks with that input; an output by tracks with that output (the first output is the main output). A plain name is read as track.output reads it: main, a bus, else an output path when one has that name, else a hardware input. Returns {tracks, hidden, opened, unreachable}: `unreachable` lists the tracks using the path that cannot be shown, being nested in 64 or more enclosing folders; the others are still shown",
            has_tracks,
            |e, p| show(e, p, false)
        ),
        cmd!(
            "track.show_only_using_path",
            "Show Only Tracks Using Path",
            [],
            None,
            "{path: {kind: main} | {kind: bus, id} | {kind: bus, name} | {kind: input, name} | {kind: output, name} | name} — the tracks using an input or output path. A bus is used by a track that feeds it (by its output or a send) or reads it; a hardware input by tracks with that input; an output by tracks with that output (the first output is the main output). A plain name is read as track.output reads it: main, a bus, else an output path when one has that name, else a hardware input",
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

/// Whether the sound of `t` goes to its output: a track with an audio path does, and a MIDI track with an instrument of
/// its own. Any other track (video, VCA, MIDI) has the default output `Main` without using it.
pub fn feeds_output(t: &Track) -> bool {
    t.kind.is_audio_path() || (t.kind.is_midi() && t.instrument.is_some())
}

/// Every track using `path`, in session order: a bus on either side, a hardware input on the
/// input side, an output path on the output side; only tracks that feed an output count. A send counts as the output side, so a track
/// sending to a bus uses it. The main output and the first output path,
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
    // A send feeds its target as an output does. A MIDI or instrument track's input is a MIDI
    // device and channel, not an audio path.
    let sends = |t: &Track| t.mixer.sends.iter().flatten().any(|send| uses_output(&send.target));
    s.tracks
        .iter()
        .filter(|t| feeds_output(t) && ((!t.kind.is_midi() && uses_input(&t.mixer.input)) || uses_output(&t.mixer.output) || sends(t)))
        .map(|t| t.id)
        .collect()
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

/// Every folder holding one of `users`, at any level, read through an id index so each level is
/// one lookup. The walk stops after 64 levels, as `Session::track_shown` does, so a cyclic chain
/// in a hostile file cannot loop.
fn folders_holding(s: &Session, users: &HashSet<TrackId>) -> HashSet<TrackId> {
    let index: HashMap<TrackId, &Track> = s.tracks.iter().map(|t| (t.id, t)).collect();
    let mut folders = HashSet::new();
    for t in s.tracks.iter().filter(|t| users.contains(&t.id)) {
        let mut folder = t.folder;
        for _ in 0..64 {
            let Some(parent) = folder.and_then(|id| index.get(&id)) else { break };
            folders.insert(parent.id);
            folder = parent.folder;
        }
    }
    folders
}

/// Whether track `t` shows once it is unhidden and every folder holding it is open:
/// `Session::track_shown` follows at most 64 folder links, so a deeper or cyclic chain, as a
/// hostile file can hold, never shows. `index` maps ids to tracks, so each link is one lookup.
fn within_reach(index: &HashMap<TrackId, &Track>, t: &Track) -> bool {
    let mut folder = t.folder;
    for _ in 0..64 {
        let Some(parent) = folder.and_then(|id| index.get(&id)) else { return true };
        folder = parent.folder;
    }
    false
}

/// Whether track `id` can ever be shown, by the rule of `within_reach`: a hidden track, or one in
/// a closed folder, still can, once revealed; one nested too deeply or in a cycle never can.
pub(super) fn can_be_shown(s: &Session, id: TrackId) -> bool {
    let index: HashMap<TrackId, &Track> = s.tracks.iter().map(|t| (t.id, t)).collect();
    index.get(&id).is_some_and(|t| within_reach(&index, t))
}

/// The tracks in `users`, in session order, that no Show can show (see `within_reach`). Show
/// reports them; Show only refuses when there is any, rather than hide the other tracks, and the
/// menu offers it disabled then. One check for all three, so they agree.
fn unreachable_users(s: &Session, users: &HashSet<TrackId>) -> Vec<TrackId> {
    let index: HashMap<TrackId, &Track> = s.tracks.iter().map(|t| (t.id, t)).collect();
    s.tracks.iter().filter(|t| users.contains(&t.id) && !within_reach(&index, t)).map(|t| t.id).collect()
}

/// The `(hidden, folder_open)` Show (`only` false) or Show only (`only` true) leaves track `t`
/// with: users shown, the folders holding them open; with `only`, every other track hidden, those
/// folders included (an open folder shows its tracks even when its own row is hidden).
fn show_target(t: &Track, users: &HashSet<TrackId>, folders: &HashSet<TrackId>, only: bool) -> (bool, bool) {
    let hidden = !users.contains(&t.id) && (only || t.hidden);
    (hidden, t.folder_open || folders.contains(&t.id))
}

/// What the path's menu needs to know, worked out as the commands work it out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PathView {
    /// The number of tracks using the path.
    pub users: usize,
    /// Show would change something.
    pub show: bool,
    /// Show only would change something and can show every track using the path, so the
    /// command would not refuse it.
    pub show_only: bool,
}

/// The tracks using `path`, whether Show would change anything, and whether Show only would
/// change anything and be accepted: one pass over the session, as the menu is built every frame
/// it stays open.
pub fn path_view(s: &Session, path: &PathRef) -> PathView {
    let users: HashSet<TrackId> = tracks_using_path(s, path).into_iter().collect();
    let folders = folders_holding(s, &users);
    let changes = |only| s.tracks.iter().any(|t| show_target(t, &users, &folders, only) != (t.hidden, t.folder_open));
    PathView { users: users.len(), show: changes(false), show_only: changes(true) && unreachable_users(s, &users).is_empty() }
}

/// Shows the tracks using the path, opening the folders that hold them; with `only`, also hides
/// every other track (see `show_target`). When every track already looks so, the document is
/// left alone, so a repeated call adds no undo step and keeps the redo history.
fn show(e: &mut Engine, p: &Value, only: bool) -> Result<Value> {
    let id = if only { "track.show_only_using_path" } else { "track.show_using_path" };
    let (_, tracks) = users(e, p, id)?;
    let s = e.session();
    let users: HashSet<TrackId> = tracks.iter().copied().collect();
    // Show only must not hide the other tracks unless every track using the path is then shown;
    // Show shows the others and names these.
    let unreachable = unreachable_users(s, &users);
    if only && !unreachable.is_empty() {
        return Err(bad(id, "a track using this path is nested in too many folders to be shown, so no track was hidden"));
    }
    let folders = folders_holding(s, &users);
    let target = |t: &Track| show_target(t, &users, &folders, only);
    let hidden: Vec<TrackId> = s.tracks.iter().filter(|t| only && target(t).0).map(|t| t.id).collect();
    let opened: Vec<TrackId> = s.tracks.iter().filter(|t| !t.folder_open && folders.contains(&t.id)).map(|t| t.id).collect();
    if s.tracks.iter().any(|t| target(t) != (t.hidden, t.folder_open)) {
        for t in &mut e.session_mut().tracks {
            (t.hidden, t.folder_open) = target(t);
        }
    }
    Ok(json!({"tracks": tracks, "hidden": hidden, "opened": opened, "unreachable": unreachable}))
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
        e.execute("track.output", &json!({"tracks": [ids[0], ids[1]], "output": "Drums", "create_bus": true})).unwrap();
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
        // `track.output` takes the main path's name as the main route; a session saved by an
        // older build can still hold the name.
        let named = new_track(&mut e, "D", "audio");
        e.session_mut().track_mut(TrackId(named)).unwrap().mixer.output = Route::Hardware("Monitor".into());
        let s = e.session();
        assert_eq!(s.track(TrackId(on_main)).unwrap().mixer.output, Route::Main);
        assert_eq!(s.track(TrackId(by_name)).unwrap().mixer.output, Route::Main);
        for path in [json!({"kind": "main"}), json!({"kind": "output", "name": "Monitor"}), json!("main"), json!("monitor")] {
            assert_eq!(users(&mut e, path.clone()), [on_main, by_name, named], "{path}");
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

    /// A track using the path nested in more folders than a track can be shown through (as a
    /// hostile file can hold) cannot be shown, so Show only refuses rather than hide every other
    /// track: a visible track stays visible, and Undo and Redo are as they were.
    #[test]
    fn show_only_that_cannot_show_its_target_changes_nothing() {
        let (mut e, [kick, snare, verb, vox, _]) = engine();
        // Snare and Verb leave the path, so Kick, buried below, is its only user.
        e.execute("track.output", &json!({"tracks": [snare], "output": "main"})).unwrap();
        e.execute("track.input", &json!({"tracks": [verb], "input": "none"})).unwrap();
        let mut parent = None;
        for i in 0..64 {
            let f = new_track(&mut e, &format!("F{i}"), "folder");
            if let Some(p) = parent {
                e.session_mut().tracks.iter_mut().find(|t| t.id.0 == f).unwrap().folder = Some(TrackId(p));
            }
            parent = Some(f);
        }
        e.session_mut().tracks.iter_mut().find(|t| t.id.0 == kick).unwrap().folder = parent.map(TrackId);
        e.execute("track.hide", &json!({"tracks": [kick], "hidden": true})).unwrap();
        e.execute("track.hide", &json!({"tracks": [snare], "hidden": true})).unwrap();
        assert!(e.undo());
        let (undo, redo) = (e.undo_history(), e.redo_label().map(str::to_string));
        let before = e.session().tracks.clone();
        assert!(e.session().track_shown(e.session().track(TrackId(vox)).unwrap()));
        let bus = e.session().bus_by_name("Drums").unwrap().id;
        assert!(!path_view(e.session(), &PathRef::Bus(bus)).show_only, "the menu offers Show only disabled, as the command refuses it");
        let err = e.execute("track.show_only_using_path", &json!({"path": "Drums"}));
        assert!(err.is_err(), "Show only refuses when it cannot show its target: {err:?}");
        assert_eq!(e.session().tracks, before, "nothing was hidden or opened");
        assert!(e.session().track_shown(e.session().track(TrackId(vox)).unwrap()), "Vox is still shown");
        assert_eq!((e.undo_history(), e.redo_label().map(str::to_string)), (undo, redo), "Undo and Redo are unchanged");
    }

    /// Show still shows the tracks using the path that it can, and names in `unreachable` the
    /// one nested in more folders than a track can be shown through, so a caller can tell the
    /// result is partial; a Show that reaches every user reports none.
    #[test]
    fn show_names_the_tracks_using_the_path_that_it_cannot_show() {
        let (mut e, [kick, snare, _, vox, _]) = engine();
        let mut parent = None;
        for i in 0..64 {
            let f = new_track(&mut e, &format!("F{i}"), "folder");
            if let Some(p) = parent {
                e.session_mut().tracks.iter_mut().find(|t| t.id.0 == f).unwrap().folder = Some(TrackId(p));
            }
            parent = Some(f);
        }
        e.session_mut().tracks.iter_mut().find(|t| t.id.0 == kick).unwrap().folder = parent.map(TrackId);
        e.execute("track.hide", &json!({"tracks": [kick, snare, vox], "hidden": true})).unwrap();
        let r = e.execute("track.show_using_path", &json!({"path": "Drums"})).unwrap();
        let unreachable: Vec<u64> = r["unreachable"].as_array().expect("an `unreachable` list").iter().filter_map(Value::as_u64).collect();
        assert_eq!(unreachable, [kick], "{r}");
        let s = e.session();
        assert!(s.track_shown(s.track(TrackId(snare)).unwrap()), "the reachable user is shown");
        assert!(!s.track_shown(s.track(TrackId(kick)).unwrap()), "Kick cannot be shown");
        let r = e.execute("track.show_using_path", &json!({"path": "main"})).unwrap();
        assert_eq!(r["unreachable"], json!([]), "every user of main is shown: {r}");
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
        e.execute("track.output", &json!({"tracks": [kick], "output": "Keys", "create_bus": true})).unwrap();
        assert!(e.execute("setup.io", &json!({"action": "rename_bus", "name": "Keys", "new_name": "drums"})).is_err());
        e.execute("setup.io", &json!({"action": "rename_bus", "name": "Drums", "new_name": "DRUMS"})).unwrap();
        assert!(e.session().busses.iter().any(|b| b.name == "DRUMS"), "{:?}", e.session().busses);
    }

    /// A loaded session can hold buses whose names differ only in case. Renaming one of them to
    /// a case variant of the other is a clash, and the exact name picks which bus is renamed.
    #[test]
    fn renaming_one_of_two_buses_differing_in_case_to_the_others_name_is_refused() {
        let mut e = Engine::default();
        let fmt = soundcraft_model::ChannelFormat::Stereo;
        let upper = e.session_mut().add_bus("Verb", fmt);
        // `add_bus` refuses a case variant, as a loaded file need not: set the name directly.
        let lower = e.session_mut().add_bus("Other", fmt);
        if let Some(b) = e.session_mut().busses.iter_mut().find(|b| b.id == lower) {
            b.name = "verb".into();
        }
        assert!(e.execute("setup.io", &json!({"action": "rename_bus", "name": "Verb", "new_name": "VERB"})).is_err());
        e.execute("setup.io", &json!({"action": "rename_bus", "name": "verb", "new_name": "Room"})).unwrap();
        let name = |id| e.session().bus(id).unwrap().name.clone();
        assert_eq!((name(upper), name(lower)), ("Verb".to_string(), "Room".to_string()));
    }

    /// A track sending to a bus uses it, as one routing its output there does.
    #[test]
    fn a_track_sending_to_a_bus_uses_it() {
        let (mut e, [kick, snare, verb, vox, pad]) = engine();
        e.execute("mix.send", &json!({"track": vox, "bus": "Drums"})).unwrap();
        let bus = e.session().bus_by_name("Drums").unwrap().id.0;
        assert_eq!(users(&mut e, json!({"kind": "bus", "id": bus})), [kick, snare, verb, vox]);
        e.execute("track.show_only_using_path", &json!({"path": {"kind": "bus", "id": bus}})).unwrap();
        assert_eq!(hidden(&e), [pad], "Show only keeps the sending track");
    }

    /// A MIDI or instrument track's stored input is not an audio input path; its output still is.
    #[test]
    fn a_midi_tracks_input_does_not_use_an_audio_input() {
        let mut e = Engine::default();
        let mic = new_track(&mut e, "Mic", "audio");
        let synth = new_track(&mut e, "Synth", "instrument");
        e.execute("track.input", &json!({"tracks": [mic], "input": "In 1"})).unwrap();
        // `track.input` refuses an audio input here, but a session saved before it did can hold one.
        e.session_mut().track_mut(TrackId(synth)).unwrap().mixer.input = Route::Hardware("In 1".into());
        e.execute("track.output", &json!({"tracks": [mic, synth], "output": "main"})).unwrap();
        assert_eq!(users(&mut e, json!({"kind": "input", "name": "In 1"})), [mic]);
        assert_eq!(users(&mut e, json!({"kind": "main"})), [mic, synth]);
    }

    /// Video and VCA tracks carry the default output `Main` but have no audio path: they use
    /// neither Main nor a bus through a send, and Show only hides them. An instrument that a session
    /// file gives them makes no sound.
    #[test]
    fn tracks_without_an_audio_path_do_not_use_the_main_output() {
        use soundcraft_model::{ChannelFormat, Insert, SendSlot, TrackKind};
        let (mut e, [_, _, verb, vox, pad]) = engine();
        let bus = e.session().bus_by_name("Drums").unwrap().id;
        let extra = [TrackKind::Video, TrackKind::Vca].map(|kind| e.session_mut().add_track(kind, ChannelFormat::Mono, None));
        for id in extra {
            let t = e.session_mut().track_mut(id).unwrap();
            t.mixer.output = Route::Main;
            t.mixer.sends[0] = Some(SendSlot::new(Route::Bus(bus)));
            t.instrument = Some(Insert::new("drum_synth"));
        }
        assert_eq!(users(&mut e, json!({"kind": "main"})), [verb, vox, pad]);
        assert!(users(&mut e, json!({"kind": "bus", "id": bus.0})).iter().all(|u| !extra.iter().any(|x| x.0 == *u)));
        e.execute("track.show_only_using_path", &json!({"path": {"kind": "main"}})).unwrap();
        assert!(extra.iter().all(|id| e.session().track(*id).unwrap().hidden));
    }

    /// The instrument of a MIDI track plays into the track's output and sends, so the track uses them. A MIDI track with no
    /// instrument uses neither.
    #[test]
    fn a_midi_track_uses_its_output_and_sends_when_it_has_an_instrument() {
        let (mut e, [kick, snare, verb, vox, pad]) = engine();
        let [synth, sending, cues] = ["Synth", "Sending", "Cues"].map(|n| new_track(&mut e, n, "midi"));
        e.execute("track.output", &json!({"tracks": [synth, cues], "output": "Drums"})).unwrap();
        for t in [sending, cues] {
            e.execute("mix.send", &json!({"track": t, "bus": "Drums"})).unwrap();
        }
        for t in [synth, sending] {
            e.execute("mix.instrument", &json!({"track": t, "plugin": "drum_synth"})).unwrap();
        }
        assert_eq!(users(&mut e, json!("Drums")), [kick, snare, verb, synth, sending]);
        assert_eq!(users(&mut e, json!("main")), [verb, vox, pad, sending]);
        e.execute("track.show_only_using_path", &json!({"path": "Drums"})).unwrap();
        assert_eq!(hidden(&e), [vox, pad, cues]);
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
