//! Keyboard copy between insert slots or between send slots. Pointer drags use the Mix's
//! insert and send transfer handlers. Both capture live plugin settings before copying.

use super::{SoundApp, Stroke, Tokens, TrackId, Ui, json};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SlotKind {
    Insert,
    Send,
}

/// The slot a keyboard copy takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct SlotDrag {
    pub kind: SlotKind,
    pub track: TrackId,
    pub slot: usize,
}

/// The command and parameters for copying onto another slot, if the source differs from the destination.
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

/// Remembers Alt on the primary press, including scripted input that reports it only on the
/// press event. Alt held at the drop also makes a copy.
pub(super) fn note_drag_copy(ui: &Ui, resp: &egui::Response) {
    let press = resp.id.with("slot_copy_alt_press");
    let down = resp.is_pointer_button_down_on();
    if down
        && ui.input(|i| {
            i.modifiers.alt
                || i.events.iter().any(|e| {
                    matches!(e, egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, modifiers }
                        if modifiers.alt && resp.rect.contains(*pos))
                })
        })
    {
        ui.data_mut(|d| d.insert_temp(press, true));
    }
    if resp.drag_started_by(egui::PointerButton::Primary) {
        ui.data_mut(|d| {
            let copy = d.remove_temp::<bool>(press).unwrap_or_default();
            d.insert_temp(drag_copy_id(), copy);
        });
    } else if !down {
        ui.data_mut(|d| d.remove::<bool>(press));
    }
}

fn drag_copy_id() -> egui::Id {
    egui::Id::NULL.with("slot_copy_alt")
}

pub(super) fn drag_copies(ui: &Ui) -> bool {
    ui.input(|i| i.modifiers.alt) || ui.data(|d| d.get_temp(drag_copy_id()).unwrap_or_default())
}

pub(super) fn show_copy_label(ui: &Ui, name: &str) {
    let ctx = ui.ctx();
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

/// Runs the copy of `drag` onto slot `slot` of `track`. Plugin states are read first, so the copy
/// has the settings the plugin has now.
fn copy_to(app: &mut SoundApp, drag: SlotDrag, track: TrackId, slot: usize) {
    let Some((id, params)) = copy_request(drag, track, slot) else { return };
    if drag.kind == SlotKind::Insert && !capture_source(app, drag) {
        // The copy would carry settings older than the plugin's own.
        app.ui.status = crate::localization::text("The plugin's settings could not be read, so it was not copied").to_string();
        return;
    }
    if let Err(e) = app.run(id, params) {
        app.ui.status = e;
    }
}

/// Stores live settings before copying, including the destination's settings for Undo.
fn capture_source(app: &mut SoundApp, source: SlotDrag) -> bool {
    app.apply_last_editor_edits();
    let Some(player) = &app.player else { return true };
    let (states, unread) = player.capture_states_checked();
    let source_is_current =
        player.state_generation(source.track, source.slot).is_none_or(|g| g == app.engine.state_generation(source.track, source.slot));
    let unread_source = source_is_current && unread.contains(&(source.track, source.slot));
    app.store_plugin_states(states).is_empty() && !unread_source
}

/// Everything a slot holds: the whole insert or send, so any other contents (another instance of
/// the same plugin, put there by a preset, say) compare unequal.
#[derive(Debug, Clone, PartialEq)]
enum Held {
    Insert(soundcraft_model::Insert),
    Send(soundcraft_model::SendSlot),
}

/// What the slot holds now; `None` for an empty slot or a track that is gone.
fn held_by(app: &SoundApp, d: SlotDrag) -> Option<Held> {
    let track = app.engine.session().track(d.track)?;
    match d.kind {
        SlotKind::Insert => track.mixer.inserts.get(d.slot)?.clone().map(Held::Insert),
        SlotKind::Send => track.mixer.sends.get(d.slot)?.clone().map(Held::Send),
    }
}

/// The slot Alt+C took: the slot, the session it is in (`SoundApp::doc_epoch`: a session opened
/// since can have the same track and slot), and what the slot held then.
#[derive(Debug, Clone, PartialEq)]
struct Taken {
    slot: SlotDrag,
    document: u64,
    held: Held,
}

/// Takes slot `d` for Alt+V; `None` when it holds nothing.
fn take(app: &SoundApp, d: SlotDrag) -> Option<Taken> {
    Some(Taken { slot: d, document: app.doc_epoch, held: held_by(app, d)? })
}

/// Whether the slot taken is still in the open session and holds what it held when it was taken.
/// The copy reads that slot again, so one holding anything else now must not be pasted.
fn still_taken(app: &SoundApp, t: &Taken) -> bool {
    t.document == app.doc_epoch && held_by(app, t.slot).as_ref() == Some(&t.held)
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

/// The focused slot takes its copy chords before the menu bar handles Alt mnemonics.
pub(super) fn keyboard(app: &mut SoundApp, ui: &Ui, resp: &egui::Response, kind: SlotKind, track: TrackId, slot: usize, name: Option<&str>) {
    if !resp.has_focus() {
        return;
    }
    use craft_keymap::{Chord, Key, Mods};
    use craft_ui::runtime::keys::{capture, take_claimed};
    const COPY: Chord = Chord::new(Mods::ALT, Key::C);
    const PASTE: Chord = Chord::new(Mods::ALT, Key::V);
    let ctx = ui.ctx();
    // Capture physical chords while the slot has focus. Menu commands still run when picked directly.
    capture(ctx, resp.id, COPY);
    capture(ctx, resp.id, PASTE);
    let copy = take_claimed(ctx, resp.id, COPY) || ui.input_mut(|i| i.consume_key(egui::Modifiers::ALT, egui::Key::C));
    let paste = take_claimed(ctx, resp.id, PASTE) || ui.input_mut(|i| i.consume_key(egui::Modifiers::ALT, egui::Key::V));
    if !copy && !paste {
        return;
    }
    let taken_id = egui::Id::NULL.with("slot_copy_taken");
    let mut taken = ctx.data(|d| d.get_temp::<Taken>(taken_id));
    on_keys(app, copy, paste, SlotDrag { kind, track, slot }, name, &mut taken);
    if let Some(taken) = taken {
        ctx.data_mut(|d| d.insert_temp(taken_id, taken));
    }
}

/// Alt+C (`copy`) or Alt+V (`paste`) on the focused slot `here`, which holds `name`; `taken` is the
/// slot Alt+C took before, which Alt+V pastes only while [`still_taken`].
fn on_keys(app: &mut SoundApp, copy: bool, paste: bool, here: SlotDrag, name: Option<&str>, taken: &mut Option<Taken>) {
    let still_there = taken.as_ref().filter(|t| still_taken(app, t)).map(|t| t.slot);
    if paste && taken.is_some() && still_there.is_none() {
        app.ui.status =
            crate::localization::text("The copied slot changed since it was copied, so nothing was pasted: copy it again with Alt+C").to_string();
    }
    match key_action(true, copy, paste, name.is_some(), here, still_there) {
        Some(KeyAction::Take(d)) => {
            if let Some(t) = take(app, d) {
                *taken = Some(t);
            }
            if let Some(name) = name {
                app.ui.status = crate::localized_format!("Copied {name}: Alt+V on another slot pastes it", name = name);
            }
        }
        Some(KeyAction::Put(d)) => copy_to(app, d, here.track, here.slot),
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

    /// An engine with two empty audio tracks, A and B.
    fn two_tracks() -> (soundcraft_engine::Engine, TrackId, TrackId) {
        use soundcraft_model::{ChannelFormat, TrackKind};
        let mut engine = soundcraft_engine::Engine::default();
        let a = engine.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("A"));
        let b = engine.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("B"));
        (engine, a, b)
    }

    fn insert_at(app: &SoundApp, t: TrackId, slot: usize) -> Option<soundcraft_model::Insert> {
        app.engine.session().track(t).and_then(|tr| tr.mixer.inserts.get(slot).cloned().flatten())
    }

    /// A live plugin whose state can't be read is not copied: the session's stored state is older
    /// than the plugin's own, and the slot it would land on keeps what it held.
    #[test]
    fn a_failed_read_of_the_source_plugin_leaves_the_destination_as_it_was() {
        let (mut engine, a, b) = two_tracks();
        let mut source = soundcraft_model::Insert::new("clap:org.soundcraft.test.not.installed");
        source.set_state_bytes(b"saved earlier");
        engine.session_mut().track_mut(a).unwrap().mixer.inserts[0] = Some(source);
        let player = soundcraft_playback::Player::new(engine.session_arc());
        player.set_state_reader(a, 0, Box::new(|| None::<Vec<u8>>));
        let mut app = SoundApp::new(engine, Some(player), crate::Services::default());
        let from = SlotDrag { kind: SlotKind::Insert, track: a, slot: 0 };

        app.ui.status.clear();
        copy_to(&mut app, from, b, 1);
        assert_eq!(insert_at(&app, b, 1), None, "the destination is unchanged");
        assert!(!app.ui.status.is_empty(), "the status line says why nothing was copied");

        // The same copy once the plugin gives its state brings that state, not the stored one.
        app.player.as_ref().unwrap().set_state_reader(a, 0, Box::new(|| Some(b"live".to_vec())));
        copy_to(&mut app, from, b, 1);
        assert_eq!(insert_at(&app, b, 1).and_then(|i| i.state_bytes()), Some(b"live".to_vec()));
    }

    /// The slot Alt+C took belongs to its session: once a session with the same tracks, slots and
    /// plugin is opened, Alt+V pastes nothing. (A preset that puts another instance of the same
    /// plugin in the slot is covered by the integration test `slot_copy_keys`.)
    #[test]
    fn alt_v_rejects_a_slot_of_the_session_open_before() {
        let (mut engine, a, b) = two_tracks();
        let info = soundcraft_dsp::plugins().iter().copied().find(|p| !p.is_instrument).unwrap();
        engine.execute("mix.insert", &json!({"track": a.0, "slot": 0, "plugin": info.id})).unwrap();
        let mut app = SoundApp::new(engine, None, crate::Services::default());
        let (from, slot_on_b) = (SlotDrag { kind: SlotKind::Insert, track: a, slot: 0 }, |slot| SlotDrag { kind: SlotKind::Insert, track: b, slot });
        let mut taken = None;

        on_keys(&mut app, true, false, from, Some(info.name), &mut taken);
        on_keys(&mut app, false, true, slot_on_b(0), None, &mut taken);
        assert!(insert_at(&app, b, 0).is_some(), "the slot taken is pasted while it holds the same insert");

        on_keys(&mut app, true, false, from, Some(info.name), &mut taken);
        let same = app.engine.session().clone();
        app.engine.replace_session(same);
        app.document_replaced();
        on_keys(&mut app, false, true, slot_on_b(1), None, &mut taken);
        assert_eq!(insert_at(&app, b, 1), None, "Alt+V rejects a slot of the session that was open before");
    }
}
