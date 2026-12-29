//! The MIDI Editor's Fretboard view: a guitar neck in standard tuning, where clicking a string at a
//! fret (or moving to it with the arrows and pressing Enter) writes that note into the clip at the
//! insertion point through `midi.fret_write`, and a keyboard under the neck that lights the same
//! pitch, so a guitarist sees which piano key each fret is. The notes already in the clip are
//! marked on the neck and on the keyboard.
//!
//! Notes are named the way guitarists name them, in scientific pitch (middle C is C4), here and in
//! `midi.fret_write`'s reply; the piano roll keeps the app's own naming (middle C is C3).
//!
//! Keyboard model: the neck is one stop in the Tab order, the cell under the cursor; the arrow keys
//! move the cursor across strings and frets (Home and End go to the open string and the last fret)
//! and move egui's focus with it, so screen readers and magnifiers follow, and the neck scrolls the
//! focused fret into view when the panel is too narrow for all of it. Enter writes the
//! note, and what was written is announced through the editor's live region. Space stays Play/Stop,
//! and Undo and Redo work, as from a step of the Step Sequencer (see [`has_keyboard`]).
//!
//! Frets sound on the track's instrument ([`super::audition`]): a fret pressed with the pointer
//! sounds while the button is down on it, and one written from the keyboard sounds for a moment.

use super::{announce, audition};
use crate::SoundApp;
use crate::theme::{Tokens, bold, regular};
use egui::{Align2, Id, Key, Modifiers, Painter, PointerButton, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use serde_json::json;
use soundcraft_engine::cmd::{MAX_FRET, MidiEditorTool, MidiEditorView, STANDARD_TUNING, fret_pitch, scientific_note_name};
use soundcraft_midi::Note;
use soundcraft_model::{ClipId, TrackId};
use std::collections::BTreeMap;

/// The width of the column of open-string names left of the neck.
const LABEL_W: f32 = 44.0;
/// The space between strings, which is also each fret cell's height (a 24-point target).
const STRING_GAP: f32 = 24.0;
/// The highest fret drawn: every fret `midi.fret_write` takes.
const SHOWN_FRETS: u8 = MAX_FRET;
/// The narrowest a fret gets (the highest one) before the neck scrolls instead.
const MIN_FRET_W: f32 = 28.0;
/// The open strings' column, left of the nut, as a share of the first fret's width.
const OPEN_SHARE: f32 = 0.8;
/// The row of fret numbers under the neck.
const FRET_NUMBERS_H: f32 = 16.0;
/// Room under the neck for the scroll bar.
const SCROLL_BAR_H: f32 = 10.0;
/// The keyboard under the neck.
const KEYS_H: f32 = 52.0;
/// The space between the parts of the view.
const GAP: f32 = 8.0;
/// The status line's height.
const STATUS_H: f32 = 14.0;
/// The neck's view: the strings, the fret numbers under them and the neck's scroll bar.
const NECK_VIEW_H: f32 = STRING_GAP * STRING_COUNT + FRET_NUMBERS_H + SCROLL_BAR_H;
/// Everything under the toolbar: the neck, the keyboard and the status line, with gaps between.
const BODY_H: f32 = GAP + NECK_VIEW_H + GAP + KEYS_H + GAP + STATUS_H + GAP;
/// The frets marked with an inlay dot; the twelfth and twenty-fourth get two.
const INLAYS: [u8; 9] = [3, 5, 7, 9, 12, 15, 17, 19, 21];
const DOUBLE_INLAYS: [u8; 2] = [12, 24];

/// Where the Fretboard view's cursor is: a string (0 is string 1, the high E) and a fret.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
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

/// Where a note of `pitch` shows on the neck: on `string` when the note was written there (and it
/// can play it), otherwise at the lowest fret that plays it. `None` when no fret plays it.
fn position_of(pitch: u8, string: Option<usize>) -> Option<FretCursor> {
    let on = |string: usize| {
        let open = *STANDARD_TUNING.get(string)?;
        let fret = pitch.checked_sub(open).filter(|f| *f <= SHOWN_FRETS)?;
        Some(FretCursor { string, fret })
    };
    string.and_then(on).or_else(|| (0..STANDARD_TUNING.len()).filter_map(on).min_by_key(|at| at.fret))
}

/// How a written note shows: near the insertion point (sounding there, or started within the bar
/// before it) or elsewhere in the clip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Written {
    Elsewhere,
    Near,
}

/// Whether `n` is near the insertion point `at` (in the clip's ticks), given a bar of `bar` ticks
/// there.
fn near(n: &Note, at: i64, bar: i64) -> bool {
    let end = n.start.saturating_add(n.length);
    (n.start <= at && at < end) || (n.start < at && n.start >= at.saturating_sub(bar))
}

/// The clip's notes as the neck and keyboard show them: each fret with a written note, and each
/// pitch, with whether any of their notes is near the insertion point.
struct Marks {
    frets: BTreeMap<FretCursor, Written>,
    pitches: BTreeMap<u8, Written>,
}

fn marks(notes: &[Note], (at, bar): (i64, i64), clip: ClipId, fingering: &super::Fingerings) -> Marks {
    let mut m = Marks { frets: BTreeMap::new(), pitches: BTreeMap::new() };
    for (n, key) in notes.iter().zip(super::Fingerings::keys(clip, notes)) {
        let w = if near(n, at, bar) { Written::Near } else { Written::Elsewhere };
        let e = m.pitches.entry(n.pitch).or_insert(w);
        *e = (*e).max(w);
        if let Some(pos) = position_of(n.pitch, fingering.get(&key)) {
            let e = m.frets.entry(pos).or_insert(w);
            *e = (*e).max(w);
        }
    }
    m
}

/// A fret's name, as its tooltip shows and a screen reader reads it: the note, then the string and
/// fret, and whether a note is written there.
fn fret_name(at: FretCursor, written: Option<Written>) -> String {
    let open = STANDARD_TUNING.get(at.string).copied().map(scientific_note_name).unwrap_or_default();
    let name = crate::localized_format!(
        "{note} · string {string} ({open}), fret {fret}",
        note = scientific_note_name(at.pitch()),
        string = at.string_number(),
        open = open,
        fret = at.fret
    );
    match written {
        None => name,
        Some(Written::Elsewhere) => crate::localized_format!("{fret}, written", fret = name),
        Some(Written::Near) => crate::localized_format!("{fret}, written near the insertion point", fret = name),
    }
}

fn cell_id(base: Id, at: FretCursor) -> Id {
    base.with((at.string, at.fret))
}

/// The neck's geometry. Frets narrow towards the body as on a guitar, more gently, so the highest
/// stays a usable target; when even that doesn't fit, the neck is wider than the panel and scrolls.
struct Neck {
    /// The whole neck, open column included, in the scrolled content's coordinates.
    rect: Rect,
    /// The left edge of each column: `edges[0]` is the open strings', `edges[f]` the fret wire
    /// before fret `f`, and the last one the neck's end.
    edges: Vec<f32>,
}

/// Fret `fret`'s width as a share of the first fret's.
fn fret_share(fret: u8) -> f32 {
    2f32.powf(-f32::from(fret.saturating_sub(1)) / 24.0)
}

impl Neck {
    /// The width the neck wants to fill `available` points, at least wide enough for its highest
    /// fret to keep [`MIN_FRET_W`].
    fn width_for(available: f32) -> f32 {
        let shares = OPEN_SHARE + (1..=SHOWN_FRETS).map(fret_share).sum::<f32>();
        available.max(MIN_FRET_W / fret_share(SHOWN_FRETS) * shares)
    }

    fn new(min: Pos2, width: f32) -> Self {
        let shares = OPEN_SHARE + (1..=SHOWN_FRETS).map(fret_share).sum::<f32>();
        let first = width / shares;
        let mut edges = Vec::with_capacity(usize::from(SHOWN_FRETS) + 2);
        let mut x = min.x;
        edges.push(x);
        x += first * OPEN_SHARE;
        for fret in 1..=SHOWN_FRETS {
            edges.push(x);
            x += first * fret_share(fret);
        }
        edges.push(x);
        Neck { rect: Rect::from_min_size(min, vec2(width, STRING_GAP * STRING_COUNT)), edges }
    }

    fn string_y(&self, string: usize) -> f32 {
        self.rect.min.y + (string as f32 + 0.5) * STRING_GAP
    }

    fn column(&self, fret: u8) -> (f32, f32) {
        let i = usize::from(fret);
        (self.edges.get(i).copied().unwrap_or(self.rect.min.x), self.edges.get(i + 1).copied().unwrap_or(self.rect.max.x))
    }

    fn cell(&self, at: FretCursor) -> Rect {
        let (l, r) = self.column(at.fret);
        Rect::from_min_max(pos2(l, self.string_y(at.string) - STRING_GAP / 2.0), pos2(r, self.string_y(at.string) + STRING_GAP / 2.0))
    }

    fn centre(&self, at: FretCursor) -> Pos2 {
        self.cell(at).center()
    }
}

/// The number of strings, as a length.
const STRING_COUNT: f32 = STANDARD_TUNING.len() as f32;

/// Where the id of the cursor's fret is kept: the one fret that can have the keyboard.
fn cursor_cell_key() -> Id {
    Id::unique("midi_fretboard_cursor_cell")
}

/// Whether a fret has the keyboard, which leaves Space, Undo and Redo to the shortcuts.
pub(crate) fn has_keyboard(ctx: &egui::Context) -> bool {
    let cell = ctx.data(|d| d.get_temp::<Id>(cursor_cell_key()));
    cell.is_some() && ctx.memory(|m| m.focused()) == cell
}

/// Draw the Fretboard view in `body` and write a fret into `cid` when one is clicked or chosen by keyboard.
pub(super) fn show(app: &mut SoundApp, ui: &mut Ui, body: Rect, (track, cid): (TrackId, ClipId), notes: &[Note], at: i64) {
    let base = ui.scope_id().with("midi_fretboard");
    keyboard(app, ui, base);
    // "Near" reaches back a bar of the meter at the insertion point.
    let bar = {
        let s = app.engine.session();
        s.tempo.meter_at_tick(s.tempo.samples_to_ticks(s.edit.selection.start, s.sample_rate)).ticks_per_bar()
    };
    let marks = marks(notes, (at, bar), cid, &app.midi.fingering);
    // A short editor scrolls the body up and down, so the keyboard and status line stay reachable;
    // the neck scrolls sideways inside it.
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(body));
    let (pressed, chosen) = egui::ScrollArea::vertical()
        .id_salt(base.with("body"))
        .auto_shrink([false, false])
        .show(&mut child, |ui| {
            let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), BODY_H), Sense::hover());
            let (pressed, chosen, bottom) = draw_body(app, ui, area, base, &marks);
            // A status line wrapped onto more lines in a narrow editor makes the body taller. It names the fret under
            // the pointer, so the body keeps the most room it has needed at this width: one that shrank with a shorter
            // name would undo the scroll that moved the pointer there.
            let extra_id = base.with("status_extra");
            let stored = ui.data(|d| d.get_temp::<(f32, f32)>(extra_id));
            let kept = stored.filter(|(width, _)| *width == area.width()).map_or(0.0, |(_, extra)| extra);
            let extra = (bottom + GAP - area.max.y).max(kept);
            // Also stored when the width changed and no room is needed, so that a width left earlier does not
            // bring its old room back when the editor returns to it.
            if extra > kept || stored.is_some_and(|(width, _)| width != area.width()) {
                ui.data_mut(|d| d.insert_temp(extra_id, (area.width(), extra)));
            }
            if extra > 0.0 {
                ui.allocate_space(vec2(area.width(), extra));
            }
            (pressed, chosen)
        })
        .inner;
    if let Some(at) = pressed {
        audition::hold(app, track, at.pitch());
    }
    if let Some((at, by_keyboard)) = chosen {
        app.midi.fret = at;
        ui.memory_mut(|m| m.request_focus(cell_id(base, at)));
        choose(app, (track, cid), at, by_keyboard);
    }
    // Kept now, so the next frame's shortcuts already see a clicked fret as the neck's.
    let cell = cell_id(base, app.midi.fret);
    ui.data_mut(|d| d.insert_temp(cursor_cell_key(), cell));
}

/// Sound the fret chosen with a click or, `by_keyboard`, with Enter, and write it.
fn choose(app: &mut SoundApp, (track, cid): (TrackId, ClipId), at: FretCursor, by_keyboard: bool) {
    // A pointer heard the fret while it held it, unless it pressed and let go in one frame; Enter
    // hears it now.
    if by_keyboard {
        audition::tap(app, track, at.pitch(), 100);
    } else {
        audition::clicked(app, track, at.pitch());
    }
    if MidiEditorTool::current(app.engine.session()).works_in(MidiEditorView::Fretboard) {
        write(app, cid, at);
    } else {
        // Erase, chosen in the piano roll: the neck has no note to erase, and writes nothing.
        announce(app, crate::localization::text("The Erase tool does nothing on the neck: choose Select or Draw to write a fret").to_string());
    }
}

/// Draw the neck, the keyboard and the status line in `body`. Returns the fret the pointer holds
/// down, if any, the fret chosen, with whether the keyboard chose it, and the status line's
/// bottom edge.
fn draw_body(app: &SoundApp, ui: &mut Ui, body: Rect, base: Id, marks: &Marks) -> (Option<FretCursor>, Option<(FretCursor, bool)>, f32) {
    let t = Tokens::current();
    let cursor = app.midi.fret;
    let view = Rect::from_min_size(pos2(body.min.x + LABEL_W, body.min.y + GAP), vec2((body.width() - LABEL_W - 2.0 * GAP).max(1.0), NECK_VIEW_H));
    // The open strings' names stay put while the neck scrolls.
    for (string, open) in STANDARD_TUNING.iter().enumerate() {
        let y = view.min.y + (string as f32 + 0.5) * STRING_GAP;
        ui.painter().text(pos2(view.min.x - 8.0, y), Align2::RIGHT_CENTER, scientific_note_name(*open), bold(11.0), t.text);
    }
    let mut hovered = None;
    let mut chosen = None;
    let mut pressed = None;
    let mut focused_cell = None;
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(view).layout(egui::Layout::left_to_right(egui::Align::Min)));
    egui::ScrollArea::horizontal().id_salt(base.with("scroll")).auto_shrink([false, true]).show(&mut child, |ui| {
        let width = Neck::width_for(view.width());
        let (content, _) = ui.allocate_exact_size(vec2(width, STRING_GAP * STRING_COUNT + FRET_NUMBERS_H), Sense::hover());
        let neck = Neck::new(content.min, width);
        draw_neck(ui.painter(), &neck);
        for (pos, written) in &marks.frets {
            draw_written(ui.painter(), &neck, *pos, *written);
        }
        for string in 0..STANDARD_TUNING.len() {
            for fret in 0..=SHOWN_FRETS {
                let at = FretCursor { string, fret };
                // Only the cursor's cell is in the Tab order; the arrows reach the others.
                let sense = if at == cursor { Sense::click() } else { Sense::CLICK };
                let id = cell_id(base, at);
                let name = fret_name(at, marks.frets.get(&at).copied());
                let resp = ui.interact(neck.cell(at), id, sense);
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
                if resp.has_focus() {
                    // The arrows move the cursor here, not egui's focus between widgets.
                    let filter = egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() };
                    ui.memory_mut(|m| m.set_focus_lock_filter(id, filter));
                }
                if resp.gained_focus() {
                    resp.scroll_to_me(None);
                    focused_cell = Some(resp.rect);
                }
                if resp.hovered() {
                    hovered = Some(at);
                }
                // The pointer holds the fret while the button is down on it and it is still over it.
                if resp.is_pointer_button_down_on() && resp.contains_pointer() {
                    pressed = Some(at);
                }
                let resp = resp.on_hover_text(name);
                if resp.clicked() {
                    chosen = Some((at, !resp.clicked_by(PointerButton::Primary)));
                }
            }
        }
        draw_pointer_marks(ui, &neck, cursor, hovered, ui.memory(|m| m.has_focus(cell_id(base, cursor))));
    });
    if let Some(cell) = focused_cell {
        // The neck's sideways area takes the whole request but keeps only its sideways part,
        // so ask again out here for the body to scroll the focused fret into view up and down.
        ui.scroll_to_rect(cell, None);
    }
    let shown = hovered.unwrap_or(cursor);
    let keys = Rect::from_min_size(pos2(view.min.x, view.max.y + GAP), vec2(view.width(), KEYS_H));
    draw_keyboard(ui, keys, shown.pitch(), &marks.pitches);
    let status = Rect::from_min_size(pos2(view.min.x, keys.max.y + GAP), vec2(view.width(), STATUS_H));
    let bottom = status_line(app, ui, status, shown, marks.frets.get(&shown).copied());
    (pressed, chosen, bottom)
}

/// Arrow keys, Home and End on the focused cursor cell move the cursor and the focus with it.
fn keyboard(app: &mut SoundApp, ui: &mut Ui, base: Id) {
    let cursor = app.midi.fret;
    if !ui.memory(|m| m.has_focus(cell_id(base, cursor))) {
        return;
    }
    let keys = [Key::ArrowUp, Key::ArrowDown, Key::ArrowLeft, Key::ArrowRight, Key::Home, Key::End];
    let Some(key) = keys.into_iter().find(|k| ui.input_mut(|i| i.consume_key(Modifiers::NONE, *k))) else { return };
    if let Some(next) = cursor.moved(key)
        && next != cursor
    {
        app.midi.fret = next;
        ui.memory_mut(|m| m.request_focus(cell_id(base, next)));
    }
}

/// Write the note `at` plays into `cid` at the insertion point and say what happened.
///
/// `SoundApp::run` carries the piano roll's selection over the new note and remembers its string,
/// for every caller.
fn write(app: &mut SoundApp, cid: ClipId, at: FretCursor) {
    let words = match app.run_quietly("midi.fret_write", json!({"clip": cid.0, "string": at.string_number(), "fret": at.fret})) {
        Ok(_) => crate::localized_format!("Wrote {fret}", fret = fret_name(at, None)),
        Err(e) => crate::localization::error_text(&e),
    };
    announce(app, words);
}

/// The wood, nut, fret wires, inlays, strings and fret numbers.
fn draw_neck(p: &Painter, neck: &Neck) {
    let t = Tokens::current();
    let (nut, _) = neck.column(1);
    let board = Rect::from_min_max(pos2(nut, neck.rect.min.y), neck.rect.max);
    p.rect_filled(board, 2.0, t.fretboard);
    let mid = neck.rect.center().y;
    for fret in INLAYS.iter().chain(DOUBLE_INLAYS.iter()).copied().filter(|f| *f <= SHOWN_FRETS) {
        let (l, r) = neck.column(fret);
        let x = (l + r) / 2.0;
        let dots: &[f32] = if DOUBLE_INLAYS.contains(&fret) { &[mid - STRING_GAP, mid + STRING_GAP] } else { &[mid] };
        for y in dots {
            p.circle_filled(pos2(x, *y), 4.5, t.fret_inlay);
        }
    }
    // Fret wires: a bright crown with a darker edge on the body side, so they read as metal.
    for fret in 2..=SHOWN_FRETS + 1 {
        let x = neck.edges.get(usize::from(fret)).copied().unwrap_or(neck.rect.max.x);
        p.line_segment([pos2(x + 1.5, board.min.y), pos2(x + 1.5, board.max.y)], Stroke::new(1.0, t.fret_note.gamma_multiply(0.6)));
        p.line_segment([pos2(x, board.min.y), pos2(x, board.max.y)], Stroke::new(2.5, t.fret_wire));
    }
    // The nut, in bone.
    p.rect_filled(Rect::from_min_max(pos2(nut - 3.0, board.min.y), pos2(nut + 2.0, board.max.y)), 1.0, t.fret_inlay);
    for string in 0..STANDARD_TUNING.len() {
        let y = neck.string_y(string);
        // From the thin high E (string 1) to the thick low E (string 6), as on a guitar.
        let width = 1.0 + string as f32 * 0.45;
        // Left of the nut the strings lie on the panel, so they take the panel's text colour there.
        p.line_segment([pos2(neck.rect.min.x, y), pos2(nut, y)], Stroke::new(width, t.text_dim));
        p.line_segment([pos2(nut, y), pos2(neck.rect.max.x, y)], Stroke::new(width, t.fret_string));
    }
    for fret in 0..=SHOWN_FRETS {
        let (l, r) = neck.column(fret);
        p.text(pos2((l + r) / 2.0, neck.rect.max.y + FRET_NUMBERS_H / 2.0), Align2::CENTER_CENTER, fret.to_string(), regular(10.0), t.text_dim);
    }
}

/// A two-tone ring around a marker, so it stands out on the wood in either theme.
fn ringed(p: &Painter, shape: Rect, round: f32) {
    let t = Tokens::current();
    p.rect_stroke(shape, round, Stroke::new(1.5, t.fret_note), StrokeKind::Outside);
    p.rect_stroke(shape.expand(1.5), round + 1.5, Stroke::new(1.5, t.fret_string), StrokeKind::Outside);
}

/// A note written in the clip: a square (the cursor and hover marks are round), filled and named
/// when it is near the insertion point, an outline elsewhere.
fn draw_written(p: &Painter, neck: &Neck, at: FretCursor, written: Written) {
    let t = Tokens::current();
    let side = STRING_GAP - 6.0;
    let r = Rect::from_center_size(neck.centre(at), vec2(side, side));
    match written {
        Written::Near => {
            p.rect_filled(r, 3.0, t.fret_note);
            ringed(p, r, 3.0);
            p.text(r.center(), Align2::CENTER_CENTER, scientific_note_name(at.pitch()), bold(8.5), t.fret_note_text);
        }
        Written::Elsewhere => {
            p.rect_stroke(r, 3.0, Stroke::new(3.0, t.fret_note), StrokeKind::Inside);
            p.rect_stroke(r.shrink(3.0), 1.5, Stroke::new(1.5, t.fret_string), StrokeKind::Inside);
            p.rect_stroke(r, 3.0, Stroke::new(1.5, t.fret_string), StrokeKind::Outside);
        }
    }
}

/// The cursor as a filled dot with its note, the hovered fret as a ring with its note, and the
/// focus ring.
fn draw_pointer_marks(ui: &Ui, neck: &Neck, cursor: FretCursor, hovered: Option<FretCursor>, focused: bool) {
    let t = Tokens::current();
    let p = ui.painter();
    let radius = STRING_GAP / 2.0 - 4.0;
    if let Some(at) = hovered.filter(|h| *h != cursor) {
        let c = neck.centre(at);
        p.circle_stroke(c, radius, Stroke::new(2.0, t.fret_cursor));
        p.circle_stroke(c, radius + 2.0, Stroke::new(1.5, t.fret_note));
    }
    let c = neck.centre(cursor);
    p.circle_filled(c, radius, t.fret_cursor);
    p.circle_stroke(c, radius, Stroke::new(1.5, t.fret_note));
    p.text(c, Align2::CENTER_CENTER, scientific_note_name(cursor.pitch()), bold(8.5), t.fret_cursor_text);
    if focused {
        crate::widgets::focus_ring(p, neck.cell(cursor));
    }
}

/// The pitches the keyboard shows: whole octaves from the C at or below the lowest open string to
/// the B at or above the highest fret.
fn keyboard_range() -> (u8, u8) {
    let lowest = STANDARD_TUNING.iter().copied().min().unwrap_or(40);
    let highest = STANDARD_TUNING.iter().copied().max().unwrap_or(64).saturating_add(SHOWN_FRETS).min(127);
    (lowest / 12 * 12, (highest / 12 * 12).saturating_add(11).min(127))
}

fn is_black(pitch: u8) -> bool {
    matches!(pitch % 12, 1 | 3 | 6 | 8 | 10)
}

/// The keyboard under the neck: `lit` filled and named, every C named so the octaves can be
/// counted, and a square on each key with a written note (filled when it is near the insertion
/// point), as on the neck. The strip is published as one label naming the lit key and the written ones.
fn draw_keyboard(ui: &mut Ui, keys: Rect, lit: u8, written: &BTreeMap<u8, Written>) {
    let t = Tokens::current();
    let (lo, hi) = keyboard_range();
    let whites = (lo..=hi).filter(|p| !is_black(*p)).count().max(1);
    let w = keys.width() / whites as f32;
    let p = ui.painter();
    let mark = |r: Rect, pitch: u8, on_black: bool| {
        let Some(state) = written.get(&pitch) else { return };
        let side = (w * 0.45).min(10.0);
        let at = pos2(r.center().x, if on_black { r.max.y - side } else { r.max.y - 22.0 });
        let sq = Rect::from_center_size(at, vec2(side, side));
        let colour = if on_black { t.fret_inlay } else { t.fret_note };
        match state {
            Written::Near => p.rect_filled(sq, 2.0, colour),
            Written::Elsewhere => p.rect_stroke(sq.shrink(1.0), 1.0, Stroke::new(1.5, colour), StrokeKind::Inside),
        };
    };
    let mut x = keys.min.x;
    let mut white_left = Vec::with_capacity(whites);
    for pitch in (lo..=hi).filter(|p| !is_black(*p)) {
        let r = Rect::from_min_size(pos2(x, keys.min.y), vec2(w - 1.0, keys.height()));
        let on = pitch == lit;
        p.rect(r, 2.0, if on { t.fret_cursor } else { t.name_field }, Stroke::new(1.0, t.border), StrokeKind::Inside);
        if on {
            // A ring as well as the colour, so the lit key is not told by colour alone.
            p.rect_stroke(r.shrink(2.0), 1.0, Stroke::new(1.5, t.fret_cursor_text), StrokeKind::Inside);
        }
        if on || pitch % 12 == 0 {
            let colour = if on { t.fret_cursor_text } else { t.text_dark };
            p.text(pos2(r.center().x, r.max.y - 8.0), Align2::CENTER_CENTER, scientific_note_name(pitch), regular(9.0), colour);
        }
        mark(r, pitch, false);
        white_left.push((pitch, x));
        x += w;
    }
    for pitch in (lo..=hi).filter(|p| is_black(*p)) {
        // A black key sits on the line between the white keys either side of it.
        let Some((_, left)) = white_left.iter().find(|(white, _)| *white == pitch + 1) else { continue };
        let r = Rect::from_min_size(pos2(left - w * 0.3, keys.min.y), vec2(w * 0.6, keys.height() * 0.6));
        let on = pitch == lit;
        p.rect(r, 2.0, if on { t.fret_cursor } else { t.text_dark }, Stroke::new(1.0, t.border), StrokeKind::Inside);
        if on {
            p.rect_stroke(r.shrink(2.0), 1.0, Stroke::new(1.5, t.fret_cursor_text), StrokeKind::Inside);
        }
        mark(r, pitch, !on);
    }
    let names: Vec<String> = written.keys().map(|p| scientific_note_name(*p)).collect();
    let name = if names.is_empty() {
        crate::localized_format!("Keyboard: {note}", note = scientific_note_name(lit))
    } else {
        crate::localized_format!("Keyboard: {note}; written: {notes}", note = scientific_note_name(lit), notes = names.join(", "))
    };
    let id = ui.scope_id().with("midi_fret_keyboard");
    ui.interact(keys, id, Sense::hover());
    ui.ctx().accesskit_node_builder(id, |node| {
        node.set_role(egui::accesskit::Role::Label);
        node.set_label(name.as_str());
    });
}

/// The line under the keyboard: the fret shown, where it writes, and the keys. It is a label to
/// screen readers too. It wraps at the width of `at` rather than run past a narrow editor's edge,
/// where nothing scrolls it into view; returns its bottom edge.
fn status_line(app: &SoundApp, ui: &Ui, at: Rect, shown: FretCursor, written: Option<Written>) -> f32 {
    let t = Tokens::current();
    let s = app.engine.session();
    let bb = s.tempo.bar_beat_at(s.edit.selection.start, s.sample_rate);
    let words = crate::localized_format!(
        "{fret} · writes at {bar}|{beat}|{tick} · arrows: move · Enter: write",
        fret = fret_name(shown, written),
        bar = bb.bar,
        beat = bb.beat,
        tick = format!("{:03}", bb.tick)
    );
    let galley = ui.painter().layout(words.clone(), regular(11.0), t.text_dim, at.width());
    let painted = Rect::from_min_size(at.min, galley.size());
    ui.painter().galley(at.min, galley, t.text_dim);
    let id = ui.scope_id().with("midi_fret_status");
    let resp = ui.interact(painted.expand2(vec2(0.0, (STATUS_H - painted.height()).max(0.0) / 2.0)), id, Sense::hover());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &words));
    // A label's text goes in as its value; the name, as the keyboard has, is what's read first.
    ui.ctx().accesskit_node_builder(id, |node| node.set_label(words.as_str()));
    painted.max.y
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Locate resets the instruments and cancels the notes sounding: the write moves the
    /// insertion point without one while playing, so the fret's own note is heard in full.
    #[test]
    fn a_fret_written_during_playback_still_sounds() {
        for by_keyboard in [true, false] {
            let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
            let clip = app.run("midi.new_clip", json!({"track": "Keys", "start": 0, "length": 192_000})).unwrap()["clip"].as_u64().unwrap();
            app.run("transport.locate", json!({"at": 0})).unwrap();
            let clip = ClipId(clip);
            let track = app.engine.session().find_clip(clip).unwrap().0;
            let mut player = soundcraft_playback::Player::new(app.engine.session_arc());
            player.silent = false;
            // The player really plays: a transport that shows playing over a player that is not
            // would count as playback that ended by itself, and that Stop cuts the note.
            player.play(0, None, None);
            app.player = Some(player);
            app.engine.live_audio = true;
            app.engine.transport_requests.clear();
            app.last_rev = app.engine.revision;
            app.engine.transport.playing = true;
            let at = FretCursor { string: 1, fret: 2 };
            choose(&mut app, (track, clip), at, by_keyboard);
            // The rest of the frame: the transport, the session update, then the auditions.
            app.handle_transport(0.0);
            app.last_rev = app.engine.revision;
            app.forward_auditions_in_frame();
            assert_eq!(app.midi.audition.sounding(track), Some(at.pitch()), "by keyboard {by_keyboard}: the write cut its own note");
        }
    }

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

    #[test]
    fn a_narrow_panel_scrolls_rather_than_squeezing_the_high_frets() {
        let wide = Neck::new(Pos2::ZERO, Neck::width_for(4000.0));
        let narrow = Neck::new(Pos2::ZERO, Neck::width_for(300.0));
        assert!(narrow.rect.width() > 300.0, "the neck outgrows a narrow panel");
        let (l, r) = narrow.column(SHOWN_FRETS);
        assert!(r - l >= MIN_FRET_W - 0.01, "the highest fret keeps a usable width: {}", r - l);
        let (l1, r1) = wide.column(1);
        let (l2, r2) = wide.column(SHOWN_FRETS);
        assert!(r1 - l1 > r2 - l2, "frets narrow towards the body");
    }

    #[test]
    fn a_note_shows_where_it_was_written_or_else_at_its_lowest_fret() {
        let e3 = FretCursor { string: 3, fret: 2 }.pitch();
        assert_eq!(position_of(e3, Some(4)), Some(FretCursor { string: 4, fret: 7 }), "the string it was written on");
        assert_eq!(position_of(e3, None), Some(FretCursor { string: 3, fret: 2 }), "the lowest fret that plays it");
        assert_eq!(position_of(e3, Some(0)), Some(FretCursor { string: 3, fret: 2 }), "a string that can't play it is ignored");
        assert_eq!(position_of(20, None), None, "below the low E there is no fret");
    }
}
