//! Alt-drag copy of an insert or a send to another slot, on the same strip or another one: the
//! copy brings the settings of the original (a plugin's parameters, bypass, preset and the stored
//! state of a hosted plugin; a send's destination, level, pan, mute and pre/post setting).
//!
//! The slot being dragged carries a [`SlotDrag`]; every slot of the same kind is a drop target,
//! full or empty (a plugin already in the target slot is replaced). The copy itself is the
//! `mix.insert_copy` or `mix.send_copy` command, so the control channel does the same.

use super::{Rect, SoundApp, Stroke, StrokeKind, Tokens, TrackId, Ui, json};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SlotKind {
    Insert,
    Send,
}

/// What an Alt-drag from a slot carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct SlotDrag {
    pub kind: SlotKind,
    pub track: TrackId,
    pub slot: usize,
}

/// The command that drops `drag` on slot `to_slot` of `to_track`, with its parameters; `None` for
/// the slot the drag started from, where there is nothing to copy.
pub(super) fn copy_request(drag: SlotDrag, to_track: TrackId, to_slot: usize) -> Option<(&'static str, Value)> {
    if drag.track == to_track && drag.slot == to_slot {
        return None;
    }
    let id = match drag.kind {
        SlotKind::Insert => "mix.insert_copy",
        SlotKind::Send => "mix.send_copy",
    };
    Some((id, json!({"track": drag.track.0, "from": drag.slot, "to_track": to_track.0, "to": to_slot})))
}

/// Makes `resp`'s slot the source of an Alt-drag copy when it holds something (`name`). While the
/// drag lasts, the pointer shows the copy cursor and a label with the name.
pub(super) fn drag_source(ui: &Ui, resp: &egui::Response, kind: SlotKind, track: TrackId, slot: usize, name: &str) {
    let ctx = ui.ctx();
    let held = resp.id.with("slot_copy_alt");
    if resp.is_pointer_button_down_on() {
        if alt_pressed(ui) {
            ui.data_mut(|d| d.insert_temp(held, true));
        }
    } else {
        ui.data_mut(|d| d.remove_temp::<bool>(held));
    }
    if resp.drag_started() && (alt_pressed(ui) || ui.data(|d| d.get_temp::<bool>(held)).unwrap_or(false)) {
        egui::DragAndDrop::set_payload(ctx, SlotDrag { kind, track, slot });
    }
    let mine = egui::DragAndDrop::payload::<SlotDrag>(ctx).is_some_and(|d| *d == SlotDrag { kind, track, slot });
    if mine && resp.dragged() {
        ctx.set_cursor_icon(egui::CursorIcon::Copy);
        if let Some(pos) = ctx.pointer_latest_pos() {
            let t = Tokens::current();
            egui::Area::new(egui::Id::unique("slot_copy_label"))
                .order(egui::Order::Tooltip)
                .fixed_pos(pos + egui::vec2(14.0, 14.0))
                .interactable(false)
                .show(ctx, |ui| {
                    egui::Frame::new()
                        .fill(t.panel_bg)
                        .stroke(Stroke::new(1.0, t.border_light))
                        .corner_radius(3.0)
                        .inner_margin(egui::Margin::symmetric(6, 3))
                        .show(ui, |ui| {
                            ui.label(egui::RichText::new(crate::localized_format!("Copy {name}", name = name)).color(t.text));
                        });
                });
        }
    }
}

/// Alt is held now: by the keyboard, or on the press event of this frame (scripted input carries its
/// modifiers on the press only, so the slot remembers it from the press to the drag).
fn alt_pressed(ui: &Ui) -> bool {
    ui.input(|i| {
        i.modifiers.alt || i.events.iter().any(|e| matches!(e, egui::Event::PointerButton { pressed: true, modifiers, .. } if modifiers.alt))
    })
}

/// Makes the slot at `r` a drop target for copies of its `kind`: it is outlined while a copy is
/// held over it, and a drop runs the copy. The whole slot takes the drop, including a send's level
/// icon, which has a response of its own.
pub(super) fn drop_target(app: &mut SoundApp, ui: &Ui, r: Rect, kind: SlotKind, track: TrackId, slot: usize) {
    let ctx = ui.ctx();
    let Some(drag) = egui::DragAndDrop::payload::<SlotDrag>(ctx).filter(|d| d.kind == kind) else { return };
    if copy_request(*drag, track, slot).is_none() || !ui.rect_contains_pointer(r) {
        return;
    }
    let t = Tokens::current();
    ui.painter().rect_stroke(r.expand(1.0), 2.0, Stroke::new(1.5, t.accent), StrokeKind::Inside);
    ctx.set_cursor_icon(egui::CursorIcon::Copy);
    // The button that drags, not any button: releasing another one over the slot is not a drop.
    if ui.input(|i| i.pointer.button_released(egui::PointerButton::Primary)) {
        let drag = *drag;
        egui::DragAndDrop::clear_payload(ctx);
        copy_to(app, drag, track, slot);
    }
}

/// Runs the copy of `drag` onto slot `slot` of `track`. Plugin states are read first, so the copy
/// has the settings the plugin has now.
fn copy_to(app: &mut SoundApp, drag: SlotDrag, track: TrackId, slot: usize) {
    let Some((id, params)) = copy_request(drag, track, slot) else { return };
    if drag.kind == SlotKind::Insert && !app.capture_plugin_states() {
        // The copy would carry settings older than the plugin's own.
        app.ui.status = crate::localization::text("The plugin's settings could not be read, so it was not copied").to_string();
        return;
    }
    if let Err(e) = app.run(id, params) {
        app.ui.status = e;
    }
}

/// What the slot holds now, as a value that changes whenever its contents do: the plugin for an
/// insert, the destination for a send. `None` for an empty slot or a track that is gone.
fn held_by(app: &SoundApp, d: SlotDrag) -> Option<String> {
    let track = app.engine.session().track(d.track)?;
    match d.kind {
        SlotKind::Insert => track.mixer.inserts.get(d.slot)?.as_ref().map(|i| i.plugin.clone()),
        SlotKind::Send => track.mixer.sends.get(d.slot)?.as_ref().map(|s| format!("{:?}", s.target)),
    }
}

/// What Alt+C and Alt+V do on the slot that has keyboard focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum KeyAction {
    /// Remember this slot as the one to copy.
    Take(SlotDrag),
    /// Copy the remembered slot onto this one.
    Put(SlotDrag),
}

/// The action for a slot that has focus (`focused`) when Alt+C (`copy`) or Alt+V (`paste`) is
/// pressed, given the slot taken earlier (`taken`). Alt+C only takes a slot that holds something;
/// Alt+V only puts a slot of the same kind, and never back where it came from.
pub(super) fn key_action(focused: bool, copy: bool, paste: bool, filled: bool, here: SlotDrag, taken: Option<SlotDrag>) -> Option<KeyAction> {
    if !focused {
        return None;
    }
    if copy && filled {
        return Some(KeyAction::Take(here));
    }
    if paste
        && let Some(t) = taken.filter(|t| t.kind == here.kind)
        && copy_request(t, here.track, here.slot).is_some()
    {
        return Some(KeyAction::Put(t));
    }
    None
}

/// The keyboard way to copy, for a slot that has keyboard focus (Tab reaches it): Alt+C takes the
/// slot, Alt+V puts a copy of the one taken onto this slot.
pub(super) fn keyboard(app: &mut SoundApp, ui: &Ui, resp: &egui::Response, kind: SlotKind, track: TrackId, slot: usize, name: Option<&str>) {
    // Before taking the keys, not after: every slot runs this, and a key consumed by one of them
    // never reaches the slot that has the keyboard.
    if !resp.has_focus() {
        return;
    }
    let ctx = ui.ctx();
    let taken_id = egui::Id::NULL.with("slot_copy_taken");
    let (copy, paste) = ui.input_mut(|i| (i.consume_key(egui::Modifiers::ALT, egui::Key::C), i.consume_key(egui::Modifiers::ALT, egui::Key::V)));
    let here = SlotDrag { kind, track, slot };
    // What the remembered slot held when it was taken: the copy reads that slot again, so a slot
    // holding something else now (replaced, or a session opened since) must not be pasted.
    let taken = ctx.data(|d| d.get_temp::<(SlotDrag, String)>(taken_id));
    let still_there = taken.clone().filter(|(d, was)| held_by(app, *d).as_ref() == Some(was));
    if paste && taken.is_some() && still_there.is_none() {
        app.ui.status = crate::localization::text("The copied slot holds something else now, so nothing was pasted").to_string();
    }
    match key_action(true, copy, paste, name.is_some(), here, still_there.map(|(d, _)| d)) {
        Some(KeyAction::Take(d)) => {
            if let Some(was) = held_by(app, d) {
                ctx.data_mut(|data| data.insert_temp(taken_id, (d, was)));
            }
            if let Some(name) = name {
                app.ui.status = crate::localized_format!("Copied {name}: Alt+V on another slot pastes it", name = name);
            }
        }
        Some(KeyAction::Put(d)) => copy_to(app, d, track, slot),
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drag(kind: SlotKind) -> SlotDrag {
        SlotDrag { kind, track: TrackId(1), slot: 2 }
    }

    #[test]
    fn a_drop_copies_with_the_command_of_its_kind_and_names_both_ends() {
        let (insert_id, insert) = copy_request(drag(SlotKind::Insert), TrackId(5), 0).unwrap();
        let (send_id, send) = copy_request(drag(SlotKind::Send), TrackId(5), 0).unwrap();
        assert!(insert_id != send_id, "inserts and sends are copied by different commands");
        for params in [&insert, &send] {
            assert_eq!((params["track"].as_u64(), params["from"].as_u64()), (Some(1), Some(2)));
            assert_eq!((params["to_track"].as_u64(), params["to"].as_u64()), (Some(5), Some(0)));
        }
    }

    /// Alt+C takes a filled slot, Alt+V puts it on another slot of its kind, and neither does
    /// anything without focus, on an empty slot, across kinds, or back where the copy came from.
    #[test]
    fn the_keys_take_a_filled_slot_and_put_it_on_another_slot_of_its_kind() {
        let here = SlotDrag { kind: SlotKind::Insert, track: TrackId(2), slot: 1 };
        let taken = drag(SlotKind::Insert);
        assert_eq!(key_action(true, true, false, true, here, None), Some(KeyAction::Take(here)));
        assert_eq!(key_action(true, true, false, false, here, None), None, "an empty slot has nothing to take");
        assert_eq!(key_action(false, true, false, true, here, None), None, "a slot without focus is not touched");
        assert_eq!(key_action(true, false, true, false, here, Some(taken)), Some(KeyAction::Put(taken)));
        assert_eq!(key_action(true, false, true, true, taken, Some(taken)), None, "not back onto the slot it came from");
        assert_eq!(key_action(true, false, true, true, here, Some(drag(SlotKind::Send))), None, "a send is not put on an insert");
        assert_eq!(key_action(true, false, false, true, here, Some(taken)), None, "no key, no action");
    }

    #[test]
    fn a_slot_can_be_dropped_on_another_slot_of_its_own_strip_but_not_on_itself() {
        assert!(copy_request(drag(SlotKind::Insert), TrackId(1), 3).is_some());
        assert!(copy_request(drag(SlotKind::Insert), TrackId(1), 2).is_none());
    }
}
