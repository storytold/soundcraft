//! Batch clip naming: the stages of the batch track rename, for clips. Preview and Apply use the same planner.

use super::batch_names::{Add, MAX_WORK_BYTES, Numbering, Replace, Stages, Trim, check_object, check_text_sizes};
use super::{CommandSpec, Engine, Result, Value, bad};
use serde::Deserialize;
use serde_json::json;
use soundcraft_model::{Clip, ClipId, MAX_NAME_CHARS, TrackId};
use std::collections::{HashMap, HashSet};

const APPLY: &str = "clip.batch_rename";
const PREVIEW: &str = "clip.batch_rename_preview";
/// More than tracks: a drum edit holds tens of thousands of clips.
const MAX_TARGETS: usize = 65_536;
const TOO_MANY: &str = "at most 65536 clips can be renamed together";

pub fn specs() -> Vec<CommandSpec> {
    let params = "{clips?: ids[], clip?: id, expected_revision?: u64, replace?: {clear?: false, find?: string, with?: string}, trim?: {beginning?: 0, end?: 0}, add?: {prefix?: string, suffix?: string}, numbering?: {position?: beginning|end, start?: 1, increment?: 1, places?: 1, separator?: string}} (default: the selected clips; numbered track by track, in time order; 65536 targets; clips may share a name)";
    vec![
        CommandSpec {
            id: APPLY,
            label: "Batch Rename Clips",
            menu: &["Clip"],
            shortcut: None,
            params,
            enabled: has_target,
            run: super::CommandRun::Immediate(apply),
            journal: true,
            undoable: true,
            view: false,
        },
        CommandSpec {
            id: PREVIEW,
            label: "Preview Batch Clip Rename",
            menu: &[],
            shortcut: None,
            params,
            enabled: has_target,
            run: super::CommandRun::Immediate(preview),
            journal: false,
            undoable: false,
            view: false,
        },
    ]
}

fn has_target(e: &Engine) -> std::result::Result<(), String> {
    if e.target_clips().iter().any(|id| e.session().find_clip(*id).is_some()) { Ok(()) } else { Err("select one or more clips first".into()) }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Params {
    clips: Option<Vec<ClipId>>,
    clip: Option<ClipId>,
    expected_revision: Option<u64>,
    replace: Option<Replace>,
    trim: Option<Trim>,
    add: Option<Add>,
    numbering: Option<Numbering>,
}

struct Row {
    id: ClipId,
    track: TrackId,
    old: String,
    name: String,
    changed: bool,
    error: Option<String>,
}

struct Plan {
    rows: Vec<Row>,
    revision: u64,
}

impl Plan {
    fn value(&self) -> Value {
        json!({
            "revision": self.revision,
            "valid": self.rows.iter().all(|r| r.error.is_none()),
            "changed": self.rows.iter().filter(|r| r.error.is_none() && r.changed).count(),
            "rows": self.rows.iter().map(|r| json!({"clip": r.id.0, "track": r.track.0, "old": r.old, "name": r.name, "error": r.error})).collect::<Vec<_>>()
        })
    }
}

/// The clips a batch names: the given ones, all of which must exist, or else those of the selection.
fn targets(e: &Engine, cmd: &str, clips: Option<Vec<ClipId>>, clip: Option<ClipId>) -> Result<HashSet<ClipId>> {
    let given = match (clips, clip) {
        (Some(_), Some(_)) => return Err(bad(cmd, "pass either `clip` or `clips`, not both")),
        (Some(clips), None) => clips,
        (None, Some(clip)) => vec![clip],
        (None, None) => {
            let selected: HashSet<ClipId> = e.target_clips().into_iter().collect();
            if selected.len() > MAX_TARGETS {
                return Err(bad(cmd, TOO_MANY));
            }
            return Ok(selected);
        }
    };
    let ids: HashSet<ClipId> = given.iter().copied().collect();
    if ids.len() != given.len() {
        return Err(bad(cmd, "a clip can appear only once in a batch"));
    }
    let found = e.session().tracks.iter().flat_map(|t| t.clips()).filter(|c| ids.contains(&c.id)).count();
    if found != ids.len() {
        return Err(bad(cmd, "one or more target clips no longer exist"));
    }
    Ok(ids)
}

/// These clips track by track, in time order: Bring to Front and Send to Back store a track's clips in another order.
fn in_naming_order<'a>(e: &'a Engine, ids: &HashSet<ClipId>) -> Vec<(TrackId, &'a Clip)> {
    let mut found = Vec::with_capacity(ids.len());
    for track in &e.session().tracks {
        let first = found.len();
        found.extend(track.clips().iter().filter(|c| ids.contains(&c.id)).map(|c| (track.id, c)));
        if let Some(clips) = found.get_mut(first..) {
            clips.sort_by_key(|(_, c)| (c.start, c.id.0));
        }
    }
    found
}

fn plan(e: &Engine, p: &Value, cmd: &str) -> Result<Plan> {
    // Only named parameters are read, so the checks below see all of them.
    check_object(p).map_err(|err| bad(cmd, err))?;
    // Bound the array and texts before deserializing them.
    if p.get("clips").and_then(Value::as_array).is_some_and(|clips| clips.len() > MAX_TARGETS) {
        return Err(bad(cmd, TOO_MANY));
    }
    // A wrong `clips` or `clip` is refused in the words the other clip commands use.
    super::clip_ids_param(e, cmd, p)?;
    check_text_sizes(p).map_err(|err| bad(cmd, err))?;
    let params = if p.is_null() { Params::default() } else { Params::deserialize(p).map_err(|err| bad(cmd, err.to_string()))? };
    if params.expected_revision.is_some_and(|r| r != e.revision) {
        return Err(bad(cmd, "session changed; preview the names again before applying"));
    }
    let stages = Stages::new(params.replace, params.trim, params.add, params.numbering).map_err(|err| bad(cmd, err))?;
    let ids = targets(e, cmd, params.clips, params.clip)?;
    let mut rows = Vec::with_capacity(ids.len());
    for (track, clip) in in_naming_order(e, &ids) {
        let (name, changed, error) = match stages.name(&clip.name, rows.len(), MAX_NAME_CHARS) {
            // A clip that keeps its name is never what stops the batch.
            Ok((name, _)) if name == clip.name => (name, false, None),
            Ok((name, error)) => (name, true, error),
            Err(err) => (String::new(), true, Some(err)),
        };
        // A hostile persisted name is not copied into the preview unboundedly.
        let old = clip.name.chars().take(MAX_WORK_BYTES).collect();
        rows.push(Row { id: clip.id, track, old, name, changed, error });
    }
    if rows.is_empty() {
        return Err(bad(cmd, "select one or more clips first"));
    }
    Ok(Plan { rows, revision: e.revision })
}

fn preview(e: &mut Engine, p: &Value) -> Result<Value> {
    Ok(plan(e, p, PREVIEW)?.value())
}

fn apply(e: &mut Engine, p: &Value) -> Result<Value> {
    let plan = plan(e, p, APPLY)?;
    if let Some(err) = plan.rows.iter().find_map(|r| r.error.as_deref()) {
        return Err(bad(APPLY, err));
    }
    let value = plan.value();
    let mut names: HashMap<ClipId, String> = plan.rows.into_iter().filter(|r| r.changed).map(|r| (r.id, r.name)).collect();
    if !names.is_empty() {
        for clip in e.session_mut().tracks.iter_mut().filter_map(|t| t.playlist_mut()).flat_map(|pl| pl.clips.iter_mut()) {
            if let Some(name) = names.remove(&clip.id) {
                clip.name = name;
            }
        }
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use soundcraft_model::{ChannelFormat, Session, SourceId, TrackKind};
    use std::sync::Arc;

    /// Two tracks of clips with these names, in time order, all selected in reverse; returns their ids in track order.
    fn engine(tracks: [&[&str]; 2]) -> (Engine, Vec<u64>) {
        let mut s = Session::default();
        let mut ids = Vec::new();
        for names in tracks {
            let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
            for (i, name) in names.iter().enumerate() {
                let c = Clip::audio(s.new_clip_id(), *name, SourceId(1), 0, i as i64 * 100, 100);
                ids.push(c.id.0);
                s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(c);
            }
        }
        s.edit.selected_clips = ids.iter().rev().map(|id| ClipId(*id)).collect();
        (Engine::new(s), ids)
    }

    fn names(e: &Engine) -> Vec<&str> {
        e.session().tracks.iter().flat_map(|t| t.clips()).map(|c| c.name.as_str()).collect()
    }

    #[test]
    fn numbers_run_track_by_track_in_time_and_one_undo_takes_them_back() {
        let (mut e, _) = engine([&["b", "a"], &["c"]]);
        let before = e.session().clone();
        let p = json!({"replace": {"clear": true}, "add": {"prefix": "Verse"}, "numbering": {"position": "end", "places": 2, "separator": " "}});
        let preview = e.execute(PREVIEW, &p).unwrap();
        assert_eq!(e.session(), &before, "a preview changes nothing");
        assert_eq!(e.execute(APPLY, &p).unwrap()["rows"], preview["rows"], "Apply does what the preview showed");
        assert_eq!(names(&e), ["Verse 01", "Verse 02", "Verse 03"]);
        let mut expected = before.clone();
        for (clip, name) in expected.tracks.iter_mut().flat_map(|t| t.playlist_mut().unwrap().clips.iter_mut()).zip(names(&e)) {
            clip.name = name.into();
        }
        assert_eq!(e.session(), &expected, "only the names change");
        assert!(e.undo());
        assert_eq!(e.session(), &before);
        assert!(e.undo_label().is_none(), "one undo step");
    }

    #[test]
    fn a_clip_brought_to_the_front_keeps_its_number_in_time() {
        let (mut e, ids) = engine([&["a", "b", "c"], &[]]);
        e.execute("clip.bring_to_front", &json!({"clips": [ids[0]]})).unwrap();
        e.execute(APPLY, &json!({"clips": ids, "replace": {"clear": true}, "numbering": {}})).unwrap();
        let mut by_time: Vec<_> = e.session().tracks[0].clips().iter().map(|c| (c.start, c.name.as_str())).collect();
        assert_ne!(by_time[0].0, 0, "the front clip is stored last");
        by_time.sort_unstable();
        assert_eq!(by_time.iter().map(|(_, name)| *name).collect::<Vec<_>>(), ["1", "2", "3"]);
    }

    #[test]
    fn clips_may_share_a_name_and_given_clips_leave_the_selection_alone() {
        let (mut e, ids) = engine([&["Kick_1", "Kick_2"], &["Snare"]]);
        e.execute(APPLY, &json!({"clips": [ids[1], ids[0]], "trim": {"end": 2}})).unwrap();
        assert_eq!(names(&e), ["Kick", "Kick", "Snare"]);
    }

    #[test]
    fn a_time_selection_names_the_clips_it_touches() {
        let (mut e, _) = engine([&["a", "b"], &["c"]]);
        let track = e.session().tracks[0].id;
        e.execute("edit.select", &json!({"tracks": [track.0], "start": 0, "end": 50})).unwrap();
        e.execute(APPLY, &json!({"add": {"suffix": "!"}})).unwrap();
        assert_eq!(names(&e), ["a!", "b", "c"]);
    }

    #[test]
    fn a_batch_with_one_bad_name_or_bad_parameters_changes_nothing() {
        let long = "x".repeat(MAX_NAME_CHARS);
        let (mut e, ids) = engine([&["Kick", &long], &["Snare"]]);
        let before = e.session_arc();
        let revision = e.revision;
        for p in [
            json!({"trim": {"beginning": 4}}),
            json!({"add": {"prefix": "a"}}),
            json!({"clips": [ids[0], ids[0]], "add": {"prefix": "a"}}),
            json!({"clips": [ids[0], 999_999], "add": {"prefix": "a"}}),
            json!({"clips": [ids[0]], "clip": ids[1], "add": {"prefix": "a"}}),
            json!({"clips": ["Kick"], "add": {"prefix": "a"}}),
            json!({"clips": [], "add": {"prefix": "a"}}),
            json!({"clip": ids[0], "expected_revision": revision + 1, "add": {"prefix": "a"}}),
            json!({"clip": ids[0], "add": {"prefix": "a".repeat(257)}}),
            json!({"clip": ids[0], "name": "a"}),
            json!({"clips": vec![ids[0]; MAX_TARGETS + 1]}),
            json!([[ids[0]], null, null, null, null, {"prefix": "a"}, null]),
            json!([ids[0]]),
            json!("Kick"),
        ] {
            assert!(e.execute(APPLY, &p).is_err());
            assert!(Arc::ptr_eq(&before, &e.session_arc()));
        }
        assert!(e.undo_label().is_none());
    }

    /// A number too large to count on stops the batch at a clip without a name too, which would seem to keep it.
    #[test]
    fn a_name_that_cannot_be_made_is_not_taken_for_one_that_stays() {
        let (mut e, _) = engine([&["a", ""], &[]]);
        let p = json!({"numbering": {"start": u64::MAX, "increment": 1}});
        let preview = e.execute(PREVIEW, &p).unwrap();
        assert!(preview["rows"][1]["error"].is_string(), "{preview}");
        assert!(e.execute(APPLY, &p).is_err());
    }

    #[test]
    fn a_batch_that_changes_no_name_keeps_the_redo_step() {
        let (mut e, _) = engine([&["a"], &["b"]]);
        e.execute(APPLY, &json!({"add": {"suffix": "!"}})).unwrap();
        assert!(e.undo());
        let redo = e.redo_label().map(str::to_string);
        assert_eq!(e.execute(APPLY, &json!({"replace": {"find": "zz", "with": "y"}})).unwrap()["changed"], 0);
        assert!(redo.is_some());
        assert_eq!(e.redo_label(), redo.as_deref());
    }

    #[test]
    fn it_needs_a_selected_clip() {
        let (mut e, _) = engine([&["a"], &["b"]]);
        e.session_mut().edit.selected_clips.clear();
        assert!(crate::cmd::find_command(APPLY).unwrap().info(&e).disabled_reason.is_some());
        assert!(e.execute(APPLY, &json!({"add": {"prefix": "a"}})).is_err());
    }
}
