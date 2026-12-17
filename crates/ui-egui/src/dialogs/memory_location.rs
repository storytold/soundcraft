//! The memory-location dialog: a new marker's fields before it is added, or an existing one's to edit.

use crate::theme::{Tokens, mono};
use egui::{Color32, Id, Sense, Stroke, StrokeKind, TextEdit, Ui, vec2};
use serde_json::{Value, json};
use soundcraft_engine::Engine;
use soundcraft_model::{MarkerId, MarkerKind, Session};
use soundcraft_time::{MAX_POSITION, Samples, TimeFormat};

/// Colours offered for a memory location, each with the name its swatch is announced by.
pub const SWATCHES: [(&str, [u8; 3]); 8] = [
    ("Red", [214, 64, 58]),
    ("Orange", [232, 135, 40]),
    ("Yellow", [222, 196, 52]),
    ("Green", [72, 176, 84]),
    ("Teal", [40, 166, 160]),
    ("Blue", [58, 116, 222]),
    ("Purple", [138, 84, 206]),
    ("Pink", [214, 90, 160]),
];

/// The marker rulers' names, for rulers 1 to 5.
const RULER_NAMES: [&str; 5] = ["Markers", "Markers 2", "Markers 3", "Markers 4", "Markers 5"];

/// The dialog's values. `id` is None while the location does not exist yet: OK adds it.
#[derive(Debug, Clone)]
pub struct Location {
    pub id: Option<MarkerId>,
    pub name: String,
    pub number: u32,
    pub kind: MarkerKind,
    /// Start and end as typed in `format`, the main counter's.
    pub start: String,
    pub end: String,
    pub format: TimeFormat,
    pub color: Option<[u8; 3]>,
    pub comments: String,
    /// The marker ruler the location is on.
    pub ruler: u8,
    /// The marker rulers to choose from: those shown, and the location's own.
    rulers: Vec<u8>,
    /// The timeline selection when the dialog opened, if not empty: the range a switch to Selection takes.
    selection: Option<(Samples, Samples)>,
    /// The colour the location had when the dialog opened, offered for the whole edit.
    original_color: Option<[u8; 3]>,
    /// The text each time field opened with and the exact position it stands for, which its text can round.
    filled: [(String, Samples); 2],
    /// Whether the Name field has taken the focus it starts with.
    focused: bool,
    /// An existing location's values when the dialog opened, so OK sends only what was changed.
    was: Option<Was>,
    /// Start, End and `filled` from before a switch to Selection took the timeline selection, put
    /// back when Type leaves Selection with the taken range untouched.
    before_take: Option<(String, String, [(String, Samples); 2])>,
}

/// An existing location's values when its dialog opened.
#[derive(Debug, Clone)]
struct Was {
    name: String,
    number: u32,
    kind: MarkerKind,
    start: Samples,
    end: Samples,
    color: Option<[u8; 3]>,
    comments: String,
    ruler: u8,
}

impl Location {
    fn with(s: &Session, id: Option<MarkerId>, name: String, number: u32, kind: MarkerKind, range: (Samples, Samples)) -> Location {
        let format = s.edit.main_counter;
        let (start, end) = (s.format_position(range.0, format), s.format_position(range.1, format));
        Location {
            id,
            name,
            number,
            kind,
            filled: [(start.clone(), range.0), (end.clone(), range.1)],
            start,
            end,
            format,
            color: None,
            comments: String::new(),
            ruler: 1,
            rulers: Vec::new(),
            selection: Some((s.edit.selection.start, s.edit.selection.end)).filter(|(a, b)| b > a && *a >= 0),
            original_color: None,
            focused: false,
            was: None,
            before_take: None,
        }
    }

    /// Lists the marker rulers shown in the Edit window, and `self.ruler` even when hidden.
    fn with_rulers(mut self, s: &Session) -> Location {
        let shown = |lane: u8| {
            let id = if lane == 1 { "markers".to_string() } else { format!("markers{lane}") };
            s.edit.rulers.contains(&id)
        };
        self.rulers = (1..=5).filter(|l| shown(*l) || *l == self.ruler).collect();
        self
    }

    /// Takes the timeline selection's range when Type becomes Selection, if neither position was typed in
    /// and the location was not already a selection, whose own range stays.
    fn take_selection(&mut self, s: &Session) {
        let untouched = self.start == self.filled[0].0 && self.end == self.filled[1].0;
        if self.was.as_ref().is_some_and(|w| w.kind == MarkerKind::Selection) {
            return;
        }
        if let Some((a, b)) = self.selection
            && untouched
        {
            let (start, end) = (s.format_position(a, self.format), s.format_position(b, self.format));
            self.before_take = Some((self.start.clone(), self.end.clone(), self.filled.clone()));
            self.filled = [(start.clone(), a), (end.clone(), b)];
            (self.start, self.end) = (start, end);
        }
    }

    /// Puts back the position the dialog had before a switch to Selection took the timeline
    /// selection, when Type leaves Selection and neither taken position was typed over.
    fn give_back_selection(&mut self) {
        let untouched = self.start == self.filled[0].0 && self.end == self.filled[1].0;
        if let Some((start, end, filled)) = self.before_take.take()
            && untouched
        {
            (self.start, self.end, self.filled) = (start, end, filled);
        }
    }

    /// A new location of `kind` at `at` on `ruler`, or where `markers.add` would put it: the edit
    /// selection for a selection, else the playhead while playing or the selection start.
    pub fn new(e: &Engine, kind: MarkerKind, at: Option<Samples>, ruler: u8) -> Location {
        let s = e.session();
        let sel = s.edit.selection;
        let range = match at {
            Some(a) => (a, a),
            None if kind == MarkerKind::Selection => (sel.start, sel.end),
            None if e.transport.playing => (e.transport.position, e.transport.position),
            None => (sel.start, sel.start),
        };
        let number = soundcraft_engine::free_marker_number(s);
        let mut d = Location::with(s, None, format!("Marker {number}"), number, kind, (range.0.max(0), range.1.max(range.0).max(0)));
        d.ruler = ruler.clamp(1, 5);
        d.with_rulers(s)
    }

    /// The existing location `id`'s values; None when it is gone.
    pub fn edit(s: &Session, id: MarkerId) -> Option<Location> {
        let m = s.marker(id)?;
        let mut d = Location::with(s, Some(id), m.name.clone(), m.number, m.kind, (m.start, m.end));
        d.color = m.color;
        d.original_color = m.color;
        d.comments = m.comments.clone();
        d.ruler = m.ruler.clamp(1, 5);
        d.was = Some(Was {
            name: d.name.clone(),
            number: m.number,
            kind: m.kind,
            start: m.start,
            end: m.end,
            color: m.color,
            comments: m.comments.clone(),
            ruler: d.ruler,
        });
        // A track-owned marker is drawn on its track, regardless of its stored ruler number.
        Some(if m.track.is_none() { d.with_rulers(s) } else { d })
    }

    /// The position typed in field `i` (0 start, 1 end), parsed once; the exact one it opened with
    /// while unchanged. It may be one no location can have, which `checked` refuses when it is sent.
    fn position(&self, s: &Session, i: usize) -> Option<Samples> {
        let text = if i == 0 { &self.start } else { &self.end };
        if *text == self.filled[i].0 {
            return Some(self.filled[i].1);
        }
        s.parse_position(text, self.format).ok()
    }

    /// Which of kind, start and end OK sends: all three for a new location; for an edit, those
    /// changed. When the user changed the location's place after another command moved it, OK sends
    /// the kind and each position the dialog shows that differ from the moved location's, so the
    /// engine saves the range checked here rather than one half typed and the other half moved, while
    /// what the move left as shown stays the engine's: a kind sent unchanged would make a ranged marker a point.
    fn sends(&self, s: &Session, start: Samples, end: Samples) -> [bool; 3] {
        let selection = self.kind == MarkerKind::Selection;
        let Some((id, was)) = self.id.zip(self.was.as_ref()) else { return [true; 3] };
        let kind = self.kind != was.kind;
        let reshaped = kind || start != was.start || (selection && end != was.end);
        let moved = s.marker(id).filter(|m| reshaped && (m.kind, m.start, m.end) != (was.kind, was.start, was.end));
        match moved {
            // A type the user chose that shows a point still makes a moved ranged location one.
            Some(m) => [self.kind != m.kind || (kind && !selection && m.end != m.start), start != m.start, selection && end != m.end],
            None => [kind, kind || start != was.start, selection && (kind || end != was.end)],
        }
    }

    /// The start and end OK would save and which of kind, start and end it sends, or why OK can't be
    /// pressed yet. Only what OK sends is checked, so an edit is not held up by a field it leaves alone.
    fn checked(&self, s: &Session) -> Result<(Samples, Samples, [bool; 3]), &'static str> {
        let renumbered = self.was.as_ref().is_none_or(|w| w.number != self.number);
        if renumbered && s.markers.iter().any(|m| m.number == self.number && Some(m.id) != self.id) {
            return Err("Another memory location already has this number.");
        }
        let selection = self.kind == MarkerKind::Selection;
        let start = self.position(s, 0).ok_or("The start is not a position.")?;
        let end = if selection { self.position(s, 1).ok_or("The end is not a position.")? } else { start };
        let sends = self.sends(s, start, end);
        let refused = |v: Samples, sent: bool, not: &'static str, late: &'static str| match v {
            _ if !sent => Ok(()),
            v if v < 0 => Err(not),
            v if v > MAX_POSITION => Err(late),
            _ => Ok(()),
        };
        refused(start, sends[1], "The start is not a position.", "The start is later than a session can reach.")?;
        if selection {
            refused(end, sends[2], "The end is not a position.", "The end is later than a session can reach.")?;
            if end < start {
                return Err("The end is before the start.");
            }
        }
        Ok((start, end, sends))
    }

    /// Why OK can't be pressed yet, if it can't.
    fn problem(&self, s: &Session) -> Option<&'static str> {
        self.checked(s).err()
    }

    /// The command OK runs: `markers.add` with every field for a new location, so it is one undo
    /// step, or `markers.edit` with only the fields changed for an existing one, so a rename keeps a
    /// range the dialog does not show. An edit that changed nothing is `markers.edit` with only `id`.
    pub fn command(&self, s: &Session) -> Option<(String, Value)> {
        let (start, end, sends) = self.checked(s).ok()?;
        let kind = match self.kind {
            MarkerKind::Marker => "marker",
            MarkerKind::Selection => "selection",
            MarkerKind::None => "none",
        };
        let Some((id, was)) = self.id.zip(self.was.as_ref()) else {
            let p = json!({"name": self.name, "number": self.number, "kind": kind, "start": start, "end": end,
                "comments": self.comments, "color": self.color, "ruler": self.ruler});
            return Some(("markers.add".into(), p));
        };
        let mut p = json!({"id": id.0});
        if self.name != was.name {
            p["rename"] = json!(self.name);
        }
        if self.number != was.number {
            p["renumber"] = json!(self.number);
        }
        if self.comments != was.comments {
            p["comments"] = json!(self.comments);
        }
        if self.color != was.color {
            p["color"] = json!(self.color);
        }
        if self.ruler != was.ruler {
            p["ruler"] = json!(self.ruler);
        }
        for (sent, key, value) in [(sends[0], "kind", json!(kind)), (sends[1], "start", json!(start)), (sends[2], "end", json!(end))] {
            if sent {
                p[key] = value;
            }
        }
        Some(("markers.edit".into(), p))
    }
}

/// Draws the dialog's fields and its Cancel/OK row; the command to run once OK (or Enter) is pressed.
pub fn form(ui: &mut Ui, s: &Session, d: &mut Location, enter: bool) -> Option<(String, Value)> {
    let comments_id = Id::unique("memory_location_comments");
    // Enter in Comments starts a new line, so it does not press OK.
    let enter = enter && !ui.memory(|m| m.has_focus(comments_id));
    egui::Grid::new("memory_location").num_columns(2).spacing(vec2(10.0, 8.0)).show(ui, |ui| {
        let label = ui.label(crate::localization::text("Name"));
        let mut name = TextEdit::singleline(&mut d.name).desired_width(240.0).show(ui);
        name.response.response = name.response.response.labelled_by(label.id);
        // Name takes the focus in the first pass without an Enter: a single-line field gives the focus up on Enter, and
        // the add-marker key that opened the dialog is still in its first pass's input.
        if !d.focused && !ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            d.focused = true;
            name.response.response.request_focus();
            let all = egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(d.name.chars().count()));
            name.state.cursor.set_char_range(Some(all));
            name.state.store(ui.ctx(), name.response.response.id);
        }
        ui.end_row();

        let label = ui.label(crate::localization::text("Number"));
        ui.add(egui::DragValue::new(&mut d.number).range(1..=u32::MAX)).labelled_by(label.id);
        ui.end_row();

        ui.label(crate::localization::text("Type"));
        let was = d.kind;
        ui.horizontal(|ui| {
            ui.radio_value(&mut d.kind, MarkerKind::Marker, crate::localization::text("Marker"));
            ui.radio_value(&mut d.kind, MarkerKind::Selection, crate::localization::text("Selection"));
            ui.radio_value(&mut d.kind, MarkerKind::None, crate::localization::text("None"));
        });
        ui.end_row();
        if was != MarkerKind::Selection && d.kind == MarkerKind::Selection {
            d.take_selection(s);
        } else if was == MarkerKind::Selection && d.kind != MarkerKind::Selection {
            d.give_back_selection();
        }

        let label = ui.label(crate::localization::text("Start"));
        ui.horizontal(|ui| {
            ui.add(TextEdit::singleline(&mut d.start).font(mono(13.0)).desired_width(150.0)).labelled_by(label.id);
            ui.label(crate::localization::text(d.format.label()));
        });
        ui.end_row();

        if d.kind == MarkerKind::Selection {
            let label = ui.label(crate::localization::text("End"));
            ui.horizontal(|ui| {
                ui.add(TextEdit::singleline(&mut d.end).font(mono(13.0)).desired_width(150.0)).labelled_by(label.id);
                ui.label(crate::localization::text(d.format.label()));
            });
            ui.end_row();
        }

        // The ruler choice shows only when there is more than one ruler to put the location on.
        if d.rulers.len() > 1 {
            let label = ui.label(crate::localization::text("Ruler"));
            let name = |lane: u8| crate::localization::text(RULER_NAMES[usize::from(lane.clamp(1, 5) - 1)]);
            egui::ComboBox::from_id_salt("memory_location_ruler")
                .selected_text(name(d.ruler))
                .show_ui(ui, |ui| {
                    for lane in d.rulers.clone() {
                        ui.selectable_value(&mut d.ruler, lane, name(lane));
                    }
                })
                .response
                .labelled_by(label.id);
            ui.end_row();
        }

        ui.label(crate::localization::text("Color"));
        ui.horizontal(|ui| colour_row(ui, &mut d.color, d.original_color));
        ui.end_row();

        let label = ui.label(crate::localization::text("Comments"));
        ui.add(TextEdit::multiline(&mut d.comments).id(comments_id).desired_rows(3).desired_width(240.0)).labelled_by(label.id);
        ui.end_row();
    });
    let problem = d.problem(s);
    if let Some(p) = problem {
        ui.label(egui::RichText::new(crate::localization::text(p)).small().color(Tokens::current().text_dim));
    }
    if !super::buttons_enabled(ui, "OK", enter, problem.is_none()) {
        return None;
    }
    let command = d.command(s);
    // OK on an edit that changed nothing closes the dialog like Cancel, so it leaves no empty undo step.
    if command.as_ref().is_some_and(|(_, p)| p.as_object().is_some_and(|o| o.len() == 1)) {
        ui.ctx().memory_mut(|m| m.data.insert_temp(Id::unique("dlg_cancel"), true));
        return None;
    }
    command
}

/// "No color" and one swatch per colour; the chosen one is outlined and ticked, so the choice does not rest on colour.
/// The name of the focused colour, else the chosen one, shows as text after the row.
fn colour_row(ui: &mut Ui, color: &mut Option<[u8; 3]>, original: Option<[u8; 3]>) {
    let none = ui.selectable_label(color.is_none(), crate::localization::text("No color"));
    if none.clicked() {
        *color = None;
    }
    let mut offered: Vec<(&str, [u8; 3])> = SWATCHES.to_vec();
    // A colour set elsewhere stays offered for the whole edit, so picking another can be undone here.
    if let Some(c) = original
        && !SWATCHES.iter().any(|s| s.1 == c)
    {
        offered.push(("Original color", c));
    }
    let mut focused = none.has_focus().then_some("No color");
    for (name, rgb) in &offered {
        let resp = swatch(ui, name, *rgb, *color == Some(*rgb));
        if resp.clicked() {
            *color = Some(*rgb);
        }
        if resp.has_focus() {
            focused = Some(*name);
        }
    }
    let chosen = color.map_or(Some("No color"), |c| offered.iter().find(|o| o.1 == c).map(|o| o.0));
    if let Some(name) = focused.or(chosen) {
        ui.label(crate::localization::text(name));
    }
}

fn swatch(ui: &mut Ui, name: &str, rgb: [u8; 3], on: bool) -> egui::Response {
    let t = Tokens::current();
    let name = crate::localization::text(name);
    let (r, resp) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, ui.is_enabled(), on, name));
    let p = ui.painter();
    p.rect_filled(r.shrink(2.0), 3.0, Color32::from_rgb(rgb[0], rgb[1], rgb[2]));
    if on {
        p.rect_stroke(r, 3.0, Stroke::new(2.0, t.text), StrokeKind::Inside);
        // A tick in black or white, whichever stands out from the swatch.
        let light = u32::from(rgb[0]) * 299 + u32::from(rgb[1]) * 587 + u32::from(rgb[2]) * 114 > 140_000;
        let ink = if light { Color32::BLACK } else { Color32::WHITE };
        let c = r.center();
        p.line_segment([c + vec2(-4.0, 0.0), c + vec2(-1.0, 3.0)], Stroke::new(2.0, ink));
        p.line_segment([c + vec2(-1.0, 3.0), c + vec2(4.0, -3.0)], Stroke::new(2.0, ink));
    }
    if resp.has_focus() {
        p.rect_stroke(r.expand(2.0), 4.0, Stroke::new(1.5, t.accent), StrokeKind::Outside);
    }
    resp.on_hover_text(name)
}
