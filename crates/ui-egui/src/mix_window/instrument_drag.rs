//! Dragging an instrument or MIDI track's instrument onto another such track's instrument slot
//! moves it there with its settings and plugin state (`mix.instrument_transfer`), replacing the
//! instrument there, as one undo step; Alt (Option on macOS) held at the drop copies it instead.
//! Escape cancels a drag, and so does a change under it (an Undo, another session opened): the
//! drop then moves nothing. A drag takes the primary button only, and only its release drops.
//! An instrument goes nowhere else, and the instrument slot takes nothing
//! else: an instrument dropped on an insert slot, or an insert dropped on an instrument slot, is
//! refused, changes nothing and says why in a notice under the slot. Without a pointer, the
//! instrument's menu has the same moves (`Move to` and `Copy to`).

use super::{SoundApp, Stroke, Tokens, TrackId, Ui, json};
use crate::controls::EditorUi as _;
use crate::{InsertDrag, InstrumentDrag};
use egui::{Rect, Response, StrokeKind};
use soundcraft_model::TrackKind;

/// Starts a drag from a set instrument, marks the instrument slot under a dragged instrument (or,
/// as refused, under a dragged insert), and moves or copies the instrument dropped on it.
pub(super) fn drag_and_drop(app: &mut SoundApp, ui: &Ui, resp: &Response, r: Rect, here: InstrumentDrag, used: bool) {
    let mods = ui.input(|i| i.modifiers);
    if used && !mods.command && !mods.shift {
        if resp.drag_started_by(egui::PointerButton::Primary) {
            resp.dnd_set_drag_payload(here);
            app.drag_origin = Some((app.doc_epoch, picked_up(app, here)));
        }
        if resp.dragged_by(egui::PointerButton::Primary) {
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
        let unchanged = app.drag_origin.take() == Some((app.doc_epoch, picked_up(app, *from)));
        let done = if unchanged { drop_instrument(app, *from, here.track, mods.alt) } else { Err(super::insert_drag::changed_under_drag(app)) };
        if let Err(e) = done {
            super::drop_notice::refuse(ui, at, super::drop_notice::reason(&e));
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
    // The insert slot shows its own notices (`insert_drag`).
    let at = super::insert_drag::notice_at(InsertDrag { track, slot });
    if super::insert_drag::released::<InstrumentDrag>(resp).is_some() {
        let why = crate::localization::text("An instrument goes only in another instrument or MIDI track's instrument slot");
        app.ui.status = why.to_string();
        super::drop_notice::refuse(ui, at, why.to_string());
    }
}

/// What the instrument slot of `from` holds, as it was when a drag picked it up.
fn picked_up(app: &SoundApp, from: InstrumentDrag) -> String {
    let ins = app.engine.session().track(from.track).and_then(|t| t.instrument.clone());
    serde_json::to_string(&ins).unwrap_or_default()
}

fn notice_at(track: TrackId) -> egui::Id {
    egui::Id::unique(("instrument_slot", track.0))
}

/// Moves (or copies) the instrument of `from` onto the track `to`, replacing its instrument, as one
/// undo step. A moved instrument's open window goes with it. A refusal is returned, the engine's
/// message as it came, for the caller to show where it happened; `run` has put it on the status
/// line, translated.
pub(crate) fn drop_instrument(app: &mut SoundApp, from: InstrumentDrag, to: TrackId, copy: bool) -> Result<(), String> {
    let params = json!({"track": from.track.0, "to_track": to.0, "copy": copy});
    app.run_quietly("mix.instrument_transfer", params)?;
    let slot = soundcraft_mix::INSTRUMENT_SLOT;
    let ins = app.engine.session().track(to).and_then(|t| t.instrument.clone());
    let name = ins.map(|i| super::plugin_info(&i.plugin).map_or(i.plugin.clone(), |p| p.short_name.to_string())).unwrap_or_default();
    let place = app.slot_place((to, slot));
    app.ui.say(if copy {
        crate::localized_format!("Copied {name} to {place}", name = name, place = place)
    } else {
        crate::localized_format!("Moved {name} to {place}", name = name, place = place)
    });
    if !copy {
        super::insert_drag::follow(app, (from.track, slot), (to, slot));
    }
    Ok(())
}

/// The tracks the instrument of `id` can move or copy to: the other instrument and MIDI tracks the
/// Mix window shows or its find lists, the kinds `mix.instrument_transfer` accepts.
pub(crate) fn instrument_targets(app: &SoundApp, id: TrackId) -> Vec<(TrackId, String)> {
    let s = app.engine.session();
    let shown = super::find::shown(s, &app.mix_find);
    s.tracks
        .iter()
        .filter(|t| matches!(t.kind, TrackKind::Instrument | TrackKind::Midi) && t.id != id && (super::in_mix(s, t) || shown.contains(&t.id)))
        .map(|t| (t.id, t.name.clone()))
        .collect()
}

/// `Move to` and `Copy to` for the instrument of `id`, to its [`instrument_targets`].
pub(super) fn move_or_copy_menus(app: &mut SoundApp, ui: &mut Ui, id: TrackId) {
    let from = InstrumentDrag { track: id };
    let any = !instrument_targets(app, id).is_empty();
    for (label, copy) in [(crate::localization::text("Move to"), false), (crate::localization::text("Copy to"), true)] {
        ui.add_enabled_ui(any, |ui| {
            ui.menu_button(label, |ui| {
                super::scrolled_menu(ui, |ui| {
                    for (t, name) in instrument_targets(app, id) {
                        let entry = ui.action(name.as_str());
                        super::keep_in_view(&entry);
                        if entry.clicked() {
                            // The refusal shows under the instrument whose menu this is: the
                            // instrument row of the track moved to may be scrolled out of view.
                            if let Err(e) = drop_instrument(app, from, t, copy) {
                                super::drop_notice::refuse(ui, notice_at(id), super::drop_notice::reason(&e));
                            }
                            ui.close();
                        }
                    }
                });
            });
        });
    }
}
