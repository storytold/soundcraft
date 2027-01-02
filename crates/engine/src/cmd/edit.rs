//! Edit menu commands.
use super::{
    CommandSpec, always, bad, bool_or, can_redo, can_undo, clip_id, clip_ids_param, f32_or, flag_param, has_clipboard, has_range, has_selection,
    has_tracks, i64_or, ids_param, position_param, range_param, str_param, track_param, tracks_param, tracks_required,
};
use soundcraft_time::{Range, Samples};

use super::more_util::{activate_playlist, new_playlist_name, toggle_flag};
use crate::edit as ops;
use crate::{Clipboard, Engine, Result, ZoomMode, cmd};
use serde_json::{Value, json};
use soundcraft_dsp::follow::part;
use soundcraft_model::{Clip, ClipContent, ClipId, EditMode, EditState, Fade, FadeShape, Session, Tool, TrackId, TrackKind};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(noundo "edit.undo", "Undo", ["Edit"], Some("Cmd+Z"), "{}", can_undo, |e, _| Ok(json!({"undone": e.undo()}))),
        cmd!(noundo "edit.redo", "Redo", ["Edit"], Some("Cmd+Shift+Z"), "{}", can_redo, |e, _| Ok(json!({"redone": e.redo()}))),
        cmd!(noundo "edit.restore_last_selection", "Restore Last Selection", ["Edit"], Some("Cmd+Alt+Z"), "{}", has_last_selection, restore_selection),
        cmd!(
            "edit.cut",
            "Cut",
            ["Edit"],
            Some("Cmd+X"),
            "{tracks?, clips?: only these, whole or their part from start to end, start?, end?}",
            has_range,
            |e, p| cut_copy(e, p, true, "edit.cut")
        ),
        cmd!(noundo "edit.copy", "Copy", ["Edit"], Some("Cmd+C"), "{tracks?, start?, end?}", has_range, |e, p| cut_copy(e, p, false, "edit.copy")),
        cmd!(
            "edit.paste",
            "Paste",
            ["Edit"],
            Some("Cmd+V"),
            "{tracks?, at?} → {pasted: clips, skipped_lanes: automation left out because the plugin on that track doesn't let the parameter be automated, or is switched off after a crash and has no automation for it yet}",
            has_clipboard,
            paste
        ),
        cmd!(
            "edit.clear",
            "Clear",
            ["Edit"],
            Some("Cmd+B"),
            "{tracks?, clips?: only these, whole or their part from start to end, start?, end?}",
            has_range,
            clear
        ),
        cmd!("edit.cut_clip_gain", "Clip Gain", ["Edit", "Cut Special"], Some("Cmd+Ctrl+X"), "{}", has_range, |e, p| {
            // Clips that are no list of ids are refused before the copy replaces the clipboard.
            clip_ids_param(e, "edit.cut_clip_gain", p)?;
            super::edit_more::copy_clip_gain(e, p)?;
            reset_clip_gain(e, p, "edit.cut_clip_gain")
        }),
        cmd!("edit.clear_clip_gain", "Clip Gain", ["Edit", "Clear Special"], Some("Cmd+Ctrl+B"), "{}", has_range, |e, p| reset_clip_gain(
            e,
            p,
            "edit.clear_clip_gain"
        )),
        cmd!("edit.cut_all_automation", "All Automation", ["Edit", "Cut Special"], None, "{tracks?, start?, end?}", has_range, |e, p| {
            super::edit_more::cut_all_automation(e, p)
        }),
        cmd!("edit.clear_all_automation", "All Automation", ["Edit", "Clear Special"], None, "{}", has_range, |e, p| clear_automation(e, p, None)),
        cmd!("edit.clear_pan_automation", "Pan Automation", ["Edit", "Clear Special"], None, "{}", has_range, |e, p| clear_automation(
            e,
            p,
            Some("pan")
        )),
        cmd!("edit.clear_plugin_automation", "Plugin Automation", ["Edit", "Clear Special"], None, "{}", has_range, |e, p| clear_automation(
            e,
            p,
            Some("plugin")
        )),
        cmd!(
            "edit.paste_repeat_to_fill",
            "Repeat to Fill Selection",
            ["Edit", "Paste Special"],
            Some("Cmd+Alt+V"),
            "{}",
            has_clipboard,
            repeat_to_fill
        ),
        cmd!(noundo "edit.select_all", "Select All", ["Edit"], Some("Cmd+A"), "{}", always, select_all),
        cmd!(noundo "edit.select", "Set Edit Selection", [], None, "{tracks?: [id|name], start?, end?, clips?: [id], sources?: [id] (Clip List files), exact?: bool (ignore edit groups, and with start, clips don't change the tracks and the range to their own), add?: bool (keep the selected clips as they are; only `clips` follow their edit groups), timeline?: bool (start and end set the timeline selection, and the edit selection only while they are linked), keep_clips?: bool (keep clips, files and tracks when setting the range)}", always, select),
        cmd!(noundo "edit.left_locator_at_playhead", "Set Left Locator at Playhead", [], None, "{} — moves the left locator (L) to the playhead", always, |e, _| locator_at_playhead(e, false)),
        cmd!(noundo "edit.right_locator_at_playhead", "Set Right Locator at Playhead", [], None, "{} — moves the right locator (R) to the playhead", always, |e, _| locator_at_playhead(e, true)),
        cmd!(noundo "edit.select_none", "Deselect All", [], None, "{}", always, |e, _| {
            let s = e.session_mut();
            s.edit.selected_tracks.clear();
            s.edit.selected_clips.clear();
            s.edit.selected_sources.clear();
            s.edit.selection.end = s.edit.selection.start;
            Ok(json!({}))
        }),
        cmd!(noundo "edit.selection_to_timeline", "Change Timeline to Match Edit", ["Edit", "Selection"], Some("Alt+Shift+5"), "{}", always, |e, _| {
            let s = e.session_mut();
            s.edit.timeline_selection = s.edit.selection;
            Ok(json!({}))
        }),
        cmd!(noundo "edit.timeline_to_selection", "Change Edit to Match Timeline", ["Edit", "Selection"], Some("Alt+Shift+6"), "{}", always, |e, _| {
            select_material(&mut e.session_mut().edit, |ed| ed.selection = ed.timeline_selection);
            Ok(json!({}))
        }),
        cmd!(noundo "edit.move_selection_left", "Move Edit Left", ["Edit", "Selection"], Some("Cmd+Alt+Shift+L"), "{}", always, |e, _| shift_selection(e, -1)),
        // No Shift, unlike Move Edit Left: with Shift the ' key can type another character (" on Dvorak, where egui
        // then reports the key as Q), and the shortcut would not run.
        cmd!(noundo "edit.move_selection_right", "Move Edit Right", ["Edit", "Selection"], Some("Cmd+Alt+'"), "{}", always, |e, _| shift_selection(e, 1)),
        cmd!(noundo "edit.halve_selection", "Halve Edit", ["Edit", "Selection"], None, "{}", always, |e, _| scale_selection(e, 0.5)),
        cmd!(noundo "edit.double_selection", "Double Edit", ["Edit", "Selection"], None, "{}", always, |e, _| scale_selection(e, 2.0)),
        cmd!(noundo "edit.extend_selection_up", "Extend Edit Up", ["Edit", "Selection"], Some("Ctrl+Shift+P"), "{}", has_tracks, |e, _| extend_tracks(e, -1)),
        cmd!(noundo "edit.extend_selection_down", "Extend Edit Down", ["Edit", "Selection"], Some("Ctrl+Shift+;"), "{}", has_tracks, |e, _| extend_tracks(e, 1)),
        cmd!(noundo "edit.remove_selection_top", "Remove Edit from Top", ["Edit", "Selection"], None, "{}", has_tracks, |e, _| {
            let s = e.session_mut();
            if !s.edit.selected_tracks.is_empty() {
                s.edit.selected_tracks.remove(0);
            }
            Ok(json!({}))
        }),
        cmd!(noundo "edit.remove_selection_bottom", "Remove Edit from Bottom", ["Edit", "Selection"], None, "{}", has_tracks, |e, _| {
            e.session_mut().edit.selected_tracks.pop();
            Ok(json!({}))
        }),
        cmd!("edit.duplicate", "Duplicate", ["Edit"], Some("Cmd+D"), "{tracks?, start?, end?, timebase?: samples|ticks}", has_range, duplicate),
        cmd!(
            "edit.repeat",
            "Repeat...",
            ["Edit"],
            Some("Alt+R"),
            "{count: integer 1..999, tracks?, start?, end?, timebase?: samples|ticks}",
            has_range,
            repeat
        ),
        cmd!(
            "edit.move_clips_up",
            "Move to Track Above",
            ["Edit"],
            None,
            "{clips?: [id]} — to the nearest shown track that can hold the clips, at the same time in every Edit mode; without selected clips, the part of each clip inside the edit selection moves. `skipped_lanes` counts the automation left out, as for `edit.paste`",
            has_selection,
            |e, p| move_to_track(e, p, "edit.move_clips_up", false)
        ),
        cmd!(
            "edit.move_clips_down",
            "Move to Track Below",
            ["Edit"],
            None,
            "{clips?: [id]} — to the nearest shown track that can hold the clips, at the same time in every Edit mode; without selected clips, the part of each clip inside the edit selection moves. `skipped_lanes` counts the automation left out, as for `edit.paste`",
            has_selection,
            |e, p| move_to_track(e, p, "edit.move_clips_down", true)
        ),
        cmd!("edit.shift", "Shift...", ["Edit"], Some("Alt+H"), "{by: samples|{seconds}, later?: bool}", has_range, shift),
        cmd!("edit.insert_silence", "Insert Silence", ["Edit"], Some("Cmd+Shift+E"), "{tracks?, start?, end?}", has_range, insert_silence),
        cmd!(
            "edit.separate",
            "At Selection",
            ["Edit", "Separate"],
            Some("Cmd+E"),
            "{tracks?, at?|start/end} — returns separated count and skipped_locked (locked clips left whole)",
            has_selection,
            separate
        ),
        cmd!(
            "edit.separate_on_grid",
            "On Grid",
            ["Edit", "Separate"],
            None,
            "{tracks?, start?, end?} — returns separated count and skipped_locked",
            has_range,
            separate_on_grid
        ),
        cmd!(
            "edit.separate_at_transients",
            "At Transients",
            ["Edit", "Separate"],
            None,
            "{sensitivity?: 0..1} — returns separated count and skipped_locked",
            has_range,
            separate_at_transients
        ),
        cmd!(
            "edit.heal",
            "Heal Separation",
            ["Edit"],
            Some("Cmd+H"),
            "{tracks?, start?, end?} — returns healed count and skipped pair reasons",
            has_selection,
            heal
        ),
        cmd!("edit.trim_to_selection", "To Selection", ["Edit", "Trim"], Some("Cmd+T"), "{tracks?, start?, end?}", has_range, trim_to_selection),
        cmd!("edit.trim_start_to_insertion", "Start to Insertion", ["Edit", "Trim"], Some("Alt+Shift+7"), "{tracks?, at?}", has_selection, |e, p| {
            trim_edge(e, p, true)
        }),
        cmd!("edit.trim_end_to_insertion", "End to Insertion", ["Edit", "Trim"], Some("Alt+Shift+8"), "{tracks?, at?}", has_selection, |e, p| {
            trim_edge(e, p, false)
        }),
        cmd!("edit.trim_to_file_start", "To File Start", ["Edit", "Trim"], None, "{clips?}", has_selection, |e, p| {
            trim_to_file(e, p, "edit.trim_to_file_start", true, false)
        }),
        cmd!("edit.trim_to_file_end", "To File End", ["Edit", "Trim"], None, "{clips?}", has_selection, |e, p| {
            trim_to_file(e, p, "edit.trim_to_file_end", false, true)
        }),
        cmd!("edit.trim_to_file_boundaries", "To File Boundaries", ["Edit", "Trim"], None, "{clips?}", has_selection, |e, p| {
            trim_to_file(e, p, "edit.trim_to_file_boundaries", true, true)
        }),
        cmd!("edit.trim_start_to_fill_selection", "Start to Fill Selection", ["Edit", "Trim"], None, "{clips?, start?, end?}", has_range, |e, p| {
            trim_to_fill(e, p, "edit.trim_start_to_fill_selection", true, false)
        }),
        cmd!("edit.trim_end_to_fill_selection", "End to Fill Selection", ["Edit", "Trim"], None, "{clips?, start?, end?}", has_range, |e, p| {
            trim_to_fill(e, p, "edit.trim_end_to_fill_selection", false, true)
        }),
        cmd!("edit.trim_to_fill_selection", "To Fill Selection", ["Edit", "Trim"], None, "{}", has_range, |e, p| {
            trim_to_fill(e, p, "edit.trim_to_fill_selection", true, true)
        }),
        cmd!("edit.mute_clips", "Mute", ["Edit"], None, "{clips?}", has_selection, mute_clips),
        cmd!("edit.invert_clip_mute", "Invert Clip Mute", ["Edit"], Some("Cmd+M"), "{clips?}", has_selection, invert_clip_mute),
        cmd!(
            "edit.copy_to_new_playlist",
            "New Playlist",
            ["Edit", "Copy Selection to..."],
            Some("Alt+Shift+Down"),
            "{}",
            has_range,
            copy_to_new_playlist
        ),
        cmd!(
            "edit.strip_silence",
            "Strip Silence",
            ["Edit"],
            Some("Cmd+U"),
            "{threshold_db?: -48, min_length_ms?: 50, pad_before_ms?: 5, pad_after_ms?: 20, mode?: strip|extract|separate, name?, number?: 1, zeros?: 0, suffix?} (strip removes the silence; extract removes the audio and keeps the silence; separate separates the clips at the edges of the silence and does not remove any; with a name, the clips left in the selection are named name, zeros, a number counting up from number, suffix; MIDI clips and time- or edit-locked clips stay whole)",
            has_range,
            strip_silence
        ),
        cmd!(
            "edit.fades_create",
            "Create...",
            ["Edit", "Fades"],
            Some("Cmd+F"),
            "{shape?: linear|equal power|s-curve|exponential|logarithmic, tracks?, start?, end?} or {clip: id, side: in|out, length: samples, shape?, curvature?: -1..1}",
            has_range,
            fades_create
        ),
        cmd!("edit.fades_delete", "Delete", ["Edit", "Fades"], None, "{tracks?, start?, end?}", has_selection, fades_delete),
        cmd!("edit.fade_to_start", "Fade to Start", ["Edit", "Fades"], Some("Cmd+Ctrl+D"), "{}", has_selection, |e, p| fade_to(e, p, true)),
        cmd!("edit.fade_to_end", "Fade to End", ["Edit", "Fades"], Some("Cmd+Ctrl+G"), "{}", has_selection, |e, p| fade_to(e, p, false)),
        cmd!("edit.nudge", "Nudge", [], Some("Plus/Minus"), "{direction: 1|-1, count?: n, next?: bool (next larger value)}", has_selection, nudge),
        cmd!(
            noundo "edit.mode",
            "Edit Mode",
            [],
            Some("F1-F4, Alt+1-4, `"),
            "{mode: shuffle|slip|spot|grid|relative_grid, snap_to_grid?: bool (Shuffle, Slip and Spot)}",
            always,
            set_mode
        ),
        cmd!(
            noundo "edit.snap_to_grid",
            "Snap to Grid",
            [],
            Some("Shift+F4"),
            "{value?: bool} (toggles when omitted) — in Shuffle, Slip and Spot the Edit cursor and selections snap to the grid",
            always,
            snap_to_grid
        ),
        cmd!(
            noundo "edit.shuffle_lock",
            "Shuffle Lock",
            [],
            None,
            "{value?: bool} (toggles when omitted) — keeps Shuffle mode from being chosen",
            always,
            shuffle_lock
        ),
        cmd!(noundo "edit.tool", "Edit Tool", [], Some("F5-F9, F6+F7, F7+F8, Cmd+6-7"), "{tool: zoom|trim|selector|grabber|scrubber|pencil|smart}", always, set_tool),
        cmd!(noundo "edit.zoom_mode", "Zoom Tool Mode", [], None, "{mode: normal|single}", always, set_zoom_mode),
        cmd!(noundo "edit.zoom_complete", "Complete Zoom Tool Gesture", [], None, "{}", always, complete_zoom),
        cmd!(
            "edit.move_clips",
            "Move Clips",
            [],
            None,
            "{clips?: [id], by?: samples, to?: position for the first clip that can move (Grid modes snap its sync point), anchor?: one of the clips, which `by` or `to` then places instead of the first, the others keeping their distance from it (not in Shuffle), track?: where the first clip's track goes; the others keep their distance, and none may play fewer channels of its clips, copy?: true or false} — with `copy` the clips are not lifted and copies (same audio, gain, fades and settings) land as a move would outside Shuffle, are selected with their range and tracks, and are returned as `clips`. Outside Shuffle a copy that lands over a clip, its own original included, overwrites it as any landing does. In Shuffle the originals keep their slots: the copies land on the slot nearest `by` away and are inserted there, pushing later clips right; a track whose copies would land back on their own clips gets none. `skipped_lanes` counts the automation left out, as for `edit.paste`",
            has_selection,
            move_clips
        ),
        cmd!(
            "edit.trim_clip",
            "Trim Clip",
            [],
            None,
            "{clip: id, start?: position, end?: position, exact?: bool} — moves the clip's edges like the Trim tool, in the current Edit mode; clips of active Edit group members with that edge at the same place follow, unless `exact`",
            always,
            trim_clip_grouped
        ),
        cmd!("edit.consolidate", "Consolidate", ["Edit"], Some("Alt+Shift+3"), "{tracks?, start?, end?}", has_range, consolidate),
    ]
}

fn shuffle(s: &Session) -> bool {
    s.edit.edit_mode == EditMode::Shuffle
}

/// Select an edit tool and remember which tool Single Zoom should restore.
fn set_tool(e: &mut Engine, p: &Value) -> Result<Value> {
    let tool = str_param(p, "tool").and_then(Tool::from_id).ok_or_else(|| bad("edit.tool", "unknown tool"))?;
    let previous = e.session().edit.tool;
    if tool == Tool::Zoom && previous != Tool::Zoom {
        e.zoom_return_tool = Some(previous);
    } else if tool != Tool::Zoom {
        e.zoom_return_tool = None;
    }
    e.session_mut().edit.tool = tool;
    Ok(json!({"tool": tool}))
}

/// Set whether the Zoom tool remains selected after completing a zoom gesture.
fn set_zoom_mode(e: &mut Engine, p: &Value) -> Result<Value> {
    let mode = str_param(p, "mode").and_then(ZoomMode::from_id).ok_or_else(|| bad("edit.zoom_mode", "mode must be normal|single"))?;
    e.zoom_mode = mode;
    Ok(json!({"mode": mode.id()}))
}

/// Finish a zoom gesture and restore the previous tool when Single Zoom is active.
fn complete_zoom(e: &mut Engine, _: &Value) -> Result<Value> {
    let mode = e.zoom_mode();
    if e.session().edit.tool == Tool::Zoom && mode == ZoomMode::Single {
        let tool = e.zoom_return_tool.take().filter(|tool| *tool != Tool::Zoom).unwrap_or_else(|| soundcraft_model::EditState::default().tool);
        e.session_mut().edit.tool = tool;
    }
    Ok(json!({"tool": e.session().edit.tool.id(), "mode": mode.id()}))
}

fn set_mode(e: &mut Engine, p: &Value) -> Result<Value> {
    let m = str_param(p, "mode").and_then(EditMode::from_id).ok_or_else(|| bad("edit.mode", "mode must be shuffle|slip|spot|grid|relative_grid"))?;
    if m == EditMode::Shuffle && e.session().edit.flag(ops::SHUFFLE_LOCK) {
        return Err(bad("edit.mode", "Shuffle is locked"));
    }
    let snap = bool_or(p, "snap_to_grid", false) && !m.is_grid();
    let ed = &mut e.session_mut().edit;
    ed.edit_mode = m;
    ed.set_flag(ops::SNAP_TO_GRID, snap);
    if m.is_grid() {
        ed.set_flag(ops::RELATIVE_GRID, m == EditMode::GridRelative);
    }
    Ok(json!({"mode": m, "snap_to_grid": snap}))
}

fn snap_to_grid(e: &mut Engine, p: &Value) -> Result<Value> {
    if e.session().edit.edit_mode.is_grid() {
        return Err(bad("edit.snap_to_grid", "Grid mode always snaps"));
    }
    toggle_flag(e, p, ops::SNAP_TO_GRID)
}

fn shuffle_lock(e: &mut Engine, p: &Value) -> Result<Value> {
    if shuffle(e.session()) && bool_or(p, "value", true) {
        return Err(bad("edit.shuffle_lock", "leave Shuffle mode before locking it"));
    }
    toggle_flag(e, p, ops::SHUFFLE_LOCK)
}

fn has_last_selection(e: &Engine) -> std::result::Result<(), String> {
    if e.last_selection.is_some() { Ok(()) } else { Err("no previous selection to restore".into()) }
}

/// Remember the selection `before` had when a command changed it, for Restore Last Selection.
pub(crate) fn remember_selection(e: &mut Engine, before: &Session) {
    let (old, new) = (&before.edit, &e.session().edit);
    if old.selection == new.selection && old.selected_tracks == new.selected_tracks {
        return;
    }
    e.last_selection = Some((old.selection, old.selected_tracks.clone()));
}

/// Moves the selection to another range or other tracks with `f`. Clips and Clip List files selected before
/// no longer are then: the clip commands would act on those alone, while the window shows the new selection.
fn select_material(ed: &mut soundcraft_model::EditState, f: impl FnOnce(&mut soundcraft_model::EditState)) {
    let before = (ed.selection, ed.selected_tracks.clone());
    f(ed);
    if before != (ed.selection, ed.selected_tracks.clone()) {
        ed.selected_clips.clear();
        ed.selected_sources.clear();
    }
}

/// Swaps in the previous selection; `remember_selection` then keeps the one replaced, so
/// invoking it again goes back.
fn restore_selection(e: &mut Engine, _: &Value) -> Result<Value> {
    let (range, mut tracks) = e.last_selection.clone().ok_or_else(|| bad("edit.restore_last_selection", "no previous selection to restore"))?;
    tracks.retain(|t| e.session().track(*t).is_some());
    select_material(&mut e.session_mut().edit, |ed| {
        ed.selection = range;
        ed.selected_tracks = tracks;
    });
    Ok(json!({"selection": range}))
}

/// The clips `clips` names, for Clear and Cut to take alone, and the part of them asked for.
fn named_clips(e: &Engine, p: &Value, id: &str) -> Result<Option<(Vec<ClipId>, Option<Range>)>> {
    if p.get("clips").is_none() {
        return Ok(None);
    }
    let part = if p.get("end").is_some() || p.get("length").is_some() { Some(range_param(e, id, p)?) } else { None };
    // An empty range names no part: the clips go whole.
    Ok(Some((clip_ids_param(e, id, p)?, part.filter(|r| !r.is_empty()))))
}

fn cut_copy(e: &mut Engine, p: &Value, cut: bool, id: &str) -> Result<Value> {
    let named = if cut { named_clips(e, p, id)? } else { None };
    // The parts of the named clips that go, by track; without named clips it is the whole range.
    let mut parts: Vec<(TrackId, Range)> = Vec::new();
    // The named clips that go: a locked one, or one the range misses, stays like any other clip.
    let mut going: std::collections::HashSet<ClipId> = std::collections::HashSet::new();
    let (tracks, range) = match &named {
        Some((ids, part)) => {
            let s = e.session();
            let whole = ids.iter().filter_map(|c| s.find_clip(*c)).filter(|(_, c)| !ops::locked(c)).map(|(t, c)| (t, c.id, c.range()));
            for (t, clip, r) in whole {
                if let Some(r) = part.map_or(Some(r), |p| r.intersect(&p)) {
                    if !r.is_empty() {
                        going.insert(clip);
                    }
                    parts.push((t, r));
                }
            }
            let hull = parts.iter().map(|(_, r)| *r).reduce(|a, b| Range::new(a.start.min(b.start), a.end.max(b.end)));
            let hull = hull.ok_or_else(|| bad(id, "nothing to cut: no such clips there, or they are time- or edit-locked"))?;
            let tracks = s.tracks.iter().map(|t| t.id).filter(|t| parts.iter().any(|(on, _)| on == t)).collect();
            (tracks, part.unwrap_or(hull))
        }
        None => (tracks_required(e, id, p)?, range_param(e, id, p)?),
    };
    if range.is_empty() {
        return Err(bad(id, "selection is empty"));
    }
    // The ranges of the clips that stay, for each track a named cut takes from, named locked clips among them: what
    // is under one keeps its automation, so the clipboard doesn't carry it either. Built once, as no clip changes
    // before the removal.
    let mut stays: std::collections::HashMap<TrackId, Vec<Range>> = std::collections::HashMap::new();
    for (t, _) in &parts {
        stays.entry(*t).or_insert_with(|| {
            e.session().track(*t).map_or(&[][..], |tr| tr.clips()).iter().filter(|c| !going.contains(&c.id)).map(|c| c.range()).collect()
        });
    }
    let under_stays = |t: &TrackId, at: Samples| stays.get(t).is_some_and(|v| v.iter().any(|r| r.contains(at)));
    let mut cb = Clipboard::of_range(e.session(), range);
    let follow = e.session().edit.automation_follows_edit;
    for t in &tracks {
        // Cut carries only what it removes; a locked clip stays where it is (see `ops::take_range`).
        let s = e.session();
        let mut clips = if cut { ops::take_range(s, *t, range) } else { ops::copy_range(s, *t, range) };
        if named.is_some() {
            clips.retain(|c| going.contains(&c.id));
        }
        cb.push_clips(s, range.start, clips);
        let lanes = |f: &dyn Fn(&soundcraft_model::AutomationLane) -> Vec<soundcraft_model::AutomationPoint>| {
            e.session()
                .track(*t)
                .map(|tr| {
                    tr.automation
                        .iter()
                        .map(|l| {
                            let mut l2 = l.clone();
                            l2.points = f(l);
                            l2
                        })
                        .collect()
                })
                .unwrap_or_default()
        };
        cb.automation.push(lanes(&|l| {
            l.points
                .iter()
                .filter(|p| {
                    range.contains(p.at) && (named.is_none() || parts.iter().any(|(on, r)| on == t && r.contains(p.at)) && !under_stays(t, p.at))
                })
                .map(|p| soundcraft_model::AutomationPoint { at: p.at - range.start, value: p.value })
                .collect()
        }));
        // The curve as it plays over the range, edges included, so a paste outside Shuffle reproduces it. With named
        // clips that is only so when each fills the range: between clips further apart there is a stretch that stays,
        // and so is any stretch under a clip that stays.
        if parts.iter().all(|(on, r)| *r == range && stays.get(on).is_none_or(|v| !v.iter().any(|c| c.overlaps(r)))) {
            cb.automation_curves.push(lanes(&|l| if l.points.is_empty() { Vec::new() } else { ops::curve_over(l, range.start, range.end) }));
        } else {
            let spans = ops::joined(parts.iter().filter(|(on, _)| on == t).map(|(_, r)| *r).collect());
            let spans: Vec<Range> = spans.into_iter().flat_map(|r| ops::uncovered(r, stays.get(t).cloned().unwrap_or_default())).collect();
            let over = |l: &soundcraft_model::AutomationLane, r: &Range| {
                let from = r.start - range.start;
                ops::curve_over(l, r.start, r.end).into_iter().map(move |p| soundcraft_model::AutomationPoint { at: p.at + from, value: p.value })
            };
            let curves = lanes(&|l| if l.points.is_empty() { Vec::new() } else { spans.iter().flat_map(|r| over(l, r)).collect() });
            cb.named_curves.push((spans.iter().map(|r| Range::new(r.start - range.start, r.end - range.start)).collect(), curves));
        }
    }
    cb.keep_auto_names(e.session());
    cb.keep_sources(e.session());
    cb.keep_videos(e.session());
    cb.markers = e
        .session()
        .markers
        .iter()
        .filter(|m| m.kind == soundcraft_model::MarkerKind::Marker && range.contains(m.start) && m.track.is_none_or(|t| tracks.contains(&t)))
        .map(|m| {
            let mut m = m.clone();
            m.end -= m.start;
            m.start -= range.start;
            m.end += m.start;
            m
        })
        .collect();
    if cut {
        let sh = shuffle(e.session());
        let s = e.session_mut();
        if let Some((ids, _)) = &named {
            // Outside Shuffle `clear_clips` sees to the automation.
            for (t, part) in parts.iter().filter(|_| follow && sh) {
                // Under a clip that stays the automation stays too.
                let covers = stays.get(t).cloned().unwrap_or_default();
                // As in `cut_track`: a gap that stays open keeps a line between its edge values.
                let open = ops::holds_locked(s, *t, *part);
                for bare in ops::uncovered(*part, covers) {
                    if open {
                        ops::flatten_automation(s, *t, bare.start, bare.end, &Default::default());
                    } else {
                        clear_lanes_at_the_end(s, *t, bare);
                    }
                }
            }
            ops::clear_clips(s, ids, Some(range), sh);
        } else {
            for t in &tracks {
                cut_track(s, *t, range, sh, follow);
            }
        }
        retain_existing_clip_selection(s);
        s.edit.selection = soundcraft_time::Range::point(range.start);
        cb.cut_from = Some(range.start);
        cb.named_clips = named.is_some();
    }
    let n: usize = cb.tracks.iter().map(Vec::len).sum();
    e.clipboard = cb;
    Ok(json!({"clips": n, "length": range.len()}))
}

/// Remove `r` from a track, closing the gap in Shuffle mode; automation follows when `follow`: the range keeps a
/// straight line between the curve's values at its edges, and where Shuffle closes the gap, what moves up keeps its
/// values. A locked clip stays where it is (see [`ops::clear_range`]), and so does the automation over it.
fn cut_track(s: &mut Session, t: TrackId, r: soundcraft_time::Range, sh: bool, follow: bool) {
    if follow && sh && !ops::holds_locked(s, t, r) {
        clear_lanes_at_the_end(s, t, r);
    } else if follow {
        ops::flatten_unlocked(s, t, r.start, r.end);
    }
    ops::clear_range(s, t, r, sh);
}

/// The automation over `r`, about to be cut in Shuffle with no locked clip in it. With clips that close up over `r`,
/// closing the gap sees to it. With clips past `r` that all stay, held by a locked one, the gap stays open and keeps a
/// line between its edge values. With no clip past `r`, clear it: only what's before and after `r` keeps its values.
fn clear_lanes_at_the_end(s: &mut Session, t: TrackId, r: soundcraft_time::Range) {
    let Some(clips) = s.track(t).map(|t| t.clips()) else { return };
    // What a clip has past `r` moves up when it starts before the first locked clip there.
    let lock = clips.iter().filter(|c| ops::locked(c) && c.start >= r.end).map(|c| c.start).min().unwrap_or(Samples::MAX);
    if clips.iter().any(|c| !ops::locked(c) && c.end() > r.end && c.start.max(r.end) < lock) {
        return;
    }
    if clips.iter().any(|c| c.end() > r.end) {
        ops::flatten_unlocked(s, t, r.start, r.end);
        return;
    }
    // A point left at the start would move with the room Paste makes there, and bend the curve that comes back.
    let edge = r.start.saturating_sub(1);
    for l in s.track_mut(t).into_iter().flat_map(|t| &mut t.automation) {
        let (before, after) = (l.value_at(edge, 0.0), l.value_at(r.end, 0.0));
        if l.clear_range(r.start, r.end) > 0 {
            if r.start > 0 {
                l.set_point(edge, before);
            }
            // A track without clips there (an aux) goes on sounding after the range.
            l.set_point(r.end, after);
        }
    }
}

/// The clipboard for a paste, with the Auto Rename schemes of its clips put into the session first
/// ([`Clipboard::adopt_auto_names`]), their audio sources ([`Clipboard::adopt_sources`]) and their
/// movies ([`Clipboard::adopt_videos`]). A paste that succeeds stores it back in `e.clipboard`, so
/// later pastes find its schemes, sources and movies under their session keys; a refused paste leaves
/// the clipboard as it was. `dest` is how many tracks the paste goes to, and it places the clips that
/// start less than `until` after the paste point: only the audio and movies it places are added to
/// the session, and only that audio can make the paste refused ([`Clipboard::paste_refusal`]: another
/// sample rate, or a linked file the session couldn't open again, that the Media Folders don't hold
/// either when it has an identity). A movie the session couldn't open again is not refused: it goes
/// in marked offline.
pub(super) fn clipboard_for_paste(e: &mut Engine, id: &str, dest: usize, until: Samples) -> Result<Clipboard> {
    let mut cb = e.clipboard.clone();
    if let Some(why) = cb.paste_refusal(e.session(), e.path.as_deref(), dest, until, &|src| crate::io::media_folders_hold(e, src)) {
        return Err(bad(id, why));
    }
    if cb.tracks.iter().flatten().any(|c| c.auto_name.is_some()) {
        cb.adopt_auto_names(e.session_mut());
    }
    // Set when the clipboard holds audio clips, with or without source entries for them.
    if cb.source_rate.is_some() {
        cb.adopt_sources(e.session_mut(), dest, until);
    }
    if cb.tracks.iter().flatten().any(Clip::is_video) {
        let file = e.path.clone();
        cb.adopt_videos(e.session_mut(), file.as_deref(), dest, until);
    }
    Ok(cb)
}

/// Pastes the clipboard at an explicit position or at the current edit insertion point.
fn paste(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "edit.paste", p)?;
    let given = position_param(e, "edit.paste", p, "at")?;
    // Refuse before `clipboard_for_paste` takes the session mutably: that would end the undo step an
    // automation pass holds even though the refusal then changes nothing.
    check_paste_targets(e.session(), &e.clipboard, &tracks, |_| true).map_err(|why| bad("edit.paste", why))?;
    let cb = clipboard_for_paste(e, "edit.paste", tracks.len(), Samples::MAX)?;
    let s = e.session();
    let at = match given {
        Some(at) => at,
        None if s.edit.edit_mode == EditMode::GridRelative && s.edit.selection.is_empty() && cb.cut_from == Some(s.edit.selection.start) => {
            s.edit.selection.start
        }
        None if s.edit.edit_mode == EditMode::GridRelative => s.grid_line_at_or_before(s.edit.selection.start).saturating_add(cb.grid_offset),
        None => s.edit.selection.start,
    };
    let sh = shuffle(s) && !cb.automation_only;
    let follow = s.edit.automation_follows_edit;
    let replace = Some(s.edit.selection).filter(|r| sh && given.is_none() && !r.is_empty());
    let s = e.session_mut();
    // How far the pasted range reaches on each track, where the clips are fitted to another tempo.
    let (mut pasted, mut skipped_lanes, mut lengths) = (0, 0, Vec::new());
    let (fitting, room) = cb.clips_at(s, &tracks, at);
    for (i, t) in tracks.iter().enumerate() {
        let (Some(copied), Some(clips)) = (cb.tracks.get(i), fitting.get(i)) else { continue };
        if let Some(r) = replace {
            cut_track(s, *t, r, true, follow);
        }
        let end = |clips: &[Clip]| clips.iter().map(Clip::end).max();
        if let (Some(was), Some(now)) = (end(copied), end(clips)) {
            let fitted = copied.iter().any(|c| cb.midi_places.contains_key(&c.id));
            // In bars and beats the whole range keeps its length, in samples the rest behind the last clip does.
            let on_bars = s.track(*t).is_some_and(|t| t.ticks_timebase);
            let length = match fitted {
                // Shuffle makes the same room on every track.
                _ if sh => room,
                true if on_bars => cb.range_at(s, at),
                true => now.saturating_add(cb.length.saturating_sub(was)),
                false => cb.length,
            };
            lengths.push(length.max(now));
        }
        let ids = if cb.named_clips && !sh {
            ops::paste_each(s, *t, at, clips)
        } else {
            ops::paste(s, *t, at, clips, room, sh).map_err(|why| bad("edit.paste", why))?
        };
        cb.give_effects(s, clips, &ids);
        pasted += ids.len();
        let placed: std::collections::HashSet<_> = ids.into_iter().collect();
        // Copied automation on its own is what the paste is for: it lands whether or not automation
        // follows edits, and the curve around it plays as it did.
        if cb.automation_only {
            for l in cb.automation.get(i).into_iter().flatten().filter(|l| !l.points.is_empty()) {
                let Some(tr) = s.track_mut(*t) else { continue };
                if super::takes_no_automation(tr, &l.param) {
                    skipped_lanes += 1;
                    continue;
                }
                ops::write_curve(tr, &l.param, at, cb.length, &l.points);
            }
            continue;
        }
        // Outside Shuffle, the curve over the copied range when Cut or Copy took one; a paste in
        // Shuffle writes the copied breakpoints.
        let named = cb.named_curves.get(i).filter(|_| !sh);
        let curve = !sh && (named.is_some() || !cb.automation_curves.is_empty());
        let whole = if curve { &cb.automation_curves } else { &cb.automation };
        if follow && let Some(lanes) = named.map(|(_, lanes)| lanes).or_else(|| whole.get(i)) {
            let mut write_lanes = |s: &mut Session| {
                for l in lanes.iter().filter(|l| !l.points.is_empty()) {
                    if s.track(*t).is_some_and(|tr| super::takes_no_automation(tr, &l.param)) {
                        // A curve covers every lane with any breakpoint; only a lane with a breakpoint
                        // inside the copied range had automation to leave out.
                        let inside = cb.automation.get(i).is_some_and(|a| a.iter().any(|m| m.param == l.param && !m.points.is_empty()));
                        if !curve || inside {
                            skipped_lanes += 1;
                        }
                        continue;
                    }
                    if let Some((spans, _)) = named {
                        // What lies between the clips stays, and plays as it did.
                        for span in spans {
                            ops::paste_curve_under(s, *t, l, at, *span, (copied, clips), &placed);
                        }
                    } else if !curve {
                        // Shuffle made `room`, and what is behind it was pushed along with its own automation.
                        let (points, len) =
                            if sh { (ops::shuffled_points(s, *t, l, (at, room), &cb, (copied, clips)), room) } else { (l.points.clone(), cb.length) };
                        let Some(tr) = s.track_mut(*t) else { continue };
                        let dst = tr.lane_mut(&l.param);
                        dst.clear_range(at, at + len);
                        for pt in &points {
                            dst.set_point(pt.at + at, pt.value);
                        }
                    } else {
                        // The curve around the pasted range plays as it did, and a locked clip the paste
                        // lands over keeps the curve it hears.
                        ops::paste_curve(s, *t, l, at, &cb, (copied, clips), &placed);
                    }
                }
            };
            if sh {
                let room = Range::new(at, at.saturating_add(room));
                ops::keep_shuffle_insert_levels(s, *t, room, write_lanes);
            } else {
                write_lanes(s);
            }
        }
    }
    // A Shuffle replacement can remove clips even when the clipboard held only silence.
    if pasted != 0 || (replace.is_some() && !cb.tracks.is_empty()) {
        retain_existing_clip_selection(s);
    }
    s.edit.selection = soundcraft_time::Range::new(at, at.saturating_add(lengths.into_iter().max().unwrap_or(cb.length)));
    e.clipboard = cb;
    Ok(json!({"pasted": pasted, "skipped_lanes": skipped_lanes}))
}

/// What kind of clip a paste would put on a track, for refusing it in words.
fn clip_kind(c: &Clip) -> &'static str {
    match c.content {
        ClipContent::Audio { .. } => "audio",
        ClipContent::Midi { .. } => "MIDI",
        ClipContent::Video { .. } => "video",
    }
}

/// Whether a track of `kind` can hold clip `c`: audio on audio tracks, MIDI on MIDI and instrument
/// tracks, video on video tracks. Tracks without a playlist hold no clips.
fn holds(kind: TrackKind, c: &Clip) -> bool {
    match c.content {
        ClipContent::Audio { .. } => kind == TrackKind::Audio,
        ClipContent::Midi { .. } => kind.is_midi(),
        ClipContent::Video { .. } => kind == TrackKind::Video,
    }
}

/// Clipboard track `i` goes to selected track `i`: copied tracks without a selected track are left
/// out, and selected tracks without a copied track get nothing. Checked before anything changes, so a
/// paste that would put clips on a track that can't hold them is refused whole, with the reason. Only
/// the clips `placed` accepts count: Paste to Fill leaves out those that start past the end of its range.
pub(super) fn check_paste_targets(
    s: &Session,
    cb: &Clipboard,
    tracks: &[TrackId],
    placed: impl Fn(&Clip) -> bool,
) -> std::result::Result<(), String> {
    for (t, clips) in tracks.iter().zip(&cb.tracks) {
        let Some(tr) = s.track(*t) else { continue };
        if let Some(c) = clips.iter().filter(|c| placed(c)).find(|c| !holds(tr.kind, c)) {
            return Err(format!("can't paste {} clips onto {} \u{201c}{}\u{201d}; nothing was pasted", clip_kind(c), tr.kind.label(), tr.name));
        }
    }
    Ok(())
}

fn clear(e: &mut Engine, p: &Value) -> Result<Value> {
    if let Some((ids, part)) = named_clips(e, p, "edit.clear")? {
        let sh = shuffle(e.session());
        let s = e.session_mut();
        // Whole clips go as they do without a range, locked ones too; a range leaves locked clips whole.
        let n = if part.is_none() { ops::remove_clips(s, &ids, sh) } else { ops::clear_clips(s, &ids, part, sh) };
        retain_existing_clip_selection(s);
        return Ok(json!({"removed": n}));
    }
    let tracks = tracks_required(e, "edit.clear", p)?;
    let range = range_param(e, "edit.clear", p)?;
    let ids = clip_ids_param(e, "edit.clear", p)?;
    let sh = shuffle(e.session());
    let s = e.session_mut();
    let mut n = 0;
    if range.is_empty() && !ids.is_empty() {
        n = ops::remove_clips(s, &ids, sh);
    } else {
        for t in &tracks {
            if !sh {
                ops::flatten_unlocked(s, *t, range.start, range.end);
            }
            n += ops::clear_range(s, *t, range, sh).len();
        }
    }
    retain_existing_clip_selection(s);
    Ok(json!({"removed": n}))
}

fn retain_existing_clip_selection(s: &mut Session) {
    let mut missing: std::collections::HashSet<_> = s.edit.selected_clips.iter().copied().collect();
    if missing.is_empty() {
        return;
    }
    // Like find_clip, inspect only the active playlist of each track.
    for clip in s.tracks.iter().flat_map(|track| track.clips()) {
        if missing.remove(&clip.id) && missing.is_empty() {
            return;
        }
    }
    s.edit.selected_clips.retain(|id| !missing.contains(id));
}

fn reset_clip_gain(e: &mut Engine, p: &Value, id: &str) -> Result<Value> {
    let ids = clip_ids_param(e, id, p)?;
    let s = e.session_mut();
    for id in &ids {
        if let Some(c) = s.find_clip_mut(*id) {
            c.gain_db = 0.0;
            c.gain_env.clear();
        }
        crate::clip_effects::bypass_gain(s, *id, false);
    }
    Ok(json!({"clips": ids.len()}))
}

fn clear_automation(e: &mut Engine, p: &Value, which: Option<&str>) -> Result<Value> {
    let tracks = tracks_required(e, "edit.clear_automation", p)?;
    let r = range_param(e, "edit.clear_automation", p)?;
    let s = e.session_mut();
    let mut n = 0;
    for t in &tracks {
        if let Some(tr) = s.track_mut(*t) {
            for l in &mut tr.automation {
                let hit = match which {
                    None => true,
                    Some("pan") => matches!(l.param, soundcraft_model::AutoParam::Pan(_)),
                    Some(_) => matches!(l.param, soundcraft_model::AutoParam::Plugin { .. }),
                };
                if hit {
                    n += l.clear_range(r.start, r.end);
                }
            }
        }
    }
    Ok(json!({"points_removed": n}))
}

fn repeat_to_fill(e: &mut Engine, p: &Value) -> Result<Value> {
    let range = range_param(e, "edit.paste_repeat_to_fill", p)?;
    let tracks = tracks_required(e, "edit.paste_repeat_to_fill", p)?;
    // Only the clips the first repeat places count (a later repeat starts further right), where they are at the tempo there,
    // and none when the range is empty. Refused before the session is taken mutably, as in `paste`.
    let first: Vec<Clip> = e.clipboard.clips_at(e.session(), &tracks, range.start).0.into_iter().flatten().collect();
    let placed = |c: &Clip| range.start < range.end && first.iter().any(|f| f.id == c.id && range.start + f.start < range.end);
    check_paste_targets(e.session(), &e.clipboard, &tracks, placed).map_err(|why| bad("edit.paste_repeat_to_fill", why))?;
    // The first repeat places the most: the clips that start inside the range.
    let cb = clipboard_for_paste(e, "edit.paste_repeat_to_fill", tracks.len(), range.len())?;
    let s = e.session_mut();
    let mut at = range.start;
    let mut n = 0;
    // Per track, where the clips placed so far end: the gap up to the next one is cleared too.
    let mut ends: Vec<Option<Samples>> = vec![None; tracks.len()];
    while at < range.end && n < 10_000 {
        let (clips, len) = cb.clips_at(s, &tracks, at);
        let len = len.max(1);
        for (i, t) in tracks.iter().enumerate() {
            if let Some(clips) = clips.get(i) {
                let trimmed: Vec<_> = clips
                    .iter()
                    .filter(|c| at + c.start < range.end)
                    .map(|c| {
                        let mut c = c.clone();
                        if at + c.end() > range.end {
                            c.trim_end_to(range.end - at);
                        }
                        c
                    })
                    .collect();
                if cb.named_clips {
                    let ids = ops::paste_each(s, *t, at, &trimmed);
                    cb.give_effects(s, &trimmed, &ids);
                    continue;
                }
                if let Some(first) = trimmed.iter().map(|c| at + c.start).min() {
                    if let Some(end) = ends[i].filter(|end| *end < first) {
                        ops::clear_range(s, *t, soundcraft_time::Range::new(end, first), false);
                    }
                    ends[i] = trimmed.iter().map(|c| at + c.end()).max();
                }
                let ids = ops::paste(s, *t, at, &trimmed, (range.end - at).min(len), false).unwrap_or_default();
                cb.give_effects(s, &trimmed, &ids);
            }
        }
        at += len;
        n += 1;
    }
    // The pause after the last clip, up to the end of what was filled.
    let filled = at.min(range.end);
    for (t, end) in tracks.iter().zip(ends) {
        if let Some(end) = end.filter(|end| *end < filled) {
            ops::clear_range(s, *t, soundcraft_time::Range::new(end, filled), false);
        }
    }
    // The pasted spans and the cleared pauses can remove selected clips.
    retain_existing_clip_selection(s);
    e.clipboard = cb;
    Ok(json!({"repeats": n}))
}

fn select_all(e: &mut Engine, _: &Value) -> Result<Value> {
    let s = e.session_mut();
    s.edit.selected_tracks = s.tracks.iter().filter(|t| !t.hidden).map(|t| t.id).collect();
    let end = s.content_end();
    s.edit.selection = soundcraft_time::Range::new(0, end);
    // (a clip or a Clip List file selected before would keep the clip commands to itself). Unlike the other commands
    // that move the selection, this clears them even when the range and tracks come out as they were: everything is
    // highlighted, so what a clip command then acts on must be all of it.
    s.edit.selected_clips.clear();
    s.edit.selected_sources.clear();
    Ok(json!({"tracks": s.edit.selected_tracks.len(), "end": end}))
}

/// Adds the members of every active edit group that touches `t`, then puts `t` in track order.
fn add_group_members(s: &Session, t: &mut Vec<TrackId>) {
    let extra: Vec<TrackId> =
        s.groups.iter().filter(|g| g.active && g.edit && g.members.iter().any(|m| t.contains(m))).flat_map(|g| g.members.clone()).collect();
    for m in extra {
        if !t.contains(&m) {
            t.push(m);
        }
    }
    let order: Vec<TrackId> = s.tracks.iter().map(|x| x.id).collect();
    t.sort_by_key(|x| order.iter().position(|o| o == x).unwrap_or(usize::MAX));
}

/// Shown tracks in an active edit group with any of `tracks`, `tracks` themselves left out.
fn edit_group_partners(s: &Session, tracks: &[TrackId]) -> Vec<TrackId> {
    let members: std::collections::HashSet<TrackId> = s
        .groups
        .iter()
        .filter(|g| g.active && g.edit && g.members.iter().any(|m| tracks.contains(m)))
        .flat_map(|g| g.members.iter().copied())
        .collect();
    s.tracks.iter().filter(|t| members.contains(&t.id) && !tracks.contains(&t.id) && s.track_shown(t)).map(|t| t.id).collect()
}

/// `c` plus, for each clip in it, the clips of its track's edit group partners (see
/// [`edit_group_partners`]) that lie inside that clip's span. Hidden members are left alone.
fn with_group_clips(s: &Session, mut c: Vec<ClipId>) -> Vec<ClipId> {
    let found: Vec<_> = c.iter().filter_map(|id| s.find_clip(*id)).map(|(t, clip)| (t, clip.range())).collect();
    for (t, span) in found {
        for p in edit_group_partners(s, &[t]) {
            let inside = s.track(p).map(|p| p.clips()).unwrap_or_default().iter().filter(|x| x.start >= span.start && x.end() <= span.end);
            for x in inside {
                if !c.contains(&x.id) {
                    c.push(x.id);
                }
            }
        }
    }
    c
}

/// Selecting clips also selects their range and tracks (Grabber click).
fn select_clip_ids(s: &Session, ed: &mut soundcraft_model::EditState, c: Vec<ClipId>) {
    let mut range: Option<soundcraft_time::Range> = None;
    let mut trs = Vec::new();
    for id in &c {
        if let Some((tid, clip)) = s.find_clip(*id) {
            range = Some(range.map_or(clip.range(), |r| soundcraft_time::Range::new(r.start.min(clip.start), r.end.max(clip.end()))));
            if !trs.contains(&tid) {
                trs.push(tid);
            }
        }
    }
    if let Some(r) = range {
        ed.selection = r;
        ed.selected_tracks = trs;
    }
    ed.selected_clips = c;
}

pub(super) fn select(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = if p.get("tracks").is_some() || p.get("track").is_some() { Some(tracks_param(e, "edit.select", p)?) } else { None };
    let st = position_param(e, "edit.select", p, "start")?;
    let en = position_param(e, "edit.select", p, "end")?;
    let clips =
        ids_param(p, "edit.select", "clips", "clip ids (numbers)")?.map(|ids| ids.into_iter().map(soundcraft_model::ClipId).collect::<Vec<_>>());
    let sources = ids_param(p, "edit.select", "sources", "audio file ids (numbers)")?
        .map(|ids| ids.into_iter().map(soundcraft_model::SourceId).collect::<Vec<_>>());
    // A click or drag that sets the selection ends a pause (Play then starts from the selection),
    // also when it lands on the selection that is already there.
    let sets_selection = st.is_some() || clips.is_some();
    let exact = bool_or(p, "exact", false);
    let add = bool_or(p, "add", false);
    let s = e.session();
    // With `add`, ids of clips that are gone add nothing, and an empty `clips` keeps the selected clips.
    let clips = clips.map(|c| if add { c.into_iter().filter(|id| s.find_clip(*id).is_some()).collect::<Vec<_>>() } else { c });
    let add_none = add && clips.as_ref().is_some_and(Vec::is_empty);
    let clips = clips.filter(|_| !add_none);
    let mut ed = s.edit.clone();
    let timeline_only = bool_or(p, "timeline", false) && !ed.link_timeline_edit;
    let keep_clips = bool_or(p, "keep_clips", false);
    let list_changes = clips.is_some() || sources.is_some() || (st.is_some() && !timeline_only && !keep_clips);
    if let Some(mut t) = tracks {
        // Active edit groups select all their members together.
        if !exact {
            add_group_members(s, &mut t);
        }
        ed.selected_tracks = t;
    }
    let range = if timeline_only { &mut ed.timeline_selection } else { &mut ed.selection };
    match (st, en) {
        (Some(a), Some(b)) => *range = soundcraft_time::Range::new(a.max(0), b.max(0)),
        (Some(a), None) => *range = soundcraft_time::Range::point(a.max(0)),
        _ => {}
    }
    if let Some(c) = clips {
        let kept: Vec<ClipId> = if add { ed.selected_clips.iter().copied().filter(|id| s.find_clip(*id).is_some()).collect() } else { Vec::new() };
        if (exact || keep_clips) && st.is_some() {
            // With `start`, the clips don't change the tracks and the range to their own. With `add`
            // the selected clips stay too.
            let mut all = kept.clone();
            all.extend(c.into_iter().filter(|id| !kept.contains(id)));
            ed.selected_clips = all;
        } else {
            // Active edit groups select the members' clips in the span too, and the members. Both go
            // one step from the clips given, as a grouped trim does: a member's other group doesn't
            // chain on. The shown members only: a hidden one stays out of later edits on the selection.
            // With `add` the selected clips stay as they are and are not given again, so a member that
            // came in through one group doesn't bring in its other group's clips. The tracks are then
            // the clips' own tracks, the given clips' members, and the kept clips' members that are
            // still selected; a selected track that is no kept clip's member goes.
            let mut new: Vec<ClipId> = Vec::new();
            for id in c {
                if !new.contains(&id) {
                    new.push(id);
                }
            }
            let mut given = Vec::new();
            for (t, _) in new.iter().filter_map(|id| s.find_clip(*id)) {
                if !given.contains(&t) {
                    given.push(t);
                }
            }
            let mut extra = if exact { Vec::new() } else { edit_group_partners(s, &given) };
            if !kept.is_empty() {
                let mut held = Vec::new();
                for (t, _) in kept.iter().filter_map(|id| s.find_clip(*id)) {
                    if !held.contains(&t) {
                        held.push(t);
                    }
                }
                let near = edit_group_partners(s, &held);
                extra.extend(ed.selected_tracks.iter().copied().filter(|t| near.contains(t)));
            }
            let grown = if exact { new } else { with_group_clips(s, new) };
            let mut all = kept.clone();
            all.extend(grown.into_iter().filter(|id| !kept.contains(id)));
            select_clip_ids(s, &mut ed, all);
            for t in extra {
                if !ed.selected_tracks.contains(&t) {
                    ed.selected_tracks.push(t);
                }
            }
            if !exact || !kept.is_empty() {
                let order: Vec<TrackId> = s.tracks.iter().map(|x| x.id).collect();
                ed.selected_tracks.sort_by_key(|x| order.iter().position(|o| o == x).unwrap_or(usize::MAX));
            }
        }
    } else if list_changes && !add_none && !keep_clips {
        ed.selected_clips.clear();
    }
    if list_changes {
        let mut known: std::collections::BTreeSet<_> = s.sources.iter().map(|f| f.id).collect();
        ed.selected_sources = sources.unwrap_or_default().into_iter().filter(|id| known.remove(id)).collect();
    }
    if ed.link_timeline_edit {
        ed.timeline_selection = ed.selection;
    }
    let out = json!({
        "selection": ed.selection,
        "timeline_selection": ed.timeline_selection,
        "tracks": ed.selected_tracks,
        "clips": ed.selected_clips,
        "sources": ed.selected_sources,
    });
    if ed != s.edit {
        e.session_mut().edit = ed;
    }
    if sets_selection {
        e.transport.paused = false;
        e.transport.paused_selection = None;
    }
    Ok(out)
}

/// `EditState::values` keys of the left and right locators, in samples.
const LEFT_LOCATOR: &str = "locator.left";
const RIGHT_LOCATOR: &str = "locator.right";

/// The left and right locators (L, R): two session-wide positions of their own, saved with the
/// session, which neither the edit selection, the timeline selection nor their link moves. L may
/// lie after R. Both are at 0 until set.
pub fn locators(edit: &EditState) -> (Samples, Samples) {
    let at = |id| soundcraft_time::to_samples(edit.value(id, 0.0)).max(0);
    (at(LEFT_LOCATOR), at(RIGHT_LOCATOR))
}

/// The stored values of L and R as they are, absent until set (which [`locators`] reads as 0).
pub fn locator_values(edit: &EditState) -> [Option<f64>; 2] {
    [LEFT_LOCATOR, RIGHT_LOCATOR].map(|id| edit.values.get(id).copied())
}

pub(crate) fn set_locator_values(edit: &mut EditState, values: [Option<f64>; 2]) {
    for (id, v) in [LEFT_LOCATOR, RIGHT_LOCATOR].into_iter().zip(values) {
        match v {
            Some(v) => edit.values.insert(id.into(), v),
            None => edit.values.remove(id),
        };
    }
}

/// Moves the left locator (or the `right` one) to the playhead: the play position while playing, where
/// Play starts while stopped ([`crate::playback_range`]). Only that locator moves.
fn locator_at_playhead(e: &mut Engine, right: bool) -> Result<Value> {
    let at = if e.transport.playing { e.transport.position } else { crate::playback_range(e.session()).start }.max(0);
    let edit = &mut e.session_mut().edit;
    edit.values.insert((if right { RIGHT_LOCATOR } else { LEFT_LOCATOR }).into(), at as f64);
    let (left, right) = locators(edit);
    Ok(json!({"left": left, "right": right}))
}

fn shift_selection(e: &mut Engine, dir: i64) -> Result<Value> {
    let s = e.session_mut();
    let len = s.edit.selection.len().max(1);
    select_material(&mut s.edit, |ed| {
        ed.selection = ed.selection.shifted(dir * len);
        if ed.selection.start < 0 {
            ed.selection = ed.selection.shifted(-ed.selection.start);
        }
    });
    Ok(json!({"selection": s.edit.selection}))
}

fn scale_selection(e: &mut Engine, f: f64) -> Result<Value> {
    let s = e.session_mut();
    let len = soundcraft_time::to_samples(s.edit.selection.len() as f64 * f);
    select_material(&mut s.edit, |ed| ed.selection.end = ed.selection.start.saturating_add(len));
    Ok(json!({"selection": s.edit.selection}))
}

/// Adds the nearest track above (`dir` < 0) or below the selected ones that the Edit window shows.
fn extend_tracks(e: &mut Engine, dir: i64) -> Result<Value> {
    let s = e.session();
    // Every folder above must be open, not only the nearest: a track in an open folder inside a closed one is hidden.
    let shown = |t: &&soundcraft_model::Track| s.track_shown(t);
    let idxs: Vec<usize> = s.edit.selected_tracks.iter().filter_map(|t| s.track_index(*t)).collect();
    let next = match (idxs.iter().min(), idxs.iter().max()) {
        (Some(&top), _) if dir < 0 => s.tracks.iter().take(top).rev().find(shown),
        (_, Some(&bottom)) if dir > 0 => s.tracks.iter().skip(bottom + 1).find(shown),
        (None, _) => s.tracks.iter().find(shown),
        _ => None,
    }
    .map(|t| t.id);
    let s = e.session_mut();
    if let Some(t) = next {
        select_material(&mut s.edit, |ed| {
            if dir < 0 {
                ed.selected_tracks.insert(0, t);
            } else {
                ed.selected_tracks.push(t);
            }
        });
    }
    Ok(json!({"tracks": s.edit.selected_tracks}))
}

fn duplicate(e: &mut Engine, p: &Value) -> Result<Value> {
    crate::selection_repeat::run(e, p, crate::selection_repeat::Kind::Duplicate)
}

fn repeat(e: &mut Engine, p: &Value) -> Result<Value> {
    crate::selection_repeat::run(e, p, crate::selection_repeat::Kind::Repeat)
}

fn shift(e: &mut Engine, p: &Value) -> Result<Value> {
    let by = super::sample_amount_param(e, "edit.shift", p, "by")?.ok_or_else(|| bad("edit.shift", "`by` is required"))?;
    let later = bool_or(p, "later", true);
    let ids = clip_ids_param(e, "edit.shift", p)?;
    let s = e.session_mut();
    let n = ops::move_clips(s, &ids, if later { by } else { -by }, &[]);
    Ok(json!({"moved": n}))
}

fn insert_silence(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "edit.insert_silence", p)?;
    let range = range_param(e, "edit.insert_silence", p)?;
    let sh = shuffle(e.session());
    let s = e.session_mut();
    for t in &tracks {
        if sh {
            ops::make_room(s, *t, range.start, range.len()).map_err(|why| bad("edit.insert_silence", why))?;
        } else {
            // As in `clear`: the curve around the range and under a locked clip plays as it did.
            ops::flatten_unlocked(s, *t, range.start, range.end);
            ops::clear_range(s, *t, range, false);
        }
    }
    Ok(json!({"inserted": range.len()}))
}

fn separate(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "edit.separate", p)?;
    let points: Vec<i64> = if let Some(at) = position_param(e, "edit.separate", p, "at")? {
        vec![at]
    } else {
        let r = range_param(e, "edit.separate", p)?;
        if r.is_empty() { vec![r.start] } else { vec![r.start, r.end] }
    };
    let cut = |s: &mut Session, t: TrackId, ats: &[Samples]| ats.iter().map(|&at| ops::separate_at(s, t, at)).sum();
    Ok(separate_tracks(e, tracks.into_iter().map(|t| (t, points.as_slice())).collect(), cut))
}

/// Separates each track at its points. A time- or edit-locked clip stays whole and counts once in
/// `skipped_locked`, however many points fall inside it. When nothing would be cut, the session is
/// left as it was, so no undo step is made. `cut` separates one track at its points. The check visits
/// each clip once per track, not once per point.
fn separate_tracks<P: AsRef<[Samples]>>(e: &mut Engine, cuts: Vec<(TrackId, P)>, cut: impl Fn(&mut Session, TrackId, &[Samples]) -> usize) -> Value {
    let s = e.session();
    let mut left = std::collections::HashSet::new();
    let mut any = false;
    for (t, ats) in &cuts {
        let (locked, would_cut) = ops::separate_preview(s, *t, ats.as_ref());
        left.extend(locked);
        any |= would_cut;
    }
    if !any {
        return json!({"separated": 0, "skipped_locked": left.len()});
    }
    let s = e.session_mut();
    let mut n = 0;
    for (t, ats) in &cuts {
        n += cut(s, *t, ats.as_ref());
    }
    json!({"separated": n, "skipped_locked": left.len()})
}

/// Separates selected clips at every active Grid boundary in the requested range.
fn separate_on_grid(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "edit.separate_on_grid", p)?;
    let r = range_param(e, "edit.separate_on_grid", p)?;
    let s = e.session();
    let max = if s.edit.grid_clips_markers { usize::MAX } else { 10_001 };
    let lines = s.grid_lines(r.start, r.end, max);
    if lines.len() > 10_000 {
        return Err(bad("edit.separate_on_grid", "the range contains more than 10,000 grid boundaries"));
    }
    Ok(separate_tracks(e, tracks.into_iter().map(|t| (t, lines.as_slice())).collect(), ops::separate_at_each))
}

fn separate_at_transients(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "edit.separate_at_transients", p)?;
    let r = range_param(e, "edit.separate_at_transients", p)?;
    let sens = f32_or(p, "sensitivity", 0.5).clamp(0.0, 1.0);
    // Every track is analysed before any is cut, so a refused read leaves the session as it was.
    let all = tracks.len().max(1) as f32;
    let find = |(i, t): (usize, &TrackId)| part(i as f32 / all, (i + 1) as f32 / all, || crate::io::transients_in(e.session(), *t, r, sens));
    let hits = tracks.iter().enumerate().map(find).collect::<Result<Vec<_>>>()?;
    Ok(separate_tracks(e, tracks.into_iter().zip(hits).collect(), ops::separate_at_each))
}

fn heal(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "edit.heal", p)?;
    let r = ops::heal_range(range_param(e, "edit.heal", p)?);
    let plan = ops::plan_heal(e.session(), &tracks, r);
    let result = json!(plan.report);
    if plan.report.healed > 0 {
        plan.apply(e.session_mut());
    }
    Ok(result)
}

fn trim_to_selection(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "edit.trim_to_selection", p)?;
    let r = range_param(e, "edit.trim_to_selection", p)?;
    let sh = shuffle(e.session());
    let s = e.session_mut();
    let n: usize = tracks.iter().map(|t| ops::trim_to(s, *t, r, sh)).sum();
    Ok(json!({"trimmed": n}))
}

fn trim_edge(e: &mut Engine, p: &Value, start: bool) -> Result<Value> {
    let tracks = tracks_required(e, "edit.trim", p)?;
    let at = position_param(e, "edit.trim", p, "at")?.unwrap_or(e.session().edit.selection.start);
    let sh = shuffle(e.session());
    let s = e.session_mut();
    let n: usize = tracks.iter().map(|t| if start { ops::trim_start_to(s, *t, at, sh) } else { ops::trim_end_to(s, *t, at, sh) }).sum();
    Ok(json!({"trimmed": n}))
}

/// Moves the `start` and the `end` of each clip to that of its file, or as far as its neighbours leave room.
fn trim_to_file(e: &mut Engine, p: &Value, cmd: &str, start: bool, end: bool) -> Result<Value> {
    let ids = clip_ids_param(e, cmd, p)?;
    let s = e.session_mut();
    let mut n = 0;
    for id in ids {
        if let Some((frames, lo, hi)) = trim_limits(s, id)
            && let Some(c) = s.find_clip_mut(id)
        {
            let (file_start, file_end) = file_span(c, frames);
            if start {
                ops::trim_start(c, file_start.max(lo));
            }
            if end {
                c.trim_end_to(file_end.min(hi));
            }
            n += 1;
        }
    }
    Ok(json!({"trimmed": n}))
}

/// Moves the `start` and the `end` of each clip to that of the selection, or as far as its file reaches and its
/// neighbours leave room. A trim of one end only extends: it leaves alone a clip outside the selection (nothing of it
/// would be left) and a clip whose named end already reaches the selection edge (it would shrink). A trim that
/// moves no clip, as its neighbours or its file leave no room, reports `trimmed: 0` and leaves the history alone.
fn trim_to_fill(e: &mut Engine, p: &Value, cmd: &str, start: bool, end: bool) -> Result<Value> {
    let r = range_param(e, cmd, p)?;
    let mut ids = clip_ids_param(e, cmd, p)?;
    // Settle whether any clip moves before asking for mutable access: a command that changes nothing
    // must not leave an empty Undo step that drops the Redo history. If no clip moves from the
    // document as it is, none can move once the others are done, as the others stay where they are.
    let s = e.session();
    let extends = |c: &Clip| c.range().overlaps(&r) && (!start || c.start > r.start) && (!end || c.end() < r.end);
    ids.retain(|id| trim_limits(s, *id).is_some() && s.find_clip(*id).is_some_and(|(_, c)| start == end || extends(c)));
    let moves = |id: &ClipId| {
        let (Some((frames, lo, hi)), Some((_, c))) = (trim_limits(s, *id), s.find_clip(*id)) else { return false };
        let mut trimmed = c.clone();
        fill_edges(&mut trimmed, frames, (lo, hi), r, start, end);
        (trimmed.start, trimmed.length) != (c.start, c.length)
    };
    if !ids.iter().any(moves) {
        return Ok(json!({"trimmed": 0}));
    }
    let s = e.session_mut();
    let mut n = 0;
    for id in ids {
        if let Some((frames, lo, hi)) = trim_limits(s, id)
            && let Some(c) = s.find_clip_mut(id)
        {
            let before = (c.start, c.length);
            fill_edges(c, frames, (lo, hi), r, start, end);
            if (c.start, c.length) != before {
                n += 1;
            }
        }
    }
    Ok(json!({"trimmed": n}))
}

/// Moves the named edges of `c` to those of the selection `r`, as far as its file (`frames` long) reaches and
/// the `(lo, hi)` pair, the earliest start and the latest end its neighbours leave room for, allow.
fn fill_edges(c: &mut Clip, frames: Samples, (lo, hi): (Samples, Samples), r: soundcraft_time::Range, start: bool, end: bool) {
    let (file_start, file_end) = file_span(c, frames);
    if start {
        ops::trim_start(c, r.start.max(file_start).max(lo));
    }
    if end {
        c.trim_end_to(r.end.min(file_end).min(hi));
    }
}

/// Where a clip's whole source file lies on the timeline. The mixer plays `offset + rel / stretch`,
/// so the file starts `offset * stretch` before the clip and spans `frames * stretch` samples.
fn file_span(c: &Clip, frames: Samples) -> (Samples, Samples) {
    let stretch = if c.stretch.is_finite() && c.stretch > 0.0 { c.stretch } else { 1.0 };
    let scale = |n: Samples| if (stretch - 1.0).abs() >= 1e-9 { (n as f64 * stretch).round() as Samples } else { n };
    let start = c.start.saturating_sub(scale(c.source_offset()));
    (start, start.saturating_add(scale(frames)))
}

/// How far a trim may extend an audio clip: its source length in frames, and the earliest
/// start and latest end before it would run over the clip before or after it on the playlist
/// (an extension never overwrites, like the trim tool). An overlap the clip already has with
/// a neighbour (a crossfade) is kept rather than trimmed away. None for a time- or edit-locked clip,
/// which keeps its extent.
fn trim_limits(s: &Session, id: ClipId) -> Option<(Samples, Samples, Samples)> {
    let (track, c) = s.find_clip(id).filter(|(_, c)| !ops::locked(c))?;
    let frames = c.source().and_then(|src| s.source(src)).map(|src| i64::try_from(src.frames).unwrap_or(i64::MAX))?;
    let others = || s.track(track).into_iter().flat_map(|t| t.clips()).filter(|x| x.id != id);
    let lo = others().filter(|x| x.start < c.start).map(|x| x.end()).max().map_or(Samples::MIN, |end| end.min(c.start));
    let hi = others().filter(|x| x.start > c.start).map(|x| x.start).min().map_or(Samples::MAX, |start| start.max(c.end()));
    Some((frames, lo, hi))
}

fn mute_clips(e: &mut Engine, p: &Value) -> Result<Value> {
    let ids = clip_ids_param(e, "edit.mute_clips", p)?;
    let s = e.session_mut();
    let any_unmuted = ids.iter().any(|id| s.find_clip(*id).is_some_and(|(_, c)| !c.muted));
    for id in &ids {
        if let Some(c) = s.find_clip_mut(*id) {
            c.muted = any_unmuted;
        }
    }
    Ok(json!({"muted": any_unmuted, "clips": ids.len()}))
}

/// Invert each clip independently so a second invocation restores a mixed selection.
fn invert_clip_mute(e: &mut Engine, p: &Value) -> Result<Value> {
    let mut seen = std::collections::HashSet::new();
    let ids: Vec<_> =
        clip_ids_param(e, "edit.invert_clip_mute", p)?.into_iter().filter(|id| seen.insert(*id) && e.session().find_clip(*id).is_some()).collect();
    if ids.is_empty() {
        return Ok(json!({"clips": 0}));
    }
    let s = e.session_mut();
    for id in &ids {
        if let Some(c) = s.find_clip_mut(*id) {
            c.muted = !c.muted;
        }
    }
    Ok(json!({"clips": ids.len()}))
}

fn copy_to_new_playlist(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "edit.copy_to_new_playlist", p)?;
    let r = range_param(e, "edit.copy_to_new_playlist", p)?;
    let s = e.session_mut();
    for t in &tracks {
        let clips = ops::copy_range(s, *t, r);
        let performances = ops::copied_performances(s, *t, r, &clips);
        let mut fresh = Vec::new();
        for (mut c, performance) in clips.into_iter().zip(performances) {
            c.id = crate::clip_effects::id_for_part(s, &c, r.start);
            c.start += r.start;
            ops::keep_performances(s, &[c.id], vec![performance]);
            fresh.push(c);
        }
        if let Some(tr) = s.track_mut(*t) {
            let name = new_playlist_name(tr);
            tr.playlists.push(soundcraft_model::Playlist { name, clips: fresh });
            let last = tr.playlists.len() - 1;
            activate_playlist(s, *t, last);
        }
    }
    Ok(json!({"tracks": tracks.len()}))
}

fn strip_silence(e: &mut Engine, p: &Value) -> Result<Value> {
    let (tracks, r, thr, min_len, (pre, post)) = super::strip_silence::strip_settings(e, "edit.strip_silence", p)?;
    let mode = match p.get("mode") {
        None => crate::io::StripMode::Strip,
        Some(Value::String(m)) => crate::io::StripMode::from_id(m).ok_or_else(|| bad("edit.strip_silence", format!("unknown mode `{m}`")))?,
        Some(_) => return Err(bad("edit.strip_silence", "mode must be strip, extract or separate")),
    };
    let names = strip_names("edit.strip_silence", p)?;
    let s = e.session_mut();
    let mut kept = 0;
    let mut named = 0;
    let all = tracks.len().max(1) as f32;
    for (i, t) in tracks.iter().enumerate() {
        kept += part(i as f32 / all, (i + 1) as f32 / all, || crate::io::strip_silence(s, *t, r, thr, min_len, (pre, post), mode, names.is_some()))?;
        if let Some(names) = &names {
            named += crate::io::name_stripped_clips(s, *t, r, names, named);
        }
    }
    Ok(json!({"clips": kept, "named": named}))
}

/// The naming scheme in the `name`, `number`, `zeros` and `suffix` params of `cmd`
/// (`edit.strip_silence`, `clip.auto_rename`), or `None` when `name` is missing or blank.
pub(super) fn strip_names(cmd: &str, p: &Value) -> Result<Option<crate::io::StripNames>> {
    use crate::io::StripNames;
    let text = |k: &str| match p.get(k) {
        None => Ok(None),
        Some(Value::String(v)) => Ok(Some(v.clone())),
        Some(_) => Err(bad(cmd, format!("`{k}` must be text"))),
    };
    let whole = |k: &str, max: u64| match p.get(k) {
        None => Ok(None),
        Some(v) => v.as_u64().filter(|n| *n <= max).map(Some).ok_or_else(|| bad(cmd, format!("`{k}` must be a whole number from 0 to {max}"))),
    };
    let (name, suffix) = (text("name")?, text("suffix")?);
    let (number, zeros) = (whole("number", StripNames::MAX_NUMBER)?, whole("zeros", StripNames::MAX_ZEROS as u64)?);
    let Some(name) = name.filter(|n| !n.trim().is_empty()) else {
        if suffix.is_some() || number.is_some() || zeros.is_some() {
            return Err(bad(cmd, "`number`, `zeros` and `suffix` need a `name`"));
        }
        return Ok(None);
    };
    let d = StripNames::default();
    let suffix = suffix.unwrap_or(d.suffix);
    let max_text = soundcraft_model::AutoName::MAX_TEXT_CHARS;
    if name.chars().count() + suffix.chars().count() > max_text {
        return Err(bad(cmd, format!("`name` and `suffix` together must be at most {max_text} characters")));
    }
    Ok(Some(StripNames { name, number: number.unwrap_or(d.number), zeros: zeros.and_then(|z| usize::try_from(z).ok()).unwrap_or(d.zeros), suffix }))
}

fn fades_create(e: &mut Engine, p: &Value) -> Result<Value> {
    let shape = match p.get("shape") {
        None => FadeShape::EqualPower,
        Some(v) => v
            .as_str()
            .and_then(FadeShape::from_id)
            .ok_or_else(|| bad("edit.fades_create", "shape must be linear|equal power|s-curve|exponential|logarithmic"))?,
    };
    if p.get("clip").is_some() || p.get("side").is_some() {
        let curvature = match p.get("curvature") {
            None => 0.0,
            Some(value) => value
                .as_f64()
                .filter(|v| v.is_finite() && (-1.0..=1.0).contains(v))
                .ok_or_else(|| bad("edit.fades_create", "curvature must be a finite number from -1 to 1"))? as f32,
        };
        if ["track", "tracks", "clips", "start", "end"].iter().any(|key| p.get(key).is_some()) {
            return Err(bad("edit.fades_create", "clip fades cannot also specify tracks or an edit range"));
        }
        let id = p.get("clip").and_then(Value::as_u64).map(soundcraft_model::ClipId).ok_or_else(|| bad("edit.fades_create", "clip must be an id"))?;
        let fade_in = match str_param(p, "side") {
            Some("in") => true,
            Some("out") => false,
            _ => return Err(bad("edit.fades_create", "side must be in or out")),
        };
        let length = p
            .get("length")
            .and_then(Value::as_i64)
            .filter(|len| *len > 0)
            .ok_or_else(|| bad("edit.fades_create", "length must be a positive sample count"))?;
        let (_, clip) = e.session().find_clip(id).ok_or_else(|| bad("edit.fades_create", "clip not found"))?;
        let available = clip.length.min(clip.end().saturating_sub(clip.start));
        if available <= 0 {
            return Err(bad("edit.fades_create", "clip has no length"));
        }
        let fade = Fade { len: length.min(available), shape, curvature };
        let clip = e.session_mut().find_clip_mut(id).ok_or_else(|| bad("edit.fades_create", "clip not found"))?;
        if fade_in {
            clip.fade_in = fade;
        } else {
            clip.fade_out = fade;
        }
        return Ok(json!({"fades": 1}));
    }
    if p.get("curvature").is_some() {
        return Err(bad("edit.fades_create", "curvature requires a clip and side"));
    }
    let tracks = tracks_required(e, "edit.fades_create", p)?;
    let r = range_param(e, "edit.fades_create", p)?;
    let s = e.session_mut();
    let (mut n, mut shortened, mut skipped) = (0, 0, 0);
    for t in &tracks {
        let made = ops::create_fades(s, *t, r, shape);
        (n, shortened, skipped) = (n + made.made, shortened + made.shortened, skipped + made.skipped);
    }
    if n == 0 && skipped > 0 {
        return Err(bad("edit.fades_create", ops::NO_CROSSFADE_AUDIO));
    }
    if n == 0 {
        return Err(bad("edit.fades_create", "the selection must cover a clip start, end or the boundary between two clips"));
    }
    Ok(json!({"fades": n, "shortened": shortened, "skipped": skipped}))
}

fn fades_delete(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "edit.fades_delete", p)?;
    let r = range_param(e, "edit.fades_delete", p)?;
    let s = e.session_mut();
    let n: usize = tracks.iter().map(|t| ops::delete_fades(s, *t, r)).sum();
    Ok(json!({"deleted": n}))
}

fn fade_to(e: &mut Engine, p: &Value, to_start: bool) -> Result<Value> {
    let tracks = tracks_required(e, "edit.fade_to", p)?;
    let at = e.session().edit.selection.start;
    let s = e.session_mut();
    let mut n = 0;
    for t in &tracks {
        let range = s.track(*t).and_then(|tr| {
            tr.clips()
                .iter()
                .find(|c| c.range().contains(at))
                .map(|c| if to_start { soundcraft_time::Range::new(c.start, at) } else { soundcraft_time::Range::new(at, c.end()) })
        });
        // Up to one edge of a clip: a crossfade there keeps its length.
        if let (Some(r), Some(pl)) = (range, s.track_mut(*t).and_then(|t| t.playlist_mut())) {
            n += ops::fade_edges(&mut pl.clips, r, FadeShape::EqualPower, &[]);
        }
    }
    Ok(json!({"fades": n}))
}

fn nudge(e: &mut Engine, p: &Value) -> Result<Value> {
    let dir = i64_or(p, "direction", 1).signum();
    let count = i64_or(p, "count", 1).clamp(1, 1000);
    let s = e.session();
    let value = if bool_or(p, "next", false) { s.edit.nudge.stepped(true) } else { s.edit.nudge };
    let step = value.step_samples(s.edit.selection.start, s.sample_rate, &s.tempo, s.frame_rate) * count * if dir == 0 { 1 } else { dir };
    let range = e.session().edit.selection;
    if p.get("clips").is_none() && p.get("clip").is_none() && e.session().edit.selected_clips.is_empty() && !range.is_empty() {
        return nudge_range(e, range, step);
    }
    let mut ids = clip_ids_param(e, "edit.nudge", p)?;
    // The clips asked for, apart from those Shuffle carries along: the selection follows these.
    let asked = ids.clone();
    let shuffle = shuffle(e.session());
    let named = ["clips", "clip"].iter().any(|k| p.get(k).is_some_and(|v| !v.is_null()));
    let asks_for_clips = named || !e.session().edit.selected_clips.is_empty();
    let (step, runs) = if shuffle && !ids.is_empty() { shuffle_nudge_plan(e.session(), &mut ids, step) } else { (step, Vec::new()) };
    // With no clip named or selected the edit cursor still moves, also across a locked clip.
    if step == 0 || shuffle && asks_for_clips && runs.is_empty() {
        // Nothing can move: no Undo step, and Redo stays.
        return Ok(json!({"moved": 0, "by": 0}));
    }
    let s = e.session_mut();
    let span = ops::movable_span(s, &asked);
    let n = if ids.is_empty() { 0 } else { ops::move_clips(s, &ids, step, &[]) };
    if n > 0 {
        // With Automation Follows Edit the points go with the clips, as in a Shuffle move. Runs go
        // in the order the step points away from, latest first for a nudge forward, so a point a
        // run has moved never lands where a run still to go picks points up.
        let mut runs = runs;
        runs.sort_by_key(|run| run.from);
        if step > 0 {
            runs.reverse();
        }
        for run in runs {
            let now: std::collections::HashMap<ClipId, soundcraft_time::Range> =
                s.track(run.track).map(|t| t.clips().iter().map(|c| (c.id, c.range())).collect()).unwrap_or_default();
            let moved: Vec<_> = run.clips.iter().filter_map(|(id, c)| now.get(id).map(|now| (c.range, *now, c.midi))).collect();
            ops::follow_nudge_automation(s, run.track, (run.from, run.lock), &moved);
        }
    }
    s.edit.selection = nudged_selection(s, range, step, &asked, span);
    if s.edit.selection.start < 0 {
        s.edit.selection = s.edit.selection.shifted(-s.edit.selection.start);
    }
    Ok(json!({"moved": n, "by": step}))
}

/// What a Shuffle nudge moves on one track: from a nudged clip up to the next locked clip.
struct NudgeRun {
    track: TrackId,
    /// Where its automation starts to move: past any locked clip the run starts in.
    from: Samples,
    /// Where the next locked clip starts (`Samples::MAX` when none).
    lock: Samples,
    /// Where the clip before the run ends, which none of its clips may go back past.
    before: Samples,
    /// Its clips, by start.
    clips: Vec<(ClipId, ops::Moving)>,
}

impl NudgeRun {
    /// Whether the run has room when the clip at `origin` goes `by` further and the others land as
    /// [`ops::landing`] says: a MIDI clip can change its length there. No clip may newly reach the
    /// lock, the clip before the run or another clip of the run.
    fn has_room(&self, t: ops::TimeCtx<'_>, origin: Samples, by: Samples) -> bool {
        let landed: Vec<_> = self.clips.iter().map(|(_, c)| (c.range, ops::landing(t, *c, origin, by))).collect();
        let mut by_end = landed.clone();
        by_end.sort_by_key(|(was, _)| was.end);
        // Where the clips that ended before this one now reach.
        let (mut ended, mut reach) = (by_end.iter().peekable(), Samples::MIN);
        landed.iter().all(|&(was, now)| {
            while let Some((_, there)) = ended.next_if(|(earlier, _)| earlier.end <= was.start) {
                reach = reach.max(there.end);
            }
            now.start >= self.before.min(was.start) && now.end <= self.lock.max(was.end) && reach <= now.start
        })
    }
}

/// Shuffle keeps clips from covering each other, so a nudge there carries the later clips on each
/// track along: from each nudged clip up to the next locked clip, which none may reach (a nudged
/// clip at or past that lock's start starts a run of its own). A nudge back stops at the clip
/// before each run, or at 0, and a run that starts inside a locked clip can't go back. Adds the
/// carried clips to `ids` and returns the step every run has room for, going by where each clip
/// lands (a MIDI clip fits the tempo there), with the runs.
fn shuffle_nudge_plan(s: &Session, ids: &mut Vec<ClipId>, step: Samples) -> (Samples, Vec<NudgeRun>) {
    let mut carried = Vec::new();
    let mut runs = Vec::new();
    for t in &s.tracks {
        // By timeline position, not storage order (Bring to Front changes that); a locked clip
        // goes before a clip with the same start, whose run then starts in it.
        let mut clips: Vec<&Clip> = t.clips().iter().collect();
        clips.sort_by_key(|c| (c.start, !ops::locked(c), c.id.0));
        let mut after = Samples::MIN;
        while let Some(first) = clips.iter().filter(|c| c.start >= after && ids.contains(&c.id) && !ops::locked(c)).map(|c| c.start).min() {
            let mut moving = Vec::new();
            let mut lock = Samples::MAX;
            for c in clips.iter().filter(|c| c.start >= first) {
                if ops::locked(c) {
                    if c.start == first {
                        // The run starts in this locked clip, which stays.
                        continue;
                    }
                    lock = c.start;
                    break;
                }
                let midi = matches!(c.content, ClipContent::Midi { .. });
                moving.push((c.id, ops::Moving { range: c.range(), midi, on_bars: t.ticks_timebase }));
                if !ids.contains(&c.id) {
                    carried.push(c.id);
                }
            }
            let spanning = clips.iter().filter(|c| ops::locked(c) && c.start <= first && c.end() > first);
            let floor = spanning.map(|c| c.end()).max();
            let before = clips.iter().filter(|c| c.start < first).map(|c| c.end()).max().unwrap_or(0).max(floor.unwrap_or(0)).min(first);
            // The points under a locked clip the run starts in stay with that clip.
            runs.push(NudgeRun { track: t.id, from: floor.unwrap_or(first).min(lock), lock, before, clips: moving });
            if lock == Samples::MAX {
                break;
            }
            after = lock;
        }
    }
    ids.extend(carried);
    let all: Vec<ops::Moving> = runs.iter().flat_map(|run| run.clips.iter().map(|c| c.1)).collect();
    let origin = all.iter().map(|c| c.range.start).min().unwrap_or(0);
    let t = ops::TimeCtx::of(s);
    // The step `ops::move_clips` takes when asked for `by`, if every run has room for it.
    let room_for = |by: Samples| {
        let by = ops::limited_together(t, &all, origin, by);
        runs.iter().all(|run| run.has_room(t, origin, by)).then_some(by)
    };
    let step = room_for(step).unwrap_or_else(|| {
        // The longest step short of the asked one that has room; none at all always has.
        let (mut fits, mut too_far) = (0, step.saturating_abs());
        while too_far - fits > 1 {
            let mid = fits + (too_far - fits) / 2;
            if room_for(mid * step.signum()).is_some() {
                fits = mid;
            } else {
                too_far = mid;
            }
        }
        room_for(fits * step.signum()).unwrap_or(0)
    });
    (step, runs)
}

/// Selection `r` moved by `step` with clips `ids`, which covered `span` before. MIDI clips get another length where the
/// tempo is another one: a selection that held them all still does, so the next nudge or cut takes them whole.
fn nudged_selection(
    s: &Session,
    r: soundcraft_time::Range,
    step: Samples,
    ids: &[ClipId],
    span: Option<soundcraft_time::Range>,
) -> soundcraft_time::Range {
    let mut moved = r.shifted(step);
    // Nothing moved, so the selection may still cut clips that would have come apart there.
    if step == 0 {
        return moved;
    }
    if let (Some(old), Some(new)) = (span.filter(|old| r.start <= old.start && old.end <= r.end), ops::movable_span(s, ids)) {
        moved.end = moved.end.saturating_add(new.len()).saturating_sub(old.len());
    }
    moved
}

/// Moves clips one track up or down (see [`ops::next_destinations`]) without changing their time.
fn move_to_track(e: &mut Engine, p: &Value, cmd: &str, down: bool) -> Result<Value> {
    let s = e.session();
    let range = s.edit.selection;
    // A range selection takes only what is inside it, cut at its edges as Separate does.
    let by_range = p.get("clips").is_none() && p.get("clip").is_none() && s.edit.selected_clips.is_empty() && !range.is_empty();
    let movable = |s: &Session, ids: Vec<ClipId>| -> Vec<ClipId> {
        ids.into_iter().filter(|id| s.find_clip(*id).is_some_and(|(_, c)| !ops::locked(c))).collect()
    };
    let mut ids = movable(s, clip_ids_param(e, cmd, p)?);
    if ids.is_empty() {
        return Err(bad(cmd, "no clips that can move"));
    }
    let dest = ops::next_destinations(s, &ids, down).map_err(|why| bad(cmd, why))?;
    if by_range {
        let s = e.session_mut();
        for (from, _) in &dest {
            // Leaves locked clips whole, as they stay where they are.
            ops::separate_at(s, *from, range.start);
            ops::separate_at(s, *from, range.end);
        }
        ids = movable(e.session(), clip_ids_param(e, cmd, p)?);
    }
    let s = e.session_mut();
    let (n, skipped_lanes) = ops::move_clips_across(s, &ids, &dest);
    if by_range {
        let mut tracks: Vec<TrackId> = Vec::new();
        for t in s.edit.selected_tracks.iter().map(|t| ops::lands(&dest, *t)) {
            if !tracks.contains(&t) {
                tracks.push(t);
            }
        }
        s.edit.selected_tracks = tracks;
    } else {
        let mut ed = s.edit.clone();
        select_clip_ids(s, &mut ed, ids);
        // A locked clip left out shortens the selection; a linked timeline selection follows it.
        if ed.link_timeline_edit && ed.timeline_selection == range {
            ed.timeline_selection = ed.selection;
        }
        s.edit = ed;
    }
    let tracks: Vec<u64> = dest.iter().map(|(_, to)| to.0).collect();
    Ok(json!({"moved": n, "tracks": tracks, "skipped_lanes": skipped_lanes}))
}

/// Nudge the material in `range` on the selected tracks by `step`: the clips it only partly covers
/// are separated at its edges, then every clip inside it moves, over whatever it lands on, and
/// leaves a gap where it was. Locked clips stay put. The material stops at 0, and the selection
/// moves with it.
fn nudge_range(e: &mut Engine, range: soundcraft_time::Range, step: Samples) -> Result<Value> {
    let tracks: Vec<TrackId> = e.session().edit.selected_tracks.clone();
    // Separate on a copy, so a nudge that moves nothing leaves the clips whole.
    let mut s = e.session().clone();
    for &t in &tracks {
        ops::separate_at(&mut s, t, range.start);
        ops::separate_at(&mut s, t, range.end);
    }
    let inside = |c: &&Clip| c.start >= range.start && c.end() <= range.end && !ops::locked(c);
    let moving: Vec<&Clip> = tracks.iter().filter_map(|&t| s.track(t)).flat_map(|tr| tr.clips().iter().filter(inside)).collect();
    let step = moving.iter().map(|c| c.start).min().map_or(step, |at| step.max(at.saturating_neg()));
    let ids: Vec<ClipId> = moving.iter().map(|c| c.id).collect();
    let span = ops::movable_span(&s, &ids);
    let n = if ids.is_empty() || step == 0 { 0 } else { ops::move_clips(&mut s, &ids, step, &[]) };
    if n > 0 {
        *e.session_mut() = s;
    }
    let s = e.session_mut();
    // `span` is from the session with the clips separated, which the real one only is once they moved. Where nothing moved
    // there is no length to follow, and the selection only shifts.
    let followed: &[ClipId] = if n > 0 { &ids } else { &[] };
    s.edit.selection = nudged_selection(s, range, step, followed, span);
    if s.edit.selection.start < 0 {
        // The selection moves by the material's step and stops at 0, so its end stays on the
        // material. With no material it moves whole, as a selection does.
        s.edit.selection =
            if ids.is_empty() { s.edit.selection.shifted(-s.edit.selection.start) } else { soundcraft_time::Range::new(0, s.edit.selection.end) };
    }
    if s.edit.link_timeline_edit {
        s.edit.timeline_selection = s.edit.selection;
    }
    Ok(json!({"moved": n, "by": step}))
}

/// Same-track placement at the existing start is a no-op; quantization is a separate command.
pub(super) fn move_clips(e: &mut Engine, p: &Value) -> Result<Value> {
    let ids = clip_ids_param(e, "edit.move_clips", p)?;
    if ids.is_empty() {
        return Err(bad("edit.move_clips", "no clips"));
    }
    let s = e.session();
    let dest = match track_param(e, "edit.move_clips", p, "track")? {
        Some(to) => ids
            .iter()
            .find_map(|c| s.find_clip(*c))
            .and_then(|(from, _)| ops::destinations(s, &ids, from, to))
            .ok_or_else(|| bad("edit.move_clips", "the clips can't land there: past the last track, or on a track that can't hold them"))?,
        None => Vec::new(),
    };
    if let Some(why) = ops::move_refusal(s, &ids, &dest) {
        return Err(bad("edit.move_clips", why));
    }
    let anchor = match p.get("anchor").filter(|v| !v.is_null()) {
        Some(_) if shuffle(s) => return Err(bad("edit.move_clips", "`anchor` has no use in Shuffle, where the first clip takes a slot")),
        Some(v) => {
            let of = |id: &ClipId| v.as_u64() == Some(id.0) && s.find_clip(*id).is_some_and(|(_, c)| !ops::locked(c));
            Some(ids.iter().copied().find(of).ok_or_else(|| bad("edit.move_clips", "`anchor` must be one of the clips that move"))?)
        }
        None => None,
    };
    // The clip that goes exactly where asked.
    let first = anchor.and_then(|id| s.find_clip(id)).map(|(_, c)| c).or_else(|| ops::first_movable(s, &ids));
    let copy = flag_param(p, "edit.move_clips", "copy")?;
    // A copy leaves the clips, so their edges stay grid points it can snap to.
    let excluded: &[ClipId] = if copy { &[] } else { &ids };
    let delta = match (super::sample_amount_param(e, "edit.move_clips", p, "by")?, position_param(e, "edit.move_clips", p, "to")?) {
        (Some(by), _) => by,
        (None, Some(to)) => to.saturating_sub(first.map_or(0, |c| c.start)),
        _ => 0,
    };
    let mode = s.edit.edit_mode;
    let delta = match first {
        Some(_) if mode.is_grid() && p.get("to").is_some() && delta == 0 && dest.iter().all(|(from, to)| from == to) => 0,
        Some(c) if mode.is_grid() && p.get("to").is_some() => ops::grid_delta(s, c, delta, mode == EditMode::GridRelative, excluded),
        _ => delta,
    };
    let effective_delta = first.map_or(delta, |_| ops::limited_move(s, &ids, delta, &dest, anchor).1);
    let stays = dest.iter().all(|(from, to)| from == to);
    if copy {
        let by = if mode == EditMode::Shuffle { delta } else { effective_delta };
        // A copy needs somewhere else to go: one landing on its clip would only replace it. In
        // Shuffle that is every clip's group landing back on the slot it starts at.
        let home = |(d, first): (TrackId, Samples)| ops::shuffle_slot(s, d, first.saturating_add(delta), &[]) == first;
        let lands_home = if mode == EditMode::Shuffle { ops::shuffle_groups(s, &ids, &dest).into_iter().all(home) } else { by == 0 };
        // Nothing to copy (every clip locked or gone) is no edit, so it leaves the undo and redo
        // history alone.
        if first.is_none() || lands_home && stays {
            return Ok(json!({"moved": 0, "by": 0, "copy": true, "clips": [], "skipped_lanes": 0}));
        }
        e.name_undo("Copy Clips");
        let s = e.session_mut();
        let (copies, skipped_lanes) = if mode == EditMode::Shuffle {
            ops::shuffle_copy(s, &ids, delta, &dest).map_err(|why| bad("edit.move_clips", why))?
        } else {
            ops::copy_clips(s, &ids, effective_delta, &dest, anchor)
        };
        if !copies.is_empty() {
            // The copies are what the next edit acts on: their range and tracks too, not the
            // originals' (a Cut would take an original otherwise).
            let mut ed = s.edit.clone();
            select_clip_ids(s, &mut ed, copies.clone());
            s.edit = ed;
        }
        let clips: Vec<u64> = copies.iter().map(|c| c.0).collect();
        return Ok(json!({"moved": copies.len(), "by": by, "copy": true, "clips": clips, "skipped_lanes": skipped_lanes}));
    }
    let s = e.session_mut();
    let (n, skipped_lanes) = if mode == EditMode::Shuffle {
        ops::shuffle_clips(s, &ids, delta, &dest).map_err(|why| bad("edit.move_clips", why))?
    } else if effective_delta == 0 && stays {
        (0, 0)
    } else {
        ops::move_clips_counted(s, &ids, effective_delta, &dest, anchor)
    };
    s.edit.selected_clips = ids;
    Ok(json!({"moved": n, "by": if mode == EditMode::Shuffle { delta } else { effective_delta }, "skipped_lanes": skipped_lanes}))
}

/// [`trim_clip`], then the clips of edit group partners whose trimmed edge was at the same place
/// get the same edge, unless `exact`; with both edges given, each partner gets the edges it shares
/// with the named clip. An edge goes only as far as every clip it moves can go, so they stay
/// aligned; when no place suits them all, nothing changes and the trim is refused.
fn trim_clip_grouped(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = clip_id(p, "edit.trim_clip")?;
    let start = position_param(e, "edit.trim_clip", p, "start")?;
    let end = position_param(e, "edit.trim_clip", p, "end")?;
    let partners: Vec<Aligned> = match e.session().find_clip(id) {
        Some((t, c)) if !bool_or(p, "exact", false) => {
            let s = e.session();
            let edges = |x: &soundcraft_model::Clip| (start.is_some() && x.start == c.start, end.is_some() && x.end() == c.end());
            edit_group_partners(s, &[t])
                .into_iter()
                .filter_map(|t| s.track(t))
                .flat_map(|t| t.clips().iter().map(|x| (x.id, edges(x))))
                .filter(|(_, (st, en))| *st || *en)
                .map(|(x, (st, en))| (x, st, en))
                .collect()
        }
        _ => Vec::new(),
    };
    let sh = shuffle(e.session());
    if e.session().find_clip(id).is_none_or(|(_, c)| c.edit_locked) {
        // The clip itself can't be trimmed: say that, not the group's `exact` hint.
        return trim_clip(e, p);
    }
    let (start, end) = if partners.is_empty() {
        (start, end)
    } else {
        grouped_trim_plan(e.session(), id, &partners, start, end, sh).ok_or_else(|| {
            bad("edit.trim_clip", "the Edit group's clips can't all reach the same edge here; pass `exact: true` to trim this clip alone")
        })?
    };
    // The tracks the trim edits: the named clip's, and those of the partners it can trim.
    let edited = |s: &Session, ids: &mut dyn Iterator<Item = ClipId>| {
        let mut tracks: Vec<TrackId> = Vec::new();
        for (t, _) in ids.filter_map(|x| s.find_clip(x)).filter(|(_, c)| !c.edit_locked) {
            if !tracks.contains(&t) {
                tracks.push(t);
            }
        }
        tracks
    };
    let planned = edited(e.session(), &mut std::iter::once(id).chain(partners.iter().map(|&(x, ..)| x)));
    let previous = e.session().edit.selection;
    let follows = clip_click_selection(e.session(), &planned);
    let mut q = p.clone();
    for (key, at) in [("start", start), ("end", end)] {
        if let (Some(at), Some(o)) = (at, q.as_object_mut()) {
            o.insert(key.into(), json!(at));
        }
    }
    let mut out = trim_clip(e, &q)?;
    // The same steps the plan checked, in the same order, so the edges land as it found.
    let grouped: Vec<ClipId> = partners
        .into_iter()
        .filter(|&(x, st, en)| ops::trim_clip(e.session_mut(), x, start.filter(|_| st), end.filter(|_| en), sh).is_some())
        .map(|(x, ..)| x)
        .collect();
    if let Some(own) = follows {
        // Each edge of the selection that sat on the edited clips' edge moves with it; the other
        // stays, so a trim of a member's clip inside the span leaves the clicked clip's range.
        let tracks = edited(e.session(), &mut std::iter::once(id).chain(grouped.iter().copied()));
        let s = e.session();
        // A selected clip on another track with its edge there (one an `exact` trim left alone)
        // holds the edge, so the selection keeps it whole. An edit-locked one doesn't: a Clear
        // leaves it whole anyway.
        let held = |at: Samples, edge: fn(&soundcraft_model::Clip) -> Samples| {
            s.edit.selected_clips.iter().filter_map(|&x| s.find_clip(x)).any(|(t, c)| !tracks.contains(&t) && !c.edit_locked && edge(c) == at)
        };
        let (keep_start, keep_end) = (held(previous.start, |c| c.start), held(previous.end, |c| c.end()));
        let s = e.session_mut();
        if let Some(now) = selected_span_on(s, &tracks) {
            let start = if previous.start == own.start && !keep_start { now.start } else { previous.start };
            let end = if previous.end == own.end && !keep_end { now.end } else { previous.end };
            let r = soundcraft_time::Range::new(start, end);
            s.edit.selection = r;
            if s.edit.link_timeline_edit && s.edit.timeline_selection == previous {
                s.edit.timeline_selection = r;
            }
        }
    }
    out["grouped"] = json!(grouped);
    Ok(out)
}

/// When the edit selection is the one a clip click made, for a trim that edits `tracks`, the
/// range of the selected clips on `tracks` before it. That is the selection when it is the
/// selected clips' combined range (or, after an earlier trim followed, the range of those on
/// `tracks`), on all of their tracks plus only shown edit group members of `tracks` (a member with
/// no clip in the span, or a shorter clip inside it, is selected that way too), with every
/// selected clip on one of those tracks, and the group part of it: the trim edits more than one
/// track, or a member is selected. A trim then moves each selection edge that sat on those clips'
/// edge to their new edge, so a Shuffle ripple can't carry a later clip into it while a member's
/// unaligned clip stays out of it. A time selection of its own (another range, or other tracks)
/// and clips selected without an Edit group are left to `trim_clip`'s single-clip rule.
fn clip_click_selection(s: &Session, tracks: &[TrackId]) -> Option<soundcraft_time::Range> {
    let ed = &s.edit;
    let (all, clip_tracks) = clips_span(s, &ed.selected_clips)?;
    let own = selected_span_on(s, tracks)?;
    let members = edit_group_partners(s, tracks);
    let allowed = |t: &TrackId| tracks.contains(t) || members.contains(t);
    let fits = (ed.selection == all || ed.selection == own)
        && clip_tracks.iter().all(allowed)
        && clip_tracks.iter().all(|t| ed.selected_tracks.contains(t))
        && ed.selected_tracks.iter().all(allowed)
        && (tracks.len() > 1 || ed.selected_tracks.iter().any(|t| members.contains(t)));
    fits.then_some(own)
}

/// The combined range of the selected clips on `tracks`.
fn selected_span_on(s: &Session, tracks: &[TrackId]) -> Option<soundcraft_time::Range> {
    let on: Vec<ClipId> = s.edit.selected_clips.iter().copied().filter(|&x| s.find_clip(x).is_some_and(|(t, _)| tracks.contains(&t))).collect();
    clips_span(s, &on).map(|(r, _)| r)
}

/// The combined range of clips `ids` and their tracks; None when there are none, or one is gone.
fn clips_span(s: &Session, ids: &[ClipId]) -> Option<(soundcraft_time::Range, Vec<TrackId>)> {
    let mut range: Option<soundcraft_time::Range> = None;
    let mut tracks = Vec::new();
    for &x in ids {
        let (t, c) = s.find_clip(x)?;
        range = Some(range.map_or(c.range(), |r| soundcraft_time::Range::new(r.start.min(c.start), r.end.max(c.end()))));
        if !tracks.contains(&t) {
            tracks.push(t);
        }
    }
    range.map(|r| (r, tracks))
}

/// An edit group partner's clip, and whether its start and its end are aligned with the named
/// clip's (for the edges the trim moves).
type Aligned = (ClipId, bool, bool);

/// The `start` and `end` at which a grouped trim of clip `id` leaves every clip it moves aligned
/// with it, found by running the trims on a copy of the session (Shuffle ripples included):
/// where a clip's limits (neighbours, file, or a ripple from another member's trim) stop an edge
/// short, the edge is brought back to that place for all and the run repeated. A clip an earlier
/// trim's ripple has moved off its start sets no start limit. None when no
/// place works for all of them, or a Shuffle ripple carries a clip whose start is trimmed away
/// from the named clip's start. Partners that can't be trimmed (edit-locked) don't count.
fn grouped_trim_plan(
    s: &Session,
    id: ClipId,
    partners: &[Aligned],
    start: Option<Samples>,
    end: Option<Samples>,
    sh: bool,
) -> Option<(Option<Samples>, Option<Samples>)> {
    let before = |x: ClipId| s.find_clip(x).map(|(_, c)| c.clone());
    let old = before(id)?;
    let (mut start, mut end) = (start, end);
    for _ in 0..8 {
        // The trims the real edit makes, in its order. A start edge goes where the head its trim
        // takes off (its length change, which is in timeline samples whatever the stretch) puts
        // it from the old start: Shuffle keeps the start and slides the material, so the start
        // alone tells nothing there.
        let head = |sc: &Session, x: ClipId, at: Samples| {
            ops::trimmed_clip(sc, x, Some(at), None, sh).zip(before(x)).map(|(now, was)| old.start + was.length - now.length)
        };
        let mut scratch = s.clone();
        let (mut moved, mut starts) = (Vec::new(), Vec::new());
        for (x, st, en) in std::iter::once((id, true, true)).chain(partners.iter().copied()) {
            let (from, to) = (start.filter(|_| st), end.filter(|_| en));
            // A clip an earlier trim has rippled off its start sets no start limit: its reading
            // only reflects that ripple, which may be gone once the ends agree. The check below
            // refuses the trim if it is still away from the named start then.
            let displaced = scratch.find_clip(x).zip(before(x)).is_none_or(|((_, now), was)| now.start != was.start);
            let goes = from.filter(|_| !displaced).and_then(|at| head(&scratch, x, at));
            if ops::trim_clip(&mut scratch, x, from, to, sh).is_some() {
                moved.push((x, from.is_some(), to.is_some()));
                starts.extend(goes);
            } else if x == id {
                return None;
            }
        }
        let mut ends = Vec::new();
        for &(x, ..) in moved.iter().filter(|&&(_, _, en)| en) {
            ends.push(scratch.find_clip(x)?.1.end());
        }
        let settle = |at: Option<Samples>, got: &[Samples]| match at {
            Some(at) if got.iter().any(|g| *g != got[0]) => Err(Some(got.iter().copied().max_by_key(|g| g.abs_diff(at)).unwrap_or(at))),
            _ => Ok(at),
        };
        match (settle(start, &starts), settle(end, &ends)) {
            (Ok(_), Ok(_)) => {
                // In Shuffle another member's end trim can ripple a clip along, its start with it.
                // No other start place undoes that, so such a trim is refused.
                let home = scratch.find_clip(id)?.1.start;
                let stayed = |x: ClipId| scratch.find_clip(x).is_some_and(|(_, c)| c.start == home);
                return moved.iter().all(|&(x, st, _)| !st || stayed(x)).then_some((start, end));
            }
            (a, b) => {
                start = a.unwrap_or_else(|x| x);
                end = b.unwrap_or_else(|x| x);
            }
        }
    }
    None
}

fn trim_clip(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = clip_id(p, "edit.trim_clip")?;
    let start = position_param(e, "edit.trim_clip", p, "start")?;
    let end = position_param(e, "edit.trim_clip", p, "end")?;
    if start.is_none() && end.is_none() {
        return Err(bad("edit.trim_clip", "pass `start` and/or `end`"));
    }
    let sh = shuffle(e.session());
    let s = e.session_mut();
    let previous = s.edit.selection;
    // A matching range on another track, or across tracks, is still an independent time selection.
    let follows = s.edit.selected_clips.as_slice() == [id]
        && s.find_clip(id).is_some_and(|(track, clip)| s.edit.selected_tracks.as_slice() == [track] && clip.range() == previous);
    let c = ops::trim_clip(s, id, start, end, sh).ok_or_else(|| bad("edit.trim_clip", "no such clip, or it is edit-locked"))?;
    if follows {
        s.edit.selection = c.range();
        if s.edit.link_timeline_edit && s.edit.timeline_selection == previous {
            s.edit.timeline_selection = c.range();
        }
    }
    Ok(json!({"start": c.start, "end": c.end()}))
}

fn consolidate(e: &mut Engine, p: &Value) -> Result<Value> {
    let mut tracks = tracks_required(e, "edit.consolidate", p)?;
    let r = range_param(e, "edit.consolidate", p)?;
    if r.is_empty() {
        return Err(bad("edit.consolidate", "selection is empty"));
    }
    tracks.retain(|&id| e.session().track(id).is_some_and(|track| track.kind != TrackKind::Video));
    if tracks.iter().any(|&t| ops::holds_locked(e.session(), t, r)) {
        return Err(bad("edit.consolidate", ops::LOCKED_IN_RANGE));
    }
    let midi = tracks.iter().filter(|&&t| crate::edit::consolidate_midi(e.session_mut(), t, r)).count();
    let (mut n, all) = (0, tracks.len() as f32);
    for (i, t) in tracks.into_iter().enumerate() {
        if part(i as f32 / all, (i + 1) as f32 / all, || crate::io::consolidate(e, "edit.consolidate", t, r))? {
            n += 1;
        }
    }
    Ok(json!({"consolidated": n + midi}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use soundcraft_model::{ChannelFormat, Clip, ClipContent, TrackId, TrackKind};
    use soundcraft_time::Range;

    #[test]
    fn single_zoom_restores_the_tool_selected_before_zoom() {
        let mut e = crate::demo::demo_engine();
        assert_eq!(e.session().edit.tool, Tool::Smart);
        assert_eq!(e.zoom_mode(), ZoomMode::Normal);

        e.execute("edit.zoom_mode", &json!({"mode": "single"})).unwrap();
        e.execute("edit.tool", &json!({"tool": "zoom"})).unwrap();
        assert_eq!(e.zoom_return_tool, Some(Tool::Smart));
        assert_eq!(e.execute("edit.zoom_complete", &json!({})).unwrap(), json!({"tool": "smart", "mode": "single"}));
        assert_eq!(e.session().edit.tool, Tool::Smart);
        assert_eq!(e.zoom_return_tool, None);

        e.execute("edit.tool", &json!({"tool": "trim"})).unwrap();
        e.execute("edit.tool", &json!({"tool": "zoom"})).unwrap();
        e.execute("edit.zoom_complete", &json!({})).unwrap();
        assert_eq!(e.session().edit.tool, Tool::Trim);
    }

    #[test]
    fn zoom_complete_only_touches_the_document_when_single_zoom_changes_the_tool() {
        let mut e = crate::demo::demo_engine();
        e.execute("edit.tool", &json!({"tool": "zoom"})).unwrap();
        let revision = e.revision;
        e.execute("edit.zoom_complete", &json!({})).unwrap();
        assert_eq!(e.revision, revision);

        e.execute("edit.zoom_mode", &json!({"mode": "single"})).unwrap();
        let revision = e.revision;
        e.execute("edit.zoom_complete", &json!({})).unwrap();
        assert_ne!(e.revision, revision);
        assert_eq!(e.session().edit.tool, Tool::Smart);
    }

    #[test]
    fn single_zoom_without_a_remembered_tool_returns_to_the_default_tool() {
        let mut e = crate::demo::demo_engine();
        e.execute("edit.zoom_mode", &json!({"mode": "single"})).unwrap();
        e.execute("edit.tool", &json!({"tool": "zoom"})).unwrap();
        e.zoom_return_tool = None;
        e.execute("edit.zoom_complete", &json!({})).unwrap();
        assert_eq!(e.session().edit.tool, soundcraft_model::EditState::default().tool);
    }

    #[test]
    fn undo_and_redo_keep_the_zoom_mode_and_return_tool() {
        let mut e = crate::demo::demo_engine();
        let clip = e.session().track_by_name("Kick").unwrap().clips()[0].clone();
        e.execute("edit.fades_create", &json!({"clip": clip.id.0, "side": "in", "length": clip.length / 2, "shape": "s-curve"})).unwrap();
        e.execute("edit.zoom_mode", &json!({"mode": "single"})).unwrap();
        e.execute("edit.tool", &json!({"tool": "zoom"})).unwrap();
        let (mode, ret) = (e.zoom_mode(), e.zoom_return_tool);
        assert_eq!((mode, ret), (ZoomMode::Single, Some(Tool::Smart)));
        assert!(e.undo());
        assert_eq!((e.zoom_mode(), e.zoom_return_tool), (mode, ret));
        assert!(e.redo());
        assert_eq!((e.zoom_mode(), e.zoom_return_tool), (mode, ret));
    }

    #[test]
    fn normal_zoom_stays_selected_and_zoom_mode_round_trips() {
        let mut e = crate::demo::demo_engine();
        e.execute("edit.tool", &json!({"tool": "zoom"})).unwrap();
        e.execute("edit.zoom_complete", &json!({})).unwrap();
        assert_eq!(e.session().edit.tool, Tool::Zoom);
        assert!(e.zoom_return_tool.is_some());
        let saved = e.session().to_json().unwrap();

        e.execute("edit.tool", &json!({"tool": "trim"})).unwrap();
        e.execute("edit.tool", &json!({"tool": "zoom"})).unwrap();
        e.execute("edit.zoom_mode", &json!({"mode": "single"})).unwrap();
        assert!(e.execute("edit.zoom_mode", &json!({"mode": "other"})).is_err());
        assert_eq!(e.zoom_mode(), ZoomMode::Single);
        assert_eq!(e.zoom_return_tool, Some(Tool::Trim));
        let resaved = e.session().to_json().unwrap();
        assert_eq!(resaved, saved);

        let reopened = Session::from_json(&resaved).unwrap();
        e.replace_session(reopened);
        assert_eq!(e.session().edit.tool, Tool::Zoom);
        assert_eq!(e.zoom_mode(), ZoomMode::Normal);
        assert_eq!(e.zoom_return_tool, None);
    }

    #[test]
    fn targeted_fade_curvature_saves_reopens_and_undoes_without_changing_lengths() {
        for side in ["in", "out"] {
            let mut e = crate::demo::demo_engine();
            let clip = e.session().track_by_name("Kick").unwrap().clips()[0].clone();
            e.execute("edit.fades_create", &json!({"clip": clip.id.0, "side": side, "length": clip.length / 2, "shape": "s-curve"})).unwrap();
            let before = e.session().clone();
            let undo_len = e.undo_history().len();
            e.execute(
                "edit.fades_create",
                &json!({"clip": clip.id.0, "side": side, "length": clip.length / 2, "shape": "s-curve", "curvature": -0.65}),
            )
            .unwrap();
            let mut expected = before.clone();
            let c = expected.find_clip_mut(clip.id).unwrap();
            if side == "in" {
                c.fade_in.curvature = -0.65;
            } else {
                c.fade_out.curvature = -0.65;
            }
            assert_eq!(e.session(), &expected);
            let reopened = Session::from_json(&e.session().to_json().unwrap()).unwrap();
            let reopened = reopened.find_clip(clip.id).unwrap().1;
            let stored = expected.find_clip(clip.id).unwrap().1;
            assert_eq!(reopened.fade_in, stored.fade_in);
            assert_eq!(reopened.fade_out, stored.fade_out);
            assert_eq!(e.undo_history().len(), undo_len + 1);
            assert!(e.undo());
            assert_eq!(e.session(), &before);
            assert!(e.redo());
            assert_eq!(e.session(), &expected);
        }
    }

    #[test]
    fn targeted_fades_fill_only_the_requested_side_and_undo_once() {
        for side in ["in", "out"] {
            let mut e = crate::demo::demo_engine();
            let clip = e.session().track_by_name("Kick").unwrap().clips()[0].clone();
            e.execute("edit.select_none", &json!({})).unwrap();
            let before = e.session().clone();
            let undo_len = e.undo_history().len();
            assert_eq!(
                e.execute("edit.fades_create", &json!({"clip": clip.id.0, "side": side, "length": i64::MAX, "shape": "s-curve"})).unwrap(),
                json!({"fades": 1})
            );
            let mut expected = before.clone();
            let c = expected.find_clip_mut(clip.id).unwrap();
            let fade = Fade { len: clip.length, shape: FadeShape::SCurve, curvature: 0.0 };
            if side == "in" {
                c.fade_in = fade;
            } else {
                c.fade_out = fade;
            }
            assert_eq!(e.session(), &expected);
            assert_eq!(e.undo_history().len(), undo_len + 1);
            assert!(e.undo());
            assert_eq!(e.session(), &before);
            assert!(e.redo());
            assert_eq!(e.session(), &expected);
        }
    }

    #[test]
    fn targeted_fades_reject_invalid_parameters_without_an_edit() {
        let mut e = crate::demo::demo_engine();
        let id = e.session().track_by_name("Kick").unwrap().clips()[0].id.0;
        for params in [
            json!({"clip": id, "side": "in"}),
            json!({"clip": id, "length": 10}),
            json!({"side": "out", "length": 10}),
            json!({"clip": "bad", "side": "in", "length": 10}),
            json!({"clip": u64::MAX, "side": "in", "length": 10}),
            json!({"clip": id, "side": "bad", "length": 10}),
            json!({"clip": id, "side": "in", "length": 0}),
            json!({"clip": id, "side": "in", "length": -1}),
            json!({"clip": id, "side": "in", "length": 1.5}),
            json!({"clip": id, "side": "in", "length": "10"}),
            json!({"clip": id, "side": "in", "length": u64::MAX}),
            json!({"clip": id, "side": "in", "length": 10, "shape": "bad"}),
            json!({"clip": id, "side": "in", "length": 10, "shape": null}),
            json!({"clip": id, "side": "in", "length": 10, "start": 0}),
            json!({"clip": id, "side": "in", "length": 10, "end": 100}),
            json!({"clip": id, "side": "in", "length": 10, "tracks": []}),
            json!({"clip": id, "side": "in", "length": 10, "curvature": 2}),
            json!({"clip": id, "side": "in", "length": 10, "curvature": -2}),
            json!({"clip": id, "side": "in", "length": 10, "curvature": 1e100}),
            json!({"clip": id, "side": "in", "length": 10, "curvature": null}),
            json!({"clip": id, "side": "in", "length": 10, "curvature": "0.5"}),
            json!({"start": 0, "end": 100, "curvature": 0.5}),
        ] {
            let before = e.session().clone();
            let history = e.undo_history();
            assert!(e.execute("edit.fades_create", &params).is_err(), "{params}");
            assert_eq!(e.session(), &before, "{params}");
            assert_eq!(e.undo_history(), history, "{params}");
        }
        e.session_mut().find_clip_mut(soundcraft_model::ClipId(id)).unwrap().length = 0;
        let before = e.session().clone();
        assert!(e.execute("edit.fades_create", &json!({"clip": id, "side": "in", "length": 1})).is_err());
        assert_eq!(e.session(), &before);
    }

    #[test]
    fn range_fades_refuse_a_shape_that_is_not_a_shape_name() {
        for shape in [json!("bad"), json!(null), json!(true), json!(1)] {
            let (mut e, t, _) = trim_session(&[(0, 10_000, 0), (10_000, 10_000, 10_000)]);
            let before = e.session().clone();
            let history = e.undo_history();
            let params = json!({"tracks": [t], "start": 9_500, "end": 10_500, "shape": shape});
            assert!(e.execute("edit.fades_create", &params).is_err(), "{params}");
            assert_eq!(e.session(), &before, "{params}");
            assert_eq!(e.undo_history(), history, "{params}");
        }
    }

    #[test]
    fn targeted_fades_support_one_sample_clips() {
        let mut e = crate::demo::demo_engine();
        let id = e.session().track_by_name("Kick").unwrap().clips()[0].id;
        e.session_mut().find_clip_mut(id).unwrap().length = 1;
        for side in ["in", "out"] {
            e.execute("edit.fades_create", &json!({"clip": id.0, "side": side, "length": 1})).unwrap();
            let clip = e.session().find_clip(id).unwrap().1;
            assert_eq!(if side == "in" { clip.fade_in.len } else { clip.fade_out.len }, 1);
        }
    }

    #[test]
    fn selecting_what_is_already_selected_leaves_the_document_alone() {
        let mut e = Engine::default();
        let ids = e.execute("track.new", &json!({"count": 2})).unwrap()["tracks"].clone();
        let sel = json!({"tracks": [ids[0]], "start": 100, "end": 200});
        e.execute("edit.select", &sel).unwrap();
        let rev = e.revision;
        assert_eq!(e.execute("edit.select", &sel).unwrap()["tracks"], json!([ids[0]]));
        assert_eq!(e.revision, rev);
        e.execute("edit.select", &json!({"tracks": [ids[0]], "start": 100, "end": 300})).unwrap();
        assert_ne!(e.revision, rev);
    }

    fn keys() -> (Engine, TrackId, impl Fn(i64) -> i64) {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let (tempo, sr) = (e.session().tempo.clone(), e.session().sample_rate);
        (e, t, move |q| tempo.tick_to_samples(q * soundcraft_time::TICKS_PER_QUARTER, sr))
    }

    fn note(start: i64, length: i64, pitch: u8) -> soundcraft_midi::Note {
        let q = soundcraft_time::TICKS_PER_QUARTER;
        soundcraft_midi::Note { pitch, velocity: 100, release_velocity: 64, channel: 0, start: start * q, length: length * q }
    }

    #[test]
    fn consolidating_an_empty_midi_selection_makes_an_empty_clip() {
        let (mut e, t, at) = keys();
        e.execute("edit.select", &json!({"tracks": [t.0], "start": at(4), "end": at(12)})).unwrap();
        assert_eq!(e.execute("edit.consolidate", &json!({})).unwrap()["consolidated"], 1);
        let clips = e.session().track(t).unwrap().clips().to_vec();
        assert_eq!(clips.iter().map(|c| (c.start, c.end())).collect::<Vec<_>>(), vec![(at(4), at(12))]);
        assert!(matches!(&clips[0].content, ClipContent::Midi { sequence } if sequence.notes.is_empty()));
    }

    #[test]
    fn consolidating_midi_merges_the_clips_as_they_sound() {
        let (mut e, t, at) = keys();
        let s = e.session_mut();
        let cc = soundcraft_midi::CtrlEvent { tick: 0, channel: 0, kind: soundcraft_midi::CtrlKind::Cc(1), value: 64 };
        let a = soundcraft_midi::Sequence { notes: vec![note(0, 1, 60), note(3, 2, 62), note(5, 1, 63)], ..Default::default() };
        let b = soundcraft_midi::Sequence { notes: vec![note(0, 1, 64)], ..Default::default() };
        let c = soundcraft_midi::Sequence { notes: vec![note(1, 1, 65)], ctrls: vec![cc], ..Default::default() };
        for (start, end, seq, muted) in [(0, 4, a, false), (6, 8, b, true), (8, 12, c, false)] {
            let id = s.new_clip_id();
            let mut clip = Clip::midi(id, "Keys", at(start), at(end) - at(start), seq);
            clip.muted = muted;
            ops::place_clip(s, t, clip);
        }
        e.execute("edit.select", &json!({"tracks": [t.0], "start": at(2), "end": at(10)})).unwrap();
        e.execute("edit.consolidate", &json!({})).unwrap();
        let clips = e.session().track(t).unwrap().clips().to_vec();
        assert_eq!(clips.iter().map(|c| (c.start, c.end())).collect::<Vec<_>>(), vec![(0, at(2)), (at(2), at(10)), (at(10), at(12))]);
        let ClipContent::Midi { sequence } = &clips[1].content else { panic!("not MIDI") };
        // The held note goes on past its clip, under the muted one.
        assert_eq!(sequence.notes, vec![note(1, 2, 62), note(7, 1, 65)]);
        assert_eq!(sequence.ctrls, vec![soundcraft_midi::CtrlEvent { tick: 6 * soundcraft_time::TICKS_PER_QUARTER, ..cc }]);
    }

    /// A 60,000-frame source with `clips` placed on one track as (start, length, source offset).
    fn trim_session(clips: &[(Samples, Samples, Samples)]) -> (Engine, TrackId, Vec<ClipId>) {
        use soundcraft_model::{ChannelFormat, Clip, TrackKind};
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let buf = craft_audio::AudioBuffer { sample_rate: s.sample_rate.hz(), channels: vec![vec![0.25; 60_000]] };
        let src = crate::io::add_source(&mut s, "src", buf, None, soundcraft_model::FileFormat::Wav);
        let mut ids = Vec::new();
        for &(start, len, off) in clips {
            let id = s.new_clip_id();
            ops::place_clip(&mut s, t, Clip::audio(id, "c", src, off, start, len));
            ids.push(id);
        }
        (Engine::new(s), t, ids)
    }

    fn bounds(e: &Engine, t: TrackId) -> Vec<(Samples, Samples, Samples)> {
        e.session().track(t).unwrap().clips().iter().map(|c| (c.start, c.end(), c.source_offset())).collect()
    }

    /// In Shuffle, Nudge never covers a clip: the later clips on the track move along with the
    /// nudged one, and a nudge back stops at the clip before it (or at 0).
    #[test]
    fn shuffle_nudge_carries_the_later_clips_and_stops_at_the_one_before() {
        let (mut e, t, ids) = trim_session(&[(0, 20_000, 0), (20_000, 20_000, 20_000), (40_000, 20_000, 40_000)]);
        e.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
        e.execute("view.nudge", &json!({"value": {"samples": 5_000}})).unwrap();
        e.execute("edit.select", &json!({"clips": [ids[1].0]})).unwrap();
        e.execute("edit.nudge", &json!({"direction": 1})).unwrap();
        assert_eq!(bounds(&e, t), [(0, 20_000, 0), (25_000, 45_000, 20_000), (45_000, 65_000, 40_000)]);
        e.execute("edit.nudge", &json!({"direction": -1, "count": 3})).unwrap();
        assert_eq!(bounds(&e, t), [(0, 20_000, 0), (20_000, 40_000, 20_000), (40_000, 60_000, 40_000)], "stops at the clip before");
        let r = e.execute("edit.nudge", &json!({"direction": -1})).unwrap();
        assert_eq!(r["moved"], 0, "already against it: nothing moves");
        assert_eq!(bounds(&e, t)[1], (20_000, 40_000, 20_000));
        e.execute("edit.select", &json!({"clips": [ids[0].0]})).unwrap();
        e.execute("edit.nudge", &json!({"direction": -1})).unwrap();
        assert_eq!(bounds(&e, t)[0], (0, 20_000, 0), "the first clip stops at 0");
    }

    /// With Automation Follows Edit, a Shuffle nudge takes the automation of the clips it moves
    /// and carries along with them, as a Shuffle move does, and leaves the points past a lock.
    #[test]
    fn shuffle_nudge_moves_the_automation_with_the_clips() {
        use soundcraft_model::AutoParam;
        let (mut e, t, ids) = trim_session(&[(10_000, 10_000, 0), (20_000, 10_000, 10_000), (50_000, 10_000, 20_000)]);
        let s = e.session_mut();
        s.edit.automation_follows_edit = true;
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.iter_mut().find(|c| c.id == ids[2]).unwrap().time_locked = true;
        for at in [5_000, 15_000, 25_000, 55_000] {
            s.track_mut(t).unwrap().lane_mut(&AutoParam::Volume).set_point(at, 0.5);
        }
        e.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
        e.execute("view.nudge", &json!({"value": {"samples": 5_000}})).unwrap();
        e.execute("edit.select", &json!({"clips": [ids[0].0]})).unwrap();
        e.execute("edit.nudge", &json!({"direction": 1})).unwrap();
        assert_eq!(bounds(&e, t), [(15_000, 25_000, 0), (25_000, 35_000, 10_000), (50_000, 60_000, 20_000)]);
        let points = |e: &Engine| e.session().track(t).unwrap().automation[0].points.iter().map(|p| p.at).collect::<Vec<_>>();
        assert_eq!(points(&e), [5_000, 20_000, 30_000, 55_000], "the points keep their place in the clips");
        e.session_mut().edit.automation_follows_edit = false;
        e.execute("edit.nudge", &json!({"direction": -1})).unwrap();
        assert_eq!(points(&e), [5_000, 20_000, 30_000, 55_000], "the option off: the points stay");
    }

    /// Dropped back on its own slot in Shuffle, a clip moves nothing and the lane stays as it was. Two clips that change
    /// places leave the points after them alone, also those in the open space in front of a locked clip.
    #[test]
    fn a_shuffle_move_leaves_the_automation_past_the_clips_it_moves() {
        use soundcraft_model::AutoParam;
        for by in [-10, 10, 400, -1_000] {
            let (mut e, t, ids) = trim_session(&[(0, 1_000, 0), (1_000, 1_000, 9_000), (5_000, 1_000, 18_000)]);
            let s = e.session_mut();
            s.edit.automation_follows_edit = true;
            s.track_mut(t).unwrap().playlist_mut().unwrap().clips.iter_mut().find(|c| c.id == ids[2]).unwrap().time_locked = true;
            for (at, value) in [(100, -3.0), (1_500, -6.0), (4_500, -9.0)] {
                s.track_mut(t).unwrap().lane_mut(&AutoParam::Volume).set_point(at, value);
            }
            s.track_mut(t).unwrap().lane_mut(&AutoParam::Pan(0));
            e.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
            let lane = |e: &Engine| e.session().track(t).unwrap().lane(&AutoParam::Volume).unwrap().clone();
            let (clips, before) = (bounds(&e, t), lane(&e));
            e.execute("edit.move_clips", &json!({"clips": [ids[1]], "by": by})).unwrap();
            let after = lane(&e);
            if by == -1_000 {
                assert_eq!(bounds(&e, t)[..2], [(0, 1_000, 9_000), (1_000, 2_000, 0)], "they change places");
                for at in (2_000..7_000).step_by(100) {
                    assert!((after.value_at(at, 0.0) - before.value_at(at, 0.0)).abs() < 1e-3, "at {at}: {after:?}");
                }
                assert!(after.points.iter().any(|p| (p.at, p.value) == (4_500, -9.0)), "{after:?}");
            } else {
                assert_eq!((bounds(&e, t), after.points), (clips, before.points), "by {by}: nothing moved");
            }
            assert!(e.session().track(t).unwrap().lane(&AutoParam::Pan(0)).unwrap().points.is_empty(), "by {by}: a lane without points gets none");
        }
    }

    /// Two runs on one track, either side of a locked clip: each automation point moves once, by
    /// where it was before the nudge, forwards and back.
    #[test]
    fn shuffle_nudge_moves_each_point_once_across_runs() {
        use soundcraft_model::AutoParam;
        let (mut e, t, ids) = trim_session(&[(10_000, 10_000, 0), (30_000, 1_000, 0), (31_000, 10_000, 0)]);
        let s = e.session_mut();
        s.edit.automation_follows_edit = true;
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.iter_mut().find(|c| c.id == ids[1]).unwrap().time_locked = true;
        for (at, v) in [(15_000, 0.1), (24_000, 0.2), (29_000, 0.3), (35_000, 0.4)] {
            s.track_mut(t).unwrap().lane_mut(&AutoParam::Volume).set_point(at, v);
        }
        e.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
        e.execute("view.nudge", &json!({"value": {"samples": 5_000}})).unwrap();
        e.execute("edit.select", &json!({"clips": [ids[0].0, ids[2].0]})).unwrap();
        let values = |e: &Engine| e.session().track(t).unwrap().automation[0].points.iter().map(|p| (p.at, p.value)).collect::<Vec<_>>();
        e.execute("edit.nudge", &json!({"direction": 1})).unwrap();
        // The other points keep the levels at the edges of what moves and of the locked clip.
        let original = values(&e).into_iter().filter(|p| [0.1, 0.2, 0.3, 0.4].contains(&p.1)).collect::<Vec<_>>();
        assert_eq!(original, [(20_000, 0.1), (29_000, 0.2), (40_000, 0.4)], "29,000 is closed over, not pushed past the lock");
        let at = values(&e).into_iter().map(|p| p.0).collect::<Vec<_>>();
        assert_eq!(at, [20_000, 29_000, 30_000, 30_999, 36_000, 40_000]);
        let points = |e: &Engine| e.session().track(t).unwrap().automation[0].points.iter().map(|p| p.at).collect::<Vec<_>>();

        // Back: with room before both runs, each run's points move back once.
        let (mut e, t, ids) = trim_session(&[(10_000, 10_000, 0), (30_000, 1_000, 0), (36_000, 10_000, 0)]);
        let s = e.session_mut();
        s.edit.automation_follows_edit = true;
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.iter_mut().find(|c| c.id == ids[1]).unwrap().time_locked = true;
        for at in [15_000, 38_000] {
            s.track_mut(t).unwrap().lane_mut(&AutoParam::Volume).set_point(at, 0.5);
        }
        e.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
        e.execute("view.nudge", &json!({"value": {"samples": 5_000}})).unwrap();
        e.execute("edit.select", &json!({"clips": [ids[0].0, ids[2].0]})).unwrap();
        e.execute("edit.nudge", &json!({"direction": -1})).unwrap();
        assert_eq!(bounds(&e, t), [(5_000, 15_000, 0), (30_000, 31_000, 0), (31_000, 41_000, 0)]);
        assert_eq!(points(&e), [10_000, 33_000]);
    }

    /// The points in the gap before a locked clip never cross into it: the one the carried clip
    /// closes over goes, the locked clip's own points stay, and Undo puts every point back.
    #[test]
    fn shuffle_nudge_keeps_gap_points_out_of_a_locked_clip() {
        use soundcraft_model::AutoParam;
        let (mut e, t, ids) = trim_session(&[(10_000, 10_000, 0), (50_000, 10_000, 20_000)]);
        let s = e.session_mut();
        s.edit.automation_follows_edit = true;
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.iter_mut().find(|c| c.id == ids[1]).unwrap().edit_locked = true;
        for (at, v) in [(47_000, 0.2), (50_000, 0.9), (51_000, 0.9)] {
            s.track_mut(t).unwrap().lane_mut(&AutoParam::Volume).set_point(at, v);
        }
        e.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
        e.execute("view.nudge", &json!({"value": {"samples": 5_000}})).unwrap();
        e.execute("edit.select", &json!({"clips": [ids[0].0]})).unwrap();
        let points = |e: &Engine| e.session().track(t).unwrap().automation[0].points.iter().map(|p| (p.at, p.value)).collect::<Vec<_>>();
        let original = points(&e);
        e.execute("edit.nudge", &json!({"direction": 1})).unwrap();
        assert_eq!(bounds(&e, t), [(15_000, 25_000, 0), (50_000, 60_000, 20_000)]);
        // Before the lock only the points that keep the level there, 47,000's.
        assert_eq!(points(&e), [(9_999, 0.2), (15_000, 0.2), (24_999, 0.2), (50_000, 0.9), (51_000, 0.9)], "none lands in the locked clip");
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(points(&e), original, "Undo puts the point back");
    }

    /// A gap point that would land on a point of the locked clip goes instead of replacing it: every
    /// value on both sides of the lock is kept or the gap point is removed, never silently merged,
    /// and two nudges end where one nudge of twice the step does.
    #[test]
    fn shuffle_nudge_never_merges_a_gap_point_into_a_locked_clips_point() {
        use soundcraft_model::AutoParam;
        let setup = || {
            let (mut e, t, ids) = trim_session(&[(10_000, 10_000, 0), (30_000, 10_000, 20_000)]);
            let s = e.session_mut();
            s.edit.automation_follows_edit = true;
            s.track_mut(t).unwrap().playlist_mut().unwrap().clips.iter_mut().find(|c| c.id == ids[1]).unwrap().time_locked = true;
            for (at, v) in [(12_000, 0.1), (22_000, 0.3), (25_500, 0.2), (30_000, 0.7), (30_500, 0.9), (35_000, 0.6)] {
                s.track_mut(t).unwrap().lane_mut(&AutoParam::Volume).set_point(at, v);
            }
            e.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
            e.execute("edit.select", &json!({"clips": [ids[0].0]})).unwrap();
            (e, t)
        };
        let points = |e: &Engine, t: TrackId| e.session().track(t).unwrap().automation[0].points.iter().map(|p| (p.at, p.value)).collect::<Vec<_>>();
        let (mut e, t) = setup();
        let original = points(&e, t);
        e.execute("view.nudge", &json!({"value": {"samples": 5_000}})).unwrap();
        e.execute("edit.nudge", &json!({"direction": 1})).unwrap();
        assert_eq!(bounds(&e, t), [(15_000, 25_000, 0), (30_000, 40_000, 20_000)]);
        let locked = [(30_000, 0.7), (30_500, 0.9), (35_000, 0.6)];
        assert_eq!(points(&e, t), [&[(17_000, 0.1), (27_000, 0.3)][..], &locked].concat(), "25,500 goes; 30,500 keeps 0.9");
        e.execute("edit.nudge", &json!({"direction": 1})).unwrap();
        let twice = points(&e, t);
        // The clip meets the lock: a point keeps the level on its last sample.
        assert_eq!(twice.iter().map(|p| p.0).collect::<Vec<_>>(), [22_000, 29_999, 30_000, 30_500, 35_000]);
        assert_eq!([&twice[..1], &twice[2..]].concat(), [&[(22_000, 0.1)][..], &locked].concat());
        e.execute("edit.undo", &json!({})).unwrap();
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(points(&e, t), original, "Undo puts every point back");

        let (mut e, t) = setup();
        e.execute("view.nudge", &json!({"value": {"samples": 10_000}})).unwrap();
        e.execute("edit.nudge", &json!({"direction": 1})).unwrap();
        assert_eq!(points(&e, t), twice, "one nudge of 10,000 ends where two of 5,000 do");
    }

    /// A Shuffle nudge never changes what a clip plays at: the nudged one takes its levels along, also where it
    /// closes over points in the gap, and the locked one keeps its own.
    #[test]
    fn shuffle_nudge_keeps_the_levels_of_the_nudged_and_the_locked_clip() {
        use soundcraft_model::AutoParam;
        let (mut e, t, ids) = trim_session(&[(10_000, 10_000, 0), (30_000, 10_000, 20_000)]);
        let s = e.session_mut();
        s.edit.automation_follows_edit = true;
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.iter_mut().find(|c| c.id == ids[1]).unwrap().time_locked = true;
        for (at, v) in [(15_000, 1.0), (27_000, 0.1)] {
            s.track_mut(t).unwrap().lane_mut(&AutoParam::Volume).set_point(at, v);
        }
        e.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
        e.execute("view.nudge", &json!({"value": {"samples": 5_000}})).unwrap();
        e.execute("edit.select", &json!({"clips": [ids[0].0]})).unwrap();
        let heard = |e: &Engine, from: i64| {
            let lane = &e.session().track(t).unwrap().automation[0];
            (from..from + 10_000).step_by(500).chain([from + 9_999]).map(|at| lane.value_at(at, 0.0)).collect::<Vec<_>>()
        };
        let (nudged, locked) = (heard(&e, 10_000), heard(&e, 30_000));
        e.execute("edit.nudge", &json!({"direction": 1})).unwrap();
        let close = |a: Vec<f32>, b: &[f32]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3);
        assert!(close(heard(&e, 15_000), &nudged), "{:?}", e.session().track(t).unwrap().automation[0].points);
        assert!(close(heard(&e, 30_000), &locked), "{:?}", e.session().track(t).unwrap().automation[0].points);
    }

    /// A selected clip past a locked one moves with its own later clips, by the step every part of
    /// the nudge allows, and never over an unselected clip.
    #[test]
    fn shuffle_nudge_past_a_lock_keeps_the_clips_after_it() {
        let (mut e, t, ids) = trim_session(&[(10_000, 10_000, 0), (30_000, 10_000, 0), (50_000, 10_000, 0), (60_000, 10_000, 0)]);
        e.session_mut().track_mut(t).unwrap().playlist_mut().unwrap().clips.iter_mut().find(|c| c.id == ids[1]).unwrap().time_locked = true;
        e.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
        e.execute("view.nudge", &json!({"value": {"samples": 40_000}})).unwrap();
        e.execute("edit.select", &json!({"clips": [ids[0].0, ids[2].0]})).unwrap();
        let r = e.execute("edit.nudge", &json!({"direction": 1})).unwrap();
        assert_eq!(r["by"], 10_000, "stopped short of the locked clip");
        assert_eq!(bounds(&e, t), [(20_000, 30_000, 0), (30_000, 40_000, 0), (60_000, 70_000, 0), (70_000, 80_000, 0)]);
        assert_eq!(e.session().track(t).unwrap().clips().len(), 4, "no clip covered");
    }

    /// One track of clips over the 60,000-frame source, placed in order as (start, length, locked), with
    /// Automation Follows Edit on, Shuffle mode, and a nudge of `nudge`. A clip placed over a
    /// locked one leaves it whole, so the two overlap.
    fn locked_overlap_session(clips: &[(Samples, Samples, bool)], nudge: Samples) -> (Engine, TrackId, Vec<ClipId>) {
        let (mut e, t, _) = trim_session(&[]);
        let s = e.session_mut();
        s.edit.automation_follows_edit = true;
        let src = s.sources[0].id;
        let mut ids = Vec::new();
        for &(start, len, locked) in clips {
            let id = s.new_clip_id();
            let mut clip = Clip::audio(id, "c", src, 0, start, len);
            clip.time_locked = locked;
            ops::place_clip(s, t, clip);
            ids.push(id);
        }
        e.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
        e.execute("view.nudge", &json!({"value": {"samples": nudge}})).unwrap();
        (e, t, ids)
    }

    fn sorted_bounds(e: &Engine, t: TrackId) -> Vec<(Samples, Samples)> {
        let mut b: Vec<_> = e.session().track(t).unwrap().clips().iter().map(|c| (c.start, c.end())).collect();
        b.sort_unstable();
        b
    }

    /// A nudged clip that starts inside a locked clip leaves the points under the locked clip
    /// where they are, and moves the ones past it.
    #[test]
    fn shuffle_nudge_keeps_the_points_under_a_locked_clip_it_starts_in() {
        use soundcraft_model::AutoParam;
        let (mut e, t, ids) = locked_overlap_session(&[(0, 10_500, true), (9_500, 10_500, false)], 5_000);
        for at in [10_000, 15_000] {
            e.session_mut().track_mut(t).unwrap().lane_mut(&AutoParam::Volume).set_point(at, 0.5);
        }
        e.execute("edit.select", &json!({"clips": [ids[1].0]})).unwrap();
        e.execute("edit.nudge", &json!({"direction": 1})).unwrap();
        assert_eq!(sorted_bounds(&e, t), [(0, 10_500), (14_500, 25_000)]);
        let points = e.session().track(t).unwrap().automation[0].points.iter().map(|p| p.at).collect::<Vec<_>>();
        assert_eq!(points, [10_000, 20_000], "the locked clip's point stays; the one past it moves");
    }

    /// The nudge goes by where the clips are on the timeline, not by their layer order: a clip
    /// brought to front still sits between the nudged clip and the lock, so it is carried.
    #[test]
    fn shuffle_nudge_carries_a_clip_brought_to_front() {
        let (mut e, t, ids) =
            locked_overlap_session(&[(10_000, 10_000, false), (20_000, 10_000, false), (30_000, 10_000, true), (60_000, 10_000, false)], 40_000);
        e.execute("clip.bring_to_front", &json!({"clips": [ids[1].0]})).unwrap();
        e.execute("edit.select", &json!({"clips": [ids[0].0]})).unwrap();
        let r = e.execute("edit.nudge", &json!({"direction": 1})).unwrap();
        assert_eq!(r["by"], 0, "the clip after it already meets the lock");
        assert_eq!(sorted_bounds(&e, t), [(10_000, 20_000), (20_000, 30_000), (30_000, 40_000), (60_000, 70_000)], "no clip covered");
    }

    /// A nudge that can't move anything, forward into a lock or back from 0, adds no Undo step
    /// and keeps Redo.
    #[test]
    fn shuffle_nudge_by_nothing_keeps_redo() {
        let (mut e, _, ids) =
            locked_overlap_session(&[(0, 10_000, false), (10_000, 10_000, false), (20_000, 10_000, true), (60_000, 10_000, false)], 10_000);
        e.execute("edit.select", &json!({"clips": [ids[3].0]})).unwrap();
        e.execute("edit.nudge", &json!({"direction": 1})).unwrap();
        assert!(e.undo());
        assert_eq!(e.redo_label(), Some("Nudge"));
        // A clip against the lock, and the locked clip on its own.
        for (clip, direction) in [(ids[0], 1), (ids[0], -1), (ids[2], 1), (ids[2], -1)] {
            e.execute("edit.select", &json!({"clips": [clip.0]})).unwrap();
            let (selection, undo_label) = (e.session().edit.selection, e.undo_label().map(str::to_owned));
            let r = e.execute("edit.nudge", &json!({"direction": direction})).unwrap();
            let case = format!("clip {}, direction {direction}", clip.0);
            assert_eq!((r["moved"].as_i64(), r["by"].as_i64()), (Some(0), Some(0)), "{case}");
            assert_eq!(e.session().edit.selection, selection, "{case}");
            assert_eq!(e.redo_label(), Some("Nudge"), "Redo survives, {case}");
            assert_eq!(e.undo_label().map(str::to_owned), undo_label, "no Undo step, {case}");
        }
    }

    /// A selected clip placed at a locked clip's start, over it, nudges with its own later clips
    /// whatever the two clips' ids, and never covers an unselected clip.
    #[test]
    fn shuffle_nudge_plans_a_clip_at_a_locks_start_as_its_own_run() {
        for lock_first in [true, false] {
            let lock = (30_000, 10_000, true);
            let b = (30_000, 5_000, false);
            let order = if lock_first { [lock, b] } else { [b, lock] };
            let (mut e, t, ids) = locked_overlap_session(&[(10_000, 10_000, false), order[0], order[1], (36_000, 14_000, false)], 10_000);
            let b_id = if lock_first { ids[2] } else { ids[1] };
            if !lock_first {
                // Placing the lock over the clip cut it away; put it back over the lock.
                let src = e.session().sources[0].id;
                let pl = e.session_mut().track_mut(t).unwrap().playlist_mut().unwrap();
                pl.clips.retain(|c| c.id != b_id);
                pl.clips.push(Clip::audio(b_id, "c", src, 0, 30_000, 5_000));
                pl.sort();
            }
            e.execute("edit.select", &json!({"clips": [ids[0].0, b_id.0]})).unwrap();
            let r = e.execute("edit.nudge", &json!({"direction": 1})).unwrap();
            assert_eq!(r["by"], 10_000, "lock first: {lock_first}");
            assert_eq!(sorted_bounds(&e, t), [(20_000, 30_000), (30_000, 40_000), (40_000, 45_000), (46_000, 60_000)], "lock first: {lock_first}");
        }
    }

    /// Nudging a range with no clip selected moves the material in the range: clips wholly inside
    /// it move, and a clip it only partly covers is separated at its edges, so the selected part
    /// moves as a clip of its own, over whatever it lands on, and leaves a gap where it was.
    #[test]
    fn nudging_a_range_moves_the_selected_material_not_whole_touched_clips() {
        let (mut e, t, _) = trim_session(&[(0, 60_000, 0)]);
        e.execute("view.nudge", &json!({"value": {"samples": 5_000}})).unwrap();
        e.execute("edit.select", &json!({"tracks": [t.0], "start": 20_000, "end": 30_000})).unwrap();
        e.execute("edit.nudge", &json!({"direction": 1})).unwrap();
        assert_eq!(bounds(&e, t), [(0, 20_000, 0), (25_000, 35_000, 20_000), (35_000, 60_000, 35_000)]);
        assert_eq!(e.session().edit.selection, soundcraft_time::Range::new(25_000, 35_000));
        assert!(e.undo());
        assert_eq!(bounds(&e, t), [(0, 60_000, 0)]);

        // Three clips; the range covers the middle one and parts of the others.
        let (mut e, t, _) = trim_session(&[(0, 20_000, 0), (20_000, 20_000, 20_000), (40_000, 20_000, 40_000)]);
        e.execute("view.nudge", &json!({"value": {"samples": 5_000}})).unwrap();
        e.execute("edit.select", &json!({"tracks": [t.0], "start": 15_000, "end": 45_000})).unwrap();
        e.execute("edit.nudge", &json!({"direction": 1})).unwrap();
        assert_eq!(
            bounds(&e, t),
            [(0, 15_000, 0), (20_000, 25_000, 15_000), (25_000, 45_000, 20_000), (45_000, 50_000, 40_000), (50_000, 60_000, 50_000)]
        );
        // Backwards past the start: the material stops at 0.
        let (mut e, t, _) = trim_session(&[(0, 60_000, 0)]);
        e.execute("view.nudge", &json!({"value": {"samples": 30_000}})).unwrap();
        e.execute("edit.select", &json!({"tracks": [t.0], "start": 20_000, "end": 30_000})).unwrap();
        e.execute("edit.nudge", &json!({"direction": -1})).unwrap();
        assert_eq!(bounds(&e, t), [(0, 10_000, 20_000), (10_000, 20_000, 10_000), (30_000, 60_000, 30_000)]);
        // A selected clip still moves whole, as before.
        let (mut e, t, ids) = trim_session(&[(10_000, 20_000, 0)]);
        e.execute("view.nudge", &json!({"value": {"samples": 5_000}})).unwrap();
        e.execute("edit.select", &json!({"clips": [ids[0].0]})).unwrap();
        e.execute("edit.nudge", &json!({"direction": 1})).unwrap();
        assert_eq!(bounds(&e, t), [(15_000, 35_000, 0)]);
    }

    /// The pieces and clips a range nudge moves land together, so a crossfade between two clips the
    /// range covers part of moves with them instead of the second piece cutting off the first.
    #[test]
    fn nudging_a_range_keeps_a_crossfade_in_it() {
        let (mut e, t, ids) = trim_session(&[(0, 20_500, 0), (19_500, 20_500, 19_500)]);
        // Placing the second clip cut the first at 19,500; give it back its crossfade tail.
        let pl = e.session_mut().track_mut(t).unwrap().playlist_mut().unwrap();
        pl.clips.iter_mut().find(|c| c.id == ids[0]).unwrap().trim_end_to(20_500);
        assert_eq!(bounds(&e, t), [(0, 20_500, 0), (19_500, 40_000, 19_500)]);
        e.execute("view.nudge", &json!({"value": {"samples": 5_000}})).unwrap();
        e.execute("edit.select", &json!({"tracks": [t.0], "start": 10_000, "end": 30_000})).unwrap();
        e.execute("edit.nudge", &json!({"direction": 1})).unwrap();
        assert_eq!(bounds(&e, t), [(0, 10_000, 0), (15_000, 25_500, 10_000), (24_500, 35_000, 19_500), (35_000, 40_000, 35_000)]);
    }

    /// A range nudge never leaves a copy behind: the same key gives the same result each time, the
    /// part of a clip moves like a whole clip in the same range, and a step longer than the range
    /// moves the material instead of repeating it.
    #[test]
    fn nudging_a_range_leaves_a_gap_and_never_plays_the_material_twice() {
        let gapped = [(0, 20_000, 0), (20_480, 30_480, 20_000), (30_480, 60_000, 30_480)];
        let (mut e, t, _) = trim_session(&[(0, 60_000, 0)]);
        e.execute("view.nudge", &json!({"value": {"samples": 480}})).unwrap();
        e.execute("edit.select", &json!({"tracks": [t.0], "start": 20_000, "end": 30_000})).unwrap();
        e.execute("edit.nudge", &json!({"direction": 1})).unwrap();
        assert_eq!(bounds(&e, t), gapped, "part of a clip");
        e.execute("edit.nudge", &json!({"direction": 1})).unwrap();
        assert_eq!(bounds(&e, t), [(0, 20_000, 0), (20_960, 30_960, 20_000), (30_960, 60_000, 30_960)], "a second press moves it on");
        assert!(e.undo());
        assert_eq!(bounds(&e, t), gapped);
        assert!(e.undo());
        assert_eq!(bounds(&e, t), [(0, 60_000, 0)]);

        // A whole clip in the same range ends up the same way.
        let (mut e, t, _) = trim_session(&[(0, 20_000, 0), (20_000, 10_000, 20_000), (30_000, 30_000, 30_000)]);
        e.execute("view.nudge", &json!({"value": {"samples": 480}})).unwrap();
        e.execute("edit.select", &json!({"tracks": [t.0], "start": 20_000, "end": 30_000})).unwrap();
        e.execute("edit.nudge", &json!({"direction": 1})).unwrap();
        assert_eq!(bounds(&e, t), gapped, "a whole clip");

        // Back by more than the range's length: the material plays once, at its new place.
        let (mut e, t, _) = trim_session(&[(0, 60_000, 0)]);
        e.execute("view.nudge", &json!({"value": {"samples": 15_000}})).unwrap();
        e.execute("edit.select", &json!({"tracks": [t.0], "start": 20_000, "end": 30_000})).unwrap();
        e.execute("edit.nudge", &json!({"direction": -1})).unwrap();
        assert_eq!(bounds(&e, t), [(0, 5_000, 0), (5_000, 15_000, 20_000), (15_000, 20_000, 15_000), (30_000, 60_000, 30_000)]);
        assert_eq!(e.session().edit.selection, soundcraft_time::Range::new(5_000, 15_000));
    }

    /// Five range nudges move the same piece on by the step each time and leave the rest alone;
    /// Undo and Redo step through every press. On several tracks, a track with nothing in the range
    /// keeps its clips, and a locked clip at the range's edge stays whole while the rest moves.
    #[test]
    fn repeated_range_nudges_move_the_same_material_on_every_track() {
        let (mut e, t, _) = trim_session(&[(0, 60_000, 0)]);
        e.execute("view.nudge", &json!({"value": {"samples": 480}})).unwrap();
        e.execute("edit.select", &json!({"tracks": [t.0], "start": 20_000, "end": 30_000})).unwrap();
        let mut states = Vec::new();
        for k in 1..=5 {
            e.execute("edit.nudge", &json!({"direction": 1})).unwrap();
            let (a, b) = (20_000 + 480 * k, 30_000 + 480 * k);
            assert_eq!(bounds(&e, t), [(0, 20_000, 0), (a, b, 20_000), (b, 60_000, b)], "press {k}");
            states.push(e.session().tracks.clone());
        }
        for _ in 0..5 {
            assert!(e.undo());
        }
        assert_eq!(bounds(&e, t), [(0, 60_000, 0)]);
        for tracks in &states {
            assert!(e.redo());
            assert_eq!(&e.session().tracks, tracks);
        }

        let (mut e, t, ids) = trim_session(&[(0, 22_000, 0), (22_000, 38_000, 22_000)]);
        e.session_mut().find_clip_mut(ids[0]).unwrap().time_locked = true;
        let src = e.session().track(t).unwrap().clips()[0].clone();
        let s = e.session_mut();
        let (empty, part) = (s.add_track(TrackKind::Audio, ChannelFormat::Mono, None), s.add_track(TrackKind::Audio, ChannelFormat::Mono, None));
        for (track, start, len) in [(empty, 40_000, 10_000), (part, 25_000, 10_000)] {
            let mut c = src.clone();
            c.id = s.new_clip_id();
            c.time_locked = false;
            c.start = start;
            c.length = len;
            ops::place_clip(s, track, c);
        }
        e.execute("view.nudge", &json!({"value": {"samples": 3_000}})).unwrap();
        e.execute("edit.select", &json!({"tracks": [t.0, empty.0, part.0], "start": 20_000, "end": 30_000})).unwrap();
        e.execute("edit.nudge", &json!({"direction": -1})).unwrap();
        assert_eq!(bounds(&e, t), [(0, 22_000, 0), (19_000, 27_000, 22_000), (30_000, 60_000, 30_000)], "the locked clip stays whole");
        assert_eq!(bounds(&e, empty), [(40_000, 50_000, 0)]);
        assert_eq!(bounds(&e, part), [(22_000, 27_000, 0), (30_000, 35_000, 5_000)]);
    }

    /// Near 0 the selection keeps to the material: the step is limited by where the material
    /// starts, the selection moves by that step and stops at 0, so its end stays on the material
    /// and the next press moves only what moved before.
    #[test]
    fn a_range_nudge_near_0_keeps_the_selection_on_the_material() {
        let (mut e, t, _) = trim_session(&[(20_000, 40_000, 20_000)]);
        e.execute("view.nudge", &json!({"value": {"samples": 5_000}})).unwrap();
        e.execute("edit.select", &json!({"tracks": [t.0], "start": 0, "end": 30_000})).unwrap();
        let sel = |e: &Engine| (e.session().edit.selection.start, e.session().edit.selection.end);
        e.execute("edit.nudge", &json!({"direction": -1})).unwrap();
        assert_eq!(bounds(&e, t), [(15_000, 25_000, 20_000), (30_000, 60_000, 30_000)]);
        assert_eq!(sel(&e), (0, 25_000), "the selection ends where the moved material ends");
        for (k, at) in [(2, 10_000), (3, 5_000), (4, 0), (5, 0), (6, 0)] {
            e.execute("edit.nudge", &json!({"direction": -1})).unwrap();
            assert_eq!(bounds(&e, t), [(at, at + 10_000, 20_000), (30_000, 60_000, 30_000)], "press {k}");
            assert_eq!(sel(&e), (0, at + 10_000), "press {k}");
        }
        for k in 1..=4 {
            e.execute("edit.nudge", &json!({"direction": 1})).unwrap();
            assert_eq!(bounds(&e, t), [(5_000 * k, 5_000 * k + 10_000, 20_000), (30_000, 60_000, 30_000)], "forward {k}");
            assert_eq!(sel(&e), (5_000 * k, 5_000 * k + 10_000), "forward {k}");
        }
        while e.undo() {}
        assert_eq!(bounds(&e, t), [(20_000, 60_000, 20_000)]);

        // A step longer than the room before the material, on two tracks: the material stops at
        // 0 on the track where it starts first, and the other track's material moves as far.
        let (mut e, t, _) = trim_session(&[(20_000, 40_000, 20_000)]);
        let src = e.session().track(t).unwrap().clips()[0].clone();
        let s = e.session_mut();
        let t2 = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let mut c = src.clone();
        c.id = s.new_clip_id();
        c.start = 12_000;
        c.length = 10_000;
        ops::place_clip(s, t2, c);
        e.execute("view.nudge", &json!({"value": {"samples": 50_000}})).unwrap();
        e.execute("edit.select", &json!({"tracks": [t.0, t2.0], "start": 8_000, "end": 30_000})).unwrap();
        e.execute("edit.nudge", &json!({"direction": -1})).unwrap();
        assert_eq!(bounds(&e, t), [(8_000, 18_000, 20_000), (30_000, 60_000, 30_000)]);
        assert_eq!(bounds(&e, t2), [(0, 10_000, 20_000)]);
        assert_eq!(sel(&e), (0, 18_000));

        // With no material to move the selection still moves whole and stops at 0.
        let (mut e, t, _) = trim_session(&[(40_000, 10_000, 0)]);
        e.execute("view.nudge", &json!({"value": {"samples": 5_000}})).unwrap();
        e.execute("edit.select", &json!({"tracks": [t.0], "start": 2_000, "end": 30_000})).unwrap();
        e.execute("edit.nudge", &json!({"direction": -1})).unwrap();
        assert_eq!(sel(&e), (0, 28_000));
        assert_eq!(bounds(&e, t), [(40_000, 50_000, 0)]);
    }

    #[test]
    fn trim_clip_preserves_independent_edit_ranges_and_selected_clips() {
        for (selected, span) in
            [(vec![0], Range::new(20_000, 25_000)), (vec![0, 1], Range::new(20_000, 45_000)), (vec![1], Range::new(40_000, 45_000))]
        {
            let (mut e, t, ids) = trim_session(&[(20_000, 10_000, 0), (40_000, 5_000, 0)]);
            let selected: Vec<_> = selected.into_iter().map(|i| ids[i]).collect();
            e.execute("edit.select", &json!({"clips": selected})).unwrap();
            // A time selection can coexist with selected clip IDs.
            e.session_mut().edit.selection = span;
            e.session_mut().edit.timeline_selection = span;
            e.execute("edit.trim_clip", &json!({"clip": ids[0], "end": 27_000})).unwrap();
            let edit = &e.session().edit;
            assert_eq!(edit.selection, span);
            assert_eq!(edit.timeline_selection, span);
            assert_eq!(edit.selected_clips, selected);
            assert_eq!(edit.selected_tracks, [t]);
            assert_eq!(bounds(&e, t), [(20_000, 27_000, 0), (40_000, 45_000, 0)]);
        }
    }

    #[test]
    fn trim_clip_only_moves_the_matching_range_on_its_own_track() {
        use soundcraft_model::{ChannelFormat, TrackKind};

        let (engine, track, ids) = trim_session(&[(20_000, 10_000, 0)]);
        let mut session = engine.session().clone();
        let other = session.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let original = Range::new(20_000, 30_000);
        let trimmed = Range::new(20_000, 27_000);

        for (tracks, expected) in [(vec![track], trimmed), (vec![other], original), (vec![track, other], original)] {
            let mut e = Engine::new(session.clone());
            e.execute("options.link_timeline_edit", &json!({"value": true})).unwrap();
            e.execute("edit.select", &json!({"clips": ids})).unwrap();
            e.execute("edit.select", &json!({"tracks": tracks})).unwrap();

            let check = |e: &Engine, range, clip_end| {
                let edit = &e.session().edit;
                assert_eq!(edit.selection, range);
                assert_eq!(edit.timeline_selection, range);
                assert_eq!(edit.selected_tracks, tracks);
                assert_eq!(edit.selected_clips, ids);
                assert_eq!(bounds(e, track), [(20_000, clip_end, 0)]);
            };
            check(&e, original, 30_000);
            e.execute("edit.trim_clip", &json!({"clip": ids[0], "end": 27_000})).unwrap();
            check(&e, expected, 27_000);
            assert_eq!(e.execute("edit.undo", &json!({})).unwrap(), json!({"undone": true}));
            check(&e, original, 30_000);
        }
    }

    /// With `timeline`, `edit.select` sets the timeline selection, and the edit selection only while the two are linked. Its
    /// reply says how both are now (#1925).
    #[test]
    fn select_with_timeline_sets_and_reports_the_timeline_selection() {
        for linked in [true, false] {
            let (mut e, t, ids) = trim_session(&[(20_000, 10_000, 0)]);
            e.execute("edit.select", &json!({"clips": ids})).unwrap();
            e.execute("options.link_timeline_edit", &json!({"value": linked})).unwrap();
            let reply = e.execute("edit.select", &json!({"start": 1_000, "end": 2_000, "timeline": true})).unwrap();
            let edit = &e.session().edit;
            let set = soundcraft_time::Range::new(1_000, 2_000);
            let (selection, clips) = if linked { (set, vec![]) } else { (soundcraft_time::Range::new(20_000, 30_000), ids) };
            assert_eq!((edit.timeline_selection, edit.selection, &edit.selected_clips), (set, selection, &clips), "linked: {linked}");
            let expected = json!({"selection": selection, "timeline_selection": set, "tracks": [t], "clips": clips, "sources": []});
            assert_eq!(reply, expected, "linked: {linked}");
        }
    }

    /// With `keep_clips`, `edit.select` moves the selected range alone: the clips and the Clip List files stay selected (#1925).
    #[test]
    fn select_with_keep_clips_moves_only_the_range() {
        let (mut e, _, ids) = trim_session(&[(20_000, 10_000, 0)]);
        let file = e.session().sources[0].id;
        e.execute("edit.select", &json!({"clips": ids, "sources": [file.0]})).unwrap();
        e.execute("edit.select", &json!({"start": 1_000, "keep_clips": true})).unwrap();
        let edit = &e.session().edit;
        assert_eq!((edit.selection, &edit.selected_clips, &edit.selected_sources), (soundcraft_time::Range::point(1_000), &ids, &vec![file]));
    }

    #[test]
    fn trim_clip_leaves_the_unlinked_timeline_range_alone() {
        let (mut e, t, ids) = trim_session(&[(20_000, 10_000, 0)]);
        e.execute("edit.select", &json!({"tracks": [t], "start": 0, "end": 10_000})).unwrap();
        e.execute("options.link_timeline_edit", &json!({"value": false})).unwrap();
        e.execute("edit.select", &json!({"clips": ids})).unwrap();
        let timeline = e.session().edit.timeline_selection;
        e.execute("edit.trim_clip", &json!({"clip": ids[0], "start": 22_000})).unwrap();
        let s = e.session();
        assert_eq!(s.edit.selection, s.find_clip(ids[0]).unwrap().1.range());
        assert_eq!(s.edit.timeline_selection, timeline);
    }

    /// Linked, the timeline selection goes with every command that moves the edit selection; unlinked, with none (#1925).
    #[test]
    fn the_timeline_selection_follows_the_edit_selection_while_they_are_linked() {
        for linked in [true, false] {
            let (mut e, t, _) = trim_session(&[(20_000, 10_000, 0), (40_000, 5_000, 0)]);
            e.execute("edit.select", &json!({"tracks": [t], "start": 20_000, "end": 30_000})).unwrap();
            e.execute("edit.copy", &json!({})).unwrap();
            e.execute("options.link_timeline_edit", &json!({"value": linked})).unwrap();
            for (id, params) in [
                ("edit.paste", json!({"at": 60_000})),
                ("edit.move_selection_right", json!({})),
                ("edit.double_selection", json!({})),
                ("edit.select_all", json!({})),
                ("edit.undo", json!({})),
            ] {
                let before = e.session().edit.clone();
                e.execute(id, &params).unwrap();
                let edit = e.session().edit.clone();
                assert_ne!(edit.selection, before.selection, "{id} moves the edit selection");
                let expected = if linked { edit.selection } else { before.timeline_selection };
                assert_eq!(edit.timeline_selection, expected, "{id}, linked: {linked}");
                let played = e.execute("edit.play_timeline", &json!({})).unwrap();
                assert_eq!(played, json!({"start": expected.start, "end": expected.end}), "Play Timeline after {id}, linked: {linked}");
            }
            e.execute("mix.volume", &json!({"tracks": [t], "db": -6.0})).unwrap();
            e.execute("options.link_timeline_edit", &json!({"value": true})).unwrap();
            assert_eq!(e.session().edit.timeline_selection, e.session().edit.selection, "linked again");
            // Undo brings the selections back from when the volume was set, but not the link.
            e.execute("edit.undo", &json!({})).unwrap();
            let edit = &e.session().edit;
            assert!(edit.link_timeline_edit && edit.timeline_selection == edit.selection, "after Undo, linked before: {linked}: {edit:?}");
        }
    }

    /// Earlier versions could save linked selections that differ. They open as the edit selection; unlinked ones stay (#1925).
    #[test]
    fn linked_selections_saved_apart_open_as_one() {
        let (edit, timeline) = (soundcraft_time::Range::new(20_000, 30_000), soundcraft_time::Range::new(5_000, 6_000));
        for (linked, expected) in [(true, edit), (false, timeline)] {
            let mut s = Session::default();
            (s.edit.selection, s.edit.timeline_selection, s.edit.link_timeline_edit) = (edit, timeline, linked);
            let mut e = Engine::default();
            e.replace_session(s);
            assert_eq!((e.session().edit.selection, e.session().edit.timeline_selection), (edit, expected), "linked: {linked}");
            assert_eq!(e.transport.position, expected.start, "where Play starts, linked: {linked}");
        }
    }

    #[test]
    fn trim_to_file_boundaries_stops_at_the_neighbours() {
        let (mut e, t, ids) = trim_session(&[(0, 10_000, 0), (20_000, 10_000, 20_000), (40_000, 5_000, 0)]);
        e.execute("edit.trim_to_file_boundaries", &json!({"clips": [ids[1].0]})).unwrap();
        assert_eq!(bounds(&e, t), vec![(0, 10_000, 0), (10_000, 40_000, 10_000), (40_000, 45_000, 0)]);
    }

    /// A lone stretched clip (start 20,000, length 10,000, source offset 5,000) over the 60,000-frame source.
    fn stretched_trim_session(stretch: f64) -> (Engine, TrackId, Vec<ClipId>) {
        let (mut e, t, ids) = trim_session(&[(20_000, 10_000, 5_000)]);
        if let Some(c) = e.session_mut().find_clip_mut(ids[0]) {
            c.stretch = stretch;
        }
        (e, t, ids)
    }

    #[test]
    fn trim_to_file_boundaries_covers_the_whole_stretched_file() {
        let (mut e, t, ids) = stretched_trim_session(2.0);
        e.execute("edit.trim_to_file_boundaries", &json!({"clips": [ids[0].0]})).unwrap();
        let (start, end, offset) = bounds(&e, t)[0];
        assert_eq!(offset, 0, "the clip starts at the file start");
        assert!(((end - start) as f64 / 2.0 - 60_000.0).abs() <= 1.0, "it plays every file frame: {start}..{end}");
    }

    #[test]
    fn trim_to_fill_selection_stops_at_the_stretched_file() {
        let (mut e, t, ids) = stretched_trim_session(2.0);
        e.execute("edit.trim_to_fill_selection", &json!({"clips": [ids[0].0], "start": 0, "end": 500_000})).unwrap();
        let (start, end, offset) = bounds(&e, t)[0];
        assert_eq!(offset, 0);
        assert!(((end - start) as f64 / 2.0 - 60_000.0).abs() <= 1.0, "a wider selection stops at the file: {start}..{end}");
    }

    #[test]
    fn trim_to_fill_selection_stops_at_the_neighbours() {
        let (mut e, t, ids) = trim_session(&[(0, 10_000, 0), (20_000, 10_000, 20_000), (40_000, 5_000, 0)]);
        e.execute("edit.trim_to_fill_selection", &json!({"clips": [ids[1].0], "start": 5_000, "end": 45_000})).unwrap();
        assert_eq!(bounds(&e, t), vec![(0, 10_000, 0), (10_000, 40_000, 10_000), (40_000, 45_000, 0)]);
    }

    /// As the other Trim commands: a time- or edit-locked clip keeps its extent, a clip beside it is trimmed.
    #[test]
    fn trims_to_the_file_and_to_a_selection_leave_locked_clips_whole() {
        for id in ["edit.trim_to_file_boundaries", "edit.trim_to_fill_selection"] {
            let (mut e, t, ids) = trim_session(&[(10_000, 5_000, 5_000), (30_000, 5_000, 5_000), (50_000, 5_000, 5_000)]);
            e.session_mut().find_clip_mut(ids[0]).unwrap().edit_locked = true;
            e.session_mut().find_clip_mut(ids[1]).unwrap().time_locked = true;
            let before = bounds(&e, t);
            let r = e.execute(id, &json!({"clips": ids, "start": 0, "end": 60_000})).unwrap();
            let after = bounds(&e, t);
            assert_eq!(after[..2], before[..2], "{id} trimmed a locked clip");
            assert_ne!(after[2], before[2], "{id} left the free clip alone");
            assert_eq!(r["trimmed"], 1, "{id}");
        }
    }

    #[test]
    fn trims_without_neighbours_expand_fully() {
        let (mut e, t, ids) = trim_session(&[(20_000, 10_000, 20_000)]);
        e.execute("edit.trim_to_file_boundaries", &json!({"clips": [ids[0].0]})).unwrap();
        assert_eq!(bounds(&e, t), vec![(0, 60_000, 0)]);
        let (mut e, t, ids) = trim_session(&[(20_000, 10_000, 20_000)]);
        e.execute("edit.trim_to_fill_selection", &json!({"clips": [ids[0].0], "start": 5_000, "end": 45_000})).unwrap();
        assert_eq!(bounds(&e, t), vec![(5_000, 45_000, 5_000)]);
    }

    /// Each moves the end it names and leaves the other, and a clip outside the selection, where they are.
    #[test]
    fn a_trim_of_one_end_leaves_the_other_end_alone() {
        for (id, trimmed) in [
            ("edit.trim_to_file_start", (0, 30_000, 0)),
            ("edit.trim_to_file_end", (20_000, 60_000, 20_000)),
            ("edit.trim_start_to_fill_selection", (5_000, 30_000, 5_000)),
            ("edit.trim_end_to_fill_selection", (20_000, 45_000, 20_000)),
        ] {
            let (mut e, t, ids) = trim_session(&[(20_000, 10_000, 20_000)]);
            e.execute(id, &json!({"clips": ids, "start": 5_000, "end": 45_000})).unwrap();
            assert_eq!(bounds(&e, t), [trimmed], "{id}");
        }
        for (id, start) in [("edit.trim_start_to_fill_selection", 40_000), ("edit.trim_end_to_fill_selection", 0)] {
            let (mut e, t, ids) = trim_session(&[(20_000, 10_000, 20_000)]);
            let r = e.execute(id, &json!({"clips": ids, "start": start, "end": start + 5_000})).unwrap();
            assert_eq!((bounds(&e, t), &r["trimmed"]), (vec![(20_000, 30_000, 20_000)], &json!(0)), "{id}");
        }
    }

    /// Selecting across a gap picks up the clips on both sides: only the one whose named end is in the gap moves.
    #[test]
    fn a_trim_of_one_end_does_not_shrink_a_clip_past_the_selection_edge() {
        for (id, expected) in [
            ("edit.trim_start_to_fill_selection", [(0, 10_000, 0), (10_000, 30_000, 10_000)]),
            ("edit.trim_end_to_fill_selection", [(0, 20_000, 0), (20_000, 30_000, 20_000)]),
        ] {
            let (mut e, t, ids) = trim_session(&[(0, 10_000, 0), (20_000, 10_000, 20_000)]);
            let r = e.execute(id, &json!({"clips": ids, "start": 5_000, "end": 25_000})).unwrap();
            assert_eq!((bounds(&e, t), &r["trimmed"]), (expected.to_vec(), &json!(1)), "{id}");
        }
    }

    /// A one-sided fill trim that has no clip to extend changes nothing, so it leaves Redo as it was.
    #[test]
    fn a_trim_with_nothing_to_extend_keeps_redo() {
        for id in ["edit.trim_start_to_fill_selection", "edit.trim_end_to_fill_selection"] {
            let (mut e, t, ids) = trim_session(&[(0, 10_000, 0)]);
            e.execute("edit.trim_end_to_fill_selection", &json!({"clips": ids, "start": 5_000, "end": 20_000})).unwrap();
            e.execute("edit.undo", &json!({})).unwrap();
            let r = e.execute(id, &json!({"clips": ids, "start": 5_000, "end": 9_000})).unwrap();
            assert_eq!((bounds(&e, t), &r["trimmed"]), (vec![(0, 10_000, 0)], &json!(0)), "{id}");
            e.execute("edit.redo", &json!({})).unwrap();
            assert_eq!(bounds(&e, t), vec![(0, 20_000, 0)], "{id}");
        }
    }

    /// A clip that its neighbour or the start of its file stops from growing is not trimmed, so it leaves Redo as it was.
    #[test]
    fn a_trim_with_no_room_to_extend_keeps_redo() {
        for id in ["edit.trim_start_to_fill_selection", "edit.trim_end_to_fill_selection"] {
            let (mut e, t, ids) = trim_session(&[(0, 10_000, 0), (10_000, 10_000, 10_000)]);
            e.execute("edit.trim_end_to_fill_selection", &json!({"clips": [ids[1]], "start": 5_000, "end": 40_000})).unwrap();
            e.execute("edit.undo", &json!({})).unwrap();
            let r = e.execute(id, &json!({"clips": ids, "start": 5_000, "end": 15_000})).unwrap();
            assert_eq!((bounds(&e, t), &r["trimmed"]), (vec![(0, 10_000, 0), (10_000, 20_000, 10_000)], &json!(0)), "{id}");
            e.execute("edit.redo", &json!({})).unwrap();
            assert_eq!(bounds(&e, t)[1].1, 40_000, "{id}");
        }
    }

    #[test]
    fn trim_to_file_boundaries_keeps_an_existing_crossfade() {
        let (mut e, t, ids) = trim_session(&[(0, 10_000, 0), (10_000, 10_000, 10_000)]);
        e.execute("edit.fades_create", &json!({"tracks": [t], "start": 9_500, "end": 10_500})).unwrap();
        let faded = bounds(&e, t);
        assert_eq!((faded[0].1, faded[1].0), (10_500, 9_500), "the fixture needs an overlapping crossfade");
        e.execute("edit.trim_to_file_boundaries", &json!({"clips": [ids[1].0]})).unwrap();
        assert_eq!(bounds(&e, t), vec![faded[0], (9_500, 60_000, 9_500)]);
    }

    #[test]
    fn restore_last_selection_swaps_back_to_the_previous_range_and_tracks() {
        let mut e = Engine::default();
        assert!(e.execute("edit.restore_last_selection", &json!({})).is_err(), "nothing to restore yet");
        let ids = e.execute("track.new", &json!({"count": 2})).unwrap()["tracks"].clone();
        e.execute("edit.select", &json!({"tracks": [ids[0]], "start": 1_000, "end": 4_000})).unwrap();
        e.execute("edit.select", &json!({"tracks": [ids[1]], "start": 7_000, "end": 9_000})).unwrap();
        let tracks = |e: &Engine| e.session().edit.selected_tracks.iter().map(|t| t.0).collect::<Vec<_>>();
        e.execute("edit.restore_last_selection", &json!({})).unwrap();
        assert_eq!(e.session().edit.selection, soundcraft_time::Range::new(1_000, 4_000));
        assert_eq!(json!(tracks(&e)), json!([ids[0]]));
        e.execute("edit.restore_last_selection", &json!({})).unwrap();
        assert_eq!(e.session().edit.selection, soundcraft_time::Range::new(7_000, 9_000));
        assert_eq!(json!(tracks(&e)), json!([ids[1]]));
    }

    /// A clip selected before the selection grows or moves no longer keeps the clip commands to itself.
    #[test]
    fn a_new_selection_lets_go_of_the_clip_selected_before() {
        let demo = crate::demo::demo_engine();
        let kick = demo.session().track_by_name("Kick").unwrap();
        let first = kick.clips()[0].id;
        let muted = |e: &Engine| e.session().tracks.iter().flat_map(|t| t.clips()).filter(|c| c.muted).count();
        let all = demo.session().tracks.iter().map(|t| t.clips().len()).sum::<usize>();
        for (id, clips) in [
            ("edit.select_all", all),
            ("edit.move_selection_right", 1),
            ("edit.double_selection", 2),
            ("edit.halve_selection", 1),
            ("edit.extend_selection_down", 2),
        ] {
            let mut e = Engine::new(demo.session().clone());
            e.execute("edit.select", &json!({"clips": [first.0]})).unwrap();
            e.execute(id, &json!({})).unwrap();
            assert!(e.session().edit.selected_clips.is_empty(), "{id}");
            e.execute("edit.mute_clips", &json!({})).ok();
            assert_eq!(muted(&e), clips, "{id}");
            // The same for a file selected in the Clip List: Clear would remove it.
            let file = demo.session().sources[0].id;
            e.execute("edit.select", &json!({"clips": [first.0], "sources": [file.0]})).unwrap();
            e.execute(id, &json!({})).unwrap();
            assert!(e.session().edit.selected_sources.is_empty(), "{id}");
        }
        // Nowhere to grow to: the clip stays selected.
        let mut e = Engine::new(demo.session().clone());
        e.execute("edit.select", &json!({"clips": [first.0]})).unwrap();
        e.execute("edit.extend_selection_up", &json!({})).unwrap();
        assert_eq!(e.session().edit.selected_clips, [first]);
    }

    /// Extend Edit skips a track whose nearest folder is open when a folder above that one is closed: the Edit and
    /// Mix windows hide it, so the selection must not grow into it.
    #[test]
    fn extending_the_selection_skips_tracks_inside_a_closed_outer_folder() {
        let mut e = Engine::default();
        for name in ["T", "After"] {
            e.execute("track.new", &json!({"name": name})).unwrap();
        }
        e.execute("track.move_to_new_folder", &json!({"tracks": ["T"], "name": "G"})).unwrap();
        e.execute("track.move_to_new_folder", &json!({"tracks": ["G"], "name": "F"})).unwrap();
        e.execute("track.folder_toggle", &json!({"track": "F", "open": false})).unwrap();
        let id = |e: &Engine, name: &str| e.session().track_by_name(name).unwrap().id;
        let f = id(&e, "F");
        e.session_mut().edit.selected_tracks = vec![f];
        e.execute("edit.extend_selection_down", &json!({})).unwrap();
        let selected = e.session().edit.selected_tracks.clone();
        assert!(!selected.contains(&id(&e, "T")) && !selected.contains(&id(&e, "G")), "hidden tracks joined: {selected:?}");
        assert!(selected.contains(&id(&e, "After")), "the next shown track joins: {selected:?}");
    }

    /// Two audio tracks in an active Edit group, each with a clip at 0–24,000 and one at
    /// 30,000–40,000 (60,000-frame source), plus a third track outside the group with the same.
    fn grouped_session() -> (Engine, [TrackId; 3], Vec<ClipId>) {
        use soundcraft_model::{ChannelFormat, Clip, TrackKind};
        let mut s = Session::default();
        let tracks = [0; 3].map(|_| s.add_track(TrackKind::Audio, ChannelFormat::Mono, None));
        let buf = craft_audio::AudioBuffer { sample_rate: s.sample_rate.hz(), channels: vec![vec![0.25; 60_000]] };
        let src = crate::io::add_source(&mut s, "src", buf, None, soundcraft_model::FileFormat::Wav);
        let mut ids = Vec::new();
        for t in tracks {
            for (start, len) in [(0, 24_000), (30_000, 10_000)] {
                let id = s.new_clip_id();
                ops::place_clip(&mut s, t, Clip::audio(id, "c", src, start, start, len));
                ids.push(id);
            }
        }
        let mut e = Engine::new(s);
        e.execute("track.group", &json!({"tracks": [tracks[0].0, tracks[1].0], "mix": false})).unwrap();
        (e, tracks, ids)
    }

    /// A Grabber click on a clip of an Edit group member selects the members' clips in its span too,
    /// and the members themselves. `exact` and a suspended group select the clip alone.
    #[test]
    fn selecting_a_clip_in_an_edit_group_selects_the_members_clips_in_its_span() {
        let (mut e, t, ids) = grouped_session();
        e.execute("edit.select", &json!({"clips": [ids[0].0]})).unwrap();
        let ed = &e.session().edit;
        assert_eq!(ed.selected_clips, [ids[0], ids[2]], "the member's clip at the same place, not its later clip or the outsider's");
        assert_eq!(ed.selected_tracks, [t[0], t[1]]);
        assert_eq!(ed.selection, soundcraft_time::Range::new(0, 24_000));
        e.execute("edit.select", &json!({"clips": [ids[0].0], "exact": true})).unwrap();
        assert_eq!(e.session().edit.selected_clips, [ids[0]]);
        let g = e.session().groups[0].id.0;
        e.execute("track.group_toggle", &json!({"group": g})).unwrap();
        e.execute("edit.select", &json!({"clips": [ids[0].0]})).unwrap();
        assert_eq!(e.session().edit.selected_clips, [ids[0]], "a suspended group links nothing");
    }

    /// A Shift-click adds a clip to a selection that already holds a member's clip: the clicked
    /// clip's partner joins too. A hidden member joins neither the clips nor the tracks.
    #[test]
    fn adding_a_clip_in_an_edit_group_selects_its_partner_but_not_a_hidden_member() {
        let (mut e, t, ids) = grouped_session();
        e.execute("edit.select", &json!({"clips": [ids[0].0]})).unwrap();
        e.execute("edit.select", &json!({"clips": [ids[0].0, ids[2].0, ids[1].0]})).unwrap();
        assert_eq!(e.session().edit.selected_clips, [ids[0], ids[2], ids[1], ids[3]], "the second member's later clip joins");
        e.session_mut().track_mut(t[1]).unwrap().hidden = true;
        e.execute("edit.select", &json!({"clips": [ids[0].0]})).unwrap();
        let ed = &e.session().edit;
        assert_eq!(ed.selected_clips, [ids[0]]);
        assert_eq!(ed.selected_tracks, [t[0]], "the hidden member stays out of the edit");
    }

    /// Trimming a clip's edge trims the clips of Edit group members whose same edge is at the same
    /// place, in one undo step. Members' clips with that edge elsewhere, and other tracks, stay.
    #[test]
    fn trimming_a_clip_in_an_edit_group_trims_the_members_aligned_clip() {
        let (mut e, t, ids) = grouped_session();
        let ends = |e: &Engine| t.map(|t| e.session().track(t).unwrap().clips().iter().map(|c| (c.start, c.end())).collect::<Vec<_>>());
        let before = ends(&e);
        let steps = e.undo_history().len();
        e.execute("edit.trim_clip", &json!({"clip": ids[0].0, "end": 18_000})).unwrap();
        assert_eq!(ends(&e), [vec![(0, 18_000), (30_000, 40_000)], vec![(0, 18_000), (30_000, 40_000)], before[2].clone()]);
        assert_eq!(e.undo_history().len(), steps + 1);
        e.execute("edit.trim_clip", &json!({"clip": ids[3].0, "start": 34_000})).unwrap();
        assert_eq!(ends(&e)[0], [(0, 18_000), (34_000, 40_000)], "the grabbed track's partner follows a start trim too");
        assert_eq!(ends(&e)[1], [(0, 18_000), (34_000, 40_000)]);
        e.execute("edit.trim_clip", &json!({"clip": ids[0].0, "end": 20_000, "exact": true})).unwrap();
        assert_eq!(ends(&e)[1][0], (0, 18_000), "exact trims only the clip named");
        assert!(e.undo() && e.undo() && e.undo());
        assert_eq!(ends(&e), before);
    }

    /// A grouped click selects the members' clips; when the selection is their common range, a
    /// grouped trim moves it (and a linked timeline selection) to the new range, at either edge.
    /// A time selection that isn't the clips' range stays where it is.
    #[test]
    fn a_grouped_trim_moves_the_group_selection_with_the_clips() {
        let range = soundcraft_time::Range::new;
        let (mut e, _, ids) = grouped_session();
        e.execute("edit.select", &json!({"clips": [ids[0].0]})).unwrap();
        e.execute("edit.trim_clip", &json!({"clip": ids[0].0, "end": 20_000})).unwrap();
        assert_eq!(e.session().edit.selected_clips, [ids[0], ids[2]]);
        assert_eq!(e.session().edit.selection, range(0, 20_000), "an end trim");

        let (mut e, _, ids) = grouped_session();
        e.session_mut().edit.link_timeline_edit = true;
        e.execute("edit.select", &json!({"clips": [ids[1].0]})).unwrap();
        assert_eq!(e.session().edit.timeline_selection, range(30_000, 40_000));
        e.execute("edit.trim_clip", &json!({"clip": ids[3].0, "start": 34_000})).unwrap();
        assert_eq!(e.session().edit.selection, range(34_000, 40_000), "a start trim on the partner's clip");
        assert_eq!(e.session().edit.timeline_selection, range(34_000, 40_000), "the linked timeline selection follows");

        let (mut e, t, ids) = grouped_session();
        e.execute("edit.select", &json!({"tracks": [t[0].0, t[1].0], "start": 0, "end": 30_000})).unwrap();
        e.execute("edit.trim_clip", &json!({"clip": ids[0].0, "end": 20_000})).unwrap();
        assert_eq!(e.session().edit.selection, range(0, 30_000), "a time selection of its own stays");
    }

    /// A Grabber click on Kick's clip also selects Room, a member with no clip in its span or with
    /// a shorter clip inside it that the trim leaves alone. A trim of the clicked clip's end or
    /// start still moves the edit selection, and a linked timeline selection, to the trimmed clip's
    /// new range, in Slip and Shuffle, also when Room's clip reaches past that range. A Clear on the
    /// selection then leaves Kick's next clip whole, in Shuffle too where it rippled into the old range.
    #[test]
    fn a_grouped_trim_moves_the_selection_to_the_trimmed_clip_and_a_clear_keeps_the_next_clip() {
        use soundcraft_model::{ChannelFormat, Clip, TrackKind};
        let range = soundcraft_time::Range::new;
        for mode in ["slip", "shuffle"] {
            for inner in [None, Some((4_000, 16_000)), Some((4_000, 18_000))] {
                for trim in [json!({"end": 20_000}), json!({"end": 18_000}), json!({"start": 10_000}), json!({"start": 6_000})] {
                    let mut s = Session::default();
                    let [kick, room] = [0; 2].map(|_| s.add_track(TrackKind::Audio, ChannelFormat::Mono, None));
                    let buf = craft_audio::AudioBuffer { sample_rate: s.sample_rate.hz(), channels: vec![vec![0.25; 60_000]] };
                    let src = crate::io::add_source(&mut s, "src", buf, None, soundcraft_model::FileFormat::Wav);
                    let add = |s: &mut Session, t, start, len| {
                        let id = s.new_clip_id();
                        ops::place_clip(s, t, Clip::audio(id, "c", src, start, start, len));
                        id
                    };
                    let a = add(&mut s, kick, 0, 24_000);
                    let next = add(&mut s, kick, 24_000, 16_000);
                    let short = inner.map(|(start, len)| add(&mut s, room, start, len));
                    let mut e = Engine::new(s);
                    e.execute("track.group", &json!({"tracks": [kick.0, room.0], "mix": false})).unwrap();
                    e.execute("edit.mode", &json!({"mode": mode})).unwrap();
                    e.session_mut().edit.link_timeline_edit = true;
                    e.execute("edit.select", &json!({"clips": [a.0]})).unwrap();
                    let case = format!("{mode}, Room's clip {inner:?}, trim {trim}");
                    assert_eq!(e.session().edit.selected_tracks, [kick, room], "{case}");
                    assert_eq!(e.session().edit.selected_clips, std::iter::once(a).chain(short).collect::<Vec<_>>(), "{case}");
                    let mut p = trim.clone();
                    p["clip"] = json!(a.0);
                    let r = e.execute("edit.trim_clip", &p).unwrap();
                    assert_eq!(r["grouped"], json!([]), "{case}: Room has no clip aligned with Kick's");
                    let edges = |e: &Engine, id| e.session().find_clip(id).map(|(_, c)| (c.start, c.end()));
                    let (start, end) = edges(&e, a).unwrap();
                    let want = match (mode, trim.get("end").and_then(Value::as_i64), trim.get("start").and_then(Value::as_i64)) {
                        (_, Some(at), _) => (0, at),
                        ("shuffle", _, Some(at)) => (0, 24_000 - at),
                        (_, _, at) => (at.unwrap_or(0), 24_000),
                    };
                    assert_eq!((start, end), want, "{case}");
                    assert_eq!(e.session().edit.selection, range(start, end), "{case}: the edit selection follows the trim");
                    assert_eq!(e.session().edit.timeline_selection, range(start, end), "{case}: the linked timeline selection follows");
                    let next_at = if mode == "shuffle" { end } else { 24_000 };
                    assert_eq!(edges(&e, next), Some((next_at, next_at + 16_000)), "{case}");
                    e.execute("edit.clear", &json!({})).unwrap();
                    assert_eq!(edges(&e, a), None, "{case}: the trimmed clip goes");
                    let whole = if mode == "shuffle" { (start, start + 16_000) } else { (24_000, 40_000) };
                    assert_eq!(edges(&e, next), Some(whole), "{case}: Kick's next clip stays whole");
                    assert_eq!(e.session().track(kick).unwrap().clips().len(), 1, "{case}");
                }
            }
        }
    }

    /// The selection a clip click made keeps following: over a second selected clip on the trimmed
    /// tracks, over repeated trims (also when a member's unaligned clip reaches past the trimmed
    /// clip's new edge), and next to an edit-locked partner that stays. A Clear after the trims
    /// in Shuffle leaves the clip rippled after them whole.
    #[test]
    fn a_clip_click_selection_keeps_following_repeated_grouped_trims() {
        use soundcraft_model::{ChannelFormat, Clip, TrackKind};
        let range = soundcraft_time::Range::new;
        let session = |kick: &[(Samples, Samples)], room: &[(Samples, Samples)]| {
            let mut s = Session::default();
            let tracks = [0; 2].map(|_| s.add_track(TrackKind::Audio, ChannelFormat::Mono, None));
            let buf = craft_audio::AudioBuffer { sample_rate: s.sample_rate.hz(), channels: vec![vec![0.25; 60_000]] };
            let src = crate::io::add_source(&mut s, "src", buf, None, soundcraft_model::FileFormat::Wav);
            let mut ids = [Vec::new(), Vec::new()];
            for (i, clips) in [kick, room].into_iter().enumerate() {
                for &(start, end) in clips {
                    let id = s.new_clip_id();
                    ops::place_clip(&mut s, tracks[i], Clip::audio(id, "c", src, start, start, end - start));
                    ids[i].push(id);
                }
            }
            let mut e = Engine::new(s);
            e.execute("track.group", &json!({"tracks": [tracks[0].0, tracks[1].0], "mix": false})).unwrap();
            (e, ids)
        };
        let edges = |e: &Engine, id| e.session().find_clip(id).map(|(_, c)| (c.start, c.end()));

        // Two clips clicked on Kick, Room's aligned under them; Shuffle end trim, Slip start trim.
        let three = [(0, 24_000), (24_000, 34_000), (34_000, 44_000)];
        let (mut e, ids) = session(&three, &three);
        e.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
        e.execute("edit.select", &json!({"clips": [ids[0][0].0, ids[0][1].0]})).unwrap();
        e.execute("edit.trim_clip", &json!({"clip": ids[0][0].0, "end": 20_000})).unwrap();
        assert_eq!(e.session().edit.selection, range(0, 30_000), "both clicked clips, the second rippled");
        e.execute("edit.clear", &json!({})).unwrap();
        assert_eq!([edges(&e, ids[0][2]), edges(&e, ids[1][2])], [Some((0, 10_000)); 2], "the third clips stay whole");
        let (mut e, ids) = session(&three, &three);
        e.execute("edit.select", &json!({"clips": [ids[0][0].0, ids[0][1].0]})).unwrap();
        e.execute("edit.trim_clip", &json!({"clip": ids[0][0].0, "start": 4_000})).unwrap();
        assert_eq!(e.session().edit.selection, range(4_000, 34_000), "a Slip start trim");

        // Repeated Shuffle trims with Room's unaligned clip reaching past the new ends.
        let (mut e, ids) = session(&[(0, 24_000), (24_000, 40_000)], &[(4_000, 18_000)]);
        e.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
        e.execute("edit.select", &json!({"clips": [ids[0][0].0]})).unwrap();
        for end in [20_000, 16_000, 12_000] {
            e.execute("edit.trim_clip", &json!({"clip": ids[0][0].0, "end": end})).unwrap();
            assert_eq!(e.session().edit.selection, range(0, end), "trim to {end}");
        }
        e.execute("edit.clear", &json!({})).unwrap();
        assert_eq!(edges(&e, ids[0][1]), Some((0, 16_000)), "the next clip stays whole");

        // An edit-locked aligned partner stays; the selection follows the clicked clip each time.
        let (mut e, ids) = session(&[(0, 24_000)], &[(0, 24_000)]);
        e.session_mut().find_clip_mut(ids[1][0]).unwrap().edit_locked = true;
        e.execute("edit.select", &json!({"clips": [ids[0][0].0]})).unwrap();
        for end in [20_000, 16_000] {
            e.execute("edit.trim_clip", &json!({"clip": ids[0][0].0, "end": end})).unwrap();
            assert_eq!(e.session().edit.selection, range(0, end), "trim to {end} next to a locked partner");
        }
        assert_eq!(edges(&e, ids[1][0]), Some((0, 24_000)));
    }

    /// Without an Edit group, clips selected on two tracks, or two clips selected on one track, are
    /// a selection of their own: a start or end trim of one of them, in Slip or Shuffle, leaves it.
    #[test]
    fn a_trim_leaves_a_selection_of_clips_outside_an_edit_group() {
        let range = soundcraft_time::Range::new;
        for (mode, trim) in [("slip", json!({"start": 4_000})), ("slip", json!({"end": 12_000})), ("shuffle", json!({"end": 20_000}))] {
            let mut p = trim.clone();
            let (mut e, _, ids) = grouped_session();
            e.execute("edit.mode", &json!({"mode": mode})).unwrap();
            e.execute("track.group_toggle", &json!({"group": e.session().groups[0].id.0})).unwrap();
            e.execute("edit.select", &json!({"clips": [ids[0].0, ids[2].0]})).unwrap();
            p["clip"] = json!(ids[0].0);
            e.execute("edit.trim_clip", &p).unwrap();
            assert_eq!(e.session().edit.selection, range(0, 24_000), "clips on two tracks, {mode} {trim}");
            for exact in [false, true] {
                let (mut e, _, ids) = grouped_session();
                e.execute("edit.mode", &json!({"mode": mode})).unwrap();
                if !exact {
                    e.execute("track.group_toggle", &json!({"group": e.session().groups[0].id.0})).unwrap();
                }
                e.execute("edit.select", &json!({"clips": [ids[0].0, ids[1].0], "exact": exact})).unwrap();
                p["exact"] = json!(exact);
                e.execute("edit.trim_clip", &p).unwrap();
                assert_eq!(e.session().edit.selection, range(0, 40_000), "two clips on one track, {mode} {trim}, exact {exact}");
            }
        }
    }

    /// After a Grabber click on Kick's clip, a trim that doesn't move the selection's edges leaves
    /// it: one of Room's clips outside it (with or without `exact`), or Room's shorter clip inside
    /// it. A Clear in Shuffle then takes the clicked clip whole and leaves Kick's later clip whole.
    /// A time-locked clicked clip can still be trimmed, and the selection follows it.
    #[test]
    fn a_grouped_trim_moves_only_the_selection_edges_it_trims() {
        use soundcraft_model::{ChannelFormat, Clip, TrackKind};
        let range = soundcraft_time::Range::new;
        let setup = || {
            let mut s = Session::default();
            let [kick, room] = [0; 2].map(|_| s.add_track(TrackKind::Audio, ChannelFormat::Mono, None));
            let buf = craft_audio::AudioBuffer { sample_rate: s.sample_rate.hz(), channels: vec![vec![0.25; 60_000]] };
            let src = crate::io::add_source(&mut s, "src", buf, None, soundcraft_model::FileFormat::Wav);
            let mut add = |t, start: Samples, end: Samples| {
                let id = s.new_clip_id();
                ops::place_clip(&mut s, t, Clip::audio(id, "c", src, start, start, end - start));
                id
            };
            let ids = [add(kick, 0, 24_000), add(kick, 30_000, 40_000), add(room, 4_000, 16_000), add(room, 30_000, 40_000)];
            let mut e = Engine::new(s);
            e.execute("track.group", &json!({"tracks": [kick.0, room.0], "mix": false})).unwrap();
            e.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
            (e, ids)
        };
        let edges = |e: &Engine, id| e.session().find_clip(id).map(|(_, c)| (c.start, c.end()));
        for (named, at, exact) in [(3, 36_000, true), (3, 36_000, false), (2, 12_000, false)] {
            let (mut e, [a, b, x, y]) = setup();
            e.execute("edit.select", &json!({"clips": [a.0]})).unwrap();
            assert_eq!(e.session().edit.selected_clips, [a, x]);
            let named = [a, b, x, y][named];
            e.execute("edit.trim_clip", &json!({"clip": named.0, "end": at, "exact": exact})).unwrap();
            assert_eq!(e.session().edit.selection, range(0, 24_000), "trim of {named:?} to {at}, exact {exact}");
            let b_len = edges(&e, b).map(|(s, e)| e - s);
            e.execute("edit.clear", &json!({})).unwrap();
            assert_eq!(edges(&e, a), None, "the clicked clip goes whole");
            assert_eq!(edges(&e, b).map(|(s, e)| e - s), b_len, "Kick's later clip stays whole");
        }
        // Room's clip aligned with the clicked clip at one edge, trimmed with `exact`: the clicked
        // clip still holds that edge, so a Clear takes it whole.
        for (room, trim) in [((0, 24_000), json!({"end": 16_000})), ((0, 10_000), json!({"start": 2_000}))] {
            let mut s = Session::default();
            let [kick, room_t] = [0; 2].map(|_| s.add_track(TrackKind::Audio, ChannelFormat::Mono, None));
            let buf = craft_audio::AudioBuffer { sample_rate: s.sample_rate.hz(), channels: vec![vec![0.25; 60_000]] };
            let src = crate::io::add_source(&mut s, "src", buf, None, soundcraft_model::FileFormat::Wav);
            let a = s.new_clip_id();
            ops::place_clip(&mut s, kick, Clip::audio(a, "c", src, 0, 0, 24_000));
            let x = s.new_clip_id();
            ops::place_clip(&mut s, room_t, Clip::audio(x, "c", src, room.0, room.0, room.1 - room.0));
            let mut e = Engine::new(s);
            e.execute("track.group", &json!({"tracks": [kick.0, room_t.0], "mix": false})).unwrap();
            e.execute("edit.select", &json!({"clips": [a.0]})).unwrap();
            let mut p = trim.clone();
            p["clip"] = json!(x.0);
            p["exact"] = json!(true);
            e.execute("edit.trim_clip", &p).unwrap();
            assert_eq!(e.session().edit.selection, range(0, 24_000), "an exact trim {trim} of Room's clip");
            e.execute("edit.clear", &json!({})).unwrap();
            assert!(e.session().track(kick).unwrap().clips().is_empty(), "the clicked clip goes whole: {trim}");
        }
        let (mut e, [a, b, ..]) = setup();
        e.session_mut().find_clip_mut(a).unwrap().time_locked = true;
        e.execute("edit.select", &json!({"clips": [a.0]})).unwrap();
        e.execute("edit.trim_clip", &json!({"clip": a.0, "end": 20_000})).unwrap();
        assert_eq!(e.session().edit.selection, range(0, 20_000), "a time-locked clicked clip");
        let b_at = edges(&e, b);
        e.execute("edit.clear", &json!({})).unwrap();
        assert_eq!(edges(&e, b).map(|(s, e)| e - s), b_at.map(|(s, e)| e - s), "Kick's later clip stays whole");
    }

    /// A click on a clip also selects the group's shown members as tracks, whether or not they hold
    /// a clip in its span or an aligned one: a member with no clip there, or a shorter inner clip.
    /// The selection (and a linked timeline selection) still follows a trim of the clicked clip, in
    /// Slip and in Shuffle, to the new range of the selected clips on the trimmed tracks.
    #[test]
    fn a_grouped_trim_moves_the_selection_when_a_member_has_no_aligned_clip() {
        let range = soundcraft_time::Range::new;
        for shuffle in [false, true] {
            for inner in [false, true] {
                let kick: &[(Samples, Samples, Samples, usize)] = &[(0, 24_000, 0, 60_000), (24_000, 10_000, 24_000, 60_000)];
                let room: &[(Samples, Samples, Samples, usize)] = if inner { &[(4_000, 16_000, 4_000, 60_000)] } else { &[] };
                let (mut e, t, ids) = group_of(&[kick, room]);
                e.execute("edit.mode", &json!({"mode": if shuffle { "shuffle" } else { "slip" }})).unwrap();
                e.session_mut().edit.link_timeline_edit = true;
                e.execute("edit.select", &json!({"clips": [ids[0][0].0]})).unwrap();
                let ed = &e.session().edit;
                assert_eq!(ed.selected_tracks, [t[0], t[1]], "the member is selected as a track (shuffle {shuffle}, inner {inner})");
                assert_eq!(ed.selected_clips.len(), if inner { 2 } else { 1 });
                let r = e.execute("edit.trim_clip", &json!({"clip": ids[0][0].0, "end": 20_000})).unwrap();
                assert_eq!(r["grouped"], json!([]), "nothing is aligned");
                let ed = &e.session().edit;
                assert_eq!(ed.selection, range(0, 20_000), "shuffle {shuffle}, inner {inner}");
                assert_eq!(ed.timeline_selection, range(0, 20_000), "shuffle {shuffle}, inner {inner}: the linked timeline selection follows");
                assert_eq!(ed.selected_tracks, [t[0], t[1]]);
            }
        }
        // The trim names a clip that isn't selected, and trims the selected clip as its partner.
        for exact in [false, true] {
            let (mut e, t, ids) = group_of(&[&[(10_000, 14_000, 10_000, 60_000), (24_000, 10_000, 24_000, 60_000)], &[(0, 24_000, 0, 60_000)]]);
            e.session_mut().edit.link_timeline_edit = true;
            e.execute("edit.select", &json!({"clips": [ids[0][0].0], "exact": exact})).unwrap();
            assert_eq!(e.session().edit.selected_clips, [ids[0][0]], "b is not in a's span");
            assert_eq!(e.session().edit.selected_tracks, if exact { vec![t[0]] } else { vec![t[0], t[1]] });
            let r = e.execute("edit.trim_clip", &json!({"clip": ids[1][0].0, "end": 20_000})).unwrap();
            assert_eq!(r["grouped"], json!([ids[0][0].0]), "exact {exact}");
            let ed = &e.session().edit;
            assert_eq!(ed.selection, range(10_000, 20_000), "the selected partner moved: exact {exact}");
            assert_eq!(ed.timeline_selection, range(10_000, 20_000), "exact {exact}");
        }
        // A trim that moves none of the selected clips leaves the selection.
        let (mut e, _, ids) = group_of(&[&[(0, 24_000, 0, 60_000)], &[(30_000, 10_000, 30_000, 60_000)]]);
        e.execute("edit.select", &json!({"clips": [ids[0][0].0]})).unwrap();
        e.execute("edit.trim_clip", &json!({"clip": ids[1][0].0, "end": 36_000})).unwrap();
        assert_eq!(e.session().edit.selection, range(0, 24_000), "an unrelated clip's trim");
        // A start trim follows as well.
        let (mut e, _, ids) = group_of(&[&[(0, 24_000, 0, 60_000)], &[(8_000, 8_000, 8_000, 60_000)]]);
        e.execute("edit.select", &json!({"clips": [ids[0][0].0]})).unwrap();
        e.execute("edit.trim_clip", &json!({"clip": ids[0][0].0, "start": 4_000})).unwrap();
        assert_eq!(e.session().edit.selection, range(4_000, 24_000), "a start trim");
        // A time selection of its own on the same tracks stays.
        let (mut e, t, ids) = group_of(&[&[(0, 24_000, 0, 60_000)], &[]]);
        e.execute("edit.select", &json!({"tracks": [t[0].0, t[1].0], "start": 0, "end": 30_000})).unwrap();
        e.execute("edit.trim_clip", &json!({"clip": ids[0][0].0, "end": 20_000})).unwrap();
        assert_eq!(e.session().edit.selection, range(0, 30_000), "a time selection of its own stays");
    }

    /// The members' aligned edges go to one place every one of them can reach, so a neighbouring
    /// clip on either track stops them all and they stay aligned.
    #[test]
    fn a_grouped_trim_stops_every_member_at_the_tightest_limit() {
        let drop =
            |e: &mut Engine, t: TrackId, id: ClipId| e.session_mut().track_mut(t).unwrap().playlist_mut().unwrap().clips.retain(|c| c.id != id);
        let edge = |e: &Engine, id: ClipId| e.session().find_clip(id).map(|(_, c)| (c.start, c.end())).unwrap();
        for named in [0, 2] {
            // Only the first member has a clip at 30,000 after its 0–24,000 clip.
            let (mut e, t, ids) = grouped_session();
            drop(&mut e, t[1], ids[3]);
            e.execute("edit.trim_clip", &json!({"clip": ids[named].0, "end": 35_000})).unwrap();
            assert_eq!([edge(&e, ids[0]), edge(&e, ids[2])], [(0, 30_000); 2], "end trim named on clip {named}");
        }
        for named in [1, 3] {
            // Only the first member has a clip before its 30,000–40,000 clip.
            let (mut e, t, ids) = grouped_session();
            drop(&mut e, t[1], ids[2]);
            e.execute("edit.trim_clip", &json!({"clip": ids[named].0, "start": 20_000})).unwrap();
            assert_eq!([edge(&e, ids[1]), edge(&e, ids[3])], [(24_000, 40_000); 2], "start trim named on clip {named}");
        }
    }

    /// A Shuffle trim of both edges at once picks the end every aligned clip can reach once the
    /// start trim has used up some of its material.
    #[test]
    fn a_grouped_shuffle_trim_of_both_edges_keeps_the_ends_aligned() {
        let (mut e, t, ids) = grouped_session();
        // The second member's clip plays its file from 30,000, so less material is left after it.
        let pl = e.session_mut().track_mut(t[1]).unwrap().playlist_mut().unwrap();
        let c = pl.clips.iter_mut().find(|c| c.id == ids[2]).unwrap();
        assert!(matches!(c.content, ClipContent::Audio { .. }), "an audio clip");
        let ClipContent::Audio { source, .. } = c.content.clone() else { return };
        *c = Clip::audio(ids[2], "c", source, 30_000, 0, 24_000);
        e.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
        let r = e.execute("edit.trim_clip", &json!({"clip": ids[0].0, "start": 4_000, "end": 40_000})).unwrap();
        let edge = |e: &Engine, id: ClipId| e.session().find_clip(id).map(|(_, c)| (c.start, c.end())).unwrap();
        assert_eq!([edge(&e, ids[0]), edge(&e, ids[2])], [(0, 26_000); 2]);
        assert_eq!(r["grouped"], json!([ids[2].0]));
    }

    /// `n` audio tracks, each with a clip at 0–24,000 and one at 30,000–40,000, and one Edit group
    /// per entry of `groups` (track indexes). The clip ids are `ids[track][0 or 1]`.
    fn overlapping_groups(n: usize, groups: &[&[usize]]) -> (Engine, Vec<TrackId>, Vec<[ClipId; 2]>) {
        use soundcraft_model::{ChannelFormat, TrackKind};
        let mut s = Session::default();
        let ts: Vec<TrackId> = (0..n).map(|_| s.add_track(TrackKind::Audio, ChannelFormat::Mono, None)).collect();
        let buf = craft_audio::AudioBuffer { sample_rate: s.sample_rate.hz(), channels: vec![vec![0.25; 60_000]] };
        let src = crate::io::add_source(&mut s, "src", buf, None, soundcraft_model::FileFormat::Wav);
        let ids = ts
            .iter()
            .map(|&t| {
                [(0, 24_000), (30_000, 10_000)].map(|(start, len)| {
                    let id = s.new_clip_id();
                    ops::place_clip(&mut s, t, Clip::audio(id, "c", src, start, start, len));
                    id
                })
            })
            .collect();
        let mut e = Engine::new(s);
        for g in groups {
            e.execute("track.group", &json!({"tracks": g.iter().map(|&i| ts[i].0).collect::<Vec<_>>(), "mix": false})).unwrap();
        }
        (e, ts, ids)
    }

    /// Groups A–B and B–C: a click on A's clip selects A's and B's clips and tracks A and B only,
    /// not C through B's other group; a trim from A follows on B only, and the selection (and a
    /// linked timeline selection) moves with the trimmed clips.
    #[test]
    fn overlapping_edit_groups_follow_one_hop_from_the_clicked_clip() {
        let range = soundcraft_time::Range::new;
        let (mut e, t, ids) = overlapping_groups(3, &[&[0, 1], &[1, 2]]);
        e.session_mut().edit.link_timeline_edit = true;
        e.execute("edit.select", &json!({"clips": [ids[0][0].0]})).unwrap();
        let ed = &e.session().edit;
        assert_eq!(ed.selected_clips, [ids[0][0], ids[1][0]]);
        assert_eq!(ed.selected_tracks, [t[0], t[1]], "C is only in B's other group");
        let r = e.execute("edit.trim_clip", &json!({"clip": ids[0][0].0, "end": 20_000})).unwrap();
        assert_eq!(r["grouped"], json!([ids[1][0].0]));
        let end = |e: &Engine, id: ClipId| e.session().find_clip(id).map(|(_, c)| c.end()).unwrap();
        assert_eq!(ids.iter().map(|c| end(&e, c[0])).collect::<Vec<_>>(), [20_000, 20_000, 24_000]);
        let ed = &e.session().edit;
        assert_eq!(ed.selection, range(0, 20_000));
        assert_eq!(ed.timeline_selection, range(0, 20_000), "the linked timeline selection follows");
    }

    /// One step from the clip clicked or trimmed, whatever the group layout: a chain of four, a
    /// cycle, a suspended group in the middle and a track in no group; start and end trims; and a
    /// time selection of its own stays put.
    #[test]
    fn overlapping_edit_groups_never_chain_past_the_clicked_track() {
        let range = soundcraft_time::Range::new;
        let picked = |e: &Engine, ids: &[[ClipId; 2]], k: usize| {
            let ed = &e.session().edit;
            let tracks: Vec<usize> = ids.iter().enumerate().filter(|(_, c)| ed.selected_clips.contains(&c[k])).map(|(i, _)| i).collect();
            let order: Vec<TrackId> = e.session().tracks.iter().map(|t| t.id).collect();
            (tracks, ed.selected_tracks.iter().map(|t| order.iter().position(|o| o == t).unwrap()).collect::<Vec<_>>())
        };
        let ends = |e: &Engine, ids: &[[ClipId; 2]], k: usize| {
            ids.iter().map(|c| e.session().find_clip(c[k]).map(|(_, c)| (c.start, c.end())).unwrap()).collect::<Vec<_>>()
        };

        // A chain A–B, B–C, C–D, and E in no group.
        let chain: &[&[usize]] = &[&[0, 1], &[1, 2], &[2, 3]];
        for (click, want) in [(0, vec![0, 1]), (1, vec![0, 1, 2]), (2, vec![1, 2, 3]), (3, vec![2, 3]), (4, vec![4])] {
            let (mut e, _, ids) = overlapping_groups(5, chain);
            e.execute("edit.select", &json!({"clips": [ids[click][0].0]})).unwrap();
            assert_eq!(picked(&e, &ids, 0), (want.clone(), want.clone()), "chain, click {click}");
            // An end trim from the clicked clip, then a start trim on its later clip.
            e.execute("edit.trim_clip", &json!({"clip": ids[click][0].0, "end": 20_000})).unwrap();
            e.execute("edit.trim_clip", &json!({"clip": ids[click][1].0, "start": 34_000})).unwrap();
            let (first, later) = (ends(&e, &ids, 0), ends(&e, &ids, 1));
            for i in 0..5 {
                let on = want.contains(&i);
                assert_eq!(first[i], if on { (0, 20_000) } else { (0, 24_000) }, "chain, click {click}, end trim on {i}");
                assert_eq!(later[i], if on { (34_000, 40_000) } else { (30_000, 40_000) }, "chain, click {click}, start trim on {i}");
            }
            assert_eq!(e.session().edit.selection, range(0, 20_000), "chain, click {click}: the selection follows the end trim");
        }

        // A cycle A–B, B–C, C–A: every track is one step from every other.
        let (mut e, _, ids) = overlapping_groups(3, &[&[0, 1], &[1, 2], &[2, 0]]);
        e.execute("edit.select", &json!({"clips": [ids[1][1].0]})).unwrap();
        assert_eq!(picked(&e, &ids, 1), (vec![0, 1, 2], vec![0, 1, 2]), "cycle");
        let r = e.execute("edit.trim_clip", &json!({"clip": ids[1][1].0, "start": 33_000})).unwrap();
        assert_eq!(r["grouped"].as_array().map(Vec::len), Some(2), "cycle");
        assert_eq!(ends(&e, &ids, 1), [(33_000, 40_000); 3]);
        assert_eq!(e.session().edit.selection, range(33_000, 40_000), "cycle: the selection follows the start trim");

        // A–B, B–C suspended, C–D: B links only A, C only D.
        let (mut e, _, ids) = overlapping_groups(4, chain);
        let g = e.session().groups[1].id.0;
        e.execute("track.group_toggle", &json!({"group": g})).unwrap();
        for (click, want) in [(1, vec![0, 1]), (2, vec![2, 3])] {
            e.execute("edit.select", &json!({"clips": [ids[click][0].0]})).unwrap();
            assert_eq!(picked(&e, &ids, 0), (want.clone(), want.clone()), "suspended middle, click {click}");
        }
        let r = e.execute("edit.trim_clip", &json!({"clip": ids[1][0].0, "end": 22_000})).unwrap();
        assert_eq!(r["grouped"], json!([ids[0][0].0]), "suspended middle");
        assert_eq!(ends(&e, &ids, 0), [(0, 22_000), (0, 22_000), (0, 24_000), (0, 24_000)]);

        // A time selection of its own on the chain stays where it is.
        let (mut e, t, ids) = overlapping_groups(4, chain);
        e.execute("edit.select", &json!({"tracks": [t[1].0], "start": 0, "end": 30_000})).unwrap();
        e.execute("edit.trim_clip", &json!({"clip": ids[1][0].0, "end": 20_000})).unwrap();
        assert_eq!(e.session().edit.selection, range(0, 30_000), "a time selection of its own stays");
        assert_eq!(ends(&e, &ids, 0), [(0, 20_000), (0, 20_000), (0, 20_000), (0, 24_000)]);
    }

    /// An empty clip list keeps the track selection as it is: no clip was given, so no group
    /// partner joins it.
    #[test]
    fn selecting_no_clips_does_not_widen_the_track_selection() {
        let (mut e, t, _) = overlapping_groups(3, &[&[0, 1], &[1, 2]]);
        e.execute("edit.select", &json!({"tracks": [t[0].0], "exact": true})).unwrap();
        e.execute("edit.select", &json!({"clips": []})).unwrap();
        let ed = &e.session().edit;
        assert_eq!(ed.selected_tracks, [t[0]], "A's group partner B was not asked for");
        assert!(ed.selected_clips.is_empty());
    }

    /// `add` keeps the selected clips as they are, on their tracks, and adds the given clips, which alone
    /// go one step through their tracks' groups: with A–B and B–C, after a click on A (A, B) an
    /// added clip on D brings in only D, not C through B. An added clip that is already selected is
    /// a click on it (B adds C); with `exact` it adds only itself; with nothing selected `add` is a
    /// plain select.
    #[test]
    fn adding_clips_expands_only_the_added_clips_groups() {
        let range = soundcraft_time::Range::new;
        let picked = |e: &Engine| {
            let ed = &e.session().edit;
            let mut c = ed.selected_clips.clone();
            c.sort();
            (c, ed.selected_tracks.clone(), ed.selection)
        };
        let (mut e, t, ids) = overlapping_groups(4, &[&[0, 1], &[1, 2]]);
        e.execute("edit.select", &json!({"clips": [ids[0][0].0]})).unwrap();
        e.execute("edit.select", &json!({"clips": [ids[3][1].0], "add": true})).unwrap();
        assert_eq!(picked(&e), (vec![ids[0][0], ids[1][0], ids[3][1]], vec![t[0], t[1], t[3]], range(0, 40_000)), "no C through B");
        e.execute("edit.select", &json!({"clips": [ids[1][0].0], "add": true})).unwrap();
        assert_eq!(picked(&e), (vec![ids[0][0], ids[1][0], ids[2][0], ids[3][1]], t.clone(), range(0, 40_000)), "B clicked: C too");
        assert_eq!(e.session().edit.selected_clips.len(), 4, "no clip twice");

        let (mut e, t, ids) = overlapping_groups(4, &[&[0, 1], &[1, 2]]);
        e.execute("edit.select", &json!({"clips": [ids[0][0].0]})).unwrap();
        e.execute("edit.select", &json!({"clips": [ids[2][1].0], "add": true, "exact": true})).unwrap();
        assert_eq!(picked(&e), (vec![ids[0][0], ids[1][0], ids[2][1]], vec![t[0], t[1], t[2]], range(0, 40_000)), "exact");

        let (mut e, t, ids) = overlapping_groups(4, &[&[0, 1], &[1, 2]]);
        e.execute("edit.select", &json!({"tracks": [t[3].0], "start": 0, "end": 10, "exact": true})).unwrap();
        e.execute("edit.select", &json!({"clips": [ids[0][0].0], "add": true})).unwrap();
        assert_eq!(picked(&e), (vec![ids[0][0], ids[1][0]], vec![t[0], t[1]], range(0, 24_000)), "nothing selected: a plain select");
        let before = e.session().edit.clone();
        e.execute("edit.select", &json!({"clips": [], "add": true})).unwrap();
        e.execute("edit.select", &json!({"clips": [999_999], "add": true})).unwrap();
        assert_eq!(e.session().edit, before, "adding no clips, or a clip that is gone, changes nothing");

        // Groups A–B and C–E: after a click on A, a click on track C's name selects C and E and the
        // clips stay; an added clip on D keeps A's and B's clips on their tracks, and C and E go.
        let (mut e, t, ids) = overlapping_groups(5, &[&[0, 1], &[2, 4]]);
        e.execute("edit.select", &json!({"clips": [ids[0][0].0]})).unwrap();
        e.execute("edit.select", &json!({"tracks": [t[2].0]})).unwrap();
        assert_eq!(e.session().edit.selected_tracks, [t[2], t[4]]);
        e.execute("edit.select", &json!({"clips": [ids[3][0].0], "add": true})).unwrap();
        assert_eq!(picked(&e), (vec![ids[0][0], ids[1][0], ids[3][0]], vec![t[0], t[1], t[3]], range(0, 24_000)), "tracks of the clips");

        // A–B with B's clip running past A's: a click on A selects A's clip and tracks A and B; an
        // added clip on D keeps B, A's member, among the tracks.
        let (mut e, t, ids) = overlapping_groups(4, &[&[0, 1]]);
        e.execute("edit.trim_clip", &json!({"clip": ids[1][0].0, "end": 28_000, "exact": true})).unwrap();
        e.execute("edit.select", &json!({"clips": [ids[0][0].0]})).unwrap();
        assert_eq!(picked(&e), (vec![ids[0][0]], vec![t[0], t[1]], range(0, 24_000)));
        e.execute("edit.select", &json!({"clips": [ids[3][0].0], "add": true})).unwrap();
        assert_eq!(picked(&e), (vec![ids[0][0], ids[3][0]], vec![t[0], t[1], t[3]], range(0, 24_000)), "B stays");
        // With a start or sources given too, adding a clip that is gone still keeps the clips.
        e.execute("edit.select", &json!({"clips": [999_999], "add": true, "start": 0, "end": 24_000})).unwrap();
        assert_eq!(e.session().edit.selected_clips, [ids[0][0], ids[3][0]]);
    }

    /// Tracks in one active Edit group, each with its clips `(start, length, offset, file frames)`.
    fn group_of(tracks: &[&[(Samples, Samples, Samples, usize)]]) -> (Engine, Vec<TrackId>, Vec<Vec<ClipId>>) {
        use soundcraft_model::{ChannelFormat, TrackKind};
        let mut s = Session::default();
        let (mut ts, mut ids) = (Vec::new(), Vec::new());
        for clips in tracks {
            let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
            let mut on = Vec::new();
            for &(start, len, off, frames) in clips.iter() {
                let buf = craft_audio::AudioBuffer { sample_rate: s.sample_rate.hz(), channels: vec![vec![0.25; frames]] };
                let src = crate::io::add_source(&mut s, "src", buf, None, soundcraft_model::FileFormat::Wav);
                let id = s.new_clip_id();
                ops::place_clip(&mut s, t, Clip::audio(id, "c", src, off, start, len));
                on.push(id);
            }
            ts.push(t);
            ids.push(on);
        }
        let mut e = Engine::new(s);
        e.execute("track.group", &json!({"tracks": ts.iter().map(|t| t.0).collect::<Vec<_>>(), "mix": false})).unwrap();
        (e, ts, ids)
    }

    /// In Shuffle a member's start trim pushes its later clips back, and the shared end is worked out
    /// after that: here the carried clip can only reach 16,000, so every end stops there.
    #[test]
    fn a_grouped_shuffle_trim_stops_where_a_rippled_member_can_reach() {
        let (mut e, _, ids) = group_of(&[&[(0, 24_000, 0, 60_000)], &[(0, 12_000, 0, 60_000), (12_000, 12_000, 12_000, 24_000)]]);
        e.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
        let r = e.execute("edit.trim_clip", &json!({"clip": ids[0][0].0, "start": 8_000, "end": 22_000})).unwrap();
        let edge = |e: &Engine, id: ClipId| e.session().find_clip(id).map(|(_, c)| (c.start, c.end())).unwrap();
        assert_eq!([edge(&e, ids[0][0]), edge(&e, ids[1][0]), edge(&e, ids[1][1])], [(0, 16_000), (0, 4_000), (4_000, 16_000)]);
        assert_eq!(r["grouped"], json!([ids[1][0].0, ids[1][1].0]));
    }

    /// When no edge suits every clip the trim moves, the grouped trim is refused and nothing changes.
    #[test]
    fn a_grouped_trim_no_edge_suits_is_refused_whole() {
        let (mut e, _, ids) = group_of(&[&[(0, 24_000, 0, 24_000)], &[(20_000, 4_000, 20_000, 24_000)]]);
        e.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
        let before = e.session().tracks.clone();
        let r = e.execute("edit.trim_clip", &json!({"clip": ids[0][0].0, "start": 20_000, "end": 22_000}));
        assert!(r.is_err_and(|m| m.to_string().contains("exact")));
        assert_eq!(e.session().tracks, before);
    }

    /// In Shuffle the end trim of a member's earlier, crossfading clip ripples its later clip before
    /// that one's start is trimmed: it can't stay at the shared start, so the trim is refused.
    #[test]
    fn a_grouped_shuffle_trim_that_ripples_a_members_start_away_is_refused() {
        let (mut e, t, ids) = group_of(&[&[(10_000, 10_000, 5_000, 60_000)], &[(0, 5_000, 5_000, 60_000), (10_000, 15_000, 5_000, 60_000)]]);
        // The member's first clip now runs to the shared end, over the start of its second.
        let pl = e.session_mut().track_mut(t[1]).unwrap().playlist_mut().unwrap();
        let c = pl.clip_mut(ids[1][0]).unwrap();
        (c.start, c.length) = (5_000, 15_000);
        e.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
        let before = e.session().tracks.clone();
        let r = e.execute("edit.trim_clip", &json!({"clip": ids[0][0].0, "start": 12_000, "end": 18_000}));
        assert!(r.is_err_and(|m| m.to_string().contains("exact")));
        assert_eq!(e.session().tracks, before);
    }

    /// In Shuffle a partner's end that overshoots in the first planning round ripples a start-aligned
    /// clip, but once the end is brought back to where the named clip's file runs out the ripple is
    /// gone: that round's displaced reading must not replace the requested start.
    #[test]
    fn a_grouped_shuffle_trim_keeps_the_start_when_an_overshooting_end_is_brought_back() {
        let (mut e, t, ids) = group_of(&[&[(10_000, 10_000, 5_000, 17_000)], &[(5_000, 5_000, 5_000, 60_000), (10_000, 15_000, 5_000, 60_000)]]);
        // The member's first clip runs to the shared end, over the start of its second.
        let pl = e.session_mut().track_mut(t[1]).unwrap().playlist_mut().unwrap();
        pl.clip_mut(ids[1][0]).unwrap().length = 15_000;
        e.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
        let r = e.execute("edit.trim_clip", &json!({"clip": ids[0][0].0, "start": 12_000, "end": 22_000})).unwrap();
        let edge = |e: &Engine, id: ClipId| e.session().find_clip(id).map(|(_, c)| (c.start, c.end(), c.length)).unwrap();
        assert_eq!(edge(&e, ids[0][0]), (10_000, 20_000, 10_000));
        assert_eq!(edge(&e, ids[1][1]), (10_000, 23_000, 13_000));
        assert_eq!(edge(&e, ids[1][0]), (5_000, 20_000, 15_000));
        assert_eq!(r["grouped"], json!([ids[1][0].0, ids[1][1].0]));
    }

    /// An edit-locked named clip gets the single clip's refusal, not the group's `exact` hint.
    #[test]
    fn a_grouped_trim_of_an_edit_locked_clip_says_it_is_locked() {
        let (mut e, t, ids) = grouped_session();
        e.session_mut().track_mut(t[0]).unwrap().playlist_mut().unwrap().clip_mut(ids[0]).unwrap().edit_locked = true;
        let m = e.execute("edit.trim_clip", &json!({"clip": ids[0].0, "end": 18_000})).unwrap_err().to_string();
        assert!(m.contains("edit-locked") && !m.contains("exact"), "{m}");
    }

    /// A stretched member's start edge is measured on the timeline, like the trim itself moves it.
    #[test]
    fn a_grouped_shuffle_start_trim_with_a_stretched_member() {
        let (mut e, t, ids) = group_of(&[&[(10_000, 10_000, 2_000, 60_000)], &[(10_000, 10_000, 1_000, 60_000)]]);
        e.session_mut().track_mut(t[1]).unwrap().playlist_mut().unwrap().clip_mut(ids[1][0]).unwrap().stretch = 2.0;
        e.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
        let r = e.execute("edit.trim_clip", &json!({"clip": ids[0][0].0, "start": 8_000})).unwrap();
        let len = |e: &Engine, id: ClipId| e.session().find_clip(id).map(|(_, c)| c.length).unwrap();
        assert_eq!([len(&e, ids[0][0]), len(&e, ids[1][0])], [12_000; 2]);
        assert_eq!(r["grouped"], json!([ids[1][0].0]));
    }

    /// Over many layouts, modes and edges: a grouped trim either is refused and changes nothing, or
    /// leaves every clip it lists in `grouped` with its moved edges where the named clip's are.
    #[test]
    fn grouped_trims_leave_every_listed_clip_aligned() {
        let seed = std::cell::Cell::new(0x2723_u64);
        let rnd = |n: u64| {
            seed.set(seed.get().wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407));
            (seed.get() >> 33) % n
        };
        let mut checked = 0;
        for _ in 0..1_000 {
            let mut cuts: Vec<Samples> = (0..5).map(|_| rnd(60) as Samples * 1_000).collect();
            cuts.sort_unstable();
            cuts.dedup();
            // Each track's clips run between shared cut points, over one or two spans, so members
            // share starts and ends in different ways. Files have little to spare, so the trims
            // run into their limits.
            let layout: Vec<Vec<(Samples, Samples, Samples, usize)>> = (0..3)
                .map(|_| {
                    let mut clips = Vec::new();
                    let mut i = 0;
                    while i + 1 < cuts.len() {
                        let j = (i + 1 + rnd(2) as usize).min(cuts.len() - 1);
                        if rnd(10) < 7 {
                            let (start, len, off) = (cuts[i], cuts[j] - cuts[i], rnd(20) as Samples * 1_000);
                            clips.push((start, len, off, (off + len) as usize + rnd(10) as usize * 1_000));
                        }
                        i = j;
                    }
                    clips
                })
                .collect();
            let refs: Vec<&[(Samples, Samples, Samples, usize)]> = layout.iter().map(Vec::as_slice).collect();
            let (mut e, ts, ids) = group_of(&refs);
            let Some(&named) = ids[0].first() else { continue };
            // Stretched clips, and now and then an edit-locked one (the named clip too).
            for (t, on) in ts.iter().zip(&ids) {
                let pl = e.session_mut().track_mut(*t).unwrap().playlist_mut().unwrap();
                for id in on {
                    let c = pl.clip_mut(*id).unwrap();
                    c.stretch = [1.0, 1.0, 2.0, 0.5][rnd(4) as usize];
                    c.edit_locked = rnd(10) == 0;
                }
            }
            let sh = rnd(2) == 0;
            e.execute("edit.mode", &json!({"mode": if sh { "shuffle" } else { "slip" }})).unwrap();
            let pick = || rnd(70) as Samples * 1_000;
            let (start, end) = match rnd(3) {
                0 => (Some(pick()), None),
                1 => (None, Some(pick())),
                _ => (Some(pick()), Some(pick())),
            };
            let was = e.session().clone();
            let clip = |s: &Session, id: ClipId| s.find_clip(id).map(|(_, c)| c.clone()).unwrap();
            let mut p = json!({"clip": named.0});
            if let Some(at) = start {
                p["start"] = json!(at);
            }
            if let Some(at) = end {
                p["end"] = json!(at);
            }
            let r = e.execute("edit.trim_clip", &p);
            if clip(&was, named).edit_locked {
                assert!(r.as_ref().is_err_and(|m| m.to_string().contains("edit-locked")), "a locked clip says so {p}");
            }
            let Ok(r) = r else {
                assert_eq!(e.session().tracks, was.tracks, "a refused trim changes nothing");
                continue;
            };
            let (n0, n1) = (clip(&was, named), clip(e.session(), named));
            for g in r["grouped"].as_array().unwrap().iter().map(|v| ClipId(v.as_u64().unwrap())) {
                let (g0, g1) = (clip(&was, g), clip(e.session(), g));
                assert!(!g0.edit_locked, "a locked clip isn't trimmed {p}");
                let end_aligned = end.is_some() && g0.end() == n0.end();
                if start.is_some() && g0.start == n0.start {
                    if !sh {
                        assert_eq!(g1.start, n1.start, "start {p}");
                    } else if end.is_none() {
                        // Shuffle keeps the start and takes the same length off every head.
                        assert_eq!(g0.length - g1.length, n0.length - n1.length, "start material {p}");
                    } else if end_aligned {
                        assert_eq!(g1.length, n1.length, "start material {p}");
                    }
                }
                if end_aligned {
                    assert_eq!(g1.end(), n1.end(), "end {p}");
                }
                checked += 1;
            }
        }
        assert!(checked > 50, "too few grouped clips checked: {checked}");
    }

    /// A trim of both edges moves each member's edge that is aligned with the named clip's, even
    /// when the other edge isn't: a member's clip with the same end but a later start gets only the end.
    #[test]
    fn a_grouped_trim_of_both_edges_moves_each_aligned_edge() {
        let (mut e, t, ids) = grouped_session();
        let pl = e.session_mut().track_mut(t[1]).unwrap().playlist_mut().unwrap();
        let c = pl.clips.iter_mut().find(|c| c.id == ids[2]).unwrap();
        assert!(matches!(c.content, ClipContent::Audio { .. }), "an audio clip");
        let ClipContent::Audio { source, .. } = c.content.clone() else { return };
        *c = Clip::audio(ids[2], "c", source, 2_000, 2_000, 22_000);
        let r = e.execute("edit.trim_clip", &json!({"clip": ids[0].0, "start": 4_000, "end": 18_000})).unwrap();
        let edge = |e: &Engine, id: ClipId| e.session().find_clip(id).map(|(_, c)| (c.start, c.end())).unwrap();
        assert_eq!([edge(&e, ids[0]), edge(&e, ids[2])], [(4_000, 18_000), (2_000, 18_000)]);
        assert_eq!(r["grouped"], json!([ids[2].0]));
    }

    /// A source number only means something in the session it came from: pasting into a session whose same
    /// number is a different file must bring the copied clip's own audio along (issue #2652).
    #[test]
    fn a_paste_into_another_session_plays_the_copied_audio() {
        let mut e = crate::demo::demo_engine();
        let s = e.session();
        let t = s.track_by_name("Kick").unwrap();
        let clip = &t.clips()[0];
        let (track, start, len) = (t.id, clip.start, clip.length);
        let source = clip.source().unwrap();
        let copied = s.pool.get(source).unwrap().clone();
        let folder = std::env::temp_dir().join("soundcraft-copied-from");
        e.session_mut().folder = Some(folder.clone());
        e.execute("edit.copy", &json!({"tracks": [track], "start": start, "end": start + len})).unwrap();
        // The other session: another folder, and the same number holds another file.
        e.session_mut().folder = None;
        let other = craft_audio::AudioBuffer { sample_rate: e.session().sample_rate.hz(), channels: vec![vec![0.25; 4_800]] };
        e.session_mut().pool.insert(source, std::sync::Arc::new(soundcraft_model::SourceAudio::new(other)));
        let at = e.session().content_end() + 48_000;
        e.execute("edit.paste", &json!({"tracks": [track], "at": at})).unwrap();
        let s = e.session();
        let pasted = s.track(track).unwrap().clips().iter().find(|c| c.start == at).unwrap();
        let new = pasted.source().unwrap();
        assert_ne!(new, source, "the pasted clip must not borrow the other session's source number");
        assert!(std::sync::Arc::ptr_eq(s.pool.get(new).unwrap(), &copied), "the pasted clip plays the copied audio");
        let path = std::path::Path::new(&s.source(new).unwrap().path);
        assert!(path.starts_with(&folder), "until Save, the path names the copied file: {path:?}");
        // Pasting again finds the source already there.
        let n = s.sources.len();
        e.execute("edit.paste", &json!({"tracks": [track], "at": at + len + 48_000})).unwrap();
        assert_eq!(e.session().sources.len(), n);
    }

    /// Clip positions count samples, so audio copied at one rate is not pasted at another.
    #[test]
    fn a_paste_at_another_sample_rate_is_refused() {
        let mut e = crate::demo::demo_engine();
        let t = e.session().track_by_name("Kick").unwrap();
        let (track, start, len, clips) = (t.id, t.clips()[0].start, t.clips()[0].length, t.clips().len());
        e.execute("edit.copy", &json!({"tracks": [track], "start": start, "end": start + len})).unwrap();
        e.session_mut().sample_rate = soundcraft_time::SampleRate::new(96_000).unwrap();
        let at = e.session().content_end() + 48_000;
        let err = e.execute("edit.paste", &json!({"tracks": [track], "at": at})).unwrap_err();
        assert!(err.to_string().contains("96000 Hz"), "{err}");
        assert_eq!(e.session().track(track).unwrap().clips().len(), clips);
    }

    /// A clip whose audio is missing keeps its own source entry, not the other session's same number.
    #[test]
    fn a_paste_of_an_offline_clip_into_another_session_stays_offline() {
        let mut e = crate::demo::demo_engine();
        let t = e.session().track_by_name("Kick").unwrap();
        let (track, start, len) = (t.id, t.clips()[0].start, t.clips()[0].length);
        let source = t.clips()[0].source().unwrap();
        let name = e.session().source(source).unwrap().name.clone();
        e.session_mut().pool.discard(source);
        e.execute("edit.copy", &json!({"tracks": [track], "start": start, "end": start + len})).unwrap();
        // The other session: the same number holds another file.
        let s = e.session_mut();
        for src in s.sources.iter_mut().filter(|src| src.id == source) {
            src.name = "other".into();
            src.path = "other.wav".into();
        }
        let other = craft_audio::AudioBuffer { sample_rate: s.sample_rate.hz(), channels: vec![vec![0.25; 4_800]] };
        s.pool.insert(source, std::sync::Arc::new(soundcraft_model::SourceAudio::new(other)));
        let at = s.content_end() + 48_000;
        e.execute("edit.paste", &json!({"tracks": [track], "at": at})).unwrap();
        let s = e.session();
        let new = s.track(track).unwrap().clips().iter().find(|c| c.start == at).unwrap().source().unwrap();
        assert_ne!(new, source);
        assert!(s.pool.media(new).is_none(), "the pasted clip stays offline");
        assert_eq!(s.source(new).unwrap().name, name);
        // Pasting again finds the source already there.
        let n = s.sources.len();
        e.execute("edit.paste", &json!({"tracks": [track], "at": at + len + 48_000})).unwrap();
        assert_eq!(e.session().sources.len(), n);
    }

    /// A linked recording with an identity is only found again by the Media Folders when the session
    /// can't open its saved path, so a paste they don't hold it for is refused like one without.
    #[test]
    fn a_paste_of_an_identified_link_the_session_cannot_reopen_needs_the_media_folders() {
        let mut e = crate::demo::demo_engine();
        let t = e.session().track_by_name("Kick").unwrap();
        let (track, start, len, clips) = (t.id, t.clips()[0].start, t.clips()[0].length, t.clips().len());
        let source = t.clips()[0].source().unwrap();
        for src in e.session_mut().sources.iter_mut().filter(|src| src.id == source) {
            src.media_identity = Some(soundcraft_model::MediaIdentity::BroadcastWave(craft_audio::BwfUmid::from_material_uuid([4; 16])));
            // A path the session's stored-path rule refuses on this system.
            src.path = if cfg!(windows) { "Audio Files/take:2.wav" } else { r"C:\Audio\k.wav" }.into();
        }
        e.execute("edit.copy", &json!({"tracks": [track], "start": start, "end": start + len})).unwrap();
        // The other session: the same number holds another file.
        let s = e.session_mut();
        let other = craft_audio::AudioBuffer { sample_rate: s.sample_rate.hz(), channels: vec![vec![0.25; 4_800]] };
        s.pool.insert(source, std::sync::Arc::new(soundcraft_model::SourceAudio::new(other)));
        let n = s.sources.len();
        let at = s.content_end() + 48_000;
        let dir = std::env::temp_dir().join(format!("soundcraft-paste-folders-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for folders in [json!({"enabled": false}), json!({"enabled": true, "folders": [&dir]})] {
            e.execute("media.configure", &folders).unwrap();
            let err = e.execute("edit.paste", &json!({"tracks": [track], "at": at})).unwrap_err();
            assert!(err.to_string().contains("Media Folders don't hold it"), "{err}");
            assert_eq!(e.session().track(track).unwrap().clips().len(), clips);
            assert_eq!(e.session().sources.len(), n, "a refused paste added a source");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An offline source of the same name and path is another recording when its digest differs.
    #[test]
    fn an_offline_source_with_another_digest_is_not_reused_by_a_paste() {
        let mut e = crate::demo::demo_engine();
        let t = e.session().track_by_name("Kick").unwrap();
        let (track, start, len) = (t.id, t.clips()[0].start, t.clips()[0].length);
        let source = t.clips()[0].source().unwrap();
        e.session_mut().pool.discard(source);
        e.execute("edit.copy", &json!({"tracks": [track], "start": start, "end": start + len})).unwrap();
        let s = e.session_mut();
        for src in s.sources.iter_mut().filter(|src| src.id == source) {
            src.reference.digest = Some([7; 32]);
        }
        let n = s.sources.len();
        let at = s.content_end() + 48_000;
        e.execute("edit.paste", &json!({"tracks": [track], "at": at})).unwrap();
        let s = e.session();
        let new = s.track(track).unwrap().clips().iter().find(|c| c.start == at).unwrap().source().unwrap();
        assert_ne!(new, source);
        assert_eq!(s.sources.len(), n + 1);
    }

    /// Only the audio a paste places joins the session: the clipboard's other tracks stay out of it
    /// until a paste reaches them.
    #[test]
    fn a_paste_adds_only_the_sources_of_the_clips_it_places() {
        let mut e = crate::demo::demo_engine();
        let s = e.session();
        let (kick, snare) = (s.track_by_name("Kick").unwrap(), s.track_by_name("Snare").unwrap());
        let (start, len) = (kick.clips()[0].start, kick.clips()[0].length);
        let ids = [kick.clips()[0].source().unwrap(), snare.clips()[0].source().unwrap()];
        e.execute("edit.copy", &json!({"tracks": ["Kick", "Snare"], "start": start, "end": start + len})).unwrap();
        // The other session holds other files under these numbers.
        let rate = e.session().sample_rate.hz();
        for id in ids {
            let other = craft_audio::AudioBuffer { sample_rate: rate, channels: vec![vec![0.25; 4_800]] };
            e.session_mut().pool.insert(id, std::sync::Arc::new(soundcraft_model::SourceAudio::new(other)));
        }
        let n = e.session().sources.len();
        let at = e.session().content_end() + 48_000;
        e.execute("edit.paste", &json!({"tracks": ["Hats"], "at": at})).unwrap();
        assert_eq!(e.session().sources.len(), n + 1, "only the first copied track was placed");
        let at = at + len + 48_000;
        e.execute("edit.paste", &json!({"tracks": ["Hats", "Bass"], "at": at})).unwrap();
        assert_eq!(e.session().sources.len(), n + 2, "the second track's source joins when it is placed");
    }

    /// A clip whose source has no entry stays silent: it doesn't play what the other session has
    /// under its number.
    #[test]
    fn a_pasted_clip_without_a_source_entry_does_not_take_another_sources_number() {
        let mut e = crate::demo::demo_engine();
        let t = e.session().track_by_name("Kick").unwrap();
        let (track, start, len) = (t.id, t.clips()[0].start, t.clips()[0].length);
        let source = t.clips()[0].source().unwrap();
        let entry = e.session().source(source).unwrap().clone();
        e.session_mut().sources.retain(|src| src.id != source);
        e.execute("edit.copy", &json!({"tracks": [track], "start": start, "end": start + len})).unwrap();
        // The other session holds a source under the number.
        e.session_mut().sources.push(entry);
        let at = e.session().content_end() + 48_000;
        e.execute("edit.paste", &json!({"tracks": [track], "at": at})).unwrap();
        let s = e.session();
        let new = s.track(track).unwrap().clips().iter().find(|c| c.start == at).unwrap().source().unwrap();
        assert_ne!(new, source);
        assert!(s.source(new).is_none() && s.pool.media(new).is_none());
    }

    /// Repeat to Fill leaves out clips that start past the range, so their audio neither joins the
    /// session nor gets the command refused.
    #[test]
    fn repeat_to_fill_ignores_the_audio_that_starts_past_its_range() {
        let mut e = crate::demo::demo_engine();
        let t = e.session().track_by_name("Kick").unwrap();
        let (track, start, len) = (t.id, t.clips()[0].start, t.clips()[0].length);
        e.execute("edit.copy", &json!({"tracks": [track], "start": start, "end": start + len})).unwrap();
        e.clipboard.tracks[0][0].start = 2_400;
        e.session_mut().sample_rate = soundcraft_time::SampleRate::new(96_000).unwrap();
        let n = e.session().sources.len();
        let at = e.session().content_end() + 48_000;
        e.execute("edit.paste_repeat_to_fill", &json!({"tracks": [track], "start": at, "end": at + 1_200})).unwrap();
        assert_eq!(e.session().sources.len(), n);
        let err = e.execute("edit.paste_repeat_to_fill", &json!({"tracks": [track], "start": at, "end": at + 4_800})).unwrap_err();
        assert!(err.to_string().contains("96000 Hz"), "{err}");
    }

    /// Audio that a paste doesn't place doesn't make it refuse: a MIDI-only paste works at any rate.
    #[test]
    fn a_paste_of_midi_is_not_refused_for_audio_it_does_not_place() {
        let mut e = crate::demo::demo_engine();
        let s = e.session();
        let (keys, kick) = (s.track_by_name("Keys").unwrap(), s.track_by_name("Kick").unwrap());
        let start = keys.clips()[0].start.max(kick.clips()[0].start);
        e.execute("edit.copy", &json!({"tracks": ["Keys", "Kick"], "start": start, "end": start + 4_800})).unwrap();
        e.session_mut().sample_rate = soundcraft_time::SampleRate::new(96_000).unwrap();
        let at = e.session().content_end() + 48_000;
        e.execute("edit.paste", &json!({"tracks": ["Lead"], "at": at})).unwrap();
        let err = e.execute("edit.paste", &json!({"tracks": ["Lead", "Hats"], "at": at + 48_000})).unwrap_err();
        assert!(err.to_string().contains("96000 Hz"), "{err}");
    }
}
