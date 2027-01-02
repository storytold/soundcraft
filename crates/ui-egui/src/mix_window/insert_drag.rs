//! Dragging a used insert onto another insert slot, on its own track or another, moves it there
//! with its settings, plugin state and automation (`mix.insert_transfer`), replacing what that
//! slot held, as one undo step; Alt (Option on macOS) held at the drop copies it instead. Escape
//! cancels a drag, and so does a change under it (an Undo, another session opened): the drop then
//! moves nothing. A drag takes the primary button only, and only its release drops. A drag
//! doesn't start with Cmd/Ctrl or Shift held: those keys belong to the slot's bypass gestures,
//! a Cmd/Ctrl drag over slots among them (#2233). A move the engine refuses (a track that takes no inserts, or an instrument
//! plugin, which gets no MIDI in an insert slot) changes nothing and says why in a notice under the slot. Without a pointer, the
//! insert's menu has the same moves (`Move to` and `Copy to`, see `plugin_menu`).

use super::slot_copy::{drag_copies, note_drag_copy, show_copy_label};
use super::{SoundApp, Stroke, Tokens, TrackId, Ui, json};
use crate::InsertDrag;
use egui::{Rect, Response, Sense, StrokeKind};

/// How a slot responds to the pointer: a used one can also be dragged.
pub(super) fn sense(used: bool) -> Sense {
    if used { Sense::click_and_drag() } else { Sense::click() }
}

/// Starts a drag from a used slot, marks the slot under a dragged insert, and moves or copies the
/// insert dropped on it.
pub(super) fn drag_and_drop(app: &mut SoundApp, ui: &Ui, resp: &Response, r: Rect, here: InsertDrag, name: Option<&str>) {
    let mods = ui.input(|i| i.modifiers);
    if let Some(name) = name.filter(|_| !mods.command && !mods.shift) {
        note_drag_copy(ui, resp);
        if resp.drag_started_by(egui::PointerButton::Primary) {
            resp.dnd_set_drag_payload(here);
            app.drag_origin = Some((app.doc_epoch, picked_up(app, here)));
        }
        if resp.dragged_by(egui::PointerButton::Primary) {
            if drag_copies(ui) {
                show_copy_label(ui, name);
            } else {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            }
        }
    }
    if resp.dnd_hover_payload::<InsertDrag>().is_some_and(|from| *from != here) {
        ui.painter().rect_stroke(r, 1.0, Stroke::new(2.0, Tokens::current().accent), StrokeKind::Inside);
    }
    super::drop_notice::show(ui, r, notice_at(here));
    if let Some(from) = released::<InsertDrag>(resp)
        && *from != here
    {
        let unchanged = app.drag_origin.take() == Some((app.doc_epoch, picked_up(app, *from)));
        let done = if unchanged { drop_insert(app, *from, here, drag_copies(ui)) } else { Err(changed_under_drag(app)) };
        if let Err(e) = done {
            super::drop_notice::refuse(ui, notice_at(here), super::drop_notice::reason(&e));
        }
        ui.ctx().request_repaint();
    }
}

/// What `slot` holds, as it was when a drag picked it up. The plugin's stored state and what belongs to it are left out:
/// a plugin reporting a change in its own state during the drag is no change to what was picked
/// up (the move reads the live state anyway), and the state may be large. A state given to the
/// slot on purpose (another session, a caller replacing it) changes the slot's state generation,
/// which is in the snapshot instead.
fn picked_up(app: &SoundApp, slot: InsertDrag) -> String {
    let mut ins = app.engine.session().track(slot.track).and_then(|t| t.mixer.inserts.get(slot.slot).cloned().flatten());
    if let Some(ins) = ins.as_mut() {
        ins.state = None;
        ins.own_params.clear();
    }
    serde_json::to_string(&(ins, app.engine.state_generation(slot.track, slot.slot))).unwrap_or_default()
}

/// The refusal of a drop whose source changed while it was dragged, put on the status line too.
pub(super) fn changed_under_drag(app: &mut SoundApp) -> String {
    let why = "the mix changed during the drag, so nothing was moved";
    app.ui.status = crate::localization::text(why).to_string();
    why.to_string()
}

/// The payload of type `T` dropped on `resp` with the primary button, if any. egui takes a
/// dropped payload on any button's release and whatever its type, so a slot that takes one kind
/// must not take (and lose) a payload of another kind, nor drop on another button's release.
pub(super) fn released<T: std::any::Any + Send + Sync>(resp: &Response) -> Option<std::sync::Arc<T>> {
    let primary = resp.ctx.input(|i| i.pointer.primary_released());
    if primary && egui::DragAndDrop::has_payload_of_type::<T>(&resp.ctx) { resp.dnd_release_payload::<T>() } else { None }
}

/// Where a refusal of a move onto the insert slot `slot` shows.
pub(super) fn notice_at(slot: InsertDrag) -> egui::Id {
    egui::Id::unique(("insert_slot", slot.track.0, slot.slot))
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
    app.run_quietly("mix.insert_transfer", params)?;
    let (src, dst) = ((from.track, from.slot), (to.track, to.slot));
    let place = app.slot_place(dst);
    app.ui.status = if copy {
        crate::localized_format!("Copied {name} to {place}", name = name(app), place = place)
    } else {
        crate::localized_format!("Moved {name} to {place}", name = name(app), place = place)
    };
    // The slot a move empties, or fills, may be away from the focus: say it.
    app.ui.announcement = app.ui.status.clone();
    app.ui.announcements += 1;
    if !copy {
        follow(app, src, dst);
    }
    Ok(())
}

/// A plugin moved from `src` to `dst` takes its windows with it, once the player has made its
/// instance there: its window (a kept one stays kept, and leaves the reusable one alone), or, open
/// without one, the hosted plugin's own editor.
pub(super) fn follow(app: &mut SoundApp, src: (TrackId, usize), dst: (TrackId, usize)) {
    let kept = app.plugin_window_role(src) == Some(crate::plugin_windows::Role::Kept);
    let editor = app.player.as_ref().is_some_and(|p| p.editor_open(src.0, src.1));
    if app.close_plugin_window(src) {
        app.defer_open(dst, true, kept);
    } else if editor {
        app.defer_open(dst, false, false);
    }
}
