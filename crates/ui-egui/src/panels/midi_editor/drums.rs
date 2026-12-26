//! The drum grid: the roll with one row per drum of the track, each with its name, mute, solo, velocity and grid. The pencil
//! adds a hit in an empty place and takes one away; a drag paints them.

use super::{ROW_BLACK, ROW_WHITE, Roll, audition, clip_edges, say_error};
use crate::SoundApp;
use crate::localization::text;
use crate::theme::{Tokens, bold, regular};
use egui::{Align2, Color32, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use serde_json::json;
use soundcraft_engine::cmd::{Drum, midi_drum_rows};
use soundcraft_midi::Note;
use soundcraft_model::{ClipContent, ClipId, Session, TrackId};
use soundcraft_time::TICKS_PER_QUARTER;
use std::collections::BTreeSet;

/// The width of the column of names.
pub(super) const NAMES_W: f32 = 178.0;
const LEAST_ROW: f32 = 20.0;
/// The space before the first line, in points.
pub(super) const PAD: f32 = 12.0;

/// The rows from the top down, and where each pitch is.
pub(super) struct Rows {
    drums: Vec<Drum>,
    place: [Option<u8>; 128],
}

impl Rows {
    pub(super) fn of(app: &SoundApp, s: &Session, track: TrackId, notes: &[Note]) -> Self {
        // What other clips of the track shown with this one play has a row too.
        let mut used = notes.to_vec();
        for id in &s.edit.selected_clips {
            if app.ui.midi_window
                && let Some((t, c)) = s.find_clip(*id)
                && t == track
                && let ClipContent::Midi { sequence } = &c.content
            {
                used.extend_from_slice(&sequence.notes);
            }
        }
        let drums = midi_drum_rows(s, track, &used);
        let mut place = [None; 128];
        for (i, d) in drums.iter().enumerate() {
            if let Some(slot) = place.get_mut(usize::from(d.pitch)) {
                *slot = u8::try_from(i).ok();
            }
        }
        Self { drums, place }
    }

    pub(super) fn len(&self) -> usize {
        self.drums.len()
    }

    pub(super) fn has(&self, pitch: u8) -> bool {
        self.place.get(usize::from(pitch)).copied().flatten().is_some()
    }

    /// The row of a pitch; one without a row is far below the last.
    pub(super) fn row_of(&self, pitch: i32) -> i32 {
        let place = usize::try_from(pitch).ok().and_then(|p| self.place.get(p).copied().flatten());
        place.map_or(10_000, i32::from)
    }

    /// The pitch of a row, that of the first or last one past them.
    pub(super) fn pitch_in(&self, row: i32) -> i32 {
        let last = self.drums.len().saturating_sub(1);
        self.drums.get(usize::try_from(row).unwrap_or(0).min(last)).map_or(60, |d| i32::from(d.pitch))
    }

    fn get(&self, pitch: i32) -> Option<&Drum> {
        usize::try_from(self.row_of(pitch)).ok().and_then(|i| self.drums.get(i))
    }

    pub(super) fn draw_rows(&self, painter: &egui::Painter, g: &Roll<'_>) {
        for (i, d) in self.drums.iter().enumerate() {
            let y = g.y_of(i32::from(d.pitch));
            let row = Rect::from_min_size(pos2(g.roll.min.x, y), vec2(g.roll.width(), g.row_h));
            if !row.intersects(g.roll) {
                continue;
            }
            painter.rect_filled(row, 0.0, if i % 2 == 0 { ROW_WHITE } else { ROW_BLACK });
            painter.line_segment([row.left_bottom(), row.right_bottom()], Stroke::new(1.0, Color32::from_gray(52)));
            // A grid of its own shows as ticks along the row.
            if d.grid > 0 && d.grid as f32 * g.px_per_tick > 5.0 {
                let first = (g.tick_at(g.roll.min.x).max(0.0) as i64 / d.grid) * d.grid;
                let last = (g.tick_at(g.roll.max.x) as i64).min(g.len_ticks);
                for i in 0..=(last - first).max(0) / d.grid {
                    let x = g.x_of(first + i * d.grid);
                    painter.line_segment([pos2(x, row.center().y - 3.0), pos2(x, row.center().y + 3.0)], Stroke::new(1.5, Color32::from_gray(110)));
                }
            }
        }
    }
}

pub(super) fn row_height(app: &SoundApp, rows: Option<&Rows>) -> f32 {
    let h = app.midi.zoom.row_height();
    if rows.is_some() { h.max(LEAST_ROW) } else { h }
}

/// What a drum is called: its own name, or that of General MIDI in the interface's language, or its note.
pub(super) fn name_of(d: &Drum) -> String {
    d.name
        .clone()
        .or_else(|| soundcraft_midi::gm_drum_name(d.pitch).map(|n| text(n).to_string()))
        .unwrap_or_else(|| soundcraft_midi::note_name(d.pitch))
}

fn set(app: &mut SoundApp, track: TrackId, pitch: u8, mut p: serde_json::Value) {
    p["track"] = json!(track.0);
    p["pitch"] = json!(pitch);
    let done = app.run("midi.drum_row", p);
    say_error(app, done);
}

/// The names at the left: a press plays the drum, a double click renames it, and M and S mute and solo it.
pub(super) fn names(app: &mut SoundApp, ui: &mut Ui, g: &Roll<'_>, rows: &Rows, track: TrackId) {
    let t = Tokens::current();
    let clip = g.keys.intersect(ui.clip_rect());
    ui.painter().rect_filled(g.keys, 0.0, t.panel_bg2);
    let soloed = rows.drums.iter().any(|d| d.solo);
    for d in &rows.drums {
        let r = Rect::from_min_size(pos2(g.keys.min.x, g.y_of(i32::from(d.pitch))), vec2(g.keys.width() - 2.0, g.row_h - 1.0));
        if !r.intersects(clip) || !clip.is_positive() {
            continue;
        }
        let name = name_of(d);
        let mut row =
            ui.new_child(egui::UiBuilder::new().id_salt(("midi-drum", d.pitch)).max_rect(r).layout(egui::Layout::right_to_left(egui::Align::Center)));
        row.set_clip_rect(clip);
        row.spacing_mut().item_spacing.x = 2.0;
        for (what, letter, on, lit, label) in [
            ("solo", "S", d.solo, t.solo, crate::localized_format!("Solo {drum}", drum = name)),
            ("mute", "M", d.mute, t.mute, crate::localized_format!("Mute {drum}", drum = name)),
        ] {
            let (b, resp) = row.allocate_exact_size(vec2(17.0, (g.row_h - 5.0).min(17.0)), Sense::click());
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, &label));
            let fill = if on {
                lit
            } else if resp.hovered() {
                t.button_hi
            } else {
                t.button
            };
            row.painter().rect(b, 3.0, fill, Stroke::new(1.0, t.button_border), StrokeKind::Inside);
            let ink = if on { crate::mix_window::ink_on(lit) } else { t.text };
            row.painter().text(b.center(), Align2::CENTER_CENTER, letter, bold(10.0), ink);
            if resp.has_focus() {
                crate::widgets::focus_ring(row.painter(), b);
            }
            if resp.on_hover_text(&label).clicked() {
                set(app, track, d.pitch, json!({what: !on}));
            }
        }
        let left = Rect::from_min_max(r.min, pos2(r.max.x - 42.0, r.max.y));
        if app.midi.rename.as_ref().is_some_and(|(p, _)| *p == d.pitch) {
            rename(app, &mut row, left, track, d.pitch);
            continue;
        }
        let resp = row.interact(left, row.scope_id().with("name"), Sense::click_and_drag());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
        let silent = d.mute || (soloed && !d.solo);
        let held = resp.is_pointer_button_down_on();
        if held || resp.hovered() {
            row.painter().rect_filled(left, 3.0, t.accent.gamma_multiply(if held { 0.5 } else { 0.2 }));
        }
        let ink = if silent { t.text_dim.gamma_multiply(0.7) } else { t.text };
        let painter = row.painter().with_clip_rect(left.intersect(clip));
        painter.text(pos2(left.min.x + 6.0, left.center().y), Align2::LEFT_CENTER, &name, regular(11.0), ink);
        if held {
            audition::hold(app, track, d.pitch);
        }
        if resp.double_clicked() {
            app.midi.rename = Some((d.pitch, name.clone()));
        }
        let tip = format!("{name} ({})\n{}", soundcraft_midi::note_name(d.pitch), text("Double-click: rename · right-click: velocity, grid"));
        let resp = resp.on_hover_text(tip);
        crate::widgets::context_menu(&resp, true, |ui| menu(app, ui, track, d, g.sequence.notes.iter().any(|n| n.pitch == d.pitch)));
    }
}

fn rename(app: &mut SoundApp, ui: &mut Ui, at: Rect, track: TrackId, pitch: u8) {
    let Some((_, mut typed)) = app.midi.rename.take() else { return };
    let field = ui.put(at, egui::TextEdit::singleline(&mut typed).font(regular(11.0)).id(egui::Id::unique("midi-drum-rename")));
    field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, text("Drum Name")));
    let escape = ui.input(|i| i.key_pressed(egui::Key::Escape));
    if field.lost_focus() {
        if !escape {
            // The General MIDI name typed again is no name of its own.
            let gm = soundcraft_midi::gm_drum_name(pitch).is_some_and(|n| text(n) == typed.trim());
            set(app, track, pitch, json!({"name": if gm { "" } else { typed.trim() }}));
        }
        return;
    }
    if !field.has_focus() {
        field.request_focus();
    }
    app.midi.rename = Some((pitch, typed));
}

fn menu(app: &mut SoundApp, ui: &mut Ui, track: TrackId, d: &Drum, used: bool) {
    ui.label(egui::RichText::new(format!("{} ({})", name_of(d), soundcraft_midi::note_name(d.pitch))).strong());
    if ui.button(text("Rename…")).clicked() {
        app.midi.rename = Some((d.pitch, name_of(d)));
        ui.close();
    }
    ui.horizontal(|ui| {
        let label = ui.label(text("Velocity of new hits")).id;
        let mut v = d.velocity;
        let resp = ui.add(egui::DragValue::new(&mut v).range(1..=127)).labelled_by(label);
        if resp.changed() {
            let p = json!({"track": track.0, "pitch": d.pitch, "velocity": v});
            if let Err(e) = app.engine.execute_merged("midi.drum_row", &p, "midi-drum-velocity") {
                app.show_command_error("midi.drum_row", &e);
            }
        }
    });
    ui.menu_button(text("Its own grid"), |ui| {
        let q = TICKS_PER_QUARTER;
        for (ticks, name) in
            [(0, "The Editor's Grid"), (q, "1/4"), (q / 2, "1/8"), (q / 3, "1/8 Triplet"), (q / 4, "1/16"), (q / 6, "1/16 Triplet"), (q / 8, "1/32")]
        {
            if crate::widgets::radio(ui, d.grid == ticks, text(name)).clicked() {
                set(app, track, d.pitch, json!({"grid": ticks}));
                ui.close();
            }
        }
    });
    ui.separator();
    if ui.add_enabled(!used, egui::Button::new(text("Hide This Drum"))).on_disabled_hover_text(text("It has hits in this clip")).clicked() {
        set(app, track, d.pitch, json!({"shown": false}));
        ui.close();
    }
    ui.menu_button(text("Add a Drum"), |ui| add_menu(app, ui, track));
}

fn add_menu(app: &mut SoundApp, ui: &mut Ui, track: TrackId) {
    egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
        let shown: BTreeSet<u8> = midi_drum_rows(app.engine.session(), track, &[]).iter().map(|d| d.pitch).collect();
        for pitch in (24..=87u8).filter(|p| !shown.contains(p)) {
            let name = soundcraft_midi::gm_drum_name(pitch).map(text);
            let label = name.map_or_else(|| soundcraft_midi::note_name(pitch), |n| format!("{n} ({})", soundcraft_midi::note_name(pitch)));
            if ui.button(label).clicked() {
                set(app, track, pitch, json!({"shown": true}));
                ui.close();
            }
        }
    });
}

/// The settings column's part.
pub(super) fn settings(app: &mut SoundApp, ui: &mut Ui, cid: ClipId) {
    let Some((track, _)) = app.engine.session().find_clip(cid) else { return };
    ui.label(egui::RichText::new(text("Pencil: a click adds or removes a hit, a drag paints. Double-click a name to change it.")).small());
    ui.menu_button(text("Add a Drum"), |ui| add_menu(app, ui, track));
}

/// Hits being painted along a row.
#[derive(Debug, Clone)]
pub struct Paint {
    pitch: u8,
    starts: BTreeSet<i64>,
    grid: i64,
}

/// The pencil on the drum grid. True when it used the pointer; a drag that began on a hit moves it as usual.
pub(super) fn paint(app: &mut SoundApp, ui: &Ui, g: &Roll<'_>, rows: &Rows, cid: ClipId, resp: &egui::Response) -> bool {
    let line = |x: f32, grid: i64| ((g.tick_at(x) / grid as f32).round() as i64 * grid).max(0);
    let grid_at = |pitch: i32| rows.get(pitch).map_or(0, |d| d.grid).max(0);
    let own = |pitch: i32| if grid_at(pitch) > 0 { grid_at(pitch) } else { g.grid_ticks.max(1) };
    if resp.drag_started()
        && let Some(p) = ui.input(|i| i.pointer.press_origin()).filter(|p| g.hit(*p).is_none())
    {
        let pitch = g.pitch_at(p.y);
        let grid = own(pitch);
        app.midi.paint = Some(Paint { pitch: pitch.clamp(0, 127) as u8, starts: BTreeSet::from([line(p.x, grid)]), grid });
    }
    if crate::framework::escape_pressed(ui.ctx()) || !(resp.dragged() || resp.drag_stopped()) {
        app.midi.paint = None;
    }
    if let Some(at) = resp.interact_pointer_pos()
        && let Some(paint) = &mut app.midi.paint
    {
        // Every line between the last one and the pointer, so a quick stroke has no holes.
        let to = line(at.x, paint.grid);
        let near = paint.starts.iter().copied().min_by_key(|t| (t - to).abs()).unwrap_or(to);
        let (a, b) = (near.min(to), near.max(to));
        paint.starts.extend((0..=(b - a) / paint.grid.max(1)).map(|i| a + i * paint.grid).take(4096));
        let ink = Tokens::current().accent;
        for start in &paint.starts {
            g.draw_note(&ui.painter().with_clip_rect(g.roll), g.note_rect(*start, 1, i32::from(paint.pitch)), ink, Color32::BLACK);
        }
    }
    if resp.drag_stopped()
        && let Some(paint) = app.midi.paint.take()
    {
        add(app, g, rows, cid, paint.pitch, paint.starts.into_iter().collect(), paint.grid);
        return true;
    }
    if app.midi.paint.is_some() {
        return true;
    }
    let Some(p) = resp.interact_pointer_pos().filter(|_| resp.clicked()) else { return false };
    if let Some((i, _)) = g.hit(p) {
        let gone = app.run_note_edit("midi.note_delete", json!({"clip": cid.0, "indices": [i]}));
        say_error(app, gone);
        app.midi.selected.clear();
    } else {
        let pitch = g.pitch_at(p.y);
        let grid = own(pitch);
        add(app, g, rows, cid, pitch.clamp(0, 127) as u8, vec![line(p.x, grid)], grid);
        if let Some((track, _)) = app.engine.session().find_clip(cid) {
            audition::tap(app, track, pitch.clamp(0, 127) as u8, rows.get(pitch).map_or(100, |d| d.velocity));
        }
    }
    true
}

fn add(app: &mut SoundApp, g: &Roll<'_>, rows: &Rows, cid: ClipId, pitch: u8, starts: Vec<i64>, grid: i64) {
    if let Some(last) = starts.last().copied() {
        clip_edges::reach(app, cid, g.len_ticks, last, last.saturating_add(grid));
    }
    let velocity = rows.get(i32::from(pitch)).map_or(100, |d| d.velocity);
    let done = app.run("midi.hits_add", json!({"clip": cid.0, "pitch": pitch, "starts": starts, "length_ticks": grid, "velocity": velocity}));
    say_error(app, done);
    app.midi.selected.clear();
}
