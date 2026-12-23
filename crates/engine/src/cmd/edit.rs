//! Edit menu commands.
use super::{
    CommandSpec, always, bad, bool_or, can_redo, can_undo, clip_id, clip_ids_param, f32_or, flag_param, has_clipboard, has_range, has_selection,
    has_tracks, i64_or, position_param, range_param, str_param, track_param, tracks_param, tracks_required,
};
use soundcraft_time::Samples;

use super::more_util::toggle_flag;
use crate::edit as ops;
use crate::{Clipboard, Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_model::{Clip, ClipId, EditMode, Fade, FadeShape, Session, TrackId, TrackKind};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(noundo "edit.undo", "Undo", ["Edit"], Some("Cmd+Z"), "{}", can_undo, |e, _| Ok(json!({"undone": e.undo()}))),
        cmd!(noundo "edit.redo", "Redo", ["Edit"], Some("Cmd+Shift+Z"), "{}", can_redo, |e, _| Ok(json!({"redone": e.redo()}))),
        cmd!(noundo "edit.restore_last_selection", "Restore Last Selection", ["Edit"], Some("Cmd+Alt+Z"), "{}", has_last_selection, restore_selection),
        cmd!("edit.cut", "Cut", ["Edit"], Some("Cmd+X"), "{tracks?, start?, end?}", has_range, |e, p| cut_copy(e, p, true, "edit.cut")),
        cmd!(noundo "edit.copy", "Copy", ["Edit"], Some("Cmd+C"), "{tracks?, start?, end?}", has_range, |e, p| cut_copy(e, p, false, "edit.copy")),
        cmd!("edit.paste", "Paste", ["Edit"], Some("Cmd+V"), "{tracks?, at?}", has_clipboard, paste),
        cmd!("edit.clear", "Clear", ["Edit"], Some("Cmd+B"), "{tracks?, start?, end?}", has_range, clear),
        cmd!("edit.cut_clip_gain", "Clip Gain", ["Edit", "Cut Special"], Some("Cmd+Ctrl+X"), "{}", has_range, |e, p| {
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
        cmd!(noundo "edit.select", "Set Edit Selection", [], None, "{tracks?: [id|name], start?, end?, clips?: [id], sources?: [id] (Clip List files), exact?: bool (ignore edit groups)}", always, select),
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
            let s = e.session_mut();
            s.edit.selection = s.edit.timeline_selection;
            Ok(json!({}))
        }),
        cmd!(noundo "edit.move_selection_left", "Move Edit Left", ["Edit", "Selection"], Some("Cmd+Alt+L"), "{}", always, |e, _| shift_selection(e, -1)),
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
        cmd!("edit.shift", "Shift...", ["Edit"], Some("Alt+H"), "{by: samples|{seconds}, later?: bool}", has_range, shift),
        cmd!("edit.insert_silence", "Insert Silence", ["Edit"], Some("Cmd+Shift+E"), "{tracks?, start?, end?}", has_range, insert_silence),
        cmd!("edit.separate", "At Selection", ["Edit", "Separate"], Some("Cmd+E"), "{tracks?, at?|start/end}", has_selection, separate),
        cmd!("edit.separate_on_grid", "On Grid", ["Edit", "Separate"], None, "{tracks?, start?, end?}", has_range, separate_on_grid),
        cmd!("edit.separate_at_transients", "At Transients", ["Edit", "Separate"], None, "{sensitivity?: 0..1}", has_range, separate_at_transients),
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
        cmd!("edit.trim_to_file_boundaries", "To File Boundaries", ["Edit", "Trim"], None, "{clips?}", has_selection, trim_to_file),
        cmd!("edit.trim_to_fill_selection", "To Fill Selection", ["Edit", "Trim"], None, "{}", has_range, trim_to_fill),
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
            "{threshold_db?: -48, min_length_ms?: 50, pad_before_ms?: 5, pad_after_ms?: 20, mode?: strip|extract|separate, name?, number?: 1, zeros?: 0, suffix?} (strip removes the silence; extract removes the audio and keeps the silence; separate separates the clips at the edges of the silence and does not remove any; with a name, the clips left in the selection are named name, zeros, a number counting up from number, suffix)",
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
        cmd!(noundo "edit.tool", "Edit Tool", [], Some("F5-F9, F6+F7, F7+F8, Cmd+6-7"), "{tool: zoom|trim|selector|grabber|scrubber|pencil|smart}", always, |e, p| {
            let t = str_param(p, "tool").and_then(soundcraft_model::Tool::from_id).ok_or_else(|| bad("edit.tool", "unknown tool"))?;
            e.session_mut().edit.tool = t;
            Ok(json!({"tool": t}))
        }),
        cmd!(
            "edit.move_clips",
            "Move Clips",
            [],
            None,
            "{clips?: [id], by?: samples, to?: position for the first clip that can move (Grid modes snap its sync point), track?: where the first clip's track goes; the others keep their distance, copy?: true or false} — with `copy` the clips are not lifted and copies (same audio, gain, fades and settings) land as a move would outside Shuffle, are selected with their range and tracks, and are returned as `clips`. Outside Shuffle a copy that lands over a clip, its own original included, overwrites it as any landing does. In Shuffle the originals keep their slots: the copies land on the slot nearest `by` away and are inserted there, pushing later clips right; a track whose copies would land back on their own clips gets none",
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

/// Swaps in the previous selection; `remember_selection` then keeps the one replaced, so
/// invoking it again goes back.
fn restore_selection(e: &mut Engine, _: &Value) -> Result<Value> {
    let (range, mut tracks) = e.last_selection.clone().ok_or_else(|| bad("edit.restore_last_selection", "no previous selection to restore"))?;
    tracks.retain(|t| e.session().track(*t).is_some());
    let ed = &mut e.session_mut().edit;
    ed.selection = range;
    ed.selected_tracks = tracks;
    Ok(json!({"selection": range}))
}

fn cut_copy(e: &mut Engine, p: &Value, cut: bool, id: &str) -> Result<Value> {
    let tracks = tracks_required(e, id, p)?;
    let range = range_param(e, id, p)?;
    if range.is_empty() {
        return Err(bad(id, "selection is empty"));
    }
    let mut cb = Clipboard::of_range(e.session(), range);
    let follow = e.session().edit.automation_follows_edit;
    for t in &tracks {
        // Cut carries only what it removes; a locked clip stays where it is (see `ops::take_range`).
        let s = e.session();
        let clips = if cut { ops::take_range(s, *t, range) } else { ops::copy_range(s, *t, range) };
        cb.push_clips(s, range.start, clips);
        let lanes = e
            .session()
            .track(*t)
            .map(|tr| {
                tr.automation
                    .iter()
                    .map(|l| {
                        let mut l2 = l.clone();
                        l2.points = l
                            .points
                            .iter()
                            .filter(|p| range.contains(p.at))
                            .map(|p| soundcraft_model::AutomationPoint { at: p.at - range.start, value: p.value })
                            .collect();
                        l2
                    })
                    .collect()
            })
            .unwrap_or_default();
        cb.automation.push(lanes);
    }
    cb.keep_auto_names(e.session());
    cb.markers = e
        .session()
        .markers
        .iter()
        .filter(|m| m.kind == soundcraft_model::MarkerKind::Marker && range.contains(m.start))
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
        for t in &tracks {
            cut_track(s, *t, range, sh, follow);
        }
        retain_existing_clip_selection(s);
        s.edit.selection = soundcraft_time::Range::point(range.start);
        cb.cut_from = Some(range.start);
    }
    let n: usize = cb.tracks.iter().map(Vec::len).sum();
    e.clipboard = cb;
    Ok(json!({"clips": n, "length": range.len()}))
}

/// Remove `r` from a track, closing the gap in Shuffle mode; automation follows when `follow`.
fn cut_track(s: &mut Session, t: TrackId, r: soundcraft_time::Range, sh: bool, follow: bool) {
    if follow && let Some(tr) = s.track_mut(t) {
        for l in &mut tr.automation {
            l.clear_range(r.start, r.end);
        }
    }
    ops::clear_range(s, t, r, sh);
}

/// The clipboard for a paste, with the Auto Rename schemes of its clips put into the session first
/// ([`Clipboard::adopt_auto_names`]). A paste that succeeds stores it back in `e.clipboard`, so later
/// pastes find its schemes under their session keys; a refused paste leaves the clipboard as it was.
pub(super) fn clipboard_for_paste(e: &mut Engine) -> Clipboard {
    let mut cb = e.clipboard.clone();
    if cb.tracks.iter().flatten().any(|c| c.auto_name.is_some()) {
        cb.adopt_auto_names(e.session_mut());
    }
    cb
}

/// Pastes the clipboard at an explicit position or at the current edit insertion point.
fn paste(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "edit.paste", p)?;
    let given = position_param(e, "edit.paste", p, "at")?;
    let cb = clipboard_for_paste(e);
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
    let mut pasted = 0;
    for (i, t) in tracks.iter().enumerate() {
        let Some(clips) = cb.tracks.get(i % cb.tracks.len().max(1)) else { continue };
        if let Some(r) = replace {
            cut_track(s, *t, r, true, follow);
        }
        pasted += ops::paste(s, *t, at, clips, cb.length, sh).map_err(|why| bad("edit.paste", why))?.len();
        if follow && let (Some(lanes), Some(tr)) = (cb.automation.get(i % cb.automation.len().max(1)), s.track_mut(*t)) {
            for l in lanes {
                let dst = tr.lane_mut(&l.param);
                if !l.points.is_empty() {
                    dst.clear_range(at, at + cb.length);
                }
                for pt in &l.points {
                    dst.set_point(pt.at + at, pt.value);
                }
            }
        }
    }
    // A Shuffle replacement can remove clips even when the clipboard held only silence.
    if pasted != 0 || (replace.is_some() && !cb.tracks.is_empty()) {
        retain_existing_clip_selection(s);
    }
    s.edit.selection = soundcraft_time::Range::new(at, at + cb.length);
    e.clipboard = cb;
    Ok(json!({"pasted": pasted}))
}

fn clear(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "edit.clear", p)?;
    let range = range_param(e, "edit.clear", p)?;
    let ids = clip_ids_param(e, p);
    let sh = shuffle(e.session());
    let s = e.session_mut();
    let mut n = 0;
    if range.is_empty() && !ids.is_empty() {
        n = ops::remove_clips(s, &ids, sh);
    } else {
        for t in &tracks {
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

fn reset_clip_gain(e: &mut Engine, p: &Value, _id: &str) -> Result<Value> {
    let ids = clip_ids_param(e, p);
    let s = e.session_mut();
    for id in &ids {
        if let Some(c) = s.find_clip_mut(*id) {
            c.gain_db = 0.0;
            c.gain_env.clear();
        }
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
    let len = e.clipboard.length.max(1);
    let tracks = tracks_required(e, "edit.paste_repeat_to_fill", p)?;
    let cb = clipboard_for_paste(e);
    let s = e.session_mut();
    let mut at = range.start;
    let mut n = 0;
    while at < range.end && n < 10_000 {
        for (i, t) in tracks.iter().enumerate() {
            if let Some(clips) = cb.tracks.get(i % cb.tracks.len().max(1)) {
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
                let _ = ops::paste(s, *t, at, &trimmed, (range.end - at).min(len), false);
            }
        }
        at += len;
        n += 1;
    }
    e.clipboard = cb;
    Ok(json!({"repeats": n}))
}

fn select_all(e: &mut Engine, _: &Value) -> Result<Value> {
    let s = e.session_mut();
    s.edit.selected_tracks = s.tracks.iter().filter(|t| !t.hidden).map(|t| t.id).collect();
    let end = s.content_end();
    s.edit.selection = soundcraft_time::Range::new(0, end);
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

fn select(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = if p.get("tracks").is_some() || p.get("track").is_some() { Some(tracks_param(e, "edit.select", p)?) } else { None };
    let st = position_param(e, "edit.select", p, "start")?;
    let en = position_param(e, "edit.select", p, "end")?;
    let clips =
        p.get("clips").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_u64).map(soundcraft_model::ClipId).collect::<Vec<_>>());
    let sources =
        p.get("sources").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_u64).map(soundcraft_model::SourceId).collect::<Vec<_>>());
    let list_changes = clips.is_some() || sources.is_some() || st.is_some();
    let exact = bool_or(p, "exact", false);
    let s = e.session();
    let mut ed = s.edit.clone();
    if let Some(mut t) = tracks {
        // Active edit groups select all their members together.
        if !exact {
            add_group_members(s, &mut t);
        }
        ed.selected_tracks = t;
    }
    match (st, en) {
        (Some(a), Some(b)) => ed.selection = soundcraft_time::Range::new(a.max(0), b.max(0)),
        (Some(a), None) => ed.selection = soundcraft_time::Range::point(a.max(0)),
        _ => {}
    }
    if let Some(c) = clips {
        // Active edit groups select the members' clips in the span too, and the members. Both go
        // one step from the clips given, as a grouped trim does: a member's other group doesn't
        // chain on. The shown members only: a hidden one stays out of later edits on the selection.
        let mut given = Vec::new();
        for (t, _) in c.iter().filter_map(|id| s.find_clip(*id)) {
            if !given.contains(&t) {
                given.push(t);
            }
        }
        let partners = if exact { Vec::new() } else { edit_group_partners(s, &given) };
        let c = if exact { c } else { with_group_clips(s, c) };
        select_clip_ids(s, &mut ed, c);
        if !exact {
            for t in partners {
                if !ed.selected_tracks.contains(&t) {
                    ed.selected_tracks.push(t);
                }
            }
            let order: Vec<TrackId> = s.tracks.iter().map(|x| x.id).collect();
            ed.selected_tracks.sort_by_key(|x| order.iter().position(|o| o == x).unwrap_or(usize::MAX));
        }
    } else if list_changes {
        ed.selected_clips.clear();
    }
    if list_changes {
        let mut known: std::collections::BTreeSet<_> = s.sources.iter().map(|f| f.id).collect();
        ed.selected_sources = sources.unwrap_or_default().into_iter().filter(|id| known.remove(id)).collect();
    }
    if ed.link_timeline_edit {
        ed.timeline_selection = ed.selection;
    }
    let out = json!({"selection": ed.selection, "tracks": ed.selected_tracks, "clips": ed.selected_clips, "sources": ed.selected_sources});
    if ed != s.edit {
        e.session_mut().edit = ed;
    }
    Ok(out)
}

fn shift_selection(e: &mut Engine, dir: i64) -> Result<Value> {
    let s = e.session_mut();
    let len = s.edit.selection.len().max(1);
    s.edit.selection = s.edit.selection.shifted(dir * len);
    if s.edit.selection.start < 0 {
        s.edit.selection = s.edit.selection.shifted(-s.edit.selection.start);
    }
    Ok(json!({"selection": s.edit.selection}))
}

fn scale_selection(e: &mut Engine, f: f64) -> Result<Value> {
    let s = e.session_mut();
    let len = soundcraft_time::to_samples(s.edit.selection.len() as f64 * f);
    s.edit.selection.end = s.edit.selection.start.saturating_add(len);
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
        if dir < 0 {
            s.edit.selected_tracks.insert(0, t);
        } else {
            s.edit.selected_tracks.push(t);
        }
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
    let by = position_param(e, "edit.shift", p, "by")?.ok_or_else(|| bad("edit.shift", "`by` is required"))?;
    let later = bool_or(p, "later", true);
    let ids = clip_ids_param(e, p);
    let s = e.session_mut();
    let n = ops::move_clips(s, &ids, if later { by } else { -by }, &[]);
    Ok(json!({"moved": n}))
}

fn insert_silence(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "edit.insert_silence", p)?;
    let range = range_param(e, "edit.insert_silence", p)?;
    let sh = shuffle(e.session());
    let follow = e.session().edit.automation_follows_edit;
    let s = e.session_mut();
    for t in &tracks {
        if sh {
            ops::make_room(s, *t, range.start, range.len()).map_err(|why| bad("edit.insert_silence", why))?;
        } else {
            ops::clear_range(s, *t, range, false);
            if follow && let Some(tr) = s.track_mut(*t) {
                for l in &mut tr.automation {
                    l.clear_range(range.start, range.end);
                }
            }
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
    let s = e.session_mut();
    let mut n = 0;
    for t in &tracks {
        for at in &points {
            n += ops::separate_at(s, *t, *at);
        }
    }
    Ok(json!({"separated": n}))
}

/// Separates selected clips at every active Grid boundary in the requested range.
fn separate_on_grid(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "edit.separate_on_grid", p)?;
    let r = range_param(e, "edit.separate_on_grid", p)?;
    let s = e.session_mut();
    let max = if s.edit.grid_clips_markers { usize::MAX } else { 10_001 };
    let lines = s.grid_lines(r.start, r.end, max);
    if lines.len() > 10_000 {
        return Err(bad("edit.separate_on_grid", "the range contains more than 10,000 grid boundaries"));
    }
    let mut n = 0;
    for t in &tracks {
        for at in &lines {
            n += ops::separate_at(s, *t, *at);
        }
    }
    Ok(json!({"separated": n}))
}

fn separate_at_transients(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "edit.separate_at_transients", p)?;
    let r = range_param(e, "edit.separate_at_transients", p)?;
    let sens = f32_or(p, "sensitivity", 0.5).clamp(0.0, 1.0);
    // Every track is analysed before any is cut, so a refused read leaves the session as it was.
    let hits = tracks.iter().map(|t| crate::io::transients_in(e.session(), *t, r, sens)).collect::<Result<Vec<_>>>()?;
    let s = e.session_mut();
    let mut n = 0;
    for (t, hits) in tracks.iter().zip(hits) {
        for at in hits {
            n += ops::separate_at(s, *t, at);
        }
    }
    Ok(json!({"separated": n}))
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
    let s = e.session_mut();
    let n: usize = tracks.iter().map(|t| ops::trim_to(s, *t, r)).sum();
    Ok(json!({"trimmed": n}))
}

fn trim_edge(e: &mut Engine, p: &Value, start: bool) -> Result<Value> {
    let tracks = tracks_required(e, "edit.trim", p)?;
    let at = position_param(e, "edit.trim", p, "at")?.unwrap_or(e.session().edit.selection.start);
    let s = e.session_mut();
    let n: usize = tracks.iter().map(|t| if start { ops::trim_start_to(s, *t, at) } else { ops::trim_end_to(s, *t, at) }).sum();
    Ok(json!({"trimmed": n}))
}

fn trim_to_file(e: &mut Engine, p: &Value) -> Result<Value> {
    let ids = clip_ids_param(e, p);
    let s = e.session_mut();
    let mut n = 0;
    for id in ids {
        if let Some((frames, lo, hi)) = trim_limits(s, id)
            && let Some(c) = s.find_clip_mut(id)
        {
            let (file_start, file_end) = file_span(c, frames);
            c.trim_start_to(file_start.max(lo));
            c.trim_end_to(file_end.min(hi));
            n += 1;
        }
    }
    Ok(json!({"trimmed": n}))
}

fn trim_to_fill(e: &mut Engine, p: &Value) -> Result<Value> {
    let r = range_param(e, "edit.trim_to_fill_selection", p)?;
    let ids = clip_ids_param(e, p);
    let s = e.session_mut();
    let mut n = 0;
    for id in ids {
        if let Some((frames, lo, hi)) = trim_limits(s, id)
            && let Some(c) = s.find_clip_mut(id)
        {
            let (file_start, file_end) = file_span(c, frames);
            c.trim_start_to(r.start.max(file_start).max(lo));
            c.trim_end_to(r.end.min(file_end).min(hi));
            n += 1;
        }
    }
    Ok(json!({"trimmed": n}))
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
/// a neighbour (a crossfade) is kept rather than trimmed away.
fn trim_limits(s: &Session, id: ClipId) -> Option<(Samples, Samples, Samples)> {
    let (track, c) = s.find_clip(id)?;
    let frames = c.source().and_then(|src| s.source(src)).map(|src| i64::try_from(src.frames).unwrap_or(i64::MAX))?;
    let others = || s.track(track).into_iter().flat_map(|t| t.clips()).filter(|x| x.id != id);
    let lo = others().filter(|x| x.start < c.start).map(|x| x.end()).max().map_or(Samples::MIN, |end| end.min(c.start));
    let hi = others().filter(|x| x.start > c.start).map(|x| x.start).min().map_or(Samples::MAX, |start| start.max(c.end()));
    Some((frames, lo, hi))
}

fn mute_clips(e: &mut Engine, p: &Value) -> Result<Value> {
    let ids = clip_ids_param(e, p);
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
    let ids: Vec<_> = clip_ids_param(e, p).into_iter().filter(|id| seen.insert(*id) && e.session().find_clip(*id).is_some()).collect();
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
        let mut fresh = Vec::new();
        for mut c in clips {
            c.id = s.new_clip_id();
            c.start += r.start;
            fresh.push(c);
        }
        if let Some(tr) = s.track_mut(*t) {
            let name = format!("{}.{:02}", tr.name, tr.playlists.len() + 1);
            tr.playlists.push(soundcraft_model::Playlist { name, clips: fresh });
            tr.active_playlist = tr.playlists.len() - 1;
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
    for t in &tracks {
        kept += crate::io::strip_silence(s, *t, r, thr, min_len, (pre, post), mode, names.is_some())?;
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
    let n: usize = tracks.iter().map(|t| ops::create_fades(s, *t, r, shape)).sum();
    if n == 0 {
        return Err(bad("edit.fades_create", "the selection must cover a clip start, end or the boundary between two clips"));
    }
    Ok(json!({"fades": n}))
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
        if let Some(r) = range {
            n += ops::create_fades(s, *t, r, FadeShape::EqualPower);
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
    let ids = clip_ids_param(e, p);
    let s = e.session_mut();
    let n = if ids.is_empty() { 0 } else { ops::move_clips(s, &ids, step, &[]) };
    s.edit.selection = s.edit.selection.shifted(step);
    if s.edit.selection.start < 0 {
        s.edit.selection = s.edit.selection.shifted(-s.edit.selection.start);
    }
    Ok(json!({"moved": n, "by": step}))
}

/// Same-track placement at the existing start is a no-op; quantization is a separate command.
fn move_clips(e: &mut Engine, p: &Value) -> Result<Value> {
    let ids = clip_ids_param(e, p);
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
    let first = ops::first_movable(s, &ids);
    let copy = flag_param(p, "edit.move_clips", "copy")?;
    // A copy leaves the clips, so their edges stay grid points it can snap to.
    let excluded: &[ClipId] = if copy { &[] } else { &ids };
    let delta = match (position_param(e, "edit.move_clips", p, "by")?, position_param(e, "edit.move_clips", p, "to")?) {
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
    let effective_delta = first.map_or(delta, |clip| delta.max(clip.start.saturating_neg()));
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
            return Ok(json!({"moved": 0, "by": 0, "copy": true, "clips": []}));
        }
        e.name_undo("Copy Clips");
        let s = e.session_mut();
        let copies = if mode == EditMode::Shuffle {
            ops::shuffle_copy(s, &ids, delta, &dest).map_err(|why| bad("edit.move_clips", why))?
        } else {
            ops::copy_clips(s, &ids, effective_delta, &dest)
        };
        if !copies.is_empty() {
            // The copies are what the next edit acts on: their range and tracks too, not the
            // originals' (a Cut would take an original otherwise).
            let mut ed = s.edit.clone();
            select_clip_ids(s, &mut ed, copies.clone());
            s.edit = ed;
        }
        return Ok(json!({"moved": copies.len(), "by": by, "copy": true, "clips": copies.iter().map(|c| c.0).collect::<Vec<_>>()}));
    }
    let s = e.session_mut();
    let n = if mode == EditMode::Shuffle {
        ops::shuffle_clips(s, &ids, delta, &dest).map_err(|why| bad("edit.move_clips", why))?
    } else if effective_delta == 0 && stays {
        0
    } else {
        ops::move_clips(s, &ids, effective_delta, &dest)
    };
    s.edit.selected_clips = ids;
    Ok(json!({"moved": n, "by": if mode == EditMode::Shuffle { delta } else { effective_delta }}))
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
    let moving: Vec<ClipId> = std::iter::once(id).chain(partners.iter().map(|&(x, ..)| x)).collect();
    let previous = e.session().edit.selection;
    let follows = selection_is_clips_range(e.session(), &moving);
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
    if follows {
        let s = e.session_mut();
        let mut ranges = s.edit.selected_clips.iter().filter_map(|&x| s.find_clip(x).map(|(_, c)| c.range()));
        if let Some(r) = ranges.next().filter(|r| ranges.all(|x| x == *r)) {
            s.edit.selection = r;
            if s.edit.link_timeline_edit && s.edit.timeline_selection == previous {
                s.edit.timeline_selection = r;
            }
        }
    }
    out["grouped"] = json!(grouped);
    Ok(out)
}

/// Whether the edit selection is the clip selection itself: clips that all span the selected
/// range, all among `moving`, on exactly the selected tracks. A trim of them then moves the
/// selection with them; a time selection of its own (another range, or other tracks) stays.
fn selection_is_clips_range(s: &Session, moving: &[ClipId]) -> bool {
    let ed = &s.edit;
    let mut tracks = Vec::new();
    for &x in &ed.selected_clips {
        match s.find_clip(x) {
            Some((t, c)) if moving.contains(&x) && c.range() == ed.selection => {
                if !tracks.contains(&t) {
                    tracks.push(t);
                }
            }
            _ => return false,
        }
    }
    !tracks.is_empty() && tracks.len() == ed.selected_tracks.len() && ed.selected_tracks.iter().all(|t| tracks.contains(t))
}

/// An edit group partner's clip, and whether its start and its end are aligned with the named
/// clip's (for the edges the trim moves).
type Aligned = (ClipId, bool, bool);

/// The `start` and `end` at which a grouped trim of clip `id` leaves every clip it moves aligned
/// with it, found by running the trims on a copy of the session (Shuffle ripples included):
/// where a clip's limits (neighbours, file, or a ripple from another member's trim) stop an edge
/// short, the edge is brought back to that place for all and the run repeated. None when no
/// place works for all of them. Partners that can't be trimmed (edit-locked) don't count.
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
        // Where each start edge goes, on the timeline: the head a start trim takes off (its length
        // change, which is in timeline samples whatever the stretch) from the old start. Shuffle
        // keeps the start and slides the material, so the start alone tells nothing there.
        let mut starts = Vec::new();
        if let Some(at) = start {
            let mut scratch = s.clone();
            let head = |sc: &Session, x: ClipId| before(x).zip(sc.find_clip(x)).map(|(was, (_, now))| old.start + was.length - now.length);
            ops::trim_clip(&mut scratch, id, Some(at), None, sh)?;
            let moved: Vec<ClipId> = partners
                .iter()
                .filter(|&&(x, st, _)| st && ops::trim_clip(&mut scratch, x, Some(at), None, sh).is_some())
                .map(|&(x, ..)| x)
                .collect();
            for x in std::iter::once(id).chain(moved) {
                starts.push(head(&scratch, x)?);
            }
        }
        // Where each end edge goes, after every trim the real edit makes, in its order.
        let mut ends = Vec::new();
        if end.is_some() {
            let mut scratch = s.clone();
            ops::trim_clip(&mut scratch, id, start, end, sh)?;
            let moved: Vec<ClipId> = partners
                .iter()
                .filter(|&&(x, st, en)| ops::trim_clip(&mut scratch, x, start.filter(|_| st), end.filter(|_| en), sh).is_some() && en)
                .map(|&(x, ..)| x)
                .collect();
            for x in std::iter::once(id).chain(moved) {
                ends.push(scratch.find_clip(x)?.1.end());
            }
        }
        let settle = |at: Option<Samples>, got: &[Samples]| match at {
            Some(at) if got.iter().any(|g| *g != got[0]) => Err(Some(got.iter().copied().max_by_key(|g| g.abs_diff(at)).unwrap_or(at))),
            _ => Ok(at),
        };
        match (settle(start, &starts), settle(end, &ends)) {
            (Ok(_), Ok(_)) => return Some((start, end)),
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
    let mut n = 0;
    for t in tracks {
        if crate::io::consolidate(e, "edit.consolidate", t, r)? {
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
        assert_eq!(sequence.notes, vec![note(1, 1, 62), note(7, 1, 65)]);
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

    #[test]
    fn trims_without_neighbours_expand_fully() {
        let (mut e, t, ids) = trim_session(&[(20_000, 10_000, 20_000)]);
        e.execute("edit.trim_to_file_boundaries", &json!({"clips": [ids[0].0]})).unwrap();
        assert_eq!(bounds(&e, t), vec![(0, 60_000, 0)]);
        let (mut e, t, ids) = trim_session(&[(20_000, 10_000, 20_000)]);
        e.execute("edit.trim_to_fill_selection", &json!({"clips": [ids[0].0], "start": 5_000, "end": 45_000})).unwrap();
        assert_eq!(bounds(&e, t), vec![(5_000, 45_000, 5_000)]);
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
}
