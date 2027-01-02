//! Dragging a used send by its letter onto another send slot, on its own track or another, moves
//! it there with its bus, level, pan, pre/post, mute and automation (`mix.send_transfer`),
//! replacing what that slot held, as one undo step; Alt (Option on macOS) held at the drop copies
//! it instead. Escape cancels a drag, and so does a change under it (an Undo, another session
//! opened): the drop then moves nothing. A drag takes the primary button only, and only its
//! release drops. A drop the engine refuses (one that would feed a track back
//! into itself) changes nothing and says why in a notice under the slot, which a screen reader
//! announces, and on the status line. Without a pointer, the send's menu has the same moves
//! (`Move to` and `Copy to`).

use super::slot_copy::{drag_copies, note_drag_copy, show_copy_label};
use super::{SoundApp, Stroke, Tokens, TrackId, Ui, json};
use crate::SendDrag;
use crate::controls::EditorUi as _;
use egui::{Rect, Response, StrokeKind};

/// Starts a drag from a used send's letter (`handle`), marks the send slot `r` under a dragged
/// send, and moves or copies the send dropped on it.
pub(super) fn drag_and_drop(app: &mut SoundApp, ui: &Ui, handle: &Response, r: Rect, here: SendDrag, name: Option<&str>) {
    let mods = ui.input(|i| i.modifiers);
    if let Some(name) = name.filter(|_| !mods.command && !mods.shift) {
        note_drag_copy(ui, handle);
        if handle.drag_started_by(egui::PointerButton::Primary) {
            handle.dnd_set_drag_payload(here);
            app.drag_origin = Some((app.doc_epoch, picked_up(app, here)));
        }
        if handle.dragged_by(egui::PointerButton::Primary) {
            if drag_copies(ui) {
                show_copy_label(ui, name);
            } else {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            }
        }
    }
    super::drop_notice::show(ui, r, notice_at(here));
    // The slot is several controls (letter, name, level), so the drop is taken over all of it.
    let over = ui.rect_contains_pointer(r);
    let Some(from) = egui::DragAndDrop::payload::<SendDrag>(ui.ctx()).map(|p| *p) else { return };
    if !over || from == here {
        return;
    }
    ui.painter().rect_stroke(r, 1.0, Stroke::new(2.0, Tokens::current().accent), StrokeKind::Inside);
    if ui.input(|i| i.pointer.primary_released()) {
        egui::DragAndDrop::clear_payload(ui.ctx());
        let unchanged = app.drag_origin.take() == Some((app.doc_epoch, picked_up(app, from)));
        let done = if unchanged { drop_send(app, from, here, drag_copies(ui)) } else { Err(super::insert_drag::changed_under_drag(app)) };
        if let Err(e) = done {
            super::drop_notice::refuse(ui, notice_at(here), super::drop_notice::reason(&e));
        }
        ui.ctx().request_repaint();
    }
}

/// What `slot` holds, as it was when a drag picked it up.
fn picked_up(app: &SoundApp, slot: SendDrag) -> String {
    let send = app.engine.session().track(slot.track).and_then(|t| t.mixer.sends.get(slot.slot).cloned().flatten());
    serde_json::to_string(&send).unwrap_or_default()
}

/// Moves (or copies) the send `from` onto `to`, replacing what `to` holds, as one undo step. The
/// send window, if it showed the moved send, follows it.
/// A refusal is returned, the engine's message as it came, for the caller to show where it
/// happened; `run` has put it on the status line, translated.
pub(crate) fn drop_send(app: &mut SoundApp, from: SendDrag, to: SendDrag, copy: bool) -> Result<(), String> {
    let params = json!({"track": from.track.0, "slot": from.slot, "to_track": to.track.0, "to_slot": to.slot, "copy": copy});
    app.run_quietly("mix.send_transfer", params)?;
    let track = app.engine.session().track(to.track).map(|t| t.name.clone()).unwrap_or_default();
    let place = crate::localized_format!("{track} · Send {letter}", track = track, letter = letter(to.slot));
    app.ui.say(if copy {
        crate::localized_format!("Copied the send to {place}", place = place)
    } else {
        crate::localized_format!("Moved the send to {place}", place = place)
    });
    if !copy && app.ui.send_window == Some((from.track, from.slot)) {
        app.ui.send_window = Some((to.track, to.slot));
    }
    Ok(())
}

/// Where a refusal of a move onto the send slot `slot` shows.
fn notice_at(slot: SendDrag) -> egui::Id {
    egui::Id::unique(("send_slot", slot.track.0, slot.slot))
}

fn letter(slot: usize) -> char {
    char::from(b'A'.saturating_add(slot as u8))
}

/// `Move to` and `Copy to` for the send in `slot` of `id`: each track with sends the Mix window shows, then
/// its send slots.
pub(super) fn move_or_copy_menus(app: &mut SoundApp, ui: &mut Ui, id: TrackId, slot: usize) {
    let from = SendDrag { track: id, slot };
    for (label, copy) in [(crate::localization::text("Move to"), false), (crate::localization::text("Copy to"), true)] {
        ui.menu_button(label, |ui| {
            // Built only while the submenu is open, from the tracks the Mix window shows.
            let s = app.engine.session();
            let shown = super::find::shown(s, &app.mix_find);
            let tracks: Vec<(TrackId, String, Vec<Option<String>>)> = s
                .tracks
                .iter()
                .filter(|t| (super::in_mix(s, t) || shown.contains(&t.id)) && soundcraft_mix::has_pan_and_sends(t.kind))
                .map(|t| {
                    (t.id, t.name.clone(), t.mixer.sends.iter().map(|x| x.as_ref().map(|x| super::routing::route_name(app, &x.target))).collect())
                })
                .collect();
            super::scrolled_menu(ui, |ui| {
                for (t, name, slots) in &tracks {
                    let entry = ui.menu_button(name.as_str(), |ui| {
                        for (k, used) in slots.iter().enumerate().filter(|(k, _)| (*t, *k) != (id, slot)) {
                            let text = match used {
                                Some(bus) => crate::localized_format!("Send {letter}: {bus}", letter = letter(k), bus = bus),
                                None => crate::localized_format!("Send {letter}", letter = letter(k)),
                            };
                            if ui.action(text).clicked() {
                                let to = SendDrag { track: *t, slot: k };
                                // The refusal shows under the send whose menu this is: the slot moved
                                // to may be in a section the Mix window hides.
                                if let Err(e) = drop_send(app, from, to, copy) {
                                    super::drop_notice::refuse(ui, notice_at(from), super::drop_notice::reason(&e));
                                }
                                ui.close();
                            }
                        }
                    });
                    super::keep_in_view(&entry.response);
                }
            });
        });
    }
}
