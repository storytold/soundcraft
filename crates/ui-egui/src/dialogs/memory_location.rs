//! The memory-location dialog: a new marker's fields before it is added, or an existing one's to edit. It is shown as
//! craft-ui's shared parameter dialog on the app's dialog host (see `setup_forms`); this module holds its values, its
//! rows and the rules between them.

use crate::controls::EditorUi as _;
use craft_theme::Srgba;
use craft_ui::choice::{RadioGroup, Swatch};
use craft_ui::contract::{Bind, Gap, Outcome as _, Show as _, ShowContainer as _};
use craft_ui::layout_components::Row;
use craft_ui::patterns::form_dialogs::{DialogFields, FieldValue, HostedParamDialog, Param, ParamKind};
use egui::Ui;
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
    /// An existing location's values when the dialog opened, so OK sends only what was changed.
    was: Option<Was>,
    /// Start, End and `filled` from before a switch to Selection took the timeline selection, put
    /// back when Type leaves Selection with the taken range untouched.
    before_take: Option<(String, String, [(String, Samples); 2])>,
    /// The form's values when its OK was refused, and why: the form shows the reason under its rows until a value changes,
    /// so the dialog's own line about the values steps aside until then, or until that reason no longer holds.
    refused: Option<(Value, &'static str)>,
    /// Tells this dialog apart from every other memory-location dialog, so its form on the dialog host is its own.
    serial: u64,
    /// Whether the last pass found the Comments box full, so a pass says so once, when it fills up. None before the first
    /// pass, which takes the comment the dialog opened with: a location that opens full is not announced. Kept apart from
    /// `comments`, which an OK that was refused stores before the next pass.
    comments_full: Option<bool>,
    /// The form's Color is not a colour (a component outside 0 to 255, say, set through the dialog host): refused, as
    /// the command refuses it, and the location keeps `color`.
    bad_color: bool,
    /// Why OK can't be pressed, and the form's values that holds for, so the form's OK follows the values it has: a
    /// value changed since (by a host client, before the next pass) leaves OK to the check of the values OK files.
    verdict: Verdict,
}

/// Why OK can't be pressed, if it can't, and the form's values that holds for; shared with the form's OK.
pub(super) type Verdict = std::sync::Arc<std::sync::Mutex<(Value, Option<String>)>>;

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
            was: None,
            before_take: None,
            refused: None,
            serial: NEXT_SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            comments_full: None,
            bad_color: false,
            verdict: Verdict::default(),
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
    /// selection for a selection, else the playhead while playing or where Play starts.
    pub fn new(e: &Engine, kind: MarkerKind, at: Option<Samples>, ruler: u8) -> Location {
        let s = e.session();
        let sel = s.edit.selection;
        let playhead = if e.transport.playing { e.transport.position } else { soundcraft_engine::playback_range(s).start };
        let range = match at {
            Some(a) => (a, a),
            None if kind == MarkerKind::Selection => (sel.start, sel.end),
            None => (playhead, playhead),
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
        if self.bad_color {
            return Err("The color must be three whole numbers from 0 to 255.");
        }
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

/// The serial the next memory-location dialog takes.
static NEXT_SERIAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// The kinds a location can be, by the id its Type option carries in the form.
const KINDS: [(MarkerKind, &str, &str); 3] =
    [(MarkerKind::Marker, "marker", "Marker"), (MarkerKind::Selection, "selection", "Selection"), (MarkerKind::None, "none", "None")];

/// The id of `kind`'s Type option.
fn kind_id(kind: MarkerKind) -> &'static str {
    KINDS.iter().find(|k| k.0 == kind).map_or("marker", |k| k.1)
}

/// The form's Color: `[r, g, b]` with each from 0 to 255, or null (or no value) for no colour. Anything else is not a
/// colour, as the command reads its `color`.
fn color_in(fields: &DialogFields) -> Result<Option<[u8; 3]>, ()> {
    let rgb = match fields.get("color") {
        None | Some(FieldValue::Json(Value::Null)) => return Ok(None),
        Some(FieldValue::Json(Value::Array(rgb))) if rgb.len() == 3 => rgb,
        Some(_) => return Err(()),
    };
    let mut c = [0u8; 3];
    for (slot, v) in c.iter_mut().zip(rgb) {
        *slot = v.as_u64().and_then(|v| u8::try_from(v).ok()).ok_or(())?;
    }
    Ok(Some(c))
}

/// `fields` as a value to compare: the key of the verdict each pass stores for the form's OK, and what the form filed
/// when its OK was refused.
pub(super) fn snapshot(fields: &DialogFields) -> Value {
    serde_json::to_value(fields).unwrap_or(Value::Null)
}

/// Whether `comments` is as long as a location's Comments can be.
fn is_full(comments: &str) -> bool {
    comments.chars().count() >= soundcraft_model::MAX_COMMENT_CHARS
}

/// What the dialog says of a full Comments box.
fn full_line() -> String {
    crate::localized_format!("Comments can hold {} characters", soundcraft_model::MAX_COMMENT_CHARS)
}

/// The form value of `color`.
fn color_value(color: Option<[u8; 3]>) -> FieldValue {
    FieldValue::Json(color.map_or(Value::Null, |c| json!(c)))
}

impl Location {
    /// The command the dialog answers for, the key of its shared form: a new location is added, an existing one edited.
    pub(super) fn key(&self) -> &'static str {
        if self.id.is_none() { "markers.add" } else { "markers.edit" }
    }

    /// Tells this dialog apart from every other memory-location dialog.
    pub(super) fn serial(&self) -> u64 {
        self.serial
    }

    /// The form's rows. Labels and option names are English keys, shown in the interface language.
    pub(super) fn params(&self) -> Vec<Param> {
        let text = |s: &str| crate::localization::text(s).to_owned();
        let kinds = KINDS.iter().map(|k| (k.1.to_owned(), text(k.2).into())).collect();
        let rulers = self.rulers.iter().map(|l| (l.to_string(), text(RULER_NAMES[usize::from(l.clamp(&1, &5) - 1)]).into())).collect();
        let format = text(self.format.label());
        let original = self.original_color;
        vec![
            // Name takes the focus with its text selected, so typing replaces it.
            Param::new("name", text("Name"), ParamKind::text(self.name.clone())).select_on_focus(),
            Param::new("number", text("Number"), ParamKind::int(Some(1), Some(i64::from(u32::MAX)), i64::from(self.number))),
            Param::new("kind", text("Type"), ParamKind::radio(kinds, Some(kind_id(self.kind).to_owned()))).options_after_caption(),
            Param::new("start", text("Start"), ParamKind::text(self.start.clone())).mono(),
            Param::read_only_text("start_format", "", format.clone()).beside_previous(),
            Param::new("end", text("End"), ParamKind::text(self.end.clone())).mono().visible_when("kind", "selection"),
            Param::read_only_text("end_format", "", format).beside_previous().visible_when("kind", "selection"),
            // The ruler choice shows only when there is more than one ruler to put the location on.
            Param::new("ruler", text("Ruler"), ParamKind::choice(rulers, Some(self.ruler.to_string()))).shown(self.rulers.len() > 1),
            Param::custom("color", text("Color"), move |ui, fields, _| {
                // A value that is not a colour (set through the dialog host) shows no swatch chosen, so picking any one,
                // No color included, replaces it.
                let was = color_in(fields).ok();
                let mut color = was;
                let row = ui.horizontal(|ui| colour_row(ui, &mut color, original)).inner;
                if let Some(c) = color
                    && color != was
                {
                    fields.set("color", color_value(c));
                }
                row
            }),
            // Over the box, not in the notes under the rows: a long text makes the box taller than the dialog shows.
            Param::read_only_text("comments_full", "", full_line()).full_width().shown(is_full(&self.comments)),
            // Enter in Comments starts a new line, so it does not press OK.
            Param::new("comments", text("Comments"), ParamKind::text(self.comments.clone()))
                .multiline(3)
                .max_chars(soundcraft_model::MAX_COMMENT_CHARS),
        ]
    }

    /// The dialog's values as the form's fields.
    pub(super) fn fields(&self) -> DialogFields {
        DialogFields::from_pairs([
            ("name", FieldValue::Text(self.name.clone())),
            ("number", FieldValue::Int(i64::from(self.number))),
            ("kind", FieldValue::Text(kind_id(self.kind).to_owned())),
            ("start", FieldValue::Text(self.start.clone())),
            ("end", FieldValue::Text(self.end.clone())),
            ("ruler", FieldValue::Text(self.ruler.to_string())),
            ("color", color_value(self.color)),
            ("comments", FieldValue::Text(self.comments.clone())),
        ])
    }

    /// Takes the form's `fields` into the dialog's values, and follows a change of Type: a switch to Selection takes the
    /// timeline selection, a switch away gives back what it took. True when that changed Start or End.
    pub(super) fn store(&mut self, s: &Session, fields: &DialogFields) -> bool {
        let text = |key: &str, into: &mut String| {
            if let Some(t) = fields.text(key) {
                t.clone_into(into);
            }
        };
        text("name", &mut self.name);
        text("comments", &mut self.comments);
        text("start", &mut self.start);
        text("end", &mut self.end);
        // The row keeps the number in 1..=u32::MAX and the ruler among those offered; anything else keeps the old one.
        if let Some(n) = fields.int("number").and_then(|n| u32::try_from(n).ok()).filter(|n| *n >= 1) {
            self.number = n;
        }
        if let Some(r) = fields.text("ruler").and_then(|r| r.parse().ok()).filter(|r| self.rulers.contains(r)) {
            self.ruler = r;
        }
        match color_in(fields) {
            Ok(c) => (self.color, self.bad_color) = (c, false),
            Err(()) => self.bad_color = true,
        }
        let was = self.kind;
        if let Some(k) = fields.text("kind").and_then(|id| KINDS.iter().find(|k| k.1 == id)) {
            self.kind = k.0;
        }
        let place = (self.start.clone(), self.end.clone());
        if was != MarkerKind::Selection && self.kind == MarkerKind::Selection {
            self.take_selection(s);
        } else if was == MarkerKind::Selection && self.kind != MarkerKind::Selection {
            self.give_back_selection();
        }
        place != (self.start.clone(), self.end.clone())
    }

    /// One pass of the open form: takes its values, puts back a Start and End a change of Type moved, and lets OK be
    /// pressed only while the values can be sent, saying why not under the rows. The Comments box takes what a comment
    /// can hold and no more, so a pasted text can lose its end there: a full box says so in the line over it. Returns
    /// that line when this pass found the box newly full, for the status line.
    pub(super) fn sync(&mut self, s: &Session, form: &mut HostedParamDialog) -> Option<String> {
        let was_full = self.comments_full.unwrap_or_else(|| is_full(&self.comments));
        let fields = form.fields().clone();
        if self.refused.as_ref().is_some_and(|r| r.0 != snapshot(&fields)) {
            self.refused = None;
        }
        if self.store(s, &fields) {
            form.set_field("start", FieldValue::Text(self.start.clone()));
            form.set_field("end", FieldValue::Text(self.end.clone()));
        }
        let problem = self.problem(s);
        // Another command can end what OK was refused for (freeing the number, say) without a value changing.
        if self.refused.as_ref().is_some_and(|r| Some(r.1) != problem) {
            self.refused = None;
            form.refuse(None);
        }
        let reason = problem.map(|p| crate::localization::text(p).to_owned());
        let full = is_full(&self.comments);
        let shown_reason = reason.as_ref().filter(|_| self.refused.is_none());
        self.comments_full = Some(full);
        form.set_param_shown("comments_full", full);
        form.set_notes(shown_reason.map(|line| line.clone().into()).into_iter().collect());
        if let Ok(mut v) = self.verdict.lock() {
            *v = (snapshot(form.fields()), reason);
        }
        (full && !was_full).then(full_line)
    }

    /// Checks the values the last pass took against `s` again, for the form's OK to follow what `s` holds now.
    pub(super) fn recheck(&mut self, s: &Session) {
        let reason = self.problem(s).map(|p| crate::localization::text(p).to_owned());
        if let Ok(mut v) = self.verdict.lock() {
            v.1 = reason;
        }
    }

    /// Why OK can't be pressed and the values that holds for, for the form's OK to follow.
    pub(super) fn verdict(&self) -> Verdict {
        self.verdict.clone()
    }
}

impl Location {
    /// The answer to the OK the form filed with `fields`: why it can't be pressed yet, or the command to run, none for an
    /// edit that changed nothing, which closes like Cancel so it leaves no empty undo step.
    /// A Start and End a change of Type moved go back into `form`, also when OK is refused, so fixing what it was refused
    /// for keeps the range it took.
    pub(super) fn answer(
        &mut self,
        s: &Session,
        fields: &DialogFields,
        form: &mut HostedParamDialog,
    ) -> Result<Option<(String, Value)>, &'static str> {
        if self.store(s, fields) {
            form.set_field("start", FieldValue::Text(self.start.clone()));
            form.set_field("end", FieldValue::Text(self.end.clone()));
        }
        if let Some(p) = self.problem(s) {
            // Against what OK filed, as craft-ui holds its refusal: a Start and End put back above differ from it, so
            // craft-ui drops its reason and the next pass shows the dialog's own under the rows.
            self.refused = Some((snapshot(fields), p));
            return Err(p);
        }
        Ok(self.command(s).filter(|(_, p)| p.as_object().is_none_or(|o| o.len() > 1)))
    }
}

/// "No color" and one swatch per colour, as craft-ui's radio group of swatches: one Tab stop, the arrows move between
/// them, Space, Enter or a click picks one, and the chosen one is ringed, so the choice does not rest on colour. The name
/// of the focused colour, else the chosen one, shows as text after the row. Returns the group's response.
/// `color` is None while the form's value is not a colour: no swatch is chosen then.
fn colour_row(ui: &mut Ui, color: &mut Option<Option<[u8; 3]>>, original: Option<[u8; 3]>) -> egui::Response {
    let mut offered: Vec<(&str, Option<[u8; 3]>)> = vec![("No color", None)];
    offered.extend(SWATCHES.iter().map(|(name, rgb)| (*name, Some(*rgb))));
    // A colour set elsewhere stays offered for the whole edit, so picking another can be undone here.
    if let Some(c) = original
        && !SWATCHES.iter().any(|s| s.1 == c)
    {
        offered.push(("Original color", Some(c)));
    }
    let chosen = color.and_then(|c| offered.iter().position(|o| o.1 == c));
    let srgba = |c: [u8; 3]| Srgba::rgb(f32::from(c[0]) / 255.0, f32::from(c[1]) / 255.0, f32::from(c[2]) / 255.0);
    let mut focused = None;
    let group = RadioGroup::new(crate::localization::text("Color").to_owned(), Bind::given(chosen.unwrap_or(usize::MAX))).show(ui, |ui, _| {
        Row::new().gap(Gap::Item).show(ui, |ui, _| {
            for (i, (name, rgb)) in offered.iter().enumerate() {
                let name = crate::localization::text(name).to_owned();
                let shown = Swatch::optional(name, rgb.map(srgba)).member(i).show(ui);
                if shown.response.has_focus() {
                    focused = Some(i);
                }
            }
        });
    });
    if let Some(&i) = group.output.value()
        && let Some(o) = offered.get(i)
    {
        *color = Some(o.1);
    }
    let named = focused.or_else(|| offered.iter().position(|o| Some(o.1) == *color));
    if let Some((name, _)) = named.and_then(|i| offered.get(i)) {
        ui.caption(crate::localization::text(name));
    }
    group.output.response().clone()
}
