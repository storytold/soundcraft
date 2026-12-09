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

/// Makes `resp`'s slot (the one at `r`) a drop target for copies of its `kind`: it is outlined while
/// a copy is held over it, and a drop runs the copy command. Plugin states are read first, so the
/// copy has the settings the plugin has now.
pub(super) fn drop_target(app: &mut SoundApp, ui: &Ui, resp: &egui::Response, r: Rect, kind: SlotKind, track: TrackId, slot: usize) {
    if let Some(drag) = resp.dnd_hover_payload::<SlotDrag>()
        && drag.kind == kind
        && copy_request(*drag, track, slot).is_some()
    {
        let t = Tokens::current();
        ui.painter().rect_stroke(r.expand(1.0), 2.0, Stroke::new(1.5, t.accent), StrokeKind::Inside);
        ui.ctx().set_cursor_icon(egui::CursorIcon::Copy);
    }
    if let Some(drag) = resp.dnd_release_payload::<SlotDrag>()
        && drag.kind == kind
        && let Some((id, params)) = copy_request(*drag, track, slot)
    {
        if kind == SlotKind::Insert {
            app.capture_plugin_states();
        }
        if let Err(e) = app.run(id, params) {
            app.ui.status = e;
        }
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

    #[test]
    fn a_slot_can_be_dropped_on_another_slot_of_its_own_strip_but_not_on_itself() {
        assert!(copy_request(drag(SlotKind::Insert), TrackId(1), 3).is_some());
        assert!(copy_request(drag(SlotKind::Insert), TrackId(1), 2).is_none());
    }
}
