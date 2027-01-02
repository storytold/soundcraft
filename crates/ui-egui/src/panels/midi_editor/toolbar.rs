//! The MIDI Editor's toolbar, under its title strip (#2443): the view switch and the tools, the
//! Actions menu, Humanize and Select…, the menus for note color, grid and note length, the scale pickers with Snap to Scale,
//! Quantize with its strength and swing, Fit, and the switch that keeps the editor on the selected
//! track. Everything it changes goes through a registered command.
//!
//! The controls come in groups, as high as the Edit window's own toolbar buttons. With room the
//! rows are [`FULL`]: a small label stands above each menu and field. A group that doesn't fit
//! beside the others goes on a further row. When the rows would leave the notes too little height
//! they all get lower, if that helps: [`COMPACT`] has the label beside the value, and where that
//! still leaves too little, [`BARE`] has the values alone and the tooltips name them. No control is
//! ever left out or cut off.
use super::{
    announce, clip_notes, follow_note_map, header_radio, humanize_popup, note_op_hint, scale_result_words, select_popup, selected_notes,
    tool_icon_and_name, view_icon_and_name,
};
use crate::SoundApp;
use crate::controls::EditorUi as _;
use crate::localization::text;
use crate::theme::{Tokens, bold, regular};
use crate::toolbar::{note_value_id, note_value_name};
use crate::widgets::{SelectorLabels, selector_box_named};
use egui::{Align2, Color32, FontId, Id, Key, PointerButton, Popup, Rect, Role, Sense, Stroke, StrokeKind, Ui, WidgetInfo, pos2, vec2};
use serde_json::{Value, json};
use soundcraft_engine::cmd::{
    MidiEditorTool, MidiEditorView, MidiNoteColor, MidiNoteLength, MidiQuantize, ScaleChoice, midi_editor_scale, midi_editor_scale_snap,
    midi_follows_track, session_key_at,
};
use soundcraft_midi::{Note, Scale, pitch_class_name};
use soundcraft_model::ClipId;
use soundcraft_time::{GridValue, NoteValue};

/// A control's height, the least a click target may have.
const CONTROL_H: f32 = 24.0;

/// Where a menu or field has its label.
#[derive(Clone, Copy, PartialEq)]
enum Labels {
    Above,
    Beside,
    /// Only in the tooltip, and in the name a screen reader says.
    InTooltip,
}

/// One of the toolbar's sizes.
#[derive(Clone, Copy)]
struct Size {
    /// The room above each row's controls, for the labels where they are above.
    above: f32,
    below: f32,
    labels: Labels,
    view_w: f32,
    icon_w: f32,
}

const FULL: Size = Size { above: 14.0, below: 4.0, labels: Labels::Above, view_w: 30.0, icon_w: 26.0 };
const COMPACT: Size = Size { above: 2.0, below: 2.0, labels: Labels::Beside, view_w: 28.0, icon_w: 24.0 };
const BARE: Size = Size { labels: Labels::InTooltip, ..COMPACT };

impl Size {
    fn row(self) -> f32 {
        self.above + CONTROL_H + self.below
    }
}

/// The height the toolbar should leave the notes and the velocity lane.
const MIN_BODY: f32 = 180.0;
/// The toolbar's margin at each side.
const MARGIN: f32 = 6.0;
/// The space between the controls of a group.
const ITEM_GAP: f32 = 3.0;
/// The space between groups, with a line down its middle.
const GROUP_GAP: f32 = 11.0;
/// The room a menu's arrow takes.
const CARET_W: f32 = 14.0;
/// The space beside the words in a menu or button.
const PAD: f32 = 7.0;
/// The side of a control's icon.
pub(super) const ICON: f32 = 14.0;

fn font() -> FontId {
    regular(11.0)
}

fn label_font() -> FontId {
    bold(8.5)
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Item {
    View(MidiEditorView),
    Tool(MidiEditorTool),
    Actions,
    Humanize,
    SelectNotes,
    Color,
    Grid,
    Length,
    ScaleRoot,
    Scale,
    SnapToScale,
    Quantize,
    Strength,
    Swing,
    Fit,
    FollowTrack,
}

/// The groups shown in `view`. The Step Sequencer edits steps, so the note tools and settings
/// don't apply to it. The neck doesn't color its notes, show which are selected or draw Humanize's preview, has no rows for
/// a scale to highlight and always shows whole. Without a clip there is nothing for the clip's controls to act on.
fn groups(view: MidiEditorView, has_clip: bool) -> Vec<Vec<Item>> {
    let mut groups = vec![MidiEditorView::ALL.map(Item::View).to_vec()];
    if view != MidiEditorView::StepGrid {
        groups.push(MidiEditorTool::ALL.map(Item::Tool).to_vec());
        if has_clip {
            let mut notes = vec![Item::Actions];
            if view == MidiEditorView::PianoRoll {
                notes.extend([Item::Humanize, Item::SelectNotes]);
            }
            groups.push(notes);
            let color = (view == MidiEditorView::PianoRoll).then_some(Item::Color);
            groups.push(color.into_iter().chain([Item::Grid, Item::Length]).collect());
            if view == MidiEditorView::PianoRoll {
                groups.push(vec![Item::ScaleRoot, Item::Scale, Item::SnapToScale]);
            }
            groups.push(vec![Item::Quantize, Item::Strength, Item::Swing]);
        }
    }
    let fit = (has_clip && view == MidiEditorView::PianoRoll).then_some(Item::Fit);
    groups.push(fit.into_iter().chain([Item::FollowTrack]).collect());
    groups
}

/// Where each control goes: its row and its left edge from the row's start. A group moves to the
/// next row whole; one wider than a row on its own is split between its controls. The last group
/// stands at the right end of its row.
fn flow(groups: &[Vec<f32>], width: f32) -> Vec<Vec<(usize, f32)>> {
    let (mut row, mut x) = (0, 0.0);
    let mut placed = Vec::with_capacity(groups.len());
    for (g, items) in groups.iter().enumerate() {
        let whole = items.iter().sum::<f32>() + ITEM_GAP * items.len().saturating_sub(1) as f32;
        if x > 0.0 && x + whole > width {
            (row, x) = (row + 1, 0.0);
        }
        if g > 0 && g + 1 == groups.len() {
            x = (width - whole).max(x);
        }
        let mut at = Vec::with_capacity(items.len());
        for (i, w) in items.iter().enumerate() {
            if i > 0 && x + w > width {
                (row, x) = (row + 1, 0.0);
            }
            at.push((row, x));
            x += w + ITEM_GAP;
        }
        x += GROUP_GAP - ITEM_GAP;
        placed.push(at);
    }
    placed
}

fn rows(placed: &[Vec<(usize, f32)>]) -> usize {
    placed.iter().flatten().map(|(row, _)| row + 1).max().unwrap_or(1)
}

fn text_width(ui: &Ui, words: &str, font: FontId) -> f32 {
    ui.painter().layout_no_wrap(words.to_owned(), font, Color32::PLACEHOLDER).size().x
}

/// A note value in short, for a menu's button: its items write out "1/16 note".
fn short_name(value: NoteValue) -> &'static str {
    match value {
        NoteValue::Bar => note_value_name(value),
        NoteValue::Whole => text("Whole"),
        _ => note_value_id(value),
    }
}

/// A note value in short with its dot or triplet.
fn value_name(value: NoteValue, dotted: bool, triplet: bool) -> String {
    let name = short_name(value);
    if triplet {
        crate::localized_format!("{value}, triplet", value = name)
    } else if dotted {
        crate::localized_format!("{value}, dotted", value = name)
    } else {
        name.to_string()
    }
}

fn color_name(color: MidiNoteColor) -> &'static str {
    match color {
        MidiNoteColor::Track => text("Track"),
        MidiNoteColor::Velocity => text("Velocity"),
        MidiNoteColor::Pitch => text("Pitch"),
        MidiNoteColor::Channel => text("Channel"),
    }
}

/// The session's grid as a note value, `None` when it is another kind (timecode, say).
fn grid_note(app: &SoundApp) -> Option<(NoteValue, bool, bool)> {
    match app.engine.session().edit.grid {
        GridValue::Note { value, dotted, triplet } => Some((value, dotted, triplet)),
        _ => None,
    }
}

/// A labelled menu's label, its value, and its name: both together, as the compact size shows it.
fn labelled(app: &SoundApp, item: Item) -> Option<(&'static str, String, String)> {
    let s = app.engine.session();
    Some(match item {
        Item::Color => {
            let value = color_name(MidiNoteColor::current(s));
            (text("Note color"), value.to_string(), crate::localized_format!("Note color: {value}", value = value))
        }
        Item::Grid => {
            // With a grid that is no note value the editor snaps to sixteenths, and the menu says so.
            let (value, dotted, triplet) = grid_note(app).unwrap_or((NoteValue::Sixteenth, false, false));
            let value = value_name(value, dotted, triplet);
            let name = crate::localized_format!("Grid: {value}", value = value);
            (text("Grid"), value, name)
        }
        Item::Length => {
            let value = match MidiNoteLength::current(s) {
                MidiNoteLength::Grid => text("Grid").to_string(),
                MidiNoteLength::Note { value, dotted, triplet } => value_name(value, dotted, triplet),
            };
            let name = crate::localized_format!("Length: {value}", value = value);
            (text("Length"), value, name)
        }
        _ => return None,
    })
}

/// The width of a percentage's box, room for "100%".
fn field_width(item: Item) -> f32 {
    if item == Item::Swing { 46.0 } else { 52.0 }
}

fn field_label(item: Item) -> &'static str {
    if item == Item::Swing { text("Swing") } else { text("Strength") }
}

/// The widest a scale picker gets; a longer value (a translation, say) ends in "…" and is whole in
/// the tooltip.
const PICKER_MAX_W: f32 = 200.0;

/// A scale picker's width without its label: as wide as the value it shows.
fn picker_width(ui: &Ui, value: &str) -> f32 {
    // The selector's own text size, and the room it keeps for its arrow and margins.
    let text_w = text_width(ui, value, regular((CONTROL_H * 0.62).clamp(8.0, 12.0)));
    (text_w + CONTROL_H * 0.8 + 8.0).ceil().min(PICKER_MAX_W)
}

/// A scale picker's label and the value it shows, for the clip `cid`.
fn scale_labelled(app: &SoundApp, item: Item, cid: ClipId) -> (&'static str, String) {
    let s = app.engine.session();
    let at = s.find_clip(cid).map_or(0, |(_, c)| c.start);
    let choice = midi_editor_scale(s);
    if item == Item::ScaleRoot {
        let root = choice.resolve(s, at).map_or("–", |k| pitch_class_name(k.root));
        return (text("Scale root"), root.to_owned());
    }
    let value = match (choice, session_key_at(s, at)) {
        (ScaleChoice::Follow, Some(k)) => {
            let key = format!("{} {}", pitch_class_name(k.root), text(k.scale.label()));
            crate::localized_format!("Session key: {key}", key = key)
        }
        (ScaleChoice::Follow, None) => text("Session key: none").to_owned(),
        (ScaleChoice::Off, _) => text("None").to_owned(),
        (ScaleChoice::Fixed(k), _) => text(k.scale.label()).to_owned(),
    };
    (text("Scale"), value)
}

/// A control's width. A menu is as wide as the longest of its plain values, so choosing another
/// moves nothing beside it; only a longer one (a triplet) makes it wider.
fn width(app: &SoundApp, ui: &Ui, item: Item, size: Size, clip: Option<ClipId>) -> f32 {
    match item {
        Item::View(_) => size.view_w,
        Item::Tool(_) | Item::Quantize | Item::FollowTrack => size.icon_w,
        Item::Actions => text_width(ui, text("Actions"), font()) + PAD + 4.0 + CARET_W,
        Item::Humanize => text_width(ui, text("Humanize…"), font()) + 2.0 * PAD,
        Item::SelectNotes => text_width(ui, text("Select…"), font()) + 2.0 * PAD,
        Item::Fit => (text_width(ui, text("Fit"), font()) + 2.0 * PAD).max(size.icon_w),
        Item::SnapToScale => (text_width(ui, text("Snap to Scale"), font()) + 2.0 * PAD).max(size.icon_w),
        Item::ScaleRoot | Item::Scale => {
            let Some(cid) = clip else { return 0.0 };
            let (label, value) = scale_labelled(app, item, cid);
            let button = picker_width(ui, &value);
            match size.labels {
                // As wide as the other menus at least, which also keeps the two labels apart.
                Labels::Above => button.max(text_width(ui, &label.to_uppercase(), label_font())).max(64.0),
                Labels::Beside => text_width(ui, label, font()) + 5.0 + button,
                Labels::InTooltip => button,
            }
        }
        Item::Strength | Item::Swing => {
            let label = field_label(item);
            match size.labels {
                Labels::Above => field_width(item).max(text_width(ui, &label.to_uppercase(), label_font())),
                Labels::Beside => text_width(ui, label, font()) + 5.0 + field_width(item),
                Labels::InTooltip => field_width(item),
            }
        }
        Item::Color | Item::Grid | Item::Length => {
            let Some((label, value, name)) = labelled(app, item) else { return 0.0 };
            let of = |words: &str| text_width(ui, words, font());
            let shown = of(&value);
            let values = if item == Item::Color {
                MidiNoteColor::ALL.into_iter().map(|c| of(color_name(c))).fold(shown, f32::max)
            } else {
                NoteValue::ALL.into_iter().map(|v| of(short_name(v))).fold(shown, f32::max)
            };
            let least = if item == Item::Color { 80.0 } else { 64.0 };
            let button = values + PAD + CARET_W;
            match size.labels {
                Labels::Above => button.max(text_width(ui, &label.to_uppercase(), label_font())).max(least),
                Labels::Beside => of(&name) - shown + button,
                Labels::InTooltip => button,
            }
        }
    }
}

/// What a click or a choice in the toolbar runs. The toolbar draws first and runs after.
enum Run {
    /// A setting: only a refusal is announced, the control itself shows the rest.
    Set(&'static str, Value),
    /// An operation on the clip's notes, named so its result can be announced.
    Notes { label: &'static str, id: &'static str, params: Value },
    /// Quantize the clip, once a percentage still being typed is set.
    Quantize,
    /// A step of the selected notes' velocity.
    Velocity { label: &'static str, add: i64 },
    /// Show the whole clip.
    Fit,
    /// The Humanize button, every frame: its popup shows under it while open.
    Humanize(egui::Response),
    /// The Select… button, every frame, for its popup.
    SelectNotes(egui::Response),
    /// Move the selected notes to a new track.
    ToNewTrack,
}

/// What an open popup of the toolbar would do, for the roll to show before it is done.
pub(super) enum Preview {
    /// The clip's notes as Humanize would leave them.
    Humanized(Vec<Note>),
    /// The notes Select… would pick, as sorted indices.
    Picked(Vec<usize>),
}

/// Draw the toolbar from `top` down in the editor `full`; returns its bottom edge, and the live
/// preview of Humanize or Select… while its popup is open.
pub(super) fn show(app: &mut SoundApp, ui: &mut Ui, full: Rect, top: f32, clip: Option<ClipId>, grid_ticks: i64) -> (f32, Option<Preview>) {
    let t = Tokens::current();
    let groups = groups(MidiEditorView::current(app.engine.session()), clip.is_some());
    let place = |size: Size| {
        let widths: Vec<Vec<f32>> = groups.iter().map(|g| g.iter().map(|i| width(app, ui, *i, size, clip)).collect()).collect();
        let placed = flow(&widths, full.width() - 2.0 * MARGIN);
        (size, widths, placed)
    };
    let height = |(size, _, placed): &(Size, Vec<Vec<f32>>, Vec<Vec<(usize, f32)>>)| rows(placed) as f32 * size.row();
    // The first size that leaves room enough. A smaller one is only taken when it is lower: labels beside the values can
    // take the compact rows one line further, and then they save nothing.
    let mut chosen = place(FULL);
    for size in [COMPACT, BARE] {
        if full.max.y - top - height(&chosen) >= MIN_BODY {
            break;
        }
        let smaller = place(size);
        if height(&smaller) < height(&chosen) {
            chosen = smaller;
        }
    }
    let (size, widths, placed) = chosen;
    let bar = Rect::from_min_max(pos2(full.min.x, top), pos2(full.max.x, top + rows(&placed) as f32 * size.row()));
    ui.painter().rect_filled(bar, 0.0, t.panel_bg2);
    ui.painter().hline(bar.x_range(), bar.max.y - 0.5, Stroke::new(1.0, t.border));
    let mut runs = Vec::new();
    let mut before: Option<usize> = None;
    for ((group, widths), placed) in groups.iter().zip(&widths).zip(&placed) {
        for (i, ((item, width), (row, x))) in group.iter().zip(widths).zip(placed).enumerate() {
            let min = pos2(bar.min.x + MARGIN + x, bar.min.y + *row as f32 * size.row() + size.above);
            let r = Rect::from_min_size(min, vec2(*width, CONTROL_H));
            if i == 0 && before == Some(*row) {
                ui.painter().vline(r.min.x - GROUP_GAP / 2.0, r.y_range(), Stroke::new(1.0, t.border_light));
            }
            before = Some(*row);
            runs.extend(control(app, ui, *item, r, size, clip));
        }
    }
    let mut preview = None;
    // Set again by the Select… popup, which only the piano roll's toolbar has.
    app.midi.select_open = false;
    for run in runs {
        match (run, clip) {
            (Run::Humanize(button), Some(cid)) => preview = preview.or(humanize_popup(app, &button, cid).map(Preview::Humanized)),
            (Run::SelectNotes(button), Some(cid)) => preview = preview.or(select_popup(app, &button, cid).map(Preview::Picked)),
            (run, _) => run_one(app, ui, run, clip),
        }
    }
    // Quantize clicked in the frame before: by now a percentage that was being typed is set.
    let frame = ui.ctx().cumulative_frame_nr();
    let key = quantize_key(ui);
    if let Some((clicked, cid)) = ui.data(|d| d.get_temp::<(u64, Option<ClipId>)>(key))
        && clicked < frame
    {
        ui.data_mut(|d| d.remove_temp::<(u64, Option<ClipId>)>(key));
        if let Some(cid) = cid.filter(|_| clicked + 1 == frame && cid == clip) {
            let MidiQuantize { strength, swing } = MidiQuantize::current(app.engine.session());
            let params = json!({"grid": grid_ticks, "strength": strength, "swing": swing});
            run_on_notes(app, cid, text("Quantize"), "event.quantize", params);
        }
    }
    (bar.max.y, preview)
}

/// Where a click on Quantize waits for the next frame: the frame it came in and its clip.
fn quantize_key(ui: &Ui) -> Id {
    ui.scope_id().with("midi_quantize_clicked")
}

fn run_one(app: &mut SoundApp, ui: &Ui, run: Run, clip: Option<ClipId>) {
    match (run, clip) {
        (Run::Set(id, params), _) => {
            if let Err(e) = app.run_quietly(id, params) {
                announce(app, crate::localization::error_text(&e));
            }
        }
        (Run::Quantize, _) => {
            let clicked = (ui.ctx().cumulative_frame_nr(), clip);
            ui.data_mut(|d| d.insert_temp(quantize_key(ui), clicked));
            ui.ctx().request_repaint();
        }
        (Run::Fit, _) => {
            let _ = app.run("ui.midi_fit", json!({}));
        }
        (Run::ToNewTrack, Some(cid)) => match app.run("midi.notes_to_new_track", json!({"clip": cid.0, "indices": app.midi.selected})) {
            Ok(reply) => {
                // The form's last result described notes that have now moved.
                app.ops.split_result.clear();
                let track = reply["track"].as_u64().and_then(|t| app.engine.session().track(soundcraft_model::TrackId(t)));
                let name = track.map_or_else(String::new, |t| t.name.clone());
                let moved = reply["notes"].as_u64().unwrap_or(0);
                announce(app, crate::dialogs::ops_windows::moved_words(moved, &name));
            }
            Err(e) => refuse(app, &e),
        },
        (Run::Notes { label, id, params }, Some(cid)) => run_on_notes(app, cid, label, id, params),
        (Run::Velocity { label, add }, Some(cid)) => {
            match app.run_note_edit("midi.notes_velocity", json!({"clip": cid.0, "indices": app.midi.selected, "add": add})) {
                Ok(reply) => {
                    app.midi.follow_moves(&reply);
                    announce(app, crate::localized_format!("Done: {action}", action = label));
                }
                Err(e) => refuse(app, &e),
            }
        }
        _ => {}
    }
}

fn control(app: &SoundApp, ui: &mut Ui, item: Item, r: Rect, size: Size, clip: Option<ClipId>) -> Option<Run> {
    let s = app.engine.session();
    match item {
        Item::View(view) => {
            let (icon, name) = view_icon_and_name(view);
            let on = view == MidiEditorView::current(s);
            let resp = header_radio(ui, r, ("midi_view", view.id()), icon, name, on, true);
            resp.clicked().then(|| Run::Set("midi.editor_view", json!({"view": view.id()})))
        }
        Item::Tool(tool) => {
            // A tool with nothing to do in this view (Erase on the neck) shows as unavailable but
            // stays in the Tab order; choosing it runs the command, whose refusal is announced.
            let (icon, name) = tool_icon_and_name(tool);
            let (on, available) = (tool == MidiEditorTool::current(s), tool.works_in(MidiEditorView::current(s)));
            let resp = header_radio(ui, r, ("midi_tool", tool.id()), icon, name, on, available);
            resp.clicked().then(|| Run::Set("midi.editor_tool", json!({"tool": tool.id()})))
        }
        Item::Actions => actions(app, ui, r),
        Item::Humanize => {
            let tip = text("Add random variation to velocity, timing and duration");
            Some(Run::Humanize(text_button(ui, r, "midi_humanize", text("Humanize…"), tip)))
        }
        Item::SelectNotes => {
            let tip = text("Select notes by pitch, velocity or length");
            Some(Run::SelectNotes(text_button(ui, r, "midi_select_notes", text("Select…"), tip)))
        }
        Item::Fit => text_button(ui, r, "midi_fit", text("Fit"), text("Show the whole clip")).clicked().then_some(Run::Fit),
        Item::ScaleRoot | Item::Scale => scale_picker(app, ui, item, r, size, clip?),
        Item::SnapToScale => snap_to_scale(app, ui, r, clip?),
        Item::Color => {
            let current = MidiNoteColor::current(s);
            labelled_menu(app, ui, item, r, size, |ui| {
                let (mut run, mut focus) = (None, None);
                for color in MidiNoteColor::ALL {
                    let resp = crate::widgets::radio(ui, color == current, color_name(color));
                    if color == current {
                        focus = Some(resp.id);
                    }
                    if resp.clicked() {
                        run = Some(Run::Set("midi.note_color", json!({"by": color.id()})));
                    }
                }
                (run, focus)
            })
        }
        Item::Grid => {
            // It is the session's grid, so the Edit window's changes with it.
            let current = grid_note(app);
            labelled_menu(app, ui, item, r, size, |ui| {
                let (picked, focus) = note_values(ui, &NoteValue::ALL, current, true);
                let run = picked.map(|(value, dotted, triplet)| {
                    let suffix = if triplet {
                        "t"
                    } else if dotted {
                        "."
                    } else {
                        ""
                    };
                    Run::Set("view.grid", json!({"value": format!("{}{suffix}", note_value_id(value))}))
                });
                (run, focus)
            })
        }
        Item::Length => {
            let current = match MidiNoteLength::current(s) {
                MidiNoteLength::Grid => None,
                MidiNoteLength::Note { value, dotted, triplet } => Some((value, dotted, triplet)),
            };
            labelled_menu(app, ui, item, r, size, |ui| {
                let grid = crate::widgets::radio(ui, current.is_none(), text("Grid"));
                ui.rule();
                // Triplet and Dotted change a fixed length, so they wait for one.
                let (picked, focus) = note_values(ui, &MidiNoteLength::VALUES, current, current.is_some());
                let length = if grid.clicked() {
                    Some(MidiNoteLength::Grid)
                } else {
                    picked.map(|(value, dotted, triplet)| MidiNoteLength::Note { value, dotted, triplet })
                };
                (length.map(|l| Run::Set("midi.note_length", json!({"length": l.id()}))), if current.is_none() { Some(grid.id) } else { focus })
            })
        }
        Item::Quantize => {
            let label = text("Quantize");
            let resp = ui.interact(r, ui.scope_id().with("midi_quantize"), Sense::click());
            resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
            let color = paint_button(ui, r, false, resp.hovered(), resp.has_focus());
            ui.painter().text(r.center(), Align2::CENTER_CENTER, text("Q"), bold(11.0), color);
            let resp = resp.on_hover_ui(|ui| {
                ui.label(label);
                ui.label(text("Moves the notes toward the grid"));
            });
            resp.clicked().then_some(Run::Quantize)
        }
        Item::Strength | Item::Swing => percent(app, ui, item, r, size),
        Item::FollowTrack => {
            let (name, on) = (text("Follow track selection"), midi_follows_track(s));
            let resp = ui.interact(r, ui.scope_id().with("midi_follow_track"), Sense::click());
            resp.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, on, name));
            let color = paint_button(ui, r, on, resp.hovered(), resp.has_focus());
            crate::icons::draw(ui.painter(), Rect::from_center_size(r.center(), vec2(ICON, ICON)), "track_to_editor", color);
            let tip = if on { text("Selecting a track shows its clip here") } else { text("Selecting a track keeps this clip here") };
            let resp = resp.on_hover_ui(|ui| {
                ui.label(name);
                ui.label(tip);
            });
            resp.clicked().then(|| Run::Set("midi.follow_track", json!({"on": !on})))
        }
    }
}

/// A button showing its name.
fn text_button(ui: &mut Ui, r: Rect, key: &str, label: &str, tip: &str) -> egui::Response {
    let resp = ui.interact(r, ui.scope_id().with(key), Sense::click());
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, label));
    let color = paint_button(ui, r, false, resp.hovered(), resp.has_focus());
    ui.painter().text(r.center(), Align2::CENTER_CENTER, label, font(), color);
    resp.on_hover_text(tip)
}

/// The Snap to Scale toggle, which new and moved notes follow. It is off-limits while no scale is
/// shown, and says why.
fn snap_to_scale(app: &SoundApp, ui: &mut Ui, r: Rect, cid: ClipId) -> Option<Run> {
    let s = app.engine.session();
    let enabled = midi_editor_scale(s).resolve(s, s.find_clip(cid).map_or(0, |(_, c)| c.start)).is_some();
    let (name, on) = (text("Snap to Scale"), midi_editor_scale_snap(s));
    let resp = ui.interact(r, ui.scope_id().with("midi_snap_to_scale"), if enabled { Sense::click() } else { Sense::hover() });
    resp.widget_info(|| WidgetInfo::selected(Role::Button, enabled, on, name));
    let color = paint_button(ui, r, on, enabled && resp.hovered(), enabled && resp.has_focus());
    let color = if enabled { color } else { color.gamma_multiply(0.5) };
    ui.painter().text(r.center(), Align2::CENTER_CENTER, name, font(), color);
    let tip = if enabled { name } else { text("Choose a scale, or add a session key, to snap to it") };
    let resp = resp.on_hover_text(tip);
    // As with the pickers, the mouse leaves the keyboard to the roll; Enter keeps it on the toggle.
    if resp.clicked_by(PointerButton::Primary) {
        resp.surrender_focus();
    }
    resp.clicked().then(|| Run::Set("midi.scale_snap", json!({"on": !on})))
}

/// The scale pickers: a root, and a scale or follow the session key or none.
fn scale_picker(app: &SoundApp, ui: &mut Ui, item: Item, r: Rect, size: Size, cid: ClipId) -> Option<Run> {
    let t = Tokens::current();
    let (name, value) = scale_labelled(app, item, cid);
    match size.labels {
        Labels::Above => above(ui, r, name),
        Labels::Beside => {
            ui.painter().text(r.left_center(), Align2::LEFT_CENTER, name, font(), t.text);
        }
        Labels::InTooltip => {}
    }
    let width = picker_width(ui, &value);
    let field = if size.labels == Labels::Beside { Rect::from_min_max(pos2(r.max.x - width, r.min.y), r.max) } else { r };
    let s = app.engine.session();
    let choice = midi_editor_scale(s);
    let shown = choice.resolve(s, s.find_clip(cid).map_or(0, |(_, c)| c.start));
    let tooltip = format!("{name}: {value}");
    let mut child = ui.new_child(egui::UiBuilder::new().id_salt(("midi_scale", item == Item::Scale)).max_rect(field));
    let resp = selector_box_named(&mut child, field.width(), CONTROL_H, &value, t.text, SelectorLabels { name, value: &value, tooltip: &tooltip });
    let mut pick: Option<Value> = None;
    picker_menu(&resp, |ui| {
        let choices = crate::controls::MenuChoices::new(ui);
        if item == Item::ScaleRoot {
            for pc in 0..12u8 {
                if choices.choice(ui, shown.is_some_and(|k| k.root == pc), pitch_class_name(pc)).clicked() {
                    // A root on its own keeps the scale shown, or starts at Major.
                    let scale = shown.map_or(Scale::Major, |k| k.scale);
                    pick = Some(json!({"scale": scale.id(), "root": pc}));
                }
            }
        } else {
            if choices.choice(ui, choice == ScaleChoice::Follow, text("Follow Session Key")).clicked() {
                pick = Some(json!({"scale": "follow"}));
            }
            if choices.choice(ui, choice == ScaleChoice::Off, text("None")).clicked() {
                pick = Some(json!({"scale": "none"}));
            }
            ui.rule();
            for scale in Scale::ALL {
                let on = matches!(choice, ScaleChoice::Fixed(k) if k.scale == scale);
                if choices.choice(ui, on, text(scale.label())).clicked() {
                    // Choosing a scale while following keeps the followed root.
                    let root = shown.map_or(0, |k| k.root);
                    pick = Some(json!({"scale": scale.id(), "root": root}));
                }
            }
        }
        if pick.is_some() {
            // A choice by Enter is not a pointer click, so close the menu here.
            ui.close();
        }
    });
    pick.map(|p| Run::Set("midi.scale", p))
}

/// Show `menu` under the selector `resp`, handing focus back to the selector when the menu
/// closes by a key or an assistive technology's choice, so the keyboard stays on the picker. A
/// mouse click that closes it, on an item or elsewhere, leaves the keyboard to the roll.
fn picker_menu(resp: &egui::Response, menu: impl FnOnce(&mut Ui)) {
    let id = egui::Popup::default_response_id(resp);
    let was_open = egui::Popup::is_id_open(&resp.ctx, id);
    egui::Popup::menu(resp).show(menu);
    let clicked = resp.ctx.input(|i| i.pointer.any_click());
    if was_open && !clicked && !egui::Popup::is_id_open(&resp.ctx, id) {
        resp.request_focus();
    }
}

/// A button's face; returns the color for what is drawn on it.
pub(super) fn paint_button(ui: &Ui, r: Rect, on: bool, lit: bool, focused: bool) -> Color32 {
    let t = Tokens::current();
    let fill = if on {
        t.accent
    } else if lit {
        t.button_hi
    } else {
        t.button
    };
    // The outline is what marks an idle button off from the toolbar.
    ui.painter().rect(r, 4.0, fill, Stroke::new(1.0, if on { t.accent } else { t.control_outline }), StrokeKind::Inside);
    if focused {
        crate::widgets::focus_ring(ui.painter(), r);
    }
    if on { t.on_selection } else { t.text }
}

/// What an open menu's items return: the choice made, and the item the keyboard starts on.
type Chosen = (Option<Run>, Option<Id>);

/// A menu showing its value, with its label where `size` has it.
fn labelled_menu(app: &SoundApp, ui: &mut Ui, item: Item, r: Rect, size: Size, items: impl FnOnce(&mut Ui) -> Chosen) -> Option<Run> {
    let (label, value, name) = labelled(app, item)?;
    if size.labels == Labels::Above {
        above(ui, r, label);
    }
    let words = if size.labels == Labels::Beside { &name } else { &value };
    let (resp, picked) = menu(ui, r, label, words, &name, items);
    let named = (size.labels == Labels::InTooltip).then_some(name.as_str());
    let no_note = item == Item::Grid && grid_note(app).is_none();
    let note = no_note.then(|| text("The session's grid is not a note value; the editor snaps to 1/16 notes"));
    if named.is_some() || note.is_some() {
        resp.on_hover_ui(|ui| {
            for line in named.into_iter().chain(note) {
                ui.label(line);
            }
        });
    }
    picked
}

/// The small label above a menu or field.
fn above(ui: &Ui, r: Rect, label: &str) {
    let t = Tokens::current();
    ui.painter().text(pos2(r.min.x, r.min.y - 1.0), Align2::LEFT_BOTTOM, label.to_uppercase(), label_font(), t.text_dim);
}

/// A menu button in `r` showing `words`, called `name`. Escape and a choice with the keyboard
/// or a screen reader give the button the focus back; a choice with the mouse leaves the keyboard to
/// the session.
fn menu(ui: &mut Ui, r: Rect, key: &str, words: &str, name: &str, items: impl FnOnce(&mut Ui) -> Chosen) -> (egui::Response, Option<Run>) {
    let resp = ui.interact(r, ui.scope_id().with(("midi_menu", key)), Sense::click());
    let popup = Popup::default_response_id(&resp);
    let was_open = Popup::is_id_open(ui.ctx(), popup);
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
    let color = paint_button(ui, r, false, resp.hovered() || was_open, resp.has_focus());
    let caret = pos2(r.max.x - 8.0, r.center().y);
    let arrow = vec![caret + vec2(-3.0, -1.5), caret + vec2(3.0, -1.5), caret + vec2(0.0, 2.0)];
    ui.painter().add(egui::Shape::convex_polygon(arrow, color, Stroke::NONE));
    ui.painter().text(pos2(r.min.x + PAD, r.center().y), Align2::LEFT_CENTER, words, font(), color);
    let opening = popup.with("opening");
    if resp.clicked() && !was_open {
        ui.data_mut(|d| d.insert_temp(opening, true));
    }
    let shown = Popup::menu(&resp).show(|ui| {
        let (run, focus) = items(ui);
        if !ui.is_sizing_pass()
            && ui.data_mut(|d| d.remove_temp::<bool>(opening)).is_some()
            && let Some(id) = focus
        {
            ui.memory_mut(|m| m.request_focus(id));
        }
        run
    });
    let picked = shown.and_then(|out| out.inner);
    if picked.is_some() {
        // A click closes the menu by itself; a key on an item doesn't.
        Popup::close_id(ui.ctx(), popup);
    }
    let open = Popup::is_id_open(ui.ctx(), popup);
    ui.ctx().accesskit_node_builder(resp.id, |node| {
        node.set_has_popup(egui::accesskit::HasPopup::Menu);
        node.set_expanded(open);
    });
    let by_keyboard = picked.is_some() && !ui.input(|i| i.pointer.primary_released());
    if was_open && !open && (by_keyboard || ui.input(|i| i.key_pressed(Key::Escape))) {
        resp.request_focus();
    }
    (resp, picked)
}

/// A note value, dotted, triplet.
type NoteLength = (NoteValue, bool, bool);

/// The items for a note value: one for each of `values`, then Triplet and Dotted, which are
/// disabled without `modify`. Returns the choice and the current value's item: the sixteenth the
/// editor snaps to when there is none.
fn note_values(ui: &mut Ui, values: &[NoteValue], current: Option<NoteLength>, modify: bool) -> (Option<NoteLength>, Option<Id>) {
    let (value, mut dotted, mut triplet) = current.unwrap_or((NoteValue::Sixteenth, false, false));
    let (mut picked, mut focus) = (None, None);
    for v in values {
        let on = current.is_some_and(|(c, _, _)| c == *v);
        let resp = crate::widgets::radio(ui, on, note_value_name(*v));
        if value == *v {
            focus = Some(resp.id);
        }
        if resp.clicked() {
            picked = Some((*v, dotted, triplet));
        }
    }
    ui.rule();
    if ui.add_enabled(modify, egui::Checkbox::new(&mut triplet, text("Triplet"))).clicked() {
        picked = Some((value, false, triplet));
    }
    if ui.add_enabled(modify, egui::Checkbox::new(&mut dotted, text("Dotted"))).clicked() {
        picked = Some((value, dotted, false));
    }
    (picked, focus)
}

/// The Actions menu: operations on the whole clip, Reverse Notes, Invert Pitches, Double Length and Halve Length on the
/// selected notes or, with none, the whole clip, and the velocity steps and Move Selected to New Track on the selected notes only.
fn actions(app: &SoundApp, ui: &mut Ui, r: Rect) -> Option<Run> {
    let has_selection = !app.midi.selected.is_empty();
    let label = text("Actions");
    let items = |ui: &mut Ui| {
        let (mut run, mut first) = (None, None);
        let items = [
            (text("Legato"), "event.change_duration", json!({"legato": 0})),
            (text("Transpose up a semitone"), "event.transpose", json!({"semitones": 1})),
            (text("Transpose down a semitone"), "event.transpose", json!({"semitones": -1})),
            (text("Transpose up an octave"), "event.transpose", json!({"semitones": 12})),
            (text("Transpose down an octave"), "event.transpose", json!({"semitones": -12})),
            (text("Reverse Notes"), "event.reverse_notes", json!({})),
            (text("Invert Pitches"), "event.invert_pitches", json!({})),
            (text("Double Length"), "event.double_length", json!({})),
            (text("Halve Length"), "event.halve_length", json!({})),
            (text("Remove Duplicate Notes"), "event.remove_duplicate_notes", json!({})),
        ];
        for (label, id, params) in items {
            let mut resp = ui.action(label);
            if let Some(hint) = note_op_hint(id) {
                resp = resp.on_hover_text(hint);
            }
            first = first.or(Some(resp.id));
            if resp.clicked() {
                run = Some(Run::Notes { label, id, params });
            }
        }
        ui.rule();
        // These change the selected notes only, so they wait for a selection.
        for (label, add) in [(text("Vel −10"), -10), (text("Vel +10"), 10)] {
            let resp = ui.add_enabled(has_selection, crate::controls::Action::new(label));
            if resp.on_disabled_hover_text(text("Select notes to change their velocity")).clicked() {
                run = Some(Run::Velocity { label, add });
            }
        }
        // Only the piano roll shows which notes would go.
        if MidiEditorView::current(app.engine.session()) == MidiEditorView::PianoRoll {
            let resp = ui.add_enabled(has_selection, crate::controls::Action::new(text("Move Selected to New Track")));
            let resp = resp.on_hover_text(text("Move the selected notes to a new instrument track"));
            if resp.on_disabled_hover_text(text("Select notes to move them to a new track")).clicked() {
                run = Some(Run::ToNewTrack);
            }
        }
        // The fretboard always names the notes on its neck.
        if MidiEditorView::current(app.engine.session()) != MidiEditorView::Fretboard {
            ui.rule();
            let mut names = soundcraft_engine::cmd::midi_editor_note_names(app.engine.session());
            if ui.checkbox(&mut names, text("Show Note Names")).changed() {
                run = Some(Run::Set("midi.editor_note_names", json!({"value": names})));
            }
        }
        (run, first)
    };
    menu(ui, r, "actions", label, label, items).1
}

/// Quantize's strength or swing: a percentage to drag, type, or step with the arrow keys.
fn percent(app: &SoundApp, ui: &mut Ui, item: Item, r: Rect, size: Size) -> Option<Run> {
    let t = Tokens::current();
    let label = field_label(item);
    match size.labels {
        Labels::Above => above(ui, r, label),
        Labels::Beside => {
            ui.painter().text(r.left_center(), Align2::LEFT_CENTER, label, font(), t.text);
        }
        Labels::InTooltip => {}
    }
    let field = if size.labels == Labels::Beside { Rect::from_min_max(pos2(r.max.x - field_width(item), r.min.y), r.max) } else { r };
    let now = MidiQuantize::current(app.engine.session());
    let (key, was, min, tip) = if item == Item::Swing {
        ("swing", now.swing, 0, text("How far Quantize delays every second grid line"))
    } else {
        ("strength", now.strength, 1, text("How much of the way to the grid Quantize moves a note"))
    };
    // While dragged the value is only shown; it is set once, at the end.
    let dragged = ui.scope_id().with(("midi_quantize_dragged", key));
    let mut value = ui.data(|d| d.get_temp::<u8>(dragged)).unwrap_or(was);
    let mut child = ui.new_child(egui::UiBuilder::new().id_salt(("midi_quantize", key)).max_rect(field));
    let widgets = &mut child.visuals_mut().widgets;
    for w in [&mut widgets.inactive, &mut widgets.hovered, &mut widgets.active] {
        w.bg_stroke = Stroke::new(1.0, t.control_outline);
        w.corner_radius = 4.0.into();
        w.expansion = 0.0;
    }
    widgets.inactive.weak_bg_fill = t.button;
    widgets.hovered.weak_bg_fill = t.button_hi;
    child.style_mut().override_font_id = Some(font());
    // A typed number counts once it is finished, not digit by digit.
    let drag = egui::DragValue::new(&mut value).range(min..=100).suffix("%").speed(1.0).update_while_editing(false);
    let resp = child.add_sized(field.size(), drag);
    if resp.has_focus() {
        crate::widgets::focus_ring(ui.painter(), field);
    }
    ui.ctx().accesskit_node_builder(resp.id, |node| node.set_label(label));
    if resp.dragged() {
        ui.data_mut(|d| d.insert_temp(dragged, value));
        return None;
    }
    ui.data_mut(|d| d.remove_temp::<u8>(dragged));
    resp.on_hover_ui(|ui| {
        if size.labels == Labels::InTooltip {
            ui.label(label);
        }
        ui.label(tip);
    });
    (value != was).then(|| Run::Set("midi.quantize_settings", json!({key: value})))
}

/// Say why an edit was refused. It is said here, so the status line only shows it.
fn refuse(app: &mut SoundApp, e: &str) {
    app.ui.announcement.clear();
    announce(app, crate::localization::error_text(e));
}

/// Run `id` on the notes of `cid` and say how it went.
fn run_on_notes(app: &mut SoundApp, cid: ClipId, label: &str, id: &str, mut params: Value) {
    match selected_notes(app).filter(|_| note_op_hint(id).is_some()) {
        Some(selected) => params = selected,
        None => params["clips"] = json!([cid.0]),
    }
    let before = clip_notes(app.engine.session(), cid).map(<[Note]>::to_vec);
    match app.run_note_edit(id, params) {
        Ok(reply) => {
            // The engine re-sorts the notes: follow them to where it put them, so the selection
            // never names other notes. Without a map, only notes left as they were keep it.
            let now = clip_notes(app.engine.session(), cid);
            let (old_len, new_len) = (before.as_ref().map_or(0, Vec::len), now.map_or(0, <[Note]>::len));
            let unchanged = before.as_deref() == now;
            if !follow_note_map(app, cid, &reply, old_len, new_len) && !unchanged {
                app.midi.selected.clear();
            }
            if !say_left_in_place(app, id, &reply) {
                let done = crate::localized_format!("Done: {action}", action = label);
                // Double Length and Halve Length can leave notes past the clip's end, or locked clips as they were.
                announce(app, scale_result_words(&reply).map_or_else(|| done.clone(), |said| format!("{done} · {said}")));
            }
        }
        Err(e) => refuse(app, &e),
    }
}

/// Says so when Quantize, the command `id`, left notes where they were, as their grid line is outside the clip. The status
/// line shows it until Quantize next succeeds. Whether any stayed.
fn say_left_in_place(app: &mut SoundApp, id: &str, reply: &Value) -> bool {
    let words = match reply.get("left_in_place").and_then(Value::as_u64) {
        None | Some(0) => return false,
        Some(1) => text("Quantize left 1 note in place: its grid line is outside the clip.").to_owned(),
        Some(n) => crate::localized_format!("Quantize left {n} notes in place: their grid lines are outside the clip.", n = n),
    };
    app.show_command_error_text(id, words.clone());
    // It is about notes of this session: opening another one takes it away.
    app.document_command_status = Some(app.ui.status.clone());
    // As in [`refuse`], it is said here.
    app.ui.announcement.clear();
    announce(app, words);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every control for a range of widths: none past the end, none over another, and all in
    /// reading order.
    #[test]
    fn controls_wrap_without_overlapping_at_any_width() {
        let groups = vec![vec![30.0; 3], vec![26.0; 3], vec![62.0], vec![80.0, 64.0, 100.0], vec![26.0, 52.0, 46.0], vec![26.0]];
        let mut most = 0;
        for width in (120u16..1200).step_by(7).map(f32::from) {
            let placed = flow(&groups, width);
            most = most.max(rows(&placed));
            let all: Vec<(usize, f32, f32)> = placed.iter().flatten().zip(groups.iter().flatten()).map(|((row, x), w)| (*row, *x, x + w)).collect();
            assert_eq!(all.len(), groups.iter().flatten().count());
            assert!(all.iter().all(|(_, a, b)| *a >= 0.0 && *b <= width + 0.01), "{width}: {all:?}");
            assert!(all.windows(2).all(|w| w[1].0 > w[0].0 || (w[1].0 == w[0].0 && w[1].1 > w[0].2)), "{width}: {all:?}");
        }
        assert!(most > rows(&flow(&groups, 2000.0)), "the narrow ones wrapped");
    }

    /// The controls against the toolbar they stand on, in both themes.
    #[test]
    fn the_toolbar_meets_contrast_in_both_themes() {
        for (theme, t) in [("dark", Tokens::DARK), ("light", Tokens::LIGHT)] {
            let pairs = [
                ("a label", t.text_dim, t.panel_bg2, 4.5),
                ("a compact label", t.text, t.panel_bg2, 4.5),
                ("a value", t.text, t.button, 4.5),
                ("a value under the pointer", t.text, t.button_hi, 4.5),
                ("an idle button's outline", t.control_outline, t.panel_bg2, 3.0),
                ("a chosen button", t.accent, t.panel_bg2, 3.0),
                ("a chosen button's icon", t.on_selection, t.accent, 3.0),
            ];
            for (what, a, b, least) in pairs {
                let ratio = crate::theme::contrast_ratio(a, b);
                assert!(ratio >= least, "{theme}: {what} is {ratio:.2}, below {least}");
            }
        }
    }
}
