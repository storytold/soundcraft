//! Dragging an instrument track's instrument onto another instrument track's instrument slot moves
//! it there with its settings and plugin state (`mix.instrument_transfer`), replacing the
//! instrument there, as one undo step; Alt (Option on macOS) held at the drop copies it instead.
//! Escape cancels a drag. An instrument goes nowhere else, and the instrument slot takes nothing
//! else: an instrument dropped on an insert slot, or an insert dropped on an instrument slot, is
//! refused, changes nothing and says why in a notice under the slot. Without a pointer, the
//! instrument's menu has the same moves (`Move to` and `Copy to`).

use super::{SoundApp, Stroke, Tokens, TrackId, Ui, json};
use crate::{InsertDrag, InstrumentDrag};
use egui::{Rect, Response, StrokeKind};

/// Starts a drag from a set instrument, marks the instrument slot under a dragged instrument (or,
/// as refused, under a dragged insert), and moves or copies the instrument dropped on it.
pub(super) fn drag_and_drop(app: &mut SoundApp, ui: &Ui, resp: &Response, r: Rect, here: InstrumentDrag, used: bool) {
    let mods = ui.input(|i| i.modifiers);
    if used && !mods.command && !mods.shift {
        resp.dnd_set_drag_payload(here);
        if resp.dragged() {
            ui.ctx().set_cursor_icon(if mods.alt { egui::CursorIcon::Copy } else { egui::CursorIcon::Grabbing });
        }
    }
    let at = notice_at(here.track);
    super::drop_notice::show(ui, r, at);
    let t = Tokens::current();
    if resp.dnd_hover_payload::<InstrumentDrag>().is_some_and(|from| *from != here) {
        ui.painter().rect_stroke(r, 1.0, Stroke::new(2.0, t.accent), StrokeKind::Inside);
    }
    if let Some(from) = super::insert_drag::released::<InstrumentDrag>(resp)
        && *from != here
    {
        if let Err(why) = drop_instrument(app, *from, here.track, mods.alt) {
            super::drop_notice::refuse(ui, at, why);
        }
        ui.ctx().request_repaint();
    }
    if resp.dnd_hover_payload::<InsertDrag>().is_some() {
        ui.painter().rect_stroke(r, 1.0, Stroke::new(2.0, t.mute), StrokeKind::Inside);
    }
    if super::insert_drag::released::<InsertDrag>(resp).is_some() {
        let why = crate::localization::text("An insert can't go in the instrument slot: drop it on an insert slot");
        app.ui.status = why.to_string();
        super::drop_notice::refuse(ui, at, why.to_string());
    }
}

/// An insert slot's side of it: an instrument dragged over it is marked as refused, and one dropped
/// on it is refused with the reason under the slot.
pub(super) fn refuse_on_insert_slot(app: &mut SoundApp, ui: &Ui, resp: &Response, r: Rect, track: TrackId, slot: usize) {
    if resp.dnd_hover_payload::<InstrumentDrag>().is_some() {
        ui.painter().rect_stroke(r, 1.0, Stroke::new(2.0, Tokens::current().mute), StrokeKind::Inside);
    }
    let at = egui::Id::unique(("insert_slot", track.0, slot));
    super::drop_notice::show(ui, r, at);
    if super::insert_drag::released::<InstrumentDrag>(resp).is_some() {
        let why = crate::localization::text("An instrument goes only in another instrument track's instrument slot");
        app.ui.status = why.to_string();
        super::drop_notice::refuse(ui, at, why.to_string());
    }
}

fn notice_at(track: TrackId) -> egui::Id {
    egui::Id::unique(("instrument_slot", track.0))
}

/// Moves (or copies) the instrument of `from` onto the track `to`, replacing its instrument, as one
/// undo step. A moved instrument's open window goes with it. A refusal is returned (and put on the
/// status line) for the caller to show where it happened.
pub(crate) fn drop_instrument(app: &mut SoundApp, from: InstrumentDrag, to: TrackId, copy: bool) -> Result<(), String> {
    // A hosted instrument's settings live in its instance: store them so they travel.
    app.capture_plugin_states();
    let params = json!({"track": from.track.0, "to_track": to.0, "copy": copy});
    if let Err(e) = app.run("mix.instrument_transfer", params) {
        app.ui.status = e.clone();
        return Err(e);
    }
    let slot = soundcraft_mix::INSTRUMENT_SLOT;
    let ins = app.engine.session().track(to).and_then(|t| t.instrument.clone());
    let name = ins.map(|i| super::plugin_info(&i.plugin).map_or(i.plugin.clone(), |p| p.short_name.to_string())).unwrap_or_default();
    let place = app.slot_place((to, slot));
    app.ui.status = if copy {
        crate::localized_format!("Copied {name} to {place}", name = name, place = place)
    } else {
        crate::localized_format!("Moved {name} to {place}", name = name, place = place)
    };
    if !copy && app.close_plugin_window((from.track, slot)) {
        app.pending_open = Some((to, slot));
    }
    Ok(())
}

/// `Move to` and `Copy to` for the instrument of `id`: the other instrument tracks.
pub(super) fn move_or_copy_menus(app: &mut SoundApp, ui: &mut Ui, id: TrackId) {
    let from = InstrumentDrag { track: id };
    let tracks: Vec<(TrackId, String)> = app
        .engine
        .session()
        .tracks
        .iter()
        .filter(|t| t.kind == soundcraft_model::TrackKind::Instrument && t.id != id)
        .map(|t| (t.id, t.name.clone()))
        .collect();
    for (label, copy) in [(crate::localization::text("Move to"), false), (crate::localization::text("Copy to"), true)] {
        ui.add_enabled_ui(!tracks.is_empty(), |ui| {
            ui.menu_button(label, |ui| {
                for (t, name) in &tracks {
                    if ui.button(name.as_str()).clicked() {
                        // The menu closes over the slot, so a refusal stays on the status line.
                        let _ = drop_instrument(app, from, *t, copy);
                        ui.close();
                    }
                }
            });
        });
    }
}
