//! The MIDI Editor's Fretboard view: a guitar neck in standard tuning, where clicking a string at a
//! fret (or moving to it with the arrows and pressing Enter) writes that note into the clip at the
//! insertion point through `midi.fret_write`, and a keyboard under the neck that lights the same
//! pitch, so a guitarist sees which piano key each fret is.
//!
//! Keyboard model: the neck is one stop in the Tab order, the cell under the cursor; the arrow keys
//! move the cursor across strings and frets (Home and End go to the open string and the last fret
//! shown) and move egui's focus with it, so screen readers and magnifiers follow. Enter or Space
//! writes the note, and what was written is announced through the editor's live region.

use super::announce;
use crate::SoundApp;
use crate::theme::{Tokens, bold, regular};
use egui::{Align2, Id, Key, Modifiers, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use serde_json::json;
use soundcraft_engine::cmd::{STANDARD_TUNING, fret_pitch};
use soundcraft_model::ClipId;

/// The width of the column of open-string names left of the neck.
const LABEL_W: f32 = 44.0;
/// The space between strings, which is also each fret cell's height (a 24-point target).
const STRING_GAP: f32 = 24.0;
/// The highest fret drawn.
pub(super) const SHOWN_FRETS: u8 = 15;
/// The row of fret numbers under the neck.
const FRET_NUMBERS_H: f32 = 16.0;
/// The keyboard under the neck.
const KEYS_H: f32 = 52.0;
/// The space between the parts of the view.
const GAP: f32 = 8.0;
/// The frets marked with an inlay dot; the twelfth gets two.
const INLAYS: [u8; 6] = [3, 5, 7, 9, 12, 15];

/// Where the Fretboard view's cursor is: a string (0 is string 1, the high E) and a fret.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FretCursor {
    pub string: usize,
    pub fret: u8,
}

impl FretCursor {
    /// The cursor after `key`, kept on the neck; `None` for a key that does not move it.
    fn moved(self, key: Key) -> Option<Self> {
        let last_string = STANDARD_TUNING.len() - 1;
        let next = match key {
            Key::ArrowUp => FretCursor { string: self.string.saturating_sub(1), ..self },
            Key::ArrowDown => FretCursor { string: (self.string + 1).min(last_string), ..self },
            Key::ArrowLeft => FretCursor { fret: self.fret.saturating_sub(1), ..self },
            Key::ArrowRight => FretCursor { fret: (self.fret + 1).min(SHOWN_FRETS), ..self },
            Key::Home => FretCursor { fret: 0, ..self },
            Key::End => FretCursor { fret: SHOWN_FRETS, ..self },
            _ => return None,
        };
        Some(next)
    }

    /// The string's number as guitarists count it: 1 is the high E.
    fn string_number(self) -> u8 {
        u8::try_from(self.string + 1).unwrap_or(1)
    }

    fn pitch(self) -> u8 {
        fret_pitch(self.string_number(), self.fret).unwrap_or(0)
    }
}

/// A fret's name, as its tooltip shows and a screen reader reads it: the note, then the string and fret.
fn fret_name(at: FretCursor) -> String {
    let open = STANDARD_TUNING.get(at.string).copied().map(soundcraft_midi::note_name).unwrap_or_default();
    crate::localized_format!(
        "{note} · string {string} ({open}), fret {fret}",
        note = soundcraft_midi::note_name(at.pitch()),
        string = at.string_number(),
        open = open,
        fret = at.fret
    )
}

fn cell_id(ui: &Ui, at: FretCursor) -> Id {
    ui.scope_id().with(("midi_fret", at.string, at.fret))
}

/// The neck's geometry inside `body`.
struct Neck {
    rect: Rect,
    column: f32,
}

impl Neck {
    fn new(body: Rect) -> Self {
        let rect = Rect::from_min_size(
            pos2(body.min.x + LABEL_W, body.min.y + GAP),
            vec2((body.width() - LABEL_W - 2.0 * GAP).max(1.0), STRING_GAP * STRING_COUNT),
        );
        Neck { rect, column: rect.width() / f32::from(SHOWN_FRETS + 1) }
    }

    fn string_y(&self, string: usize) -> f32 {
        self.rect.min.y + (string as f32 + 0.5) * STRING_GAP
    }

    /// The left edge of fret `fret`'s column; column 0, left of the nut, holds the open strings.
    fn column_x(&self, fret: u8) -> f32 {
        self.rect.min.x + f32::from(fret) * self.column
    }

    fn cell(&self, at: FretCursor) -> Rect {
        Rect::from_min_size(pos2(self.column_x(at.fret), self.string_y(at.string) - STRING_GAP / 2.0), vec2(self.column, STRING_GAP))
    }
}

/// The number of strings, as a length.
const STRING_COUNT: f32 = STANDARD_TUNING.len() as f32;

/// Draw the Fretboard view in `body` and write a fret into `cid` when one is clicked or chosen by keyboard.
pub(super) fn show(app: &mut SoundApp, ui: &mut Ui, body: Rect, cid: ClipId) {
    let neck = Neck::new(body);
    keyboard(app, ui);
    draw_neck(ui, &neck);
    let cursor = app.midi.fret;
    let mut hovered = None;
    let mut chosen = None;
    for string in 0..STANDARD_TUNING.len() {
        for fret in 0..=SHOWN_FRETS {
            let at = FretCursor { string, fret };
            // Only the cursor's cell is in the Tab order; the arrows reach the others.
            let sense = if at == cursor { Sense::click() } else { Sense::CLICK };
            let id = cell_id(ui, at);
            let name = fret_name(at);
            let resp = ui.interact(neck.cell(at), id, sense);
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
            if resp.has_focus() {
                // The arrows move the cursor here, not egui's focus between widgets.
                let filter = egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() };
                ui.memory_mut(|m| m.set_focus_lock_filter(id, filter));
            }
            if resp.hovered() {
                hovered = Some(at);
            }
            if resp.on_hover_text(name).clicked() {
                chosen = Some(at);
            }
        }
    }
    draw_markers(ui, &neck, cursor, hovered);
    let shown = hovered.unwrap_or(cursor);
    let keys_top = neck.rect.max.y + FRET_NUMBERS_H + GAP;
    let keys = Rect::from_min_size(pos2(neck.rect.min.x, keys_top), vec2(neck.rect.width(), KEYS_H));
    draw_keyboard(ui, keys, shown.pitch());
    status_line(app, ui, pos2(neck.rect.min.x, keys.max.y + GAP), shown);
    if let Some(at) = chosen {
        app.midi.fret = at;
        ui.memory_mut(|m| m.request_focus(cell_id(ui, at)));
        write(app, cid, at);
    }
}

/// Arrow keys, Home and End on the focused cursor cell move the cursor and the focus with it.
fn keyboard(app: &mut SoundApp, ui: &mut Ui) {
    let cursor = app.midi.fret;
    if !ui.memory(|m| m.has_focus(cell_id(ui, cursor))) {
        return;
    }
    let keys = [Key::ArrowUp, Key::ArrowDown, Key::ArrowLeft, Key::ArrowRight, Key::Home, Key::End];
    let Some(key) = keys.into_iter().find(|k| ui.input_mut(|i| i.consume_key(Modifiers::NONE, *k))) else { return };
    if let Some(next) = cursor.moved(key)
        && next != cursor
    {
        app.midi.fret = next;
        ui.memory_mut(|m| m.request_focus(cell_id(ui, next)));
    }
}

/// Write the note `at` plays into `cid` at the insertion point, and say what happened.
fn write(app: &mut SoundApp, cid: ClipId, at: FretCursor) {
    let words = match app.run("midi.fret_write", json!({"clip": cid.0, "string": at.string_number(), "fret": at.fret})) {
        Ok(_) => crate::localized_format!("Wrote {fret}", fret = fret_name(at)),
        Err(e) => e,
    };
    announce(app, words);
}

/// The board, nut, fret wires, inlays, strings, open-string names and fret numbers.
fn draw_neck(ui: &Ui, neck: &Neck) {
    let t = Tokens::current();
    let p = ui.painter();
    let nut = neck.column_x(1);
    let board = Rect::from_min_max(pos2(nut, neck.rect.min.y), neck.rect.max);
    p.rect(board, 2.0, t.toolbar_group, Stroke::new(1.0, t.border_light), StrokeKind::Inside);
    for fret in 2..=SHOWN_FRETS + 1 {
        let x = neck.column_x(fret);
        p.line_segment([pos2(x, board.min.y), pos2(x, board.max.y)], Stroke::new(1.5, t.ruler_tick));
    }
    p.line_segment([pos2(nut, board.min.y), pos2(nut, board.max.y)], Stroke::new(4.0, t.text));
    let mid = neck.rect.center().y;
    for fret in INLAYS {
        let x = neck.column_x(fret) + neck.column / 2.0;
        let dots: &[f32] = if fret == 12 { &[mid - STRING_GAP, mid + STRING_GAP] } else { &[mid] };
        for y in dots {
            p.circle_filled(pos2(x, *y), 4.0, t.border_light);
        }
    }
    for (string, open) in STANDARD_TUNING.iter().enumerate() {
        let y = neck.string_y(string);
        // Lower strings are drawn thicker, as they are on a guitar.
        let width = 1.0 + string as f32 * 0.3;
        p.line_segment([pos2(neck.rect.min.x, y), pos2(neck.rect.max.x, y)], Stroke::new(width, t.text_dim));
        p.text(pos2(neck.rect.min.x - 8.0, y), Align2::RIGHT_CENTER, soundcraft_midi::note_name(*open), bold(11.0), t.text);
    }
    for fret in 0..=SHOWN_FRETS {
        let x = neck.column_x(fret) + neck.column / 2.0;
        p.text(pos2(x, neck.rect.max.y + FRET_NUMBERS_H / 2.0), Align2::CENTER_CENTER, fret.to_string(), regular(10.0), t.text_dim);
    }
}

/// The cursor as a filled dot with its note, the hovered fret as a ring, and the focus ring.
fn draw_markers(ui: &Ui, neck: &Neck, cursor: FretCursor, hovered: Option<FretCursor>) {
    let t = Tokens::current();
    let p = ui.painter();
    let radius = STRING_GAP / 2.0 - 2.0;
    let centre = |at: FretCursor| pos2(neck.column_x(at.fret) + neck.column / 2.0, neck.string_y(at.string));
    if let Some(at) = hovered.filter(|h| *h != cursor) {
        p.circle(centre(at), radius, t.panel_bg, Stroke::new(1.5, t.text));
        p.text(centre(at), Align2::CENTER_CENTER, soundcraft_midi::note_name(at.pitch()), regular(9.0), t.text);
    }
    p.circle(centre(cursor), radius, t.mode_on, Stroke::new(1.0, t.border));
    p.text(centre(cursor), Align2::CENTER_CENTER, soundcraft_midi::note_name(cursor.pitch()), bold(9.0), t.mode_on_text);
    if ui.memory(|m| m.has_focus(cell_id(ui, cursor))) {
        crate::widgets::focus_ring(p, neck.cell(cursor));
    }
}

/// The pitches the keyboard shows: whole octaves from the C at or below the lowest open string to
/// the B at or above the highest shown fret.
fn keyboard_range() -> (u8, u8) {
    let lowest = STANDARD_TUNING.iter().copied().min().unwrap_or(40);
    let highest = STANDARD_TUNING.iter().copied().max().unwrap_or(64).saturating_add(SHOWN_FRETS).min(127);
    (lowest / 12 * 12, (highest / 12 * 12).saturating_add(11).min(127))
}

fn is_black(pitch: u8) -> bool {
    matches!(pitch % 12, 1 | 3 | 6 | 8 | 10)
}

/// The keyboard under the neck, with `lit` marked and named. Every C is named too, so the octaves
/// can be counted. The strip is published as one label naming the lit key.
fn draw_keyboard(ui: &mut Ui, keys: Rect, lit: u8) {
    let t = Tokens::current();
    let (lo, hi) = keyboard_range();
    let whites = (lo..=hi).filter(|p| !is_black(*p)).count().max(1);
    let w = keys.width() / whites as f32;
    let p = ui.painter();
    let mut x = keys.min.x;
    let mut white_left = Vec::with_capacity(whites);
    for pitch in (lo..=hi).filter(|p| !is_black(*p)) {
        let r = Rect::from_min_size(pos2(x, keys.min.y), vec2(w - 1.0, keys.height()));
        let on = pitch == lit;
        p.rect(r, 2.0, if on { t.mode_on } else { t.name_field }, Stroke::new(1.0, t.border), StrokeKind::Inside);
        if on || pitch % 12 == 0 {
            let colour = if on { t.mode_on_text } else { t.text_dark };
            p.text(pos2(r.center().x, r.max.y - 8.0), Align2::CENTER_CENTER, soundcraft_midi::note_name(pitch), regular(9.0), colour);
        }
        white_left.push((pitch, x));
        x += w;
    }
    for pitch in (lo..=hi).filter(|p| is_black(*p)) {
        // A black key sits on the line between the white keys either side of it.
        let Some((_, left)) = white_left.iter().find(|(white, _)| *white == pitch + 1) else { continue };
        let r = Rect::from_min_size(pos2(left - w * 0.3, keys.min.y), vec2(w * 0.6, keys.height() * 0.6));
        let on = pitch == lit;
        p.rect(r, 2.0, if on { t.mode_on } else { t.text_dark }, Stroke::new(1.0, t.border), StrokeKind::Inside);
        if on {
            // A ring as well as the colour, so the lit black key is not told by colour alone.
            p.rect_stroke(r.shrink(2.0), 1.0, Stroke::new(1.5, t.mode_on_text), StrokeKind::Inside);
        }
    }
    let name = crate::localized_format!("Keyboard: {note}", note = soundcraft_midi::note_name(lit));
    let resp = ui.interact(keys, ui.scope_id().with("midi_fret_keyboard"), Sense::hover());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &name));
}

/// The line under the keyboard: the fret shown, where it writes, and the keys.
fn status_line(app: &SoundApp, ui: &Ui, at: egui::Pos2, shown: FretCursor) {
    let t = Tokens::current();
    let s = app.engine.session();
    let bb = s.tempo.bar_beat_at(s.edit.selection.start, s.sample_rate);
    let words = crate::localized_format!(
        "{fret} · writes at {bar}|{beat}|{tick} · arrows: move · Enter: write",
        fret = fret_name(shown),
        bar = bb.bar,
        beat = bb.beat,
        tick = format!("{:03}", bb.tick)
    );
    ui.painter().text(at, Align2::LEFT_TOP, words, regular(11.0), t.text_dim);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_keyboard_holds_every_pitch_the_neck_shows() {
        let (lo, hi) = keyboard_range();
        for string in 0..STANDARD_TUNING.len() {
            for fret in [0, SHOWN_FRETS] {
                let pitch = FretCursor { string, fret }.pitch();
                assert!((lo..=hi).contains(&pitch), "{pitch} on string {string} is off the keyboard {lo}..={hi}");
            }
        }
        assert_eq!((lo % 12, hi % 12), (0, 11), "whole octaves, from C to B");
    }
}
