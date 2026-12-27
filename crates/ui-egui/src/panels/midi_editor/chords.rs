//! Chords in the editor's own window: the row that names the ones the clip holds, and the Chord tool, which adds one with a
//! click.

use super::{Roll, audition, clip_edges, say_error};
use crate::SoundApp;
use crate::localization::text;
use crate::theme::{Tokens, bold, regular};
use egui::{Align2, Color32, CursorIcon, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use serde_json::json;
use soundcraft_engine::cmd::{MidiEditorTool, midi_editor_held_key, midi_editor_key};
use soundcraft_midi::Note;
use soundcraft_midi::harmony::{BarSpan, CHORD_TYPES, Key, SCALES, chord_of, chords_in, voicing};
use soundcraft_model::ClipId;
use soundcraft_time::{TICKS_PER_QUARTER, TempoMap};

pub(super) const ROW_H: f32 = 19.0;
/// The most bars looked at.
const MOST_BARS: usize = 4000;

/// The chord the tool adds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Pick {
    /// So many notes of the key's own chord on the pitch clicked.
    InKey(usize),
    /// One of [`CHORD_TYPES`].
    Type(usize),
}

#[derive(Debug, Clone, Copy)]
pub struct ChordSettings {
    pub(super) pick: Pick,
    pub(super) inversion: usize,
    pub(super) open: bool,
    /// Its length in quarter notes; 0 is a grid step.
    pub(super) quarters: i64,
}

impl Default for ChordSettings {
    fn default() -> Self {
        Self { pick: Pick::InKey(3), inversion: 0, open: false, quarters: 4 }
    }
}

/// The chords of the clip, and what they were worked out from.
#[derive(Debug, Clone, Default)]
pub struct Found {
    of: Option<u64>,
    chords: Vec<(i64, i64, String)>,
}

fn fingerprint(notes: &[Note], len: i64, base: i64, tempo: &TempoMap) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::hash::DefaultHasher::new();
    (len, base, tempo.bar_beat_at_tick(base).bar, tempo.meter_at_tick(base).ticks_per_bar()).hash(&mut h);
    tempo.bar_beat_at_tick(base.saturating_add(len)).bar.hash(&mut h);
    for n in notes {
        (n.start, n.length, n.pitch).hash(&mut h);
    }
    h.finish()
}

/// Works the chords out again when the notes, the clip or the bars are others.
fn look(app: &mut SoundApp, g: &Roll<'_>, tempo: &TempoMap, base: i64) {
    let print = fingerprint(&g.sequence.notes, g.len_ticks, base, tempo);
    if app.midi.chords.of == Some(print) {
        return;
    }
    let mut bars = Vec::new();
    let mut bar = tempo.bar_beat_at_tick(base).bar;
    while bars.len() < MOST_BARS {
        let (start, end) = (tempo.bar_start_tick(bar), tempo.bar_start_tick(bar.saturating_add(1)));
        if start >= base.saturating_add(g.len_ticks) || end <= start {
            break;
        }
        bars.push(BarSpan { start: start - base, end: end - base, beat: tempo.meter_at_tick(start).ticks_per_beat() });
        bar = bar.saturating_add(1);
    }
    let mut notes: Vec<Note> = g.sequence.notes.iter().filter(|n| n.start < g.len_ticks && !soundcraft_midi::is_muted(n)).copied().collect();
    notes.sort_by_key(|n| n.start);
    let chords = chords_in(&notes, &bars);
    app.midi.chords = Found { of: Some(print), chords };
}

/// The row of names under the bars. A click on one selects its notes.
pub(super) fn row(app: &mut SoundApp, ui: &mut Ui, g: &Roll<'_>, (cid, r): (ClipId, Rect), (tempo, base): (&TempoMap, i64), left: f32) {
    let t = Tokens::current();
    look(app, g, tempo, base);
    let resp = ui.interact(r, ui.scope_id().with(("midi-chords", cid.0)), Sense::click());
    let painter = ui.painter().with_clip_rect(r.intersect(ui.clip_rect()));
    painter.rect_filled(r, 0.0, t.panel_bg);
    ui.painter().text(pos2(left + 4.0, r.center().y), Align2::LEFT_CENTER, text("Chords"), regular(9.5), t.text_dim);
    let mut picked = None;
    let mut names = Vec::new();
    for (a, b, name) in &app.midi.chords.chords {
        let at = Rect::from_min_max(pos2(g.x_of((*a).max(0)), r.min.y + 1.0), pos2(g.x_of((*b).min(g.len_ticks)) - 1.0, r.max.y - 1.0));
        if at.max.x < r.min.x || at.min.x > r.max.x {
            continue;
        }
        let over = resp.hover_pos().is_some_and(|p| at.contains(p));
        painter.rect_filled(at, 3.0, t.accent.gamma_multiply(if over { 0.45 } else { 0.22 }));
        let seen = at.intersect(r);
        painter.with_clip_rect(seen).text(pos2(seen.min.x + 5.0, r.center().y), Align2::LEFT_CENTER, name, bold(11.0), t.text);
        names.push(name.clone());
        if resp.clicked() && resp.interact_pointer_pos().is_some_and(|p| at.contains(p)) {
            picked = Some((*a, *b));
        }
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{}: {}", text("Chords"), names.join(", "))));
    if let Some((a, b)) = picked {
        let inside = |n: &Note| n.start < b && n.end() > a && (n.end().min(b) - n.start.max(a)).saturating_mul(2) >= n.length.min(b - a);
        app.midi.selected = g.sequence.notes.iter().enumerate().filter(|(_, n)| inside(n)).map(|(i, _)| i).collect();
    }
}

/// The key the chords are built in: the one chosen, else C major.
fn key_of(app: &SoundApp) -> Key {
    let [major, ..] = SCALES;
    midi_editor_key(app.engine.session()).unwrap_or(Key { root: 0, scale: major })
}

/// The pitches the tool adds on `pitch`.
fn pitches(app: &SoundApp, pitch: u8) -> Vec<u8> {
    let set = app.midi.settings.chord;
    let (root, steps) = match set.pick {
        Pick::InKey(notes) => {
            let key = key_of(app);
            (key.snap(pitch, 0), key.stack(pitch, notes))
        }
        Pick::Type(i) => {
            let root = midi_editor_held_key(app.engine.session()).map_or(pitch, |k| k.snap(pitch, 0));
            (root, CHORD_TYPES.get(i).map_or_else(Vec::new, |c| c.steps.to_vec()))
        }
    };
    voicing(root, &steps, set.inversion, set.open)
}

pub(super) fn pointer(app: &mut SoundApp, ui: &Ui, g: &Roll<'_>, cid: ClipId, resp: &egui::Response) {
    let grid = g.grid_ticks.max(1);
    let length = if app.midi.settings.chord.quarters == 0 { grid } else { app.midi.settings.chord.quarters * TICKS_PER_QUARTER };
    let aim = |p: egui::Pos2| (g.pitch_at(p.y).clamp(0, 127) as u8, (g.tick_at(p.x).max(0.0) as i64 / grid) * grid);
    if let Some(p) = resp.hover_pos().filter(|p| g.hit(*p).is_none()) {
        // The chord a click would add.
        let (pitch, start) = aim(p);
        let notes = pitches(app, pitch);
        let ink = Tokens::current().accent;
        for n in &notes {
            let r = g.note_rect(start, length, i32::from(*n)).shrink2(vec2(0.0, 1.0));
            ui.painter().with_clip_rect(g.roll).rect(r, 2.0, ink.gamma_multiply(0.35), Stroke::new(1.0, ink), StrokeKind::Inside);
        }
        if let Some(name) = chord_of(notes) {
            let galley = ui.painter().layout_no_wrap(name, bold(12.0), Color32::WHITE);
            let tag = Rect::from_min_size(p + vec2(14.0, -26.0), galley.size() + vec2(10.0, 4.0));
            ui.painter().rect_filled(tag, 3.0, Color32::from_black_alpha(220));
            ui.painter().galley(tag.min + vec2(5.0, 2.0), galley, Color32::WHITE);
        }
        ui.set_cursor_icon(CursorIcon::Crosshair);
    }
    let Some(p) = resp.interact_pointer_pos().filter(|_| resp.clicked()) else { return };
    if let Some(n) = g.hit(p).and_then(|(i, _)| g.sequence.notes.get(i)) {
        // On a note: the notes struck with it.
        app.midi.selected = g.sequence.notes.iter().enumerate().filter(|(_, m)| m.start == n.start).map(|(i, _)| i).collect();
        return;
    }
    let (pitch, start) = aim(p);
    let notes = pitches(app, pitch);
    if notes.is_empty() {
        return;
    }
    clip_edges::reach(app, cid, g.len_ticks, start, start.saturating_add(length));
    let added = app.run("midi.chord_add", json!({"clip": cid.0, "pitches": notes, "start_ticks": start, "length_ticks": length, "velocity": 100}));
    if let Ok(reply) = &added {
        app.midi.selected = serde_json::from_value(reply["indices"].clone()).unwrap_or_default();
        if let Some((track, _)) = app.engine.session().find_clip(cid) {
            audition::tap_chord(app, track, &notes, 100);
        }
    }
    say_error(app, added);
}

/// What the selected notes are called together.
pub(super) fn selected_name(app: &SoundApp, cid: ClipId) -> Option<String> {
    let notes = super::clip_notes(app.engine.session(), cid)?;
    chord_of(app.midi.selected.iter().filter_map(|&i| notes.get(i)).map(|n| n.pitch))
}

/// Of each chord among the selected notes, the lowest note goes an octave up, or the highest one down.
fn invert(app: &mut SoundApp, cid: ClipId, up: bool) {
    let Some(notes) = super::clip_notes(app.engine.session(), cid) else { return };
    let mut on: Vec<(i64, u8, usize)> = app.midi.selected.iter().filter_map(|&i| notes.get(i).map(|n| (n.start, n.pitch, i))).collect();
    on.sort_unstable();
    // Notes struck within a thirty-second belong together.
    let near = TICKS_PER_QUARTER / 8;
    let ends: Vec<usize> = on
        .chunk_by(|a, b| b.0 - a.0 < near)
        .filter(|c| c.len() > 1)
        .filter_map(|c| if up { c.iter().min_by_key(|n| n.1) } else { c.iter().max_by_key(|n| n.1) })
        .map(|n| n.2)
        .collect();
    if ends.is_empty() {
        return;
    }
    let done = app.run("midi.notes_move", json!({"clip": cid.0, "indices": ends, "semitones": if up { 12 } else { -12 }}));
    say_error(app, done);
}

/// The settings column's part.
pub(super) fn settings(app: &mut SoundApp, ui: &mut Ui, cid: ClipId) {
    let using = MidiEditorTool::current(app.engine.session()) == MidiEditorTool::Chord;
    if ui.selectable_label(using, text("Chord Tool")).on_hover_text(text("Chord: click to add the chord chosen at the left")).clicked() {
        let done = app.run("midi.editor_tool", json!({"tool": if using { "select" } else { "chord" }}));
        say_error(app, done);
    }
    let name = |pick: Pick| match pick {
        Pick::InKey(3) => text("Triad in the Key").to_string(),
        Pick::InKey(_) => text("Seventh in the Key").to_string(),
        Pick::Type(i) => CHORD_TYPES.get(i).map_or_else(String::new, |c| format!("C{}", c.suffix)),
    };
    let chord = &mut app.midi.settings.chord;
    let combo = egui::ComboBox::from_id_salt("midi_chord_type").width(168.0).selected_text(name(chord.pick)).show_ui(ui, |ui| {
        for pick in [Pick::InKey(3), Pick::InKey(4)].into_iter().chain((0..CHORD_TYPES.len()).map(Pick::Type)) {
            ui.selectable_value(&mut chord.pick, pick, name(pick));
        }
    });
    combo.response.accessible_name(text("Chord"));
    let length = |q: i64| {
        text(match q {
            0 => "Grid Step",
            1 => "Quarter Note",
            2 => "Half Note",
            _ => "Whole Note",
        })
    };
    let combo = egui::ComboBox::from_id_salt("midi_chord_length").width(168.0).selected_text(length(chord.quarters)).show_ui(ui, |ui| {
        for q in [0, 1, 2, 4] {
            ui.selectable_value(&mut chord.quarters, q, length(q));
        }
    });
    combo.response.accessible_name(text("Length"));
    ui.horizontal(|ui| {
        ui.label(text("Inversion"));
        for i in 0..4 {
            ui.selectable_value(&mut chord.inversion, i, i.to_string());
        }
    });
    ui.checkbox(&mut chord.open, text("Open Voicing"));
    if let Some(name) = selected_name(app, cid) {
        ui.label(crate::localized_format!("Selected: {chord}", chord = name));
    }
    ui.add_enabled_ui(app.midi.selected.len() > 1, |ui| {
        ui.horizontal(|ui| {
            for (label, name, up) in [("↑", "Invert the selected chords upwards", true), ("↓", "Invert the selected chords downwards", false)] {
                let resp = ui.button(format!("{} {label}", text("Invert Chord"))).on_hover_text(text(name));
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, text(name)));
                if resp.clicked() {
                    invert(app, cid, up);
                }
            }
        });
    });
}
