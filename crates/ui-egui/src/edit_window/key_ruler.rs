//! The key ruler: the session's key changes, added and edited by double-click, dragged to move, and deleted by
//! Alt-click, from the right-click menu or with Delete. Each is also a control for the keyboard and screen readers.

use super::input::snap;
use super::layout::{sample_at, x_of};
use super::rulers::RulerRow;
use super::{Align2, Color32, Rect, Samples, Sense, Session, SoundApp, Stroke, Tokens, Ui, bold, json, pos2};
use crate::controls::EditorUi as _;
use soundcraft_engine::keys::Key;

/// What [`SoundApp::drag_origin`] holds while a key change is dragged.
const KEY_DRAG: &str = "key change";
/// How far the pointer moves sideways before a dragged key change follows it.
const SLIDE: f32 = 3.0;
/// The ruler's own violet, with the ink of a change and of the key a session starts in without one.
const ROW: Color32 = Color32::from_rgb(64, 52, 88);
const INK: Color32 = Color32::from_rgb(236, 230, 250);
const START_INK: Color32 = Color32::from_rgb(220, 214, 236);
const LINE: Color32 = Color32::from_rgb(200, 180, 240);

/// A key shown on the ruler. `stored` is false for the C major a session is in until its first key change.
struct Stop {
    at: Samples,
    name: String,
    stored: bool,
    /// Where it is drawn and takes the pointer, up to the next one; `None` when it is out of view.
    area: Option<Rect>,
}

/// A key change held on the ruler: which one, where it and the pointer started, and where it would land.
#[derive(Clone)]
struct Grab {
    name: String,
    start: Samples,
    from: Samples,
    origin_x: f32,
    slid: bool,
    at: Samples,
}

fn stops(painter: &egui::Painter, s: &Session, place: &RulerRow) -> Vec<Stop> {
    let RulerRow { tl, row, .. } = *place;
    let start = s.key_signatures.iter().all(|(at, _)| *at > 0);
    let start = start.then(|| (0, crate::localization::text("C major").to_owned(), false));
    // The name of a change is part of the session and shows as it is.
    let changes = s.key_signatures.iter().map(|(at, key)| (*at, key.clone(), true));
    let mut stops: Vec<Stop> = start.into_iter().chain(changes).map(|(at, name, stored)| Stop { at, name, stored, area: None }).collect();
    // A session file may hold its changes in any order.
    stops.sort_by_key(|stop| stop.at);
    let xs: Vec<f32> = stops.iter().map(|stop| x_of(s, tl, stop.at)).collect();
    for (i, stop) in stops.iter_mut().enumerate() {
        let next = xs.get(i + 1).copied().unwrap_or(f32::MAX);
        if next < row.min.x || xs[i] > row.max.x {
            continue;
        }
        let width = painter.layout_no_wrap(stop.name.clone(), bold(super::rulers::RULER_FONT), INK).size().x;
        // The key in force at the left edge of the view keeps its name there.
        let left = xs[i].max(row.min.x);
        let area = Rect::from_x_y_ranges(left - 2.0..=(left + width + 10.0).min(next - 2.0), row.y_range()).intersect(row);
        stop.area = Some(area).filter(|a| a.is_positive());
    }
    stops
}

/// Moves the key change at `from` to `to`, and says where it went.
fn move_change(app: &mut SoundApp, s: &Session, name: &str, from: Samples, to: Samples) -> bool {
    let moved = app.run("event.key_change_edit", json!({"at": from, "to": to})).is_ok();
    if moved {
        let at = s.format_position(to, s.edit.main_counter);
        app.ui.status = crate::localized_format!("{name} at {at}.", name = name, at = at);
    }
    app.ui.announce_status();
    moved
}

fn delete_change(app: &mut SoundApp, stop: &Stop) -> bool {
    let deleted = app.run("event.key_change_remove", json!({"at": stop.at})).is_ok();
    if deleted {
        app.ui.status = crate::localized_format!("Deleted {name}.", name = stop.name);
    }
    app.ui.announce_status();
    deleted
}

/// Dragging a key change: a line shows where it lands (snapped to the grid) and the release moves it there. It keeps
/// its offset from the pointer. Escape, Undo or another session ends the drag with nothing moved.
fn drag(app: &mut SoundApp, ui: &mut Ui, s: &Session, stops: &[Stop], place: &RulerRow, resp: &egui::Response) {
    let RulerRow { tl, row, .. } = *place;
    let id = resp.id.with("grab");
    if resp.drag_started_by(egui::PointerButton::Primary)
        && let Some(origin) = ui.input(|i| i.pointer.press_origin())
        && let Some(stop) = stop_at(stops, origin).filter(|stop| stop.stored && x_of(s, tl, stop.at) >= row.min.x)
    {
        let grab = Grab { name: stop.name.clone(), start: stop.at, from: sample_at(s, tl, origin.x), origin_x: origin.x, slid: false, at: stop.at };
        ui.data_mut(|d| d.insert_temp(id, grab));
        app.drag_origin = Some((app.doc_epoch, KEY_DRAG.into()));
    }
    let Some(mut grab) = ui.data(|d| d.get_temp::<Grab>(id)) else { return };
    let held = app.drag_origin.as_ref().is_some_and(|(doc, what)| *doc == app.doc_epoch && what == KEY_DRAG)
        // Another change that took its place meanwhile is not the one that was grabbed.
        && stops.iter().any(|stop| stop.stored && stop.at == grab.start && stop.name == grab.name);
    // It lands where the button came up, not where the pointer moved to after it in the same input. That may carry no
    // position at all: then the change lands where it was last shown.
    let up = if resp.drag_stopped() { super::drag::released_at(ui.ctx()) } else { None };
    if let Some(p) = up.or_else(|| resp.interact_pointer_pos()) {
        grab.slid |= (p.x - grab.origin_x).abs() >= SLIDE;
        grab.at = if grab.slid { snap(s, (grab.start + sample_at(s, tl, p.x) - grab.from).max(0)) } else { grab.start };
    }
    if !held || resp.drag_stopped() || !resp.dragged() {
        ui.data_mut(|d| d.remove::<Grab>(id));
        if held {
            app.drag_origin = None;
        }
        let released = resp.drag_stopped_by(egui::PointerButton::Primary) && !ui.input(|i| i.key_pressed(egui::Key::Escape));
        if held && released && grab.at != grab.start {
            move_change(app, s, &grab.name, grab.start, grab.at);
        }
        return;
    }
    let x = x_of(s, tl, grab.at);
    ui.data_mut(|d| d.insert_temp(id, grab));
    ui.painter().with_clip_rect(row).line_segment([pos2(x, row.min.y + 1.0), pos2(x, row.max.y - 1.0)], Stroke::new(2.0, Tokens::current().accent));
}

fn stop_at(stops: &[Stop], p: egui::Pos2) -> Option<&Stop> {
    stops.iter().find(|stop| stop.area.is_some_and(|a| a.contains(p)))
}

pub(super) fn key_ruler(app: &mut SoundApp, ui: &mut Ui, painter: &egui::Painter, s: &Session, place: &RulerRow) {
    let RulerRow { tl, row, .. } = *place;
    let brightness = app.surface_brightness().ruler;
    let fill = crate::look::shade_surface(ROW, brightness);
    let ink_on_row = |ink| super::rulers::ruler_ink(ink, fill, brightness);
    painter.rect_filled(row, 0.0, fill);
    let stops = stops(painter, s, place);
    for stop in &stops {
        let Some(area) = stop.area else { continue };
        let x = x_of(s, tl, stop.at);
        if stop.stored {
            painter.line_segment([pos2(x, row.min.y + 2.0), pos2(x, row.max.y - 2.0)], Stroke::new(2.0, ink_on_row(LINE)));
        }
        let ink = if stop.stored { INK } else { START_INK };
        painter.with_clip_rect(area).text(
            pos2(x.max(row.min.x) + 5.0, row.center().y),
            Align2::LEFT_CENTER,
            &stop.name,
            bold(super::rulers::RULER_FONT),
            ink_on_row(ink),
        );
    }
    // The pointer only: the keyboard stops at each key below, not at the bare ruler.
    let resp = ui.interact(row, ui.scope_id().with("key_ruler"), Sense::CLICK | Sense::DRAG);
    let up = if resp.clicked() { super::drag::released_at(ui.ctx()) } else { None };
    let at_pointer = up.or_else(|| resp.interact_pointer_pos()).map(|p| (p, stop_at(&stops, p)));
    if let Some((p, stop)) = at_pointer {
        if resp.clicked() && ui.input(|i| i.modifiers.alt) {
            if let Some(stop) = stop.filter(|stop| stop.stored) {
                delete_change(app, stop);
            }
        } else if resp.double_clicked() {
            let at = stop.map_or_else(|| snap(s, sample_at(s, tl, p.x).max(0)), |stop| stop.at);
            app.dialogs.open_key_change(&app.engine, at);
        }
    }
    drag(app, ui, s, &stops, place, &resp);
    controls(app, ui, s, &stops, place, &resp);
}

/// The keys in view as controls in time order, in a group named like the ruler. Enter or Space edits one, Delete
/// deletes it, and Shift+F10 opens the menu a right-click opens. `ruler` takes the pointer. A focused key that leaves the
/// view passes its focus to the nearest key in view.
fn controls(app: &mut SoundApp, ui: &mut Ui, s: &Session, stops: &[Stop], place: &RulerRow, ruler: &egui::Response) {
    let RulerRow { tl, row, .. } = *place;
    if !ui.is_visible() || !row.is_positive() {
        return;
    }
    let group = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(("key_ruler_controls", ruler.id, app.doc_epoch))
            .max_rect(row)
            .accessibility_role(egui::accesskit::Role::Group),
    );
    let _ = group.ctx().accesskit_node_builder(group.unique_id(), |node| node.set_label(crate::localization::text("Key")));
    let control_id = |at: Samples| group.unique_id().with(("key", at));
    let up = if ruler.secondary_clicked() { super::drag::released_at(group.ctx()).or_else(|| ruler.interact_pointer_pos()) } else { None };
    let pressed = up.and_then(|p| stop_at(stops, p)).map(|stop| stop.at);
    // Read before any menu runs: a key that takes the focus from a deleted one must not also act on that key press.
    let focused = group.memory(|memory| memory.focused());
    let shown: Vec<(&Stop, Rect)> = stops.iter().filter_map(|stop| stop.area.map(|area| (stop, area))).collect();
    // A focused key that leaves the view (scrolled or paged away, undone, removed by a script) hands the focus to the key
    // nearest to where it was, instead of dropping it: with nothing focused, Delete would clear the selected clips.
    let last_focused = group.unique_id().with("last_focused");
    if let Some(&(stop, _)) = shown.iter().find(|(stop, _)| focused == Some(control_id(stop.at))) {
        group.data_mut(|d| d.insert_temp(last_focused, (control_id(stop.at), stop.at)));
    } else if let Some((id, at)) = group.data(|d| d.get_temp::<(egui::Id, Samples)>(last_focused))
        && focused == Some(id)
        && let Some(&(stop, _)) = shown.iter().min_by_key(|(stop, _)| stop.at.abs_diff(at))
    {
        focus(&group, Some(control_id(stop.at)));
    }
    for (n, &(stop, area)) in shown.iter().enumerate() {
        let control = group.interact(area, control_id(stop.at), Sense::FOCUSABLE);
        let start = s.format_position(stop.at, s.edit.main_counter);
        let name = crate::localized_format!("{name} starts at {start}.", name = stop.name, start = start);
        control.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name.clone()));
        group.ctx().accesskit_node_builder(control.id, |node| node.add_action(egui::accesskit::Action::Click));
        let has_keys = focused == Some(control.id) && app.dialogs.open.is_none() && !crate::widgets::context_menu_by_key(&control);
        let keyed = has_keys && group.input(|i| i.key_pressed(egui::Key::Enter) || i.key_pressed(egui::Key::Space));
        if keyed || group.input(|i| i.has_accesskit_action_request(control.id, egui::accesskit::Action::Click)) {
            app.dialogs.open_key_change(&app.engine, stop.at);
            app.dialogs.return_focus_to(control.id);
        }
        // The next key in view, or else the one before, which then shows at the left edge if it was out of view. A file can
        // hold two at one place: then the other one there.
        let before = || stops.iter().rev().filter(|other| other.at <= stop.at).nth(1);
        let beside = shown.get(n + 1).map(|(next, _)| *next).or_else(before).map(|stop| control_id(stop.at));
        let delete_key = |i: &mut egui::InputState| {
            i.consume_key(egui::Modifiers::NONE, egui::Key::Delete) || i.consume_key(egui::Modifiers::NONE, egui::Key::Backspace)
        };
        if has_keys && stop.stored && group.input_mut(delete_key) && delete_change(app, stop) {
            focus(&group, beside);
        }
        if control.has_focus() {
            crate::widgets::focus_ring(&group.painter().with_clip_rect(row), area.shrink(3.0));
        }
        // A right-click reaches the ruler, so the key under it takes that press for its menu.
        let opener = if pressed == Some(stop.at) { control.union(ruler.clone()) } else { control.clone() };
        crate::widgets::context_menu(&opener, app.dialogs.open.is_none(), |ui| {
            // The change moves to the insertion point: its control is there when that is in view, or left of it with no
            // other key between.
            let to = s.edit.selection.start.max(0);
            let hidden = |at: Samples| x_of(s, tl, at) < row.min.x;
            let shows = if hidden(to) {
                !stops.iter().any(|other| other.at != stop.at && other.at > to && hidden(other.at))
            } else {
                x_of(s, tl, to) <= row.max.x
            };
            let landed = if shows { Some(control_id(to)) } else { beside };
            menu(app, ui, s, stop, control.id, beside, landed);
        });
    }
}

fn focus(ui: &Ui, id: Option<egui::Id>) {
    if let Some(id) = id {
        ui.memory_mut(|memory| memory.request_focus(id));
    }
}

/// A key's right-click menu. `control` is its own control, and `beside` a neighbour's, which takes the keyboard focus
/// when the change is deleted by keyboard. `landed` takes it when the change moves to the insertion point.
fn menu(app: &mut SoundApp, ui: &mut Ui, s: &Session, stop: &Stop, control: egui::Id, beside: Option<egui::Id>, landed: Option<egui::Id>) {
    // The focus follows only the keyboard: after a mouse click, Space must still play.
    let by_key = |resp: &egui::Response| !resp.clicked_by(egui::PointerButton::Primary);
    ui.set_max_width(200.0);
    ui.add(egui::Label::new(egui::RichText::new(&stop.name).strong()).truncate());
    let edit = ui.action(crate::localization::text("Edit…"));
    if edit.clicked() {
        app.dialogs.open_key_change(&app.engine, stop.at);
        if by_key(&edit) {
            app.dialogs.return_focus_to(control);
        }
        ui.close();
    }
    // The way to move a change without the pointer.
    let to = s.edit.selection.start.max(0);
    let free = stop.stored && !s.key_signatures.iter().any(|(at, _)| *at == to);
    let go = ui.add_enabled(free, crate::controls::Action::new(crate::localization::text("Move to Insertion Point")));
    if go.clicked() {
        if move_change(app, s, &stop.name, stop.at, to) && by_key(&go) {
            focus(ui, landed);
        }
        ui.close();
    }
    let delete = ui.add_enabled(stop.stored, crate::controls::Action::new(crate::localization::text("Delete")));
    if delete.clicked() {
        if delete_change(app, stop) && by_key(&delete) {
            focus(ui, beside);
        }
        ui.close();
    }
}

/// The key in force at `at`: what a new change there starts from in its dialog. C major before the first change, and
/// for older text that names no key.
pub(crate) fn key_at(s: &Session, at: Samples) -> Key {
    s.key_signatures.iter().filter(|(t, _)| *t <= at).max_by_key(|(t, _)| *t).and_then(|(_, key)| Key::parse(key)).unwrap_or_default()
}
