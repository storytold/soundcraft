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
            "{clip: id, start?: position, end?: position} — moves the clip's edges like the Trim tool, in the current Edit mode",
            always,
            trim_clip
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

// Capture exact durations before Cut changes the source playlist. A fragment
// needs its own rounded endpoints, not the original clip's full baseline.
fn capture_audio_spans(s: &Session, track: TrackId, start: Samples, clips: &mut [Clip], cb: &mut Clipboard) {
    let Some(t) = s.track(track) else { return };
    let mut originals = t.clips().iter();
    for piece in clips {
        // copy_range and take_range preserve playlist order.
        let Some(old) = originals.find(|c| c.id == piece.id) else { continue };
        let soundcraft_model::ClipContent::Audio { source, offset } = old.content else { continue };
        let Some(mut frames) = super::clip::saved_frames(s, old) else { continue };
        let mut trim = super::clip::trim_origin(s, old);
        let mut original_end = trim.and_then(|_| super::clip::trim_endpoint(s, old.id));
        if piece.length != old.length {
            let from = start.saturating_add(piece.start).saturating_sub(old.start);
            let to = from.saturating_add(piece.length);
            let (base, delta) = trim.unwrap_or((offset, 0));
            let bound = offset.saturating_add(soundcraft_time::to_samples(frames).max(1));
            let at = |x: Samples| base.saturating_add(soundcraft_time::to_samples(delta.saturating_add(x) as f64 / old.stretch)).clamp(offset, bound);
            let left = at(from);
            let right = if to == old.length {
                bound
            } else {
                original_end.filter(|(stop, _)| *stop == delta.saturating_add(to)).map_or_else(|| at(to), |(_, frame)| frame.min(bound))
            };
            if right <= left {
                continue;
            }
            piece.content = soundcraft_model::ClipContent::Audio { source, offset: left };
            frames = (right - left) as f64;
            trim = Some((base, delta.saturating_add(from)));
            original_end = Some((delta.saturating_add(to), right));
        }
        let bpm = s.edit.values.get(&format!("clip.bpm.{}", old.id.0)).copied().filter(|n| n.is_finite() && *n > 0.);
        cb.audio_spans.insert(piece.id, crate::ClipboardSpan { frames, length: piece.length, bpm, trim, original_end });
    }
}

// Install under the new id and the adopted recording's id, never a document-local
// id from the original clipboard. Repeat to Fill may shorten the last copy.
pub(super) fn paste_span(s: &mut Session, cb: &Clipboard, clip: &Clip, id: ClipId) {
    let soundcraft_model::ClipContent::Audio { source, offset } = clip.content else { return };
    let Some(saved) = cb.audio_spans.get(&clip.id) else { return };
    let mut frames = saved.frames;
    let mut trim = saved.trim;
    let mut original_end = saved.original_end;
    if clip.length != saved.length {
        let (base, delta) = trim.unwrap_or((offset, 0));
        let end = delta.saturating_add(clip.length);
        let n = original_end
            .filter(|(stop, _)| *stop == end)
            .map_or_else(|| base.saturating_add(soundcraft_time::to_samples(end as f64 / clip.stretch)), |(_, frame)| frame)
            .saturating_sub(offset);
        if n <= 0 {
            return;
        }
        frames = n.min(soundcraft_time::to_samples(frames).max(1)) as f64;
        trim = Some((base, delta));
        original_end = Some((end, offset.saturating_add(frames as i64)));
    }
    s.edit.values.insert(format!("clip.len0.{}", id.0), frames);
    if let Some(bpm) = saved.bpm {
        s.edit.values.insert(format!("clip.bpm.{}", id.0), bpm);
    }
    if let Some((base, delta)) = trim {
        for (k, x) in [
            ("source", source.0 as f64),
            ("offset", offset as f64),
            ("length", clip.length as f64),
            ("rate", clip.stretch),
            ("base", base as f64),
            ("delta", delta as f64),
        ] {
            s.edit.values.insert(format!("wave_trim.{}.{k}", id.0), x);
        }
        if let Some((end, frame)) = original_end {
            s.edit.values.insert(format!("wave_trim.{}.end", id.0), end as f64);
            s.edit.values.insert(format!("wave_trim.{}.frame", id.0), frame as f64);
        }
    }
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
        let mut clips = if cut { ops::take_range(s, *t, range) } else { ops::copy_range(s, *t, range) };
        capture_audio_spans(s, *t, range.start, &mut clips, &mut cb);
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
    let snapshot = e.session_arc();
    super::waveform::carry_clipboard(e, &snapshot);
    // Copy replaces only the clipboard. Removing project media needs undo.
    if cut {
        super::waveform::collect_private(e);
        super::waveform::remember_cut_media(e);
    }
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
pub(super) fn clipboard_for_paste(e: &mut Engine, lanes: usize) -> Result<Clipboard> {
    prepare_paste(e, lanes, None)
}

pub(super) fn paste_subset(e: &Engine, lanes: usize, limit: Option<i64>) -> Clipboard {
    let mut cb = e.clipboard.clone();
    cb.tracks.truncate(lanes);
    if let Some(end) = limit {
        for row in &mut cb.tracks {
            row.retain(|c| c.start < end);
        }
    }
    let used: std::collections::BTreeSet<_> = cb.tracks.iter().flatten().filter_map(|clip| clip.source()).collect();
    cb.retained_audio.retain(|source, _| used.contains(source));
    cb
}

fn prepare_paste(e: &mut Engine, lanes: usize, limit: Option<i64>) -> Result<Clipboard> {
    let mut cb = paste_subset(e, lanes, limit);
    super::waveform::adopt_clipboard(e, &mut cb)?;
    if cb.tracks.iter().flatten().any(|c| c.auto_name.is_some()) {
        // Remap only the pasted subset. Keep the original clipboard intact for a wider paste.
        let used: std::collections::BTreeSet<_> = cb.tracks.iter().flatten().filter_map(|c| c.auto_name).collect();
        cb.auto_names.retain(|key, _| used.contains(key));
        let mut names = e.clipboard.clone();
        names.auto_names.retain(|key, _| used.contains(key));
        names.adopt_auto_names(e.session_mut());
        for (row, original) in cb.tracks.iter_mut().zip(&names.tracks) {
            for (clip, reference) in row.iter_mut().zip(original.iter().filter(|c| limit.is_none_or(|end| c.start < end))) {
                clip.auto_name = reference.auto_name;
            }
        }
        cb.auto_names = names.auto_names.clone();
        // Preserve schemes needed by unpasted lanes, including numeric key collisions.
        if used.len() == e.clipboard.auto_names.len() {
            e.clipboard = names;
        }
    }
    Ok(cb)
}

/// Pastes the clipboard at an explicit position or at the current edit insertion point.
fn paste(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, "edit.paste", p)?;
    let given = position_param(e, "edit.paste", p, "at")?;
    for (i, t) in tracks.iter().enumerate() {
        if e.clipboard.tracks.get(i % e.clipboard.tracks.len().max(1)).is_some_and(|row| !row.is_empty())
            && e.session().track(*t).and_then(|tr| tr.playlist()).is_none()
        {
            return Err(bad("edit.paste", "Choose a track with an active playlist"));
        }
    }
    let cb = clipboard_for_paste(e, tracks.len())?;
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
        let ids = ops::paste(s, *t, at, clips, cb.length, sh).map_err(|why| bad("edit.paste", why))?;
        pasted += ids.len();
        for (clip, id) in clips.iter().zip(ids) {
            paste_span(s, &cb, clip, id);
        }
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
    if pasted != 0 || (replace.is_some() && !cb.tracks.is_empty()) {
        super::waveform::collect_private(e);
    }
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
    for (i, t) in tracks.iter().enumerate() {
        if e.clipboard
            .tracks
            .get(i % e.clipboard.tracks.len().max(1))
            .is_some_and(|row| row.iter().any(|c| c.start < range.end.saturating_sub(range.start)))
            && e.session().track(*t).and_then(|tr| tr.playlist()).is_none()
        {
            return Err(bad("edit.paste_repeat_to_fill", "Choose a track with an active playlist"));
        }
    }
    let cb = prepare_paste(e, tracks.len(), Some(range.end.saturating_sub(range.start)))?;
    let s = e.session_mut();
    let mut at = range.start;
    let mut n = 0;
    while at < range.end && n < 10_000 {
        for (i, t) in tracks.iter().enumerate() {
            if let Some(clips) = cb.tracks.get(i % cb.tracks.len().max(1)) {
                let trimmed: Vec<_> = clips
                    .iter()
                    .filter(|c| c.start < range.end.saturating_sub(at))
                    .map(|c| {
                        let mut c = c.clone();
                        if c.end() > range.end.saturating_sub(at) {
                            c.trim_end_to(range.end - at);
                        }
                        c
                    })
                    .collect();
                let ids = ops::paste(s, *t, at, &trimmed, (range.end - at).min(len), false).map_err(|why| bad("edit.paste_repeat_to_fill", why))?;
                for (clip, id) in trimmed.iter().zip(ids) {
                    paste_span(s, &cb, clip, id);
                }
            }
        }
        at = at.saturating_add(len);
        n += 1;
    }
    super::waveform::collect_private(e);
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
        select_clip_ids(s, &mut ed, c);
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
    let mut r = range_param(e, "edit.heal", p)?;
    if r.is_empty() {
        r = soundcraft_time::Range::new(r.start.saturating_sub(1), r.start.saturating_add(1));
    }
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
            let exact = c.source_offset() == 0 && c.start == file_start && c.end() == file_end && frames > 0;
            let key = format!("clip.len0.{}", id.0);
            if exact && (c.stretch != 1. || s.edit.values.contains_key(&key)) {
                // Restoring both file boundaries recovers the true source duration,
                // even if the stretched timeline rounded up by half a frame.
                s.edit.values.insert(key, frames as f64);
                for name in ["source", "offset", "length", "rate", "base", "delta"] {
                    s.edit.values.remove(&format!("wave_trim.{}.{name}", id.0));
                }
            }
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
        let mut clips = ops::copy_range(s, *t, r);
        let mut cb = Clipboard::default();
        capture_audio_spans(s, *t, r.start, &mut clips, &mut cb);
        let mut fresh = Vec::new();
        for mut c in clips {
            let id = s.new_clip_id();
            paste_span(s, &cb, &c, id);
            c.id = id;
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
    let original = s.find_clip(id).map(|(_, c)| c.clone());
    // A Shuffle trim restores timeline start before applying the right handle.
    // Ask for the bounded start alone to recover its actual displacement.
    let moved = if sh && start.is_some() && end.is_some() && original.as_ref().is_some_and(|c| c.stretch != 1. && c.is_audio()) {
        ops::trimmed_clip(s, id, start, None, true).map(|piece| piece.length)
    } else {
        None
    };
    let c = ops::trim_clip(s, id, start, end, sh).ok_or_else(|| bad("edit.trim_clip", "no such clip, or it is edit-locked"))?;
    if let Some(old) = original
        && old.stretch != 1.
        && (c.start != old.start || c.length != old.length || moved.is_some_and(|n| n != old.length))
        && let soundcraft_model::ClipContent::Audio { source, offset } = old.content
        && let Ok(total) = super::clip::source_frames(s, &old)
    {
        let origin = super::clip::trim_origin(s, &old);
        let (base, prior) = origin.unwrap_or((offset, 0));
        let shift = if sh && start.is_some() { old.length.saturating_sub(moved.unwrap_or(c.length)) } else { c.start.saturating_sub(old.start) };
        let delta = prior.saturating_add(shift);
        let raw = base.saturating_add(soundcraft_time::to_samples(delta as f64 / old.stretch));
        let previous_end = offset.saturating_add(total);
        let left = raw.max(0).min(previous_end.saturating_sub(1));
        let old_stop = prior.saturating_add(old.length);
        let stop = delta.saturating_add(c.length);
        let (mut original_stop, original_frame) = origin.and_then(|_| super::clip::trim_endpoint(s, id)).unwrap_or((old_stop, previous_end));
        let right = if stop == old_stop {
            previous_end
        } else if stop == original_stop {
            original_frame
        } else {
            base.saturating_add(soundcraft_time::to_samples(stop as f64 / old.stretch))
        }
        .min(s.source(source).map_or(i64::MAX, |src| i64::try_from(src.frames).unwrap_or(i64::MAX)));
        let (base, delta) = if raw == left {
            (base, delta)
        } else {
            original_stop = original_stop.saturating_sub(delta);
            (left, 0)
        };
        let n = right.saturating_sub(left).max(1);
        if let Some(clip) = s.find_clip_mut(id) {
            clip.content = soundcraft_model::ClipContent::Audio { source, offset: left };
        }
        s.edit.values.insert(format!("clip.len0.{}", id.0), n as f64);
        for (k, x) in [
            ("source", source.0 as f64),
            ("offset", left as f64),
            ("length", c.length as f64),
            ("rate", c.stretch),
            ("base", base as f64),
            ("delta", delta as f64),
            ("end", original_stop as f64),
            ("frame", original_frame as f64),
        ] {
            s.edit.values.insert(format!("wave_trim.{}.{k}", id.0), x);
        }
    }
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
}
