use super::{SoundApp, Ui, json, mono};
use crate::controls::EditorUi as _;
use craft_behavior::{ColumnKey, ColumnWidth, DisplayOrder, EditEvent, IconId, ItemSource, SizeHint};
use craft_ui::buttons::{Button, FILLED, IconButton};
use craft_ui::contract::{Bind, CollectionEvent, ColumnSpec, Props as _, SelectMode, ShowCollection as _, Sizing};
use craft_ui::list::ListRow;
use craft_ui::primitives::Span;
use craft_ui::table::Table;
use craft_ui::text::{SelectableText, TextField};
use soundcraft_model::MarkerId;
use std::borrow::Cow;
use std::cell::RefCell;

/// Deferred engine action triggered from a visible memory-location row.
enum MemoryAction {
    Recall(u32),
    Rename(u32, String),
    Edit(soundcraft_model::MarkerId),
    Delete(u32),
}

const NUM: ColumnKey = ColumnKey::new("num");
const NAME: ColumnKey = ColumnKey::new("name");
const LOCATION: ColumnKey = ColumnKey::new("location");
const LENGTH: ColumnKey = ColumnKey::new("length");
const KIND: ColumnKey = ColumnKey::new("kind");
const TRACK: ColumnKey = ColumnKey::new("track");
const EDIT: ColumnKey = ColumnKey::new("edit");
const DELETE: ColumnKey = ColumnKey::new("delete");

/// The room craft-ui's cells leave at the two sides of what they hold.
const CELL_INSET: f32 = 12.0;

/// What the cells of each column need, without the cells' own inset.
struct Columns {
    num: f32,
    /// The least of the name field; it takes the room the other columns leave.
    name: f32,
    loc: f32,
    len: f32,
    kind: f32,
    track: f32,
    edit: f32,
    delete: f32,
}

/// The memory locations in the session's order, by id.
struct Locations<'a> {
    markers: &'a [soundcraft_model::MemoryLocation],
    row_height: f32,
}

impl DisplayOrder<MarkerId> for Locations<'_> {
    fn len(&self) -> usize {
        self.markers.len()
    }

    fn key(&self, at: usize) -> MarkerId {
        self.markers[at].id
    }

    fn text(&self, at: usize) -> Option<Cow<'_, str>> {
        self.markers.get(at).map(|m| Cow::Borrowed(m.name.as_str()))
    }
}

impl ItemSource<MarkerId> for Locations<'_> {
    fn size_hint(&self, _at: usize) -> SizeHint {
        SizeHint::Height(self.row_height)
    }
}

/// Fixed column widths derived from font metrics, the active time counter, and distinct track names
/// referenced by track markers — without formatting every memory location.
fn column_widths(ui: &mut Ui, s: &soundcraft_model::Session) -> Columns {
    let measure_body = |text: egui::WidgetText| text.into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Body).size().x;
    let measure_btn = |text: &str| {
        egui::WidgetText::from(text).into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Button).size().x
            + 2.0 * ui.spacing().button_padding.x
    };
    let header_w = |label: &str| measure_body(egui::RichText::new(crate::localization::text(label)).strong().into());

    let counter = s.edit.main_counter;
    let bars_beats_len = |start: soundcraft_time::Samples, span: soundcraft_time::Samples| {
        let t0 = s.tempo.samples_to_ticks(start, s.sample_rate);
        let t1 = s.tempo.samples_to_ticks(start.saturating_add(span), s.sample_rate);
        let m = s.tempo.meter_at_tick(t0);
        let d = t1.saturating_sub(t0).max(0);
        let tpb = m.ticks_per_bar().max(1);
        let beat = m.ticks_per_beat().max(1);
        let rem = d % tpb;
        (d / tpb, rem / beat, rem % beat)
    };

    let mut max_num = 1u32;
    let baseline_pos = s.sample_rate.samples(3600.0);
    let mut max_pos = baseline_pos;
    let baseline_bb = s.tempo.bar_beat_at(baseline_pos, s.sample_rate);
    let mut loc_neg = baseline_bb.bar < 0;
    let mut loc_bars = baseline_bb.bar.unsigned_abs();
    let mut loc_beats = baseline_bb.beat;
    let mut loc_ticks = baseline_bb.tick;
    let (mut len_bars, mut len_beats, mut len_ticks) = bars_beats_len(0, s.sample_rate.samples(60.0));
    let mut longest_selection: Option<(soundcraft_time::Samples, soundcraft_time::Samples)> = None;
    let mut has_selection = false;
    let mut has_none = false;
    let mut tracks = Vec::new();
    for m in &s.markers {
        max_num = max_num.max(m.number);
        max_pos = max_pos.max(m.start);
        if counter == soundcraft_time::TimeFormat::BarsBeats {
            let bb = s.tempo.bar_beat_at(m.start, s.sample_rate);
            loc_neg |= bb.bar < 0;
            loc_bars = loc_bars.max(bb.bar.unsigned_abs());
            loc_beats = loc_beats.max(bb.beat);
            loc_ticks = loc_ticks.max(bb.tick);
        }
        if m.kind == soundcraft_model::MarkerKind::Selection {
            has_selection = true;
            let span = m.end.saturating_sub(m.start).max(0);
            if counter == soundcraft_time::TimeFormat::BarsBeats {
                let (b, bt, tk) = bars_beats_len(m.start, span);
                len_bars = len_bars.max(b);
                len_beats = len_beats.max(bt);
                len_ticks = len_ticks.max(tk);
            } else if longest_selection.is_none_or(|(_, best)| span >= best) {
                longest_selection = Some((m.start, span));
            }
        }
        has_none |= m.kind == soundcraft_model::MarkerKind::None;
        if let Some(tid) = m.track
            && !tracks.contains(&tid)
        {
            tracks.push(tid);
        }
    }

    let digits = (max_num.checked_ilog10().unwrap_or(0) as usize + 1).max(2);
    let btn_font = egui::TextStyle::Button.resolve(ui.style());
    let widest_digit =
        ('0'..='9').max_by(|a, b| ui.fonts_mut(|f| f.glyph_width(&btn_font, *a).total_cmp(&f.glyph_width(&btn_font, *b)))).unwrap_or('9');
    let num_sample: String = std::iter::repeat_n(widest_digit, digits).collect();
    let num = header_w("#").max(measure_btn(&num_sample));

    // Representative width for the active counter format, widened for any longer position or selection in the session.
    // For Bars|Beats, measure a synthetic sample combining the independent maxima of bars, beats, and ticks so a row
    // with more beat digits (e.g. `22| 11| 000` in 12/8) never overflows a column sized for `25| 1| 000`.
    let sample_pos = if counter == soundcraft_time::TimeFormat::BarsBeats {
        format!("{}{loc_bars}| {loc_beats}| {loc_ticks:03}", if loc_neg { "-" } else { "" })
    } else {
        s.format_position(max_pos, counter)
    };
    let loc = header_w("Location").max(measure_body(egui::RichText::new(sample_pos).font(mono(11.0)).into()));

    let len = if has_selection {
        let measure_len = |text| measure_body(egui::RichText::new(text).font(mono(11.0)).into());
        if counter == soundcraft_time::TimeFormat::BarsBeats {
            let sample_len = format!("{len_bars}| {len_beats}| {len_ticks:03}");
            header_w("Length").max(measure_len(sample_len))
        } else if let Some((start, span)) = longest_selection {
            let baseline = soundcraft_time::format_length(0, s.sample_rate.samples(60.0), counter, s.sample_rate, &s.tempo, s.frame_rate);
            let longest = soundcraft_time::format_length(start, span, counter, s.sample_rate, &s.tempo, s.frame_rate);
            header_w("Length").max(measure_len(baseline)).max(measure_len(longest))
        } else {
            header_w("Length")
        }
    } else {
        header_w("Length")
    };

    let mut kind = header_w("Type").max(measure_body(crate::localization::text("marker").into()));
    if has_selection {
        kind = kind.max(measure_body(crate::localization::text("selection").into()));
    }
    if has_none {
        kind = kind.max(measure_body(crate::localization::text("none").into()));
    }

    let mut track = header_w("Track");
    for tid in tracks {
        if let Some(t) = s.track(tid) {
            track = track.max(measure_body(t.name.as_str().into()));
        }
    }

    // Room for a short name, also where the system's font is a wide one.
    let font = egui::TextStyle::Body.resolve(ui.style());
    let name = (ui.fonts_mut(|f| f.glyph_width(&font, 'n')) * 7.0 + 12.0).clamp(64.0, 140.0);
    Columns {
        num,
        name,
        loc,
        len,
        kind,
        track,
        edit: measure_btn(crate::localization::text("Edit")),
        delete: crate::widgets::close_button_size(ui).x,
    }
}

/// A button of a row, as a place for the keyboard focus.
#[derive(Clone, Copy, PartialEq)]
enum RowButton {
    Recall,
    Edit,
    Delete,
}

/// What the rows of one pass report.
#[derive(Default)]
struct Seen {
    actions: Vec<MemoryAction>,
    /// The rows whose name field was built.
    fields: Vec<MarkerId>,
    /// The name being typed, and its row.
    typed: Option<(MarkerId, String)>,
    /// The buttons built, by row.
    buttons: Vec<(MarkerId, RowButton, egui::Id)>,
    /// The button Tab goes to from the row's name field, which keeps the arrows for its text.
    tab_to: Option<(MarkerId, RowButton)>,
    /// The row deleted with its button in focus.
    deleted: Option<MarkerId>,
    /// The control in focus, in the last pass and in this one.
    focus: (Option<egui::Id>, Option<egui::Id>),
}

impl Seen {
    /// Scrolls to `control` when the keyboard moves to it.
    fn follow(&mut self, control: &egui::Response) {
        if craft_ui::runtime::focus::has(&control.ctx, control.id) {
            self.focus.1 = Some(control.id);
            if self.focus.0 != self.focus.1 {
                control.scroll_to_me(None);
            }
        }
    }
}

/// One memory location: the recall button, the name field, the time, length, type and track, Edit and delete.
fn row<'a>(
    s: &soundcraft_model::Session,
    m: &soundcraft_model::MemoryLocation,
    cells: &[(ColumnKey, egui::Rect)],
    seen: &'a RefCell<Seen>,
) -> ListRow<'a> {
    let (id, n, name) = (m.id, m.number, m.name.clone());
    let track = m.track.and_then(|t| s.track(t)).map_or("", |t| t.name.as_str());
    let kind = match m.kind {
        soundcraft_model::MarkerKind::Marker => "marker",
        soundcraft_model::MarkerKind::Selection => "selection",
        soundcraft_model::MarkerKind::None => "none",
    };
    // The row's name says which memory location it is, and the track a track marker is on.
    let full = if track.is_empty() { format!("{n} {name}") } else { format!("{n} {name}, {track}") };
    // A control of the row that is clicked, or that the keyboard moves to in a narrow window, where it may be out of sight.
    let act = move |button: RowButton, control: &egui::Response, run: bool, action: MemoryAction| {
        seen.borrow_mut().follow(control);
        seen.borrow_mut().buttons.push((id, button, control.id));
        if run {
            seen.borrow_mut().actions.push(action);
        }
    };
    let recall = crate::localization::text("Recall");
    let edit = crate::localization::text("Edit");
    let delete = crate::localization::text("Delete marker");
    let value = |text: String| SelectableText::spans(text.clone(), vec![Span::new(text)]);
    let loc = s.format_position(m.start, s.edit.main_counter);
    let len = if m.kind == soundcraft_model::MarkerKind::Selection {
        soundcraft_time::format_length(m.start, m.end - m.start, s.edit.main_counter, s.sample_rate, &s.tempo, s.frame_rate)
    } else {
        String::new()
    };
    ListRow::new(full)
        .cells(cells)
        .cell_field(
            NUM,
            Button::new(format!("{recall} #{n} {}", m.name)).painted(n.to_string()).variant(FILLED).tight().tooltip(recall),
            move |out| {
                act(RowButton::Recall, &out.response, out.clicked(), MemoryAction::Recall(n));
            },
        )
        .cell_field(NAME, TextField::new(crate::localization::text("Name"), Bind::given(name.clone())).limit(None), move |out| {
            let mut seen = seen.borrow_mut();
            seen.follow(&out.response);
            seen.fields.push(id);
            if let Some(forward) = out.left_by_tab {
                seen.tab_to = Some((id, if forward { RowButton::Edit } else { RowButton::Recall }));
            }
            for event in out.events {
                match event {
                    EditEvent::Update { value, .. } => seen.typed = Some((id, value)),
                    EditEvent::Commit { after, .. } | EditEvent::Set { after, .. } => {
                        seen.typed = None;
                        if after != name {
                            seen.actions.push(MemoryAction::Rename(n, after));
                        }
                    }
                    EditEvent::Cancel { .. } => seen.typed = None,
                    _ => {}
                }
            }
        })
        .cell_field(LOCATION, value(loc).mono(), |_| {})
        .cell_field(LENGTH, value(len).mono(), |_| {})
        .cell(KIND, crate::localization::text(kind))
        .cell_field(TRACK, value(track.to_owned()), |_| {})
        .cell_field(EDIT, Button::new(format!("{edit} #{n} {}", m.name)).painted(edit).variant(FILLED).tight(), move |out| {
            act(RowButton::Edit, &out.response, out.clicked(), MemoryAction::Edit(id));
        })
        .cell_field(DELETE, IconButton::new(IconId::new("close")).label(format!("{delete} #{n} {}", m.name)), move |out| {
            let focused = craft_ui::runtime::focus::has(&out.response.ctx, out.response.id);
            if out.clicked() && focused {
                seen.borrow_mut().deleted = Some(id);
            }
            act(RowButton::Delete, &out.response, out.clicked(), MemoryAction::Delete(n));
        })
}

pub(crate) fn memory_locations(app: &mut SoundApp, ui: &mut Ui) {
    ui.horizontal(|ui| {
        // Both open the memory-location dialog; the location is added on its OK.
        if ui.action(crate::localization::text("+ Marker")).clicked() {
            app.dialogs.open_new_marker(&app.engine, soundcraft_model::MarkerKind::Marker, None, 1);
        }
        if ui.action(crate::localization::text("+ Selection")).clicked() {
            app.dialogs.open_new_marker(&app.engine, soundcraft_model::MarkerKind::Selection, None, 1);
        }
    });
    let typed_key = egui::Id::unique("memory_location_typed");
    let next_key = egui::Id::unique("memory_location_delete_next");
    let typed = ui.data_mut(|d| d.remove_temp::<(MarkerId, String)>(typed_key));
    let focus_key = egui::Id::unique("memory_location_focus");
    let focus = (ui.data_mut(|d| d.remove_temp::<Option<egui::Id>>(focus_key)).flatten(), None);
    let seen = RefCell::new(Seen { typed, focus, ..Seen::default() });
    let s = app.engine.session();
    let cols = column_widths(ui, s);
    let text = crate::localization::text;
    let fixed = |key, header: &'static str, width: f32| ColumnSpec::new(key, text(header), ColumnWidth::Fixed((width + CELL_INSET).ceil()));
    let mut columns = vec![
        fixed(NUM, "#", cols.num),
        ColumnSpec::new(NAME, text("Name"), ColumnWidth::fill_at_least(1.0, cols.name + CELL_INSET)),
        fixed(LOCATION, "Location", cols.loc),
    ];
    // Only selections have a length, and only track markers a track: without any, the names get the room.
    if s.markers.iter().any(|m| m.kind == soundcraft_model::MarkerKind::Selection) {
        columns.push(fixed(LENGTH, "Length", cols.len));
    }
    columns.push(fixed(KIND, "Type", cols.kind));
    if s.markers.iter().any(|m| m.track.is_some_and(|t| s.track(t).is_some())) {
        columns.push(fixed(TRACK, "Track", cols.track));
    }
    columns.extend([fixed(EDIT, "", cols.edit), fixed(DELETE, "", cols.delete)]);
    let source = Locations { markers: &s.markers, row_height: ui.spacing().interact_size.y + 8.0 };
    let least: f32 = columns.iter().map(|c| if let ColumnWidth::Fixed(width) = c.width { width } else { c.width.least() }).sum();
    let size = egui::vec2(ui.available_width().max(least), ui.available_height());
    // The table scrolls its rows; in a window narrower than the columns this scrolls sideways, also to a control the
    // keyboard moves to, which the table leaves where it is.
    let out = egui::ScrollArea::horizontal().id_salt("mem_scroll").auto_shrink([false, false]).show(ui, |ui| {
        ui.allocate_ui(size, |ui| {
            Table::<MarkerId>::new(text("Memory Locations"), columns)
                .id_salt("memory_locations")
                .sizing(Sizing::Fill)
                .select(SelectMode::None)
                .plain_header_menu(true)
                .striped(true)
                // A click leaves the keyboard with the session, so Space still plays.
                .focus_on_press(false)
                .show_items(ui, &source, &mut |id, icx| {
                    s.markers.iter().find(|m| m.id == *id).map_or_else(ListRow::spacer, |m| row(s, m, icx.cells(), &seen))
                })
        })
    });
    for event in out.inner.inner.events {
        // Enter on a row, or a double click beside its controls.
        if let CollectionEvent::Activate(id) = event
            && let Some(m) = s.markers.iter().find(|m| m.id == id)
        {
            seen.borrow_mut().actions.push(MemoryAction::Recall(m.number));
        }
    }
    let Seen { mut actions, fields, typed, buttons, tab_to, deleted, focus } = seen.into_inner();
    if focus.1.is_some() {
        ui.data_mut(|d| d.insert_temp(focus_key, focus.1));
    }
    if let Some((id, name)) = typed {
        if fields.contains(&id) {
            ui.data_mut(|d| d.insert_temp(typed_key, (id, name)));
        } else if let Some(m) = s.markers.iter().find(|m| m.id == id && m.name != name) {
            // The table builds only the rows in sight: a name scrolled out while it is typed is taken as it is, before a
            // button clicked in the same pass acts on it.
            actions.insert(0, MemoryAction::Rename(m.number, name));
        }
    }
    let next = ui.data_mut(|d| d.remove_temp::<MarkerId>(next_key)).map(|id| (id, RowButton::Delete));
    if let Some(to) = tab_to.or(next)
        && let Some((.., button)) = buttons.iter().find(|(id, button, _)| (*id, *button) == to)
    {
        craft_ui::runtime::focus::request(ui.ctx(), craft_ui::runtime::focus::FocusTarget::Id(*button));
    }
    if let Some(at) = deleted.and_then(|id| s.markers.iter().position(|m| m.id == id))
        && let Some(next) = s.markers.get(at + 1).or_else(|| s.markers.get(at.checked_sub(1)?))
    {
        // The keyboard goes on from the location that takes the deleted one's place.
        ui.data_mut(|d| d.insert_temp(next_key, next.id));
        ui.ctx().request_repaint();
    }
    for action in actions {
        match action {
            MemoryAction::Recall(n) => {
                let _ = app.run("markers.recall", json!({"number": n}));
            }
            MemoryAction::Rename(n, edit) => {
                let _ = app.run("markers.edit", json!({"number": n, "rename": edit}));
            }
            MemoryAction::Edit(id) => {
                let _ = app.dialogs.open_edit_marker(&app.engine, id);
            }
            MemoryAction::Delete(n) => {
                let _ = app.run("markers.delete", json!({"number": n}));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable;

    #[test]
    fn a_large_memory_locations_list_builds_only_visible_rows() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        for i in 1..=300u32 {
            app.run("markers.add", json!({"number": i, "name": format!("Loc {i}"), "at": i64::from(i) * 48_000})).unwrap();
        }
        let mut h = egui_kittest::Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .with_size(egui::vec2(480.0, 280.0))
            .build_ui_state(|ui, app: &mut SoundApp| memory_locations(app, ui), app);
        h.run_steps(4);
        let shown = h.query_all_by_role_and_label(egui::accesskit::Role::TextInput, "Name").count();
        assert!(shown > 0 && shown < 40, "expected only visible memory rows to be built, built {shown} of 300");
    }
}
