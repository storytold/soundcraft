//! Dragging a used send by its letter onto another send slot, on its own track or another, moves
//! it there with its bus, level, pan, pre/post, mute and automation (`mix.send_transfer`),
//! replacing what that slot held, as one undo step; Alt (Option on macOS) held at the drop copies
//! it instead. Escape cancels a drag. A drop the engine refuses (one that would feed a track back
//! into itself) changes nothing and says why in a notice under the slot, which a screen reader
//! announces, and on the status line. Without a pointer, the send's menu has the same moves
//! (`Move to` and `Copy to`).

use super::{SoundApp, Stroke, Tokens, TrackId, Ui, json};
use crate::SendDrag;
use egui::{Rect, Response, StrokeKind};

/// Starts a drag from a used send's letter (`handle`), marks the send slot `r` under a dragged
/// send, and moves or copies the send dropped on it.
pub(super) fn drag_and_drop(app: &mut SoundApp, ui: &Ui, handle: &Response, r: Rect, here: SendDrag, used: bool) {
    let mods = ui.input(|i| i.modifiers);
    if used && !mods.command && !mods.shift {
        handle.dnd_set_drag_payload(here);
        if handle.dragged() {
            ui.ctx().set_cursor_icon(if mods.alt { egui::CursorIcon::Copy } else { egui::CursorIcon::Grabbing });
        }
    }
    refusal_notice(ui, r, here);
    // The slot is several controls (letter, name, level), so the drop is taken over all of it.
    let over = ui.rect_contains_pointer(r);
    let Some(from) = egui::DragAndDrop::payload::<SendDrag>(ui.ctx()).map(|p| *p) else { return };
    if !over || from == here {
        return;
    }
    ui.painter().rect_stroke(r, 1.0, Stroke::new(2.0, Tokens::current().accent), StrokeKind::Inside);
    if ui.input(|i| i.pointer.any_released()) {
        egui::DragAndDrop::clear_payload(ui.ctx());
        if let Err(why) = drop_send(app, from, here, mods.alt) {
            refuse(ui, here, why);
        }
        ui.ctx().request_repaint();
    }
}

/// Moves (or copies) the send `from` onto `to`, replacing what `to` holds, as one undo step. The
/// send window, if it showed the moved send, follows it.
/// A refusal is returned (and put on the status line) for the caller to show where it happened.
pub(crate) fn drop_send(app: &mut SoundApp, from: SendDrag, to: SendDrag, copy: bool) -> Result<(), String> {
    let params = json!({"track": from.track.0, "slot": from.slot, "to_track": to.track.0, "to_slot": to.slot, "copy": copy});
    if let Err(e) = app.run("mix.send_transfer", params) {
        app.ui.status = e.clone();
        return Err(e);
    }
    let track = app.engine.session().track(to.track).map(|t| t.name.clone()).unwrap_or_default();
    let place = crate::localized_format!("{track} · Send {letter}", track = track, letter = letter(to.slot));
    app.ui.status = if copy {
        crate::localized_format!("Copied the send to {place}", place = place)
    } else {
        crate::localized_format!("Moved the send to {place}", place = place)
    };
    if !copy && app.ui.send_window == Some((from.track, from.slot)) {
        app.ui.send_window = Some((to.track, to.slot));
    }
    Ok(())
}

/// How long a refused drop's notice stays up, unless a click dismisses it first.
const NOTICE_SECONDS: f64 = 6.0;

/// A refused drop's reason, shown under the slot it was dropped on.
#[derive(Clone)]
struct Refusal {
    at: SendDrag,
    why: String,
    until: f64,
}

/// Puts up the notice of a refused move onto `at`.
fn refuse(ui: &Ui, at: SendDrag, why: String) {
    // The reason without the command's name, which means nothing to someone dragging.
    let why = why.split_once("`: ").map_or(why.clone(), |(_, reason)| reason.to_string());
    let until = ui.input(|i| i.time) + NOTICE_SECONDS;
    ui.ctx().data_mut(|d| d.insert_temp(notice_id(), Refusal { at, why, until }));
}

fn notice_id() -> egui::Id {
    egui::Id::unique("send_drop_refusal")
}

/// Shows the refusal of a drop on `here`, if there is one, as a notice under the slot. It is a
/// live region, so a screen reader says it, and a click anywhere (or time) takes it away.
fn refusal_notice(ui: &Ui, r: Rect, here: SendDrag) {
    let ctx = ui.ctx();
    let Some(refusal) = ctx.data(|d| d.get_temp::<Refusal>(notice_id())).filter(|n| n.at == here) else { return };
    let (now, clicked) = ui.input(|i| (i.time, i.pointer.any_pressed()));
    if now > refusal.until || clicked {
        ctx.data_mut(|d| d.remove::<Refusal>(notice_id()));
        return;
    }
    ctx.request_repaint_after(std::time::Duration::from_secs_f64(refusal.until - now));
    let t = Tokens::current();
    egui::Area::new(notice_id()).order(egui::Order::Tooltip).fixed_pos(r.left_bottom() + egui::vec2(0.0, 2.0)).show(ctx, |ui| {
        egui::Frame::popup(ui.style()).stroke(Stroke::new(1.5, t.mute)).show(ui, |ui| {
            ui.set_max_width(260.0);
            let label = ui.label(egui::RichText::new(&refusal.why).color(t.text));
            ctx.accesskit_node_builder(label.id, |node| {
                node.set_role(egui::accesskit::Role::Alert);
                node.set_label(refusal.why.clone());
                node.set_live(egui::accesskit::Live::Assertive);
            });
        });
    });
}

fn letter(slot: usize) -> char {
    char::from(b'A'.saturating_add(slot as u8))
}

/// `Move to` and `Copy to` for the send in `slot` of `id`: each track, then its send slots.
pub(super) fn move_or_copy_menus(app: &mut SoundApp, ui: &mut Ui, id: TrackId, slot: usize) {
    let from = SendDrag { track: id, slot };
    let tracks: Vec<(TrackId, String, Vec<Option<String>>)> = app
        .engine
        .session()
        .tracks
        .iter()
        .map(|t| (t.id, t.name.clone(), t.mixer.sends.iter().map(|s| s.as_ref().map(|s| super::routing::route_name(app, &s.target))).collect()))
        .collect();
    for (label, copy) in [(crate::localization::text("Move to"), false), (crate::localization::text("Copy to"), true)] {
        ui.menu_button(label, |ui| {
            for (t, name, slots) in &tracks {
                ui.menu_button(name.as_str(), |ui| {
                    for (k, used) in slots.iter().enumerate().filter(|(k, _)| (*t, *k) != (id, slot)) {
                        let text = match used {
                            Some(bus) => crate::localized_format!("Send {letter}: {bus}", letter = letter(k), bus = bus),
                            None => crate::localized_format!("Send {letter}", letter = letter(k)),
                        };
                        if ui.button(text).clicked() {
                            let to = SendDrag { track: *t, slot: k };
                            if let Err(why) = drop_send(app, from, to, copy) {
                                refuse(ui, to, why);
                            }
                            ui.close();
                        }
                    }
                });
            }
        });
    }
}
