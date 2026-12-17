//! The MIDI Editor: a piano roll with a velocity lane, or a fretboard, docked under the Edit window.
//! Its piano keys and frets sound their note on the track's instrument ([`audition`]).

mod audition;
mod fretboard;

use crate::SoundApp;
use crate::theme::{Tokens, bold, regular};
use egui::{Align2, Color32, CursorIcon, Key, Modifiers, PointerButton, Rect, Sense, Shape, Stroke, StrokeKind, Ui, pos2, vec2};
use serde_json::json;
use soundcraft_engine::cmd::MidiEditorView;
use soundcraft_midi::Note;
use soundcraft_model::{ClipContent, ClipId, Session, Tool, TrackId};
use soundcraft_time::TICKS_PER_QUARTER;

const KEY_W: f32 = 48.0;
const ROW_H: f32 = 9.0;
const VEL_H: f32 = 64.0;

#[derive(Debug, Clone, Default)]
pub struct MidiEditorState {
    pub selected: Vec<usize>,
    pub drag: Option<NoteDrag>,
    pub scroll: f32,
    pub clip: Option<ClipId>,
    /// Rubber-band selection start (screen position).
    pub band: Option<egui::Pos2>,
    /// What the editor last said through its live region (see [`live_region`]), and how many
    /// times it has spoken, which gives each announcement a node of its own.
    pub announcement: Option<(u64, String)>,
    /// Where the Fretboard view's cursor is.
    pub(crate) fret: fretboard::FretCursor,
    /// The string each note written from the Fretboard view went on, by clip, start tick and
    /// pitch, so the neck marks it there rather than at the lowest fret that plays it.
    pub(crate) fingering: std::collections::HashMap<(u64, i64, u8), usize>,
    /// The note the editor sounds on the track's instrument.
    pub(crate) audition: audition::AuditionState,
    /// The piano key the keyboard has chosen (`None`: middle C), which Enter sounds.
    pub(crate) key: Option<u8>,
}

impl MidiEditorState {
    /// Start editing `id`. Note indices only mean something inside one clip, so the selection and
    /// any gesture in progress are dropped when the clip changes.
    fn switch_clip(&mut self, id: ClipId) {
        if self.clip != Some(id) {
            self.clear_note_interaction();
        }
        self.clip = Some(id);
    }

    fn clear_note_interaction(&mut self) {
        self.selected.clear();
        self.drag = None;
        self.band = None;
    }

    pub(crate) fn has_note_interaction(&self) -> bool {
        self.clip.is_some() && (!self.selected.is_empty() || self.drag.is_some() || self.band.is_some())
    }
}

/// End of a UI pass: release an auditioned note nobody holds any more (see [`audition`]).
pub(crate) fn settle_audition(app: &mut SoundApp, ctx: &egui::Context) {
    audition::settle(app, ctx);
}

/// A logic tick, which runs while the window is hidden too: end a timed note whose time is up,
/// and every note while the window is hidden (see [`audition`]).
pub(crate) fn tick_audition(app: &mut SoundApp, hidden: bool) {
    audition::tick(app, hidden);
}

/// The end of a note a drag trims.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteEnd {
    Start,
    End,
}

#[derive(Debug, Clone)]
pub struct NoteDrag {
    pub index: usize,
    /// The end being trimmed, or `None` when the drag moves the notes.
    pub trim: Option<NoteEnd>,
    pub start: egui::Pos2,
    pub dx_ticks: i64,
    pub dy_semi: i64,
}

/// The MIDI clip being edited: the first selected MIDI clip, else a MIDI clip under the insertion
/// point on a selected track.
pub fn target_clip(app: &SoundApp) -> Option<ClipId> {
    let s = app.engine.session();
    for id in &s.edit.selected_clips {
        if let Some((_, c)) = s.find_clip(*id)
            && matches!(c.content, ClipContent::Midi { .. })
        {
            return Some(*id);
        }
    }
    let at = s.edit.selection.start;
    s.tracks
        .iter()
        .filter(|t| s.edit.selected_tracks.contains(&t.id) && t.kind.is_midi())
        .flat_map(|t| t.clips().iter())
        .find(|c| c.range().contains(at) || c.range().overlaps(&s.edit.selection))
        .or_else(|| s.tracks.iter().filter(|t| s.edit.selected_tracks.contains(&t.id) && t.kind.is_midi()).flat_map(|t| t.clips().iter()).next())
        .map(|c| c.id)
}

/// The history snapshots own note values but do not carry the editor's selection.
pub(crate) fn reconcile_note_history(app: &mut SoundApp, before: &Session) {
    let Some(id) = app.midi.clip else { return };
    let Some((old, new)) = clip_notes(before, id).zip(clip_notes(app.engine.session(), id)).filter(|_| target_clip(app) == Some(id)) else {
        app.midi.clear_note_interaction();
        return;
    };
    app.midi.notes_changed(old, new);
}

impl MidiEditorState {
    /// The edited clip's notes went from `old` to `new` without the piano roll's knowledge.
    /// A gesture started on the old note layout is dropped, and a selected note keeps its
    /// identity only if its exact value identifies a single note in both lists.
    pub(crate) fn notes_changed(&mut self, old: &[Note], new: &[Note]) {
        if old == new {
            return;
        }
        self.drag = None;
        self.band = None;
        if !old.is_sorted_by_key(note_position) || !new.is_sorted_by_key(note_position) {
            self.selected.clear();
            return;
        }
        self.selected.retain_mut(|index| {
            let Some(note) = old.get(*index) else { return false };
            if unique_note_index(old, note) != Some(*index) {
                return false;
            }
            let Some(current) = unique_note_index(new, note) else { return false };
            *index = current;
            true
        });
        self.selected.sort_unstable();
    }
}

fn clip_notes(session: &Session, id: ClipId) -> Option<&[Note]> {
    let (_, clip) = session.find_clip(id)?;
    let ClipContent::Midi { sequence } = &clip.content else { return None };
    Some(&sequence.notes)
}

fn unique_note_index(notes: &[Note], note: &Note) -> Option<usize> {
    // Sequences are sorted by start and pitch. Compare the complete notes within that range.
    let key = note_position(note);
    let first = notes.partition_point(|n| note_position(n) < key);
    let mut matches = notes.iter().enumerate().skip(first).take_while(|(_, n)| note_position(n) == key).filter(|(_, n)| *n == note);
    let (index, _) = matches.next()?;
    matches.next().is_none().then_some(index)
}

fn note_position(note: &Note) -> (i64, u8) {
    (note.start, note.pitch)
}

fn is_black(p: i32) -> bool {
    matches!(p.rem_euclid(12), 1 | 3 | 6 | 8 | 10)
}

/// How far into a note `width` points wide each end's trim zone reaches: a third of the note, at
/// most 8 points. Wide notes get a zone easy to hit, and the middle third of every note still moves it.
fn trim_zone(width: f32) -> f32 {
    (width / 3.0).min(8.0)
}

/// A note's start and length after trimming `end` by `dx` ticks. The other end stays put, and the
/// note keeps at least a grid step (or its own length, when shorter). `room` is the span the note
/// may grow into: from the end of the previous note of its pitch (or 0) to the start of the next.
fn trimmed(start: i64, length: i64, end: NoteEnd, dx: i64, grid_ticks: i64, room: (i64, i64)) -> (i64, i64) {
    let min = grid_ticks.min(length).max(1);
    let stop = start.saturating_add(length);
    match end {
        NoteEnd::End => (start, length.saturating_add(dx).max(min).min(room.1.max(stop).saturating_sub(start))),
        NoteEnd::Start => {
            let s = start.saturating_add(dx).min(stop.saturating_sub(min)).max(room.0.min(start).max(0));
            (s, stop.saturating_sub(s))
        }
    }
}

/// The span note `i` may grow into by trimming: up to its neighbours of the same pitch and
/// channel, so a trim never makes two notes overlap. Notes that already overlap keep doing so.
fn trim_room(notes: &[soundcraft_midi::Note], i: usize) -> (i64, i64) {
    let Some(n) = notes.get(i) else { return (0, i64::MAX) };
    let same = notes.iter().enumerate().filter(|(j, m)| *j != i && m.pitch == n.pitch && m.channel == n.channel).map(|(_, m)| m);
    let (mut lo, mut hi) = (0, i64::MAX);
    for m in same {
        if m.start < n.start {
            lo = lo.max(m.start.saturating_add(m.length));
            // `m` covers all of `n`: growing the end would only add overlap.
            if m.start.saturating_add(m.length) > n.start.saturating_add(n.length) {
                hi = hi.min(n.start.saturating_add(n.length));
            }
        } else {
            hi = hi.min(m.start);
        }
    }
    (lo, hi)
}

/// The selection after the engine re-sorted the notes: the edited one at `edited`, and each of
/// `others` wherever it is now.
fn reselected(notes: &[soundcraft_midi::Note], others: &[soundcraft_midi::Note], edited: usize) -> Vec<usize> {
    let mut selected = vec![edited];
    for other in others {
        if let Some(i) = notes.iter().enumerate().position(|(i, n)| n == other && !selected.contains(&i)) {
            selected.push(i);
        }
    }
    selected.sort_unstable();
    selected
}

/// Draw the MIDI editor for the target clip, with an empty-state prompt that adds a clip on the selected MIDI track.
/// The piano roll's geometry: where it is drawn and how ticks and pitches map onto it.
#[derive(Clone, Copy)]
struct Roll<'a> {
    sequence: &'a soundcraft_midi::Sequence,
    roll: Rect,
    keys: Rect,
    vel: Rect,
    px_per_tick: f32,
    len_ticks: i64,
    scroll: f32,
    grid_ticks: i64,
    rows: i32,
}

impl Roll<'_> {
    fn x_of(&self, tick: i64) -> f32 {
        self.roll.min.x + tick as f32 * self.px_per_tick
    }

    fn y_of(&self, pitch: i32) -> f32 {
        self.roll.min.y + (127 - pitch) as f32 * ROW_H - self.scroll
    }

    fn pitch_at(&self, y: f32) -> i32 {
        127 - ((y - self.roll.min.y + self.scroll) / ROW_H).floor() as i32
    }

    /// The rectangle a note of `pitch` from `start` for `length` ticks takes, at least 3 points wide.
    fn note_rect(&self, start: i64, length: i64, pitch: i32) -> Rect {
        let y = self.y_of(pitch);
        Rect::from_min_max(pos2(self.x_of(start), y), pos2(self.x_of(start.saturating_add(length)).max(self.x_of(start) + 3.0), y + ROW_H))
    }

    /// The note under `pos`, and the end it trims when `pos` is in that end's zone ([`trim_zone`]).
    fn hit(&self, pos: egui::Pos2) -> Option<(usize, Option<NoteEnd>)> {
        self.sequence.notes.iter().enumerate().rev().find_map(|(i, n)| {
            let r = self.note_rect(n.start, n.length, i32::from(n.pitch));
            let zone = trim_zone(r.width());
            let end = if pos.x >= r.max.x - zone {
                Some(NoteEnd::End)
            } else if pos.x <= r.min.x + zone {
                Some(NoteEnd::Start)
            } else {
                None
            };
            r.contains(pos).then_some((i, end))
        })
    }

    /// `tk` ticks, rounded to the grid.
    fn snap(&self, tk: f32) -> i64 {
        ((tk / self.grid_ticks as f32).round() as i64) * self.grid_ticks
    }
}

pub fn show(app: &mut SoundApp, ui: &mut Ui) {
    // Painter-only contents do not advance the layout. Claim the resized
    // space, including the empty state, so the dock keeps its chosen height.
    ui.take_available_space();
    let t = Tokens::current();
    let full = ui.max_rect();
    ui.painter().rect_filled(full, 0.0, t.panel_bg);
    let header = Rect::from_min_size(full.min, vec2(full.width(), 22.0));
    ui.painter().rect_filled(header, 0.0, t.panel_bg2);
    let title = ui.painter().text(
        pos2(header.min.x + 8.0, header.center().y),
        Align2::LEFT_CENTER,
        crate::localization::text("MIDI EDITOR"),
        bold(11.5),
        t.header_text,
    );
    let info_x = view_switch(app, ui, header, title.max.x + SWITCH_GAP);
    live_region(app, ui, header);
    let Some(cid) = target_clip(app) else {
        empty_state(app, ui, full, header);
        return;
    };
    let Some((track, clip)) = app.engine.session().find_clip(cid).map(|(t, c)| (t, c.clone())) else { return };
    let ClipContent::Midi { sequence } = &clip.content else { return };
    let track_color = app.engine.session().track(track).map_or([120, 120, 200], |t| t.color);
    let grid_ticks = grid_ticks_of(app);
    if MidiEditorView::current(app.engine.session()) == MidiEditorView::Fretboard {
        ui.painter().text(
            pos2(info_x, header.center().y),
            Align2::LEFT_CENTER,
            crate::localized_format!(
                "{name} · {notes} notes · click a fret, or use the arrows and Enter, to write it at the insertion point",
                name = clip.name,
                notes = sequence.notes.len()
            ),
            regular(11.0),
            t.text_dim,
        );
        midi_toolbar(app, ui, header, cid, grid_ticks);
        let at = {
            let s = app.engine.session();
            s.tempo.samples_to_ticks(s.edit.selection.start, s.sample_rate) - s.tempo.samples_to_ticks(clip.start, s.sample_rate)
        };
        fretboard::show(app, ui, Rect::from_min_max(pos2(full.min.x, header.max.y), full.max), (track, cid), &sequence.notes, at);
        return;
    }
    ui.painter().text(
        pos2(info_x, header.center().y),
        Align2::LEFT_CENTER,
        crate::localized_format!(
            "{name} · {notes} notes · {selected} selected · Pencil: add · drag: move/select · drag an end: resize · arrows: move · Delete: remove",
            name = clip.name,
            notes = sequence.notes.len(),
            selected = app.midi.selected.len()
        ),
        regular(11.0),
        t.text_dim,
    );
    midi_toolbar(app, ui, header, cid, grid_ticks);
    let s = app.engine.session_arc();
    let sr = s.sample_rate;
    let base_tick = s.tempo.samples_to_ticks(clip.start, sr);
    let len_ticks = (s.tempo.samples_to_ticks(clip.end(), sr) - base_tick).max(1);
    let roll = Rect::from_min_max(pos2(full.min.x + KEY_W, header.max.y), pos2(full.max.x - 4.0, full.max.y - VEL_H - 4.0));
    let keys = Rect::from_min_max(pos2(full.min.x, roll.min.y), pos2(roll.min.x, roll.max.y));
    let vel = Rect::from_min_max(pos2(roll.min.x, roll.max.y + 4.0), pos2(roll.max.x, full.max.y - 2.0));
    // Vertical range: centre on the notes the first time.
    let rows = (roll.height() / ROW_H).floor() as i32;
    if app.midi.clip != Some(cid) {
        let hi = sequence.notes.iter().map(|n| i32::from(n.pitch)).max().unwrap_or(72);
        let lo = sequence.notes.iter().map(|n| i32::from(n.pitch)).min().unwrap_or(48);
        app.midi.scroll = (127 - (hi + lo) / 2 - rows / 2) as f32 * ROW_H;
        app.midi.switch_clip(cid);
    }
    if ui.rect_contains_pointer(roll) {
        app.midi.scroll -= ui.input(|i| i.smooth_scroll_delta.y);
    }
    app.midi.scroll = app.midi.scroll.clamp(0.0, (128.0 * ROW_H - roll.height()).max(0.0));
    let scroll = app.midi.scroll;
    let px_per_tick = roll.width() / len_ticks as f32;
    let g = Roll { sequence, roll, keys, vel, px_per_tick, len_ticks, scroll, grid_ticks, rows };
    let painter = ui.painter().with_clip_rect(roll.union(keys));
    draw_roll_background(&painter, &g);
    // Notes.
    let base = egui::Color32::from_rgb(track_color[0], track_color[1], track_color[2]);
    draw_notes(app, &painter, &g, base);
    note_pointer(app, ui, &g, (track, cid), s.edit.tool == Tool::Pencil);
    piano_keys(app, ui, &g, track);
    note_keys(app, ui, &g, cid);
    velocity_lane(app, ui, &g, cid, base, full.min.x + 6.0);
}

/// The space between the editor's title, the view switch and the text after it.
const SWITCH_GAP: f32 = 12.0;
/// One view button of the switch.
const SWITCH_BUTTON: egui::Vec2 = vec2(22.0, 18.0);

/// Each view's icon and its translated name, which says so while the view is not available yet.
fn view_icon_and_name(view: MidiEditorView) -> (&'static str, &'static str) {
    match view {
        MidiEditorView::PianoRoll => ("piano_keys", crate::localization::text("Piano roll")),
        MidiEditorView::StepGrid => ("drum", crate::localization::text("Step Sequencer (not available yet)")),
        MidiEditorView::Fretboard => ("guitar", crate::localization::text("Fretboard")),
    }
}

/// Say `words` through the editor's live region: the result or refusal of something the editor
/// ran, which the focused control does not show itself.
fn announce(app: &mut SoundApp, words: String) {
    let count = app.midi.announcement.as_ref().map_or(0, |(n, _)| n + 1);
    app.midi.announcement = Some((count, words));
}

/// The editor's live region: a node carrying the last announcement, so a screen reader speaks it.
/// The words also reach the status line, which is what sighted users read. Each announcement gets a
/// node id the tree has not had, so a screen reader speaks the same words again when they repeat
/// (a live node whose text doesn't change raises no event).
fn live_region(app: &SoundApp, ui: &mut Ui, header: Rect) {
    let Some((count, words)) = app.midi.announcement.as_ref() else { return };
    let id = ui.scope_id().with(("midi_editor_announcement", count));
    ui.interact(Rect::from_min_size(header.min, vec2(1.0, 1.0)), id, Sense::hover());
    ui.ctx().accesskit_node_builder(id, |node| {
        node.set_role(egui::accesskit::Role::Label);
        node.set_label(words.as_str());
        // Some platforms speak a label node's value, not its name.
        node.set_value(words.as_str());
        node.set_live(egui::accesskit::Live::Polite);
    });
}

/// The view switch in the header: one radio button per view, drawn as an icon. Views that are not
/// built yet show as unavailable but stay in the Tab order, so a keyboard or screen-reader user
/// finds them and hears why; choosing one runs `midi.editor_view`, whose refusal is announced. egui's
/// arrow-key focus moves along the switch. Returns where the header's text goes next.
///
/// The buttons are drawn here rather than with the shared icon button because an unavailable view
/// has to report disabled while it keeps the focus and the click.
fn view_switch(app: &mut SoundApp, ui: &mut Ui, header: Rect, left: f32) -> f32 {
    let t = Tokens::current();
    let current = MidiEditorView::current(app.engine.session());
    let mut x = left;
    let mut chosen = None;
    for view in MidiEditorView::ALL {
        let (icon, name) = view_icon_and_name(view);
        let available = view.available();
        let r = Rect::from_min_size(pos2(x, header.center().y - SWITCH_BUTTON.y / 2.0), SWITCH_BUTTON);
        x = r.max.x + 2.0;
        let id = ui.scope_id().with(("midi_view", view.id()));
        let resp = ui.interact(r, id, Sense::click());
        let on = view == current;
        // Reported as disabled while it is not available, though it keeps the focus and the click.
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, available, on, name));
        let fill = if on {
            t.mode_on
        } else if available && resp.hovered() {
            t.button_hi
        } else {
            t.button
        };
        let tint = if on {
            t.mode_on_text
        } else if available {
            t.text
        } else {
            t.text_dim
        };
        ui.painter().rect(r, 3.0, fill, Stroke::new(1.0, t.button_border), StrokeKind::Inside);
        let icon_rect = Rect::from_center_size(r.center(), vec2(r.height() - 4.0, r.height() - 4.0));
        crate::icons::draw(ui.painter(), icon_rect, icon, tint);
        if !available {
            // A slash over the icon, so "not available" is not told by colour alone.
            ui.painter().line_segment([icon_rect.left_top(), icon_rect.right_bottom()], Stroke::new(1.2, t.text_dim));
        }
        if resp.has_focus() {
            crate::widgets::focus_ring(ui.painter(), r);
        }
        if resp.on_hover_text(name).clicked() {
            chosen = Some(view);
        }
    }
    if let Some(view) = chosen
        && let Err(e) = app.run("midi.editor_view", json!({"view": view.id()}))
    {
        announce(app, e);
    }
    x + SWITCH_GAP
}

/// The empty state: a prompt that adds a clip on the selected MIDI track when clicked.
fn empty_state(app: &mut SoundApp, ui: &mut Ui, full: Rect, header: Rect) {
    let t = Tokens::current();
    let track = {
        let s = app.engine.session();
        s.tracks.iter().find(|t| t.kind.is_midi() && s.edit.selected_tracks.contains(&t.id)).map(|t| (t.id, t.name.clone()))
    };
    let msg = match &track {
        Some((_, name)) => crate::localized_format!("Click to add a MIDI clip to {name} at the insertion point.", name = name),
        None => crate::localization::text("Select a MIDI clip (or a MIDI track) to edit its notes.").into(),
    };
    ui.painter().text(full.center(), Align2::CENTER_CENTER, msg, regular(13.0), t.text_dim);
    let body = Rect::from_min_max(pos2(full.min.x, header.max.y), full.max);
    if let Some((id, _)) = track
        && ui.interact(body, ui.scope_id().with("new_clip"), Sense::click()).clicked()
    {
        let sel = app.engine.session().edit.selection;
        if let Ok(v) = app.run("midi.new_clip", json!({"track": id.0, "start": sel.start, "end": sel.end})) {
            let _ = app.run("edit.select", json!({"clips": [v["clip"]]}));
        }
    }
}

/// The grid step in ticks, from the Edit window's grid value.
fn grid_ticks_of(app: &SoundApp) -> i64 {
    match app.engine.session().edit.grid {
        soundcraft_time::GridValue::Note { value, dotted, triplet } => {
            let mut g = value.ticks();
            if dotted {
                g = g * 3 / 2;
            }
            if triplet {
                g = g * 2 / 3;
            }
            g.max(1)
        }
        _ => TICKS_PER_QUARTER / 4,
    }
}

/// The header toolbar: whole-clip MIDI operations.
fn midi_toolbar(app: &mut SoundApp, ui: &mut Ui, header: Rect, cid: ClipId, grid_ticks: i64) {
    // Header toolbar: whole-clip MIDI operations.
    let bar = Rect::from_min_max(pos2(header.max.x - 330.0, header.min.y + 1.0), pos2(header.max.x - 6.0, header.max.y - 1.0));
    let mut tb = ui.new_child(egui::UiBuilder::new().max_rect(bar).layout(egui::Layout::right_to_left(egui::Align::Center)));
    tb.spacing_mut().item_spacing.x = 4.0;
    let mut op: Option<(&str, serde_json::Value)> = None;
    if tb.small_button(crate::localization::text("Legato")).clicked() {
        op = Some(("event.change_duration", json!({"legato": 0})));
    }
    if tb.small_button(crate::localization::text("Vel −10")).clicked() {
        op = Some(("event.change_velocity", json!({"add": -10})));
    }
    if tb.small_button(crate::localization::text("Vel +10")).clicked() {
        op = Some(("event.change_velocity", json!({"add": 10})));
    }
    if tb.small_button(crate::localization::text("Quantize")).on_hover_text(crate::localization::text("Quantize to the grid")).clicked() {
        op = Some(("event.quantize", json!({"grid": grid_ticks, "strength": 100})));
    }
    if let Some((id, mut p)) = op {
        p["clips"] = json!([cid.0]);
        let _ = app.run(id, p);
    }
}

/// Background rows, piano keys and the grid.
fn draw_roll_background(painter: &egui::Painter, g: &Roll<'_>) {
    let Roll { roll, keys, px_per_tick, len_ticks, grid_ticks, rows, .. } = *g;
    // Background rows and keys.
    let top = g.pitch_at(roll.min.y);
    for r in 0..=rows + 1 {
        let pitch = top - r;
        let y = g.y_of(pitch);
        let row = Rect::from_min_size(pos2(roll.min.x, y), vec2(roll.width(), ROW_H));
        painter.rect_filled(row, 0.0, if is_black(pitch) { Color32::from_rgb(30, 30, 32) } else { Color32::from_rgb(40, 40, 42) });
        let key = Rect::from_min_size(pos2(keys.min.x, y), vec2(KEY_W - 2.0, ROW_H - 1.0));
        painter.rect_filled(key, 1.0, if is_black(pitch) { Color32::from_rgb(20, 20, 20) } else { Color32::from_rgb(225, 225, 225) });
        if pitch.rem_euclid(12) == 0 && (0..=127).contains(&pitch) {
            painter.text(
                pos2(key.max.x - 3.0, key.center().y),
                Align2::RIGHT_CENTER,
                soundcraft_midi::note_name(pitch as u8),
                regular(8.0),
                Color32::from_rgb(40, 40, 40),
            );
            painter.line_segment([pos2(roll.min.x, y + ROW_H), pos2(roll.max.x, y + ROW_H)], Stroke::new(1.0, Color32::from_rgb(64, 64, 68)));
        }
    }
    // Grid.
    let step = grid_stride(grid_ticks, px_per_tick);
    let mut tick = 0;
    while tick <= len_ticks {
        let bar = tick % (TICKS_PER_QUARTER * 4) == 0;
        let x = g.x_of(tick);
        painter.line_segment(
            [pos2(x, roll.min.y), pos2(x, roll.max.y)],
            Stroke::new(1.0, if bar { Color32::from_rgb(80, 80, 86) } else { Color32::from_rgb(50, 50, 54) }),
        );
        tick = tick.saturating_add(step);
    }
}

/// Closest lines the grid draws, in points.
const MIN_GRID_PX: f32 = 4.0;

/// Ticks between grid lines: the grid when its lines are more than [`MIN_GRID_PX`] apart, else
/// as few common multiples of the grid and a bar as keep that spacing (so every line is a snap
/// position and falls on a bar). The lines drawn are then bounded by the roll's width, however long
/// the clip, instead of by its length.
fn grid_stride(grid_ticks: i64, px_per_tick: f32) -> i64 {
    let bar_ticks = TICKS_PER_QUARTER * 4;
    if grid_ticks as f32 * px_per_tick > MIN_GRID_PX {
        return grid_ticks.max(1);
    }
    let grid = grid_ticks.max(1);
    let (mut a, mut b) = (grid, bar_ticks);
    while b != 0 {
        (a, b) = (b, a % b);
    }
    let common = (grid / a).saturating_mul(bar_ticks);
    // `as` saturates a huge or NaN quotient; a zero `px_per_tick` gives one common multiple.
    let n = (MIN_GRID_PX / (common as f32 * px_per_tick)).ceil().max(1.0) as i64;
    common.saturating_mul(n)
}

/// The notes, with a drag in progress applied.
fn draw_notes(app: &SoundApp, painter: &egui::Painter, g: &Roll<'_>, base: Color32) {
    let Roll { sequence, grid_ticks, .. } = *g;
    // Notes.
    let drag = app.midi.drag.clone();
    for (i, n) in sequence.notes.iter().enumerate() {
        let (mut st, mut ln, mut p) = (n.start, n.length, i32::from(n.pitch));
        if let Some(d) = &drag
            && (d.index == i || (d.trim.is_none() && app.midi.selected.contains(&i) && app.midi.selected.contains(&d.index)))
        {
            match d.trim {
                Some(end) => (st, ln) = trimmed(st, ln, end, d.dx_ticks, grid_ticks, trim_room(&sequence.notes, i)),
                None => {
                    st = (st + d.dx_ticks).max(0);
                    p = (p + d.dy_semi as i32).clamp(0, 127);
                }
            }
        }
        let r = g.note_rect(st, ln, p).shrink2(vec2(0.0, 1.0));
        let sel = app.midi.selected.contains(&i);
        let k = 0.45 + 0.55 * f32::from(n.velocity) / 127.0;
        let fill = if sel {
            Color32::WHITE
        } else {
            Color32::from_rgb((f32::from(base.r()) * k) as u8, (f32::from(base.g()) * k) as u8, (f32::from(base.b()) * k) as u8)
        };
        painter.rect(r, 2.0, fill, Stroke::new(1.0, Color32::BLACK), StrokeKind::Inside);
    }
}

/// Pointer interaction on the roll: note and band selection, drags and clicks.
fn note_pointer(app: &mut SoundApp, ui: &mut Ui, g: &Roll<'_>, (track, cid): (TrackId, ClipId), pencil: bool) {
    let Roll { sequence, roll, px_per_tick, grid_ticks, .. } = *g;
    // Interaction.
    let resp = ui.interact(roll, ui.scope_id().with(("roll", cid.0)), Sense::click_and_drag());
    // A drag starts only once the pointer has moved past egui's drag threshold, by when it may have
    // left a narrow note or its trim zone: hit-test where the button went down, not where it is now.
    if resp.drag_started()
        && let Some(p) = ui.input(|i| i.pointer.press_origin()).or_else(|| resp.interact_pointer_pos())
    {
        if let Some((i, trim)) = g.hit(p) {
            if !app.midi.selected.contains(&i) {
                app.midi.selected = vec![i];
            }
            app.midi.drag = Some(NoteDrag { index: i, trim, start: p, dx_ticks: 0, dy_semi: 0 });
        } else {
            app.midi.band = Some(p);
        }
    }
    // Rubber-band selection on empty space.
    if let (Some(a), Some(b)) = (app.midi.band, ui.ctx().pointer_latest_pos()) {
        let band = Rect::from_two_pos(a, b);
        ui.painter().rect(
            band,
            0.0,
            Color32::from_rgba_unmultiplied(120, 170, 255, 40),
            Stroke::new(1.0, Color32::from_rgb(120, 170, 255)),
            StrokeKind::Inside,
        );
        if resp.drag_stopped() {
            app.midi.selected = sequence
                .notes
                .iter()
                .enumerate()
                .filter(|(_, n)| {
                    let r = Rect::from_min_max(
                        pos2(g.x_of(n.start), g.y_of(i32::from(n.pitch))),
                        pos2(g.x_of(n.start + n.length), g.y_of(i32::from(n.pitch)) + ROW_H),
                    );
                    r.intersects(band)
                })
                .map(|(i, _)| i)
                .collect();
            app.midi.band = None;
        }
    }
    if resp.dragged()
        && let (Some(d), Some(p)) = (&mut app.midi.drag, resp.interact_pointer_pos())
    {
        d.dx_ticks = g.snap((p.x - d.start.x) / px_per_tick);
        d.dy_semi = -((p.y - d.start.y) / ROW_H).round() as i64;
    }
    if resp.drag_stopped()
        && let Some(d) = app.midi.drag.take()
    {
        if let Some(end) = d.trim {
            if let Some(n) = sequence.notes.get(d.index)
                && d.dx_ticks != 0
            {
                let (start, length) = trimmed(n.start, n.length, end, d.dx_ticks, grid_ticks, trim_room(&sequence.notes, d.index));
                // A trim held back by a neighbour changes nothing: no command, so no empty undo step.
                if (start, length) != (n.start, n.length) {
                    let others: Vec<_> =
                        app.midi.selected.iter().filter(|&&i| i != d.index).filter_map(|&i| sequence.notes.get(i).copied()).collect();
                    // One command, so a start trim (which moves both fields) is one undo step. The
                    // engine re-sorts the notes: find the selected ones again.
                    let edited = app.run("midi.note_edit", json!({"clip": cid.0, "index": d.index, "start_ticks": start, "length_ticks": length}));
                    let at = edited.ok().and_then(|v| v["index"].as_u64()).and_then(|i| usize::try_from(i).ok());
                    app.midi.selected = match (at, app.engine.session().find_clip(cid).map(|(_, c)| &c.content)) {
                        (Some(at), Some(ClipContent::Midi { sequence })) => reselected(&sequence.notes, &others, at),
                        _ => Vec::new(),
                    };
                }
            }
        } else if d.dx_ticks != 0 || d.dy_semi != 0 {
            let _ = app.run("midi.notes_move", json!({"clip": cid.0, "indices": app.midi.selected, "ticks": d.dx_ticks, "semitones": d.dy_semi}));
            app.midi.selected.clear();
        }
    }
    trim_feedback(app, ui, g, &resp);
    if resp.clicked()
        && let Some(p) = resp.interact_pointer_pos()
    {
        match g.hit(p) {
            Some((i, _)) => {
                if ui.input(|x| x.modifiers.shift) {
                    if !app.midi.selected.contains(&i) {
                        app.midi.selected.push(i);
                    }
                } else {
                    app.midi.selected = vec![i];
                }
                if let Some(n) = sequence.notes.get(i) {
                    audition::tap(app, track, n.pitch, n.velocity);
                }
            }
            None if pencil => {
                let pitch = g.pitch_at(p.y).clamp(0, 127);
                let start = (((p.x - roll.min.x) / px_per_tick) as i64 / grid_ticks) * grid_ticks;
                let _ = app.run(
                    "midi.note_add",
                    json!({"clip": cid.0, "pitch": pitch, "start_ticks": start.max(0), "length_ticks": grid_ticks, "velocity": 100}),
                );
                app.midi.selected.clear();
            }
            None => app.midi.selected.clear(),
        }
    }
}

/// Over a note's trim zone, and through a trim drag, the pointer becomes a horizontal resize
/// cursor and a bracket marks the end being trimmed. The bracket's shape, not only its colour, says
/// which end it is.
fn trim_feedback(app: &SoundApp, ui: &Ui, g: &Roll<'_>, resp: &egui::Response) {
    let target = match &app.midi.drag {
        Some(d) => d.trim.map(|end| (d.index, end, d.dx_ticks)),
        None if app.midi.band.is_none() => resp.hover_pos().and_then(|p| g.hit(p)).and_then(|(i, end)| Some((i, end?, 0))),
        None => None,
    };
    let Some((i, end, dx)) = target else { return };
    let Some(n) = g.sequence.notes.get(i) else { return };
    ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
    let (start, length) = trimmed(n.start, n.length, end, dx, g.grid_ticks, trim_room(&g.sequence.notes, i));
    let r = g.note_rect(start, length, i32::from(n.pitch));
    // A square bracket on the end, its arms pointing into the note: `[` on the start, `]` on the end.
    let (x, inward) = match end {
        NoteEnd::Start => (r.min.x, 1.0),
        NoteEnd::End => (r.max.x, -1.0),
    };
    let arm = (4.0f32).min(r.width() / 2.0) * inward;
    let (top, bottom) = (r.min.y - 1.0, r.max.y + 1.0);
    let points = vec![pos2(x + arm, top), pos2(x, top), pos2(x, bottom), pos2(x + arm, bottom)];
    let t = Tokens::current();
    let painter = ui.painter().with_clip_rect(g.roll);
    // A halo in the window background keeps the bracket visible on light and dark notes alike.
    painter.add(Shape::line(points.clone(), Stroke::new(4.0, t.window_bg)));
    painter.add(Shape::line(points, Stroke::new(2.0, t.text)));
}

/// The piano keys left of the roll. Pressing one sounds its note on the track's instrument until the
/// button goes up or the pointer leaves the keys; sliding to another key plays that one instead.
/// The keys are one stop in the Tab order: Up and Down (Shift: an octave) choose a key, which is
/// announced, and Enter or Space sounds it for a moment. The key that sounds is lit, so the sound is
/// not the only sign that it played.
fn piano_keys(app: &mut SoundApp, ui: &mut Ui, g: &Roll<'_>, track: TrackId) {
    let t = Tokens::current();
    let id = ui.scope_id().with("midi_piano_keys");
    let cursor = app.midi.key.unwrap_or(60);
    let resp = ui.interact(g.keys, id, Sense::click_and_drag());
    let name =
        crate::localized_format!("Piano keys, {key}: press a key, or use Up, Down and Enter, to hear it", key = soundcraft_midi::note_name(cursor));
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
    if resp.has_focus() {
        // Up and Down choose a key here; they do not move egui's focus to another widget.
        let filter = egui::EventFilter { vertical_arrows: true, ..Default::default() };
        ui.memory_mut(|m| m.set_focus_lock_filter(id, filter));
        let moves = [
            (Modifiers::NONE, Key::ArrowUp, 1),
            (Modifiers::NONE, Key::ArrowDown, -1),
            (Modifiers::SHIFT, Key::ArrowUp, 12),
            (Modifiers::SHIFT, Key::ArrowDown, -12),
        ];
        if let Some(step) = moves.into_iter().find(|(m, k, _)| ui.input_mut(|i| i.consume_key(*m, *k))).map(|(.., step)| step) {
            let next = (i32::from(cursor) + step).clamp(0, 127);
            app.midi.key = u8::try_from(next).ok();
            // Keep the chosen key in view.
            let y = g.y_of(next);
            if y < g.roll.min.y {
                app.midi.scroll -= g.roll.min.y - y;
            } else if y + ROW_H > g.roll.max.y {
                app.midi.scroll += y + ROW_H - g.roll.max.y;
            }
            announce(app, soundcraft_midi::note_name(u8::try_from(next).unwrap_or(60)));
        }
    }
    // The pointer holds a key while the button is down on the keys and the pointer is over them.
    if resp.is_pointer_button_down_on()
        && let Some(p) = resp.interact_pointer_pos().filter(|p| g.keys.contains(*p))
        && let Ok(pitch) = u8::try_from(g.pitch_at(p.y).clamp(0, 127))
    {
        if !resp.has_focus() {
            resp.request_focus();
        }
        app.midi.key = Some(pitch);
        audition::hold(app, track, pitch);
    } else if resp.clicked() && !resp.clicked_by(PointerButton::Primary) {
        // Enter or Space on the focused keys.
        audition::tap(app, track, cursor, 100);
    } else if resp.clicked()
        && let Some(p) = resp.interact_pointer_pos().filter(|p| g.keys.contains(*p))
        && let Ok(pitch) = u8::try_from(g.pitch_at(p.y).clamp(0, 127))
    {
        // A press and release in one frame: no pass held the key, so the click sounds it.
        app.midi.key = Some(pitch);
        audition::clicked(app, track, pitch);
    }
    // Light the key that sounds, and ring the chosen one while the keys have the focus.
    let painter = ui.painter().with_clip_rect(g.keys);
    let key_rect = |pitch: u8| Rect::from_min_size(pos2(g.keys.min.x, g.y_of(i32::from(pitch))), vec2(KEY_W - 2.0, ROW_H - 1.0));
    if let Some(pitch) = app.midi.audition.sounding(track) {
        painter.rect_filled(key_rect(pitch), 1.0, t.mode_on);
    }
    if resp.has_focus() {
        // Inside the key: the ring is drawn outside its rect, and the keys' edge would clip it.
        crate::widgets::focus_ring(&painter, key_rect(app.midi.key.unwrap_or(60)).shrink(3.0));
    }
}

/// Keyboard: select all, move and delete notes.
fn note_keys(app: &mut SoundApp, ui: &mut Ui, g: &Roll<'_>, cid: ClipId) {
    let Roll { sequence, roll, grid_ticks, .. } = *g;
    // Keyboard: Cmd+A select all; arrows transpose (Shift = octave) and move by the grid.
    if ui.rect_contains_pointer(roll) && !crate::framework::widget_has_keyboard(ui.ctx()) {
        let (all, up, down, left, right, shift) = ui.input(|i| {
            let arrows = !i.modifiers.alt && !i.modifiers.command && !i.modifiers.ctrl;
            (
                i.modifiers.command && i.key_pressed(egui::Key::A),
                arrows && i.key_pressed(egui::Key::ArrowUp),
                arrows && i.key_pressed(egui::Key::ArrowDown),
                arrows && !i.modifiers.shift && i.key_pressed(egui::Key::ArrowLeft),
                arrows && !i.modifiers.shift && i.key_pressed(egui::Key::ArrowRight),
                i.modifiers.shift,
            )
        });
        if all {
            app.midi.selected = (0..sequence.notes.len()).collect();
        }
        let semi = if up {
            1
        } else if down {
            -1
        } else {
            0
        } * if shift { 12 } else { 1 };
        let ticks = if right {
            grid_ticks
        } else if left {
            -grid_ticks
        } else {
            0
        };
        if (semi != 0 || ticks != 0) && !app.midi.selected.is_empty() {
            let moved = app.run("midi.notes_move", json!({"clip": cid.0, "indices": app.midi.selected, "ticks": ticks, "semitones": semi}));
            // The engine re-sorts the notes: follow the moved ones to their new indices, so the
            // selection never points at other notes and the arrows can keep nudging it.
            app.midi.selected = moved.ok().and_then(|v| serde_json::from_value(v["indices"].clone()).ok()).unwrap_or_default();
        }
    }
    if !app.midi.selected.is_empty()
        && !crate::framework::widget_has_keyboard(ui.ctx())
        && ui.input(|i| i.key_pressed(egui::Key::Delete) || i.key_pressed(egui::Key::Backspace))
    {
        let _ = app.run("midi.note_delete", json!({"clip": cid.0, "indices": app.midi.selected}));
        app.midi.selected.clear();
    }
}

/// The velocity lane under the roll.
fn velocity_lane(app: &mut SoundApp, ui: &mut Ui, g: &Roll<'_>, cid: ClipId, base: Color32, label_x: f32) {
    let Roll { sequence, vel, .. } = *g;
    let t = Tokens::current();
    // Velocity lane.
    ui.painter().rect_filled(vel, 0.0, Color32::from_rgb(28, 28, 30));
    ui.painter().text(pos2(label_x, vel.center().y), Align2::LEFT_CENTER, crate::localization::text("Velocity"), regular(10.0), t.text_dim);
    let vresp = ui.interact(vel, ui.scope_id().with(("vel", cid.0)), Sense::click_and_drag());
    for (i, n) in sequence.notes.iter().enumerate() {
        let x = g.x_of(n.start);
        let h = (vel.height() - 4.0) * f32::from(n.velocity) / 127.0;
        let col = if app.midi.selected.contains(&i) { Color32::WHITE } else { base };
        ui.painter().line_segment([pos2(x + 1.0, vel.max.y - 2.0), pos2(x + 1.0, vel.max.y - 2.0 - h)], Stroke::new(3.0, col));
        ui.painter().circle_filled(pos2(x + 1.0, vel.max.y - 2.0 - h), 2.5, col);
    }
    if (vresp.clicked() || vresp.dragged())
        && let Some(p) = vresp.interact_pointer_pos()
        && let Some((i, n)) = sequence.notes.iter().enumerate().min_by_key(|(_, n)| ((g.x_of(n.start) - p.x).abs() * 10.0) as i64)
        && (g.x_of(n.start) - p.x).abs() < 8.0
    {
        let v = (((vel.max.y - 2.0 - p.y) / (vel.height() - 4.0)) * 127.0).round().clamp(1.0, 127.0) as i64;
        let _ = app.engine.execute_merged("midi.note_edit", &json!({"clip": cid.0, "index": i, "velocity": v}), &format!("vel:{}", cid.0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_lines_are_bounded_by_the_roll_width_not_the_clip_length() {
        let sixteenth = TICKS_PER_QUARTER / 4;
        // A 1000 pt roll showing a 4-bar clip: every sixteenth is 16 pt apart and drawn.
        assert_eq!(grid_stride(sixteenth, 1000.0 / (16.0 * TICKS_PER_QUARTER as f32)), sixteenth);
        // The same roll over a clip a billion ticks long: at most a line every 4 pt.
        let (len, px_per_tick) = (1_000_000_000i64, 1000.0 / 1_000_000_000.0f32);
        let step = grid_stride(sixteenth, px_per_tick);
        assert_eq!(step % (TICKS_PER_QUARTER * 4), 0, "lines fall on bars");
        assert!((len / step) <= 251, "{} lines", len / step);
        // a dotted quarter grid (1440 ticks): every line is also a grid position
        let dotted = TICKS_PER_QUARTER * 3 / 2;
        let step = grid_stride(dotted, px_per_tick);
        assert_eq!((step % dotted, step % (TICKS_PER_QUARTER * 4)), (0, 0), "lines are snap positions on bars: {step}");
        assert!((len / step) <= 251, "{} lines", len / step);
        assert!(grid_stride(0, 0.0) >= TICKS_PER_QUARTER * 4, "a zero grid or width still advances");
    }

    #[test]
    fn a_trim_moves_only_the_dragged_end() {
        let (start, length, grid) = (960, 480, 120);
        for dx in [-2000, -240, 0, 240, 2000] {
            let (s, l) = trimmed(start, length, NoteEnd::Start, dx, grid, (0, i64::MAX));
            assert_eq!(s + l, start + length, "a start trim by {dx} keeps the end");
            assert!(s >= 0 && l >= grid, "a start trim by {dx} keeps the note on the timeline and at least a grid step long");
            let (s, l) = trimmed(start, length, NoteEnd::End, dx, grid, (0, i64::MAX));
            assert_eq!(s, start, "an end trim by {dx} keeps the start");
            assert!(l >= grid, "an end trim by {dx} keeps the note at least a grid step long");
        }
        // A note shorter than the grid can still be trimmed without growing past what was asked.
        let (s, l) = trimmed(100, 30, NoteEnd::Start, -50, 120, (0, i64::MAX));
        assert!(s < 100 && s + l == 130);
    }

    #[test]
    fn a_trim_stops_at_the_next_note_of_the_same_pitch() {
        let note = |pitch, start, length| soundcraft_midi::Note { pitch, velocity: 100, release_velocity: 64, channel: 0, start, length };
        // C at 0–480, C at 960–1440, and a D across both that must not limit them.
        let notes = [note(60, 0, 480), note(60, 960, 480), note(62, 0, 2000)];
        let (s, l) = trimmed(0, 480, NoteEnd::End, 5000, 120, trim_room(&notes, 0));
        assert!(s + l <= 960, "the first C stops before the second: ends at {}", s + l);
        assert!(s + l > 480, "but still grows");
        let (s, _) = trimmed(960, 480, NoteEnd::Start, -5000, 120, trim_room(&notes, 1));
        assert!((480..960).contains(&s), "the second C stops after the first: starts at {s}");
        let (_, l) = trimmed(0, 2000, NoteEnd::End, 500, 120, trim_room(&notes, 2));
        assert!(l > 2000, "other pitches don't limit a trim");
        // A C inside a longer C can't grow at either end.
        let nested = [note(60, 0, 2000), note(60, 480, 480)];
        let (_, l) = trimmed(480, 480, NoteEnd::End, 500, 120, trim_room(&nested, 1));
        assert!(l <= 480, "a nested note's end adds no overlap: length {l}");
        let (s, _) = trimmed(480, 480, NoteEnd::Start, -500, 120, trim_room(&nested, 1));
        assert!(s >= 480, "nor does its start: starts at {s}");
    }

    #[test]
    fn the_other_selected_notes_stay_selected_after_a_re_sort() {
        let note = |start| soundcraft_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start, length: 10 };
        // The note trimmed from 300 now sorts first; the selected note at 100 moved up a place.
        let notes = [note(50), note(100), note(200)];
        assert_eq!(reselected(&notes, &[note(200)], 0), [0, 2]);
    }

    #[test]
    fn every_note_keeps_a_middle_that_moves_it() {
        for width in [3.0f32, 10.0, 40.0, 400.0] {
            assert!(2.0 * trim_zone(width) < width, "a {width} pt note has a middle outside its trim zones");
        }
        assert!(trim_zone(400.0) > trim_zone(3.0), "wide notes get a larger zone than narrow ones");
    }

    #[test]
    fn switching_clip_drops_selection_and_gestures() {
        let mut st = MidiEditorState { selected: vec![0, 2], clip: Some(ClipId(1)), band: Some(pos2(1.0, 2.0)), ..Default::default() };
        st.switch_clip(ClipId(1));
        assert_eq!(st.selected, vec![0, 2]);
        st.switch_clip(ClipId(2));
        assert!(st.selected.is_empty());
        assert!(st.drag.is_none() && st.band.is_none());
        assert_eq!(st.clip, Some(ClipId(2)));
    }
}
