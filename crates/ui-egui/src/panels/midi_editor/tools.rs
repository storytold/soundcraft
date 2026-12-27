//! The roll's cutting, joining and velocity tools.

use super::{Roll, clip_notes, note_actions, say_error};
use crate::SoundApp;
use crate::theme::{Tokens, bold};
use egui::{Align2, Color32, CursorIcon, Rect, Stroke, StrokeKind, Ui, pos2, vec2};
use serde_json::json;
use soundcraft_engine::cmd::MidiEditorTool;
use soundcraft_model::ClipId;

/// A Velocity drag: the notes it changes, with the velocities they had, and where it began.
#[derive(Debug, Clone)]
pub struct VelocityPull {
    notes: Vec<(usize, u8)>,
    from: f32,
}

/// Points the pointer moves for one step of velocity.
const POINTS_PER_STEP: f32 = 1.5;

/// The pointer on the roll with one of these tools. `false`: the tool is another one.
pub(super) fn pointer(app: &mut SoundApp, ui: &Ui, g: &Roll<'_>, cid: ClipId, tool: MidiEditorTool, resp: &egui::Response) -> bool {
    match tool {
        MidiEditorTool::Split => split(app, ui, g, cid, resp),
        MidiEditorTool::Join => join(app, ui, g, cid, resp),
        MidiEditorTool::Mute => mute(app, ui, g, cid, resp),
        MidiEditorTool::Velocity => velocity(app, ui, g, cid, resp),
        MidiEditorTool::Chord => super::chords::pointer(app, ui, g, cid, resp),
        _ => return false,
    }
    true
}

/// The selected notes when `i` is one of them, else `i` alone.
fn with_selection(app: &SoundApp, i: usize) -> Vec<usize> {
    if app.midi.selected.contains(&i) { app.midi.selected.clone() } else { vec![i] }
}

fn split(app: &mut SoundApp, ui: &Ui, g: &Roll<'_>, cid: ClipId, resp: &egui::Response) {
    let hover = resp.hover_pos().and_then(|p| g.hit(p).map(|(i, _)| (p, i)));
    if let Some((p, i)) = hover
        && let Some(n) = g.sequence.notes.get(i)
    {
        let x = g.x_of(note_actions::split_tick(g, p));
        let row = g.note_rect(n.start, n.length, i32::from(n.pitch)).expand2(vec2(0.0, 3.0));
        ui.painter().line_segment([pos2(x, row.min.y), pos2(x, row.max.y)], Stroke::new(2.0, Tokens::current().rec));
        ui.set_cursor_icon(CursorIcon::Crosshair);
    }
    let Some((i, p)) = resp.interact_pointer_pos().filter(|_| resp.clicked()).and_then(|p| g.hit(p).map(|(i, _)| (i, p))) else { return };
    let at = note_actions::split_tick(g, p);
    let cut = app.run("midi.notes_split", json!({"clip": cid.0, "indices": with_selection(app, i), "at_ticks": at}));
    say_error(app, cut);
}

/// The note `i` is joined with: the next one of its pitch and channel.
fn next_of(notes: &[soundcraft_midi::Note], i: usize) -> Option<usize> {
    let n = notes.get(i)?;
    let after = |(j, m): &(usize, &soundcraft_midi::Note)| *j != i && (m.pitch, m.channel) == (n.pitch, n.channel) && (m.start, *j) > (n.start, i);
    notes.iter().enumerate().filter(after).min_by_key(|(j, m)| (m.start, *j)).map(|(j, _)| j)
}

fn mute(app: &mut SoundApp, ui: &Ui, g: &Roll<'_>, cid: ClipId, resp: &egui::Response) {
    if resp.hover_pos().is_some_and(|p| g.hit(p).is_some()) {
        ui.set_cursor_icon(CursorIcon::PointingHand);
    }
    let Some((i, _)) = resp.interact_pointer_pos().filter(|_| resp.clicked()).and_then(|p| g.hit(p)) else { return };
    let on = with_selection(app, i);
    // The note clicked says which way all of them go.
    let muted = g.sequence.notes.get(i).is_some_and(|n| !soundcraft_midi::is_muted(n));
    let done = app.run("midi.notes_mute", json!({"clip": cid.0, "indices": on, "muted": muted}));
    say_error(app, done);
}

fn join(app: &mut SoundApp, ui: &Ui, g: &Roll<'_>, cid: ClipId, resp: &egui::Response) {
    let notes = &g.sequence.notes;
    if let Some((i, _)) = resp.hover_pos().and_then(|p| g.hit(p))
        && let (Some(a), Some(b)) = (notes.get(i), next_of(notes, i).and_then(|j| notes.get(j)))
    {
        let reach = b.start.saturating_add(b.length).saturating_sub(a.start).max(a.length);
        let r = g.note_rect(a.start, reach, i32::from(a.pitch)).intersect(g.roll);
        ui.painter().rect_stroke(r, 2.0, Stroke::new(1.5, Tokens::current().accent), StrokeKind::Outside);
        ui.set_cursor_icon(CursorIcon::PointingHand);
    }
    let Some((i, _)) = resp.interact_pointer_pos().filter(|_| resp.clicked()).and_then(|p| g.hit(p)) else { return };
    let (Some(a), Some(j)) = (notes.get(i), next_of(notes, i)) else {
        app.ui.say(crate::localization::text("There is no later note of this pitch to join").to_string());
        return;
    };
    let Some(b) = notes.get(j) else { return };
    // Two notes apart: the first one goes on to the second, in the same undo step.
    const STEP: &str = "midi-join-tool";
    app.engine.end_merge();
    let touch = b.start.saturating_sub(a.start);
    let grown = if touch > a.length {
        app.engine.execute_merged("midi.notes_set", &json!({"clip": cid.0, "indices": [i], "length_ticks": touch}), STEP).map(drop)
    } else {
        Ok(())
    };
    let joined = grown.and_then(|()| app.engine.execute_merged("midi.notes_join", &json!({"clip": cid.0, "indices": [i, j]}), STEP).map(drop));
    app.engine.end_merge();
    app.midi.selected.clear();
    if let Err(e) = joined {
        app.show_command_error("midi.notes_join", &e);
    }
}

fn velocity(app: &mut SoundApp, ui: &Ui, g: &Roll<'_>, cid: ClipId, resp: &egui::Response) {
    if resp.hover_pos().is_some_and(|p| g.hit(p).is_some()) || app.midi.pull.is_some() {
        ui.set_cursor_icon(CursorIcon::ResizeVertical);
    }
    if resp.drag_started()
        && let Some(p) = ui.input(|i| i.pointer.press_origin()).or_else(|| resp.interact_pointer_pos())
        && let Some((i, _)) = g.hit(p)
    {
        // The note under the pointer first: its number is the one shown.
        let mut on = with_selection(app, i);
        on.retain(|j| *j != i);
        on.insert(0, i);
        let notes = on.into_iter().filter_map(|j| g.sequence.notes.get(j).map(|n| (j, n.velocity))).collect();
        app.midi.pull = Some(VelocityPull { notes, from: p.y });
    }
    let held = resp.dragged() || resp.drag_stopped();
    let same = |pull: &VelocityPull| pull.notes.iter().all(|(i, v)| g.sequence.notes.get(*i).is_some_and(|n| n.velocity == *v));
    if !held || crate::framework::escape_pressed(ui.ctx()) || app.midi.pull.as_ref().is_some_and(|p| !same(p)) {
        app.midi.pull = None;
    }
    let (Some(pull), Some(at)) = (app.midi.pull.clone(), resp.interact_pointer_pos().or_else(|| ui.input(|i| i.pointer.latest_pos()))) else {
        if resp.clicked() {
            app.midi.selected = resp.interact_pointer_pos().and_then(|p| g.hit(p)).map(|(i, _)| vec![i]).unwrap_or_default();
        }
        return;
    };
    let by = ((pull.from - at.y) / POINTS_PER_STEP).round() as i32;
    let values: Vec<i32> = pull.notes.iter().map(|(_, v)| (i32::from(*v) + by).clamp(1, 127)).collect();
    let painter = ui.painter().with_clip_rect(g.roll);
    for ((i, _), v) in pull.notes.iter().zip(&values) {
        let Some(n) = g.sequence.notes.get(*i) else { continue };
        let r = g.note_rect(n.start, n.length, i32::from(n.pitch)).shrink2(vec2(1.0, 2.0));
        painter.rect_filled(r, 1.0, Color32::from_black_alpha(150));
        painter.rect_filled(Rect::from_min_size(r.min, vec2(r.width() * *v as f32 / 127.0, r.height())), 1.0, Tokens::current().accent);
    }
    if let Some(v) = values.first() {
        let tag = Rect::from_center_size(at + vec2(22.0, -14.0), vec2(30.0, 16.0));
        ui.painter().rect_filled(tag, 3.0, Color32::from_black_alpha(220));
        ui.painter().text(tag.center(), Align2::CENTER_CENTER, v.to_string(), bold(11.0), Color32::WHITE);
    }
    if resp.drag_stopped() {
        app.midi.pull = None;
        if by != 0 {
            let on: Vec<usize> = pull.notes.iter().map(|(i, _)| *i).collect();
            let set = app.run_note_edit("midi.notes_velocity", json!({"clip": cid.0, "indices": on, "values": values}));
            if let Ok(reply) = &set {
                app.midi.follow_moves(reply);
            }
            say_error(app, set);
            debug_assert!(clip_notes(app.engine.session(), cid).is_some());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_joins_the_next_of_its_pitch_and_channel() {
        let note = |pitch, start, channel| soundcraft_midi::Note { pitch, velocity: 90, release_velocity: 64, channel, start, length: 100 };
        let notes = [note(60, 0, 0), note(62, 50, 0), note(60, 200, 1), note(60, 300, 0), note(60, 600, 0)];
        assert_eq!(next_of(&notes, 0), Some(3));
        assert_eq!(next_of(&notes, 4), None);
    }
}
