//! Dragging a used insert onto another insert slot, on its own track or another, moves it there
//! with its settings, plugin state and automation (`mix.insert_transfer`), replacing what that
//! slot held, as one undo step; Alt (Option on macOS) held at the drop copies it instead. Escape
//! cancels a drag. A drag doesn't start with Cmd/Ctrl or Shift held: those keys belong to the
//! slot's click gestures. A move the engine refuses (an instrument plugin onto a track that isn't
//! a MIDI track) changes nothing and says why in a notice under the slot. Without a pointer, the
//! insert's menu has the same moves (`Move to` and `Copy to`, see `plugin_menu`).

use super::{SoundApp, Stroke, Tokens, Ui, json};
use crate::InsertDrag;
use egui::{Rect, Response, Sense, StrokeKind};

/// How a slot responds to the pointer: a used one can also be dragged.
pub(super) fn sense(used: bool) -> Sense {
    if used { Sense::click_and_drag() } else { Sense::click() }
}

/// Starts a drag from a used slot, marks the slot under a dragged insert, and moves or copies the
/// insert dropped on it.
pub(super) fn drag_and_drop(app: &mut SoundApp, ui: &Ui, resp: &Response, r: Rect, here: InsertDrag, used: bool) {
    let mods = ui.input(|i| i.modifiers);
    if used && !mods.command && !mods.shift {
        resp.dnd_set_drag_payload(here);
        if resp.dragged() {
            ui.ctx().set_cursor_icon(if mods.alt { egui::CursorIcon::Copy } else { egui::CursorIcon::Grabbing });
        }
    }
    if resp.dnd_hover_payload::<InsertDrag>().is_some_and(|from| *from != here) {
        ui.painter().rect_stroke(r, 1.0, Stroke::new(2.0, Tokens::current().accent), StrokeKind::Inside);
    }
    super::drop_notice::show(ui, r, notice_at(here));
    if let Some(from) = released::<InsertDrag>(resp)
        && *from != here
    {
        if let Err(e) = drop_insert(app, *from, here, mods.alt) {
            super::drop_notice::refuse(ui, notice_at(here), super::drop_notice::reason(&e));
        }
        ui.ctx().request_repaint();
    }
}

/// Where a refusal of a move onto the insert slot `slot` shows.
pub(super) fn notice_at(slot: InsertDrag) -> egui::Id {
    egui::Id::unique(("insert_slot", slot.track.0, slot.slot))
}

/// The payload of type `T` dropped on `resp`, if any. egui takes a dropped payload whatever its
/// type, so a slot that takes one kind must not take (and lose) a payload of another kind.
pub(super) fn released<T: std::any::Any + Send + Sync>(resp: &Response) -> Option<std::sync::Arc<T>> {
    if egui::DragAndDrop::has_payload_of_type::<T>(&resp.ctx) { resp.dnd_release_payload::<T>() } else { None }
}

/// Moves (or copies) the insert `from` onto `to`, replacing what `to` holds, as one undo step. A
/// moved plugin's open window goes with it to its new slot. A refusal is returned, the engine's
/// message as it came, for the caller to show where it happened; `run` has put it on the status
/// line, translated.
pub(crate) fn drop_insert(app: &mut SoundApp, from: InsertDrag, to: InsertDrag, copy: bool) -> Result<(), String> {
    let params = json!({"track": from.track.0, "slot": from.slot, "to_track": to.track.0, "to_slot": to.slot, "copy": copy});
    let name = |app: &SoundApp| {
        let ins = app.engine.session().track(to.track).and_then(|t| t.mixer.inserts.get(to.slot).cloned().flatten());
        ins.map(|i| super::plugin_info(&i.plugin).map_or(i.plugin.clone(), |p| p.short_name.to_string())).unwrap_or_default()
    };
    app.run("mix.insert_transfer", params)?;
    let (src, dst) = ((from.track, from.slot), (to.track, to.slot));
    let place = app.slot_place(dst);
    app.ui.status = if copy {
        crate::localized_format!("Copied {name} to {place}", name = name(app), place = place)
    } else {
        crate::localized_format!("Moved {name} to {place}", name = name(app), place = place)
    };
    // Its window (and a hosted plugin's own editor) shows it on its new slot once the player has
    // made its instance there.
    if !copy && app.close_plugin_window(src) {
        app.pending_open = Some(dst);
    }
    Ok(())
}
