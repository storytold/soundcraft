//! The session's time selection inside the piano roll, and editing the notes in it.
//!
//! There is one range for both windows: the one set here shows in the Edit window and the other way
//! round, so Loop Playback loops it with no code of its own.

use super::Roll;
use crate::SoundApp;
use egui::{Rect, Stroke, pos2};
use serde_json::json;
use soundcraft_model::ClipId;

/// Width of the ticks that turn the two range lines into brackets.
const BRACKET: f32 = 5.0;

/// The time selection as note ticks of the edited clip, cut to the clip. None when there is no
/// selection or it lies outside the clip.
pub(super) fn ticks(app: &SoundApp, g: &Roll<'_>, cid: ClipId) -> Option<(i64, i64)> {
    let s = app.engine.session();
    let sel = s.edit.selection;
    let (_, clip) = s.find_clip(cid)?;
    let base = s.tempo.samples_to_ticks(clip.start, s.sample_rate);
    let tick = |at| (s.tempo.samples_to_ticks(at, s.sample_rate) - base).clamp(0, g.len_ticks);
    let (a, b) = (tick(sel.start), tick(sel.end));
    (a < b).then_some((a, b))
}

/// Shade the range and bracket its two ends, so it does not rest on colour alone.
pub(super) fn draw(app: &SoundApp, painter: &egui::Painter, g: &Roll<'_>, cid: ClipId) {
    let Some((a, b)) = ticks(app, g, cid) else { return };
    let color = crate::theme::Tokens::current().text;
    let (left, right, top, bottom) = (g.x_of(a), g.x_of(b), g.roll.min.y, g.roll.max.y);
    painter.rect_filled(Rect::from_min_max(pos2(left, top), pos2(right, bottom)), 0.0, color.gamma_multiply(0.07));
    let stroke = Stroke::new(1.0, color.gamma_multiply(0.6));
    for (x, inward) in [(left, BRACKET), (right, -BRACKET)] {
        painter.line_segment([pos2(x, top), pos2(x, bottom)], stroke);
        painter.line_segment([pos2(x, top + 0.5), pos2(x + inward, top + 0.5)], stroke);
        painter.line_segment([pos2(x, bottom - 0.5), pos2(x + inward, bottom - 0.5)], stroke);
    }
}

#[derive(Clone, Copy)]
pub(super) enum RangeAction {
    /// Set one end of the range to this tick.
    Start(i64),
    End(i64),
    SelectNotes,
    Copy,
    Cut,
    Delete,
    CloseGap,
    InsertSpace,
    TrimClip,
    /// One grid step more clip at that end: the grips' drag, for the keyboard.
    ExtendStart,
    ExtendEnd,
}

pub(super) fn run(app: &mut SoundApp, g: &Roll<'_>, cid: ClipId, action: RangeAction) {
    let range = ticks(app, g, cid);
    let clip = cid.0;
    match (action, range) {
        // With no range yet, or one wholly on the other side of the new end, the other end is the clip's own.
        (RangeAction::Start(at), range) => select(app, cid, at, range.filter(|r| r.1 > at).map_or(g.len_ticks, |r| r.1)),
        (RangeAction::End(at), range) => select(app, cid, range.filter(|r| r.0 < at).map_or(0, |r| r.0), at),
        (RangeAction::SelectNotes, Some((a, b))) => {
            let inside = |n: &soundcraft_midi::Note| n.start < b && n.start.saturating_add(n.length) > a;
            app.midi.selected = g.sequence.notes.iter().enumerate().filter(|(_, n)| inside(n)).map(|(i, _)| i).collect();
        }
        (RangeAction::Delete | RangeAction::CloseGap, Some((a, b))) => {
            let shift = matches!(action, RangeAction::CloseGap);
            let _ = app.run("midi.range_delete", json!({"clip": clip, "start_ticks": a, "end_ticks": b, "shift": shift}));
            app.midi.selected.clear();
        }
        (RangeAction::InsertSpace, Some((a, b))) => {
            if let Ok(reply) = app.run("midi.range_insert", json!({"clip": clip, "at_ticks": a, "length_ticks": b - a})) {
                super::note_actions::say_past_end(app, &reply);
            }
            app.midi.selected.clear();
        }
        (RangeAction::Copy | RangeAction::Cut, Some((a, b))) => {
            let cut = matches!(action, RangeAction::Cut);
            let id = if cut { "midi.range_cut" } else { "midi.range_copy" };
            if app.run(id, json!({"clip": clip, "start_ticks": a, "end_ticks": b})).is_ok() && cut {
                app.midi.selected.clear();
            }
        }
        (RangeAction::TrimClip, Some((a, b))) => {
            // This clip only: trimming to the selection would also cut its neighbours.
            let s = app.engine.session();
            if let Some((_, c)) = s.find_clip(cid) {
                let base = s.tempo.samples_to_ticks(c.start, s.sample_rate);
                let sample = |tick: i64| s.tempo.tick_to_samples(base.saturating_add(tick), s.sample_rate).clamp(c.start, c.end());
                let (start, end) = (sample(a), sample(b));
                if start < end && app.run("edit.trim_clip", json!({"clip": clip, "start": start, "end": end})).is_ok() {
                    app.midi.selected.clear();
                }
            }
        }
        (RangeAction::ExtendStart, _) => super::clip_edges::trim(app, cid, true, -g.grid_ticks.max(1)),
        (RangeAction::ExtendEnd, _) => super::clip_edges::trim(app, cid, false, g.len_ticks.saturating_add(g.grid_ticks.max(1))),
        (_, None) => {}
    }
}

/// Make ticks `a..b` of the clip the session's time selection, on the clip's track. An `a` at or
/// past `b` leaves an insertion point at `a`.
pub(super) fn select(app: &mut SoundApp, cid: ClipId, a: i64, b: i64) {
    let s = app.engine.session();
    let Some((track, clip)) = s.find_clip(cid) else { return };
    let base = s.tempo.samples_to_ticks(clip.start, s.sample_rate);
    let sample = |tick: i64| s.tempo.tick_to_samples(base.saturating_add(tick), s.sample_rate).clamp(clip.start, clip.end());
    // A range that began at the clip's end would belong to the clip after it, and the editor would move there.
    let (start, end) = (sample(a).min(clip.end().saturating_sub(1)), sample(b));
    // The track stays selected, so the editor keeps showing this clip.
    // `exact`: an edit group would add tracks, and the editor could move to one of their clips.
    let params = json!({"tracks": [track.0], "start": start, "end": end.max(start), "exact": true});
    // Several clips stay open together: a range alone would leave this one.
    let open = s.edit.selected_clips.iter().map(|c| c.0).collect::<Vec<_>>();
    let _ = app.run("edit.select", params);
    if app.ui.midi_window && open.len() > 1 {
        app.engine.session_mut().edit.selected_clips = open.into_iter().map(ClipId).collect();
    }
}
