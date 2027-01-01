//! Select/Split Notes picks notes by velocity (and pitch or duration) into the MIDI Editor's
//! selection, from the MIDI Operations window or the editor's Select… popup, which previews them;
//! and the editor moves the selected notes to a new track.
use egui::accesskit::Role;
use egui::{Key, vec2};
use egui_kittest::{Harness, kittest::NodeT, kittest::Queryable};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};

/// A MIDI clip in the editor: a soft legato line (pitch 48) under a loud staccato one (pitch 72).
fn harness() -> (Harness<'static, SoundApp>, u64) {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"name": "Strings", "kind": "instrument"})).unwrap();
    let clip = app.run("midi.new_clip", json!({"track": "Strings", "start": 0, "end": 96_000})).unwrap()["clip"].as_u64().unwrap();
    for (pitch, start, length, velocity) in [(48, 0, 1900, 40), (72, 0, 120, 115), (72, 480, 120, 110), (48, 1920, 1900, 45)] {
        app.run("midi.note_add", json!({"clip": clip, "pitch": pitch, "start_ticks": start, "length_ticks": length, "velocity": velocity})).unwrap();
    }
    app.run("edit.select", json!({"clips": [clip]})).unwrap();
    app.ui.show_midi_editor = true;
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(3);
    (h, clip)
}

fn notes(h: &mut Harness<'_, SoundApp>, clip: u64) -> Vec<serde_json::Value> {
    h.state_mut().run("midi.notes", json!({"clip": clip})).unwrap()["notes"].as_array().cloned().unwrap_or_default()
}

/// Open the editor toolbar's Actions menu.
fn open_actions(h: &mut Harness<'_, SoundApp>) {
    h.get_by_role_and_label(Role::Button, "Actions").click();
    h.run_steps(3);
}

/// A drag with the primary button, a frame for each step.
fn drag(h: &mut Harness<'_, SoundApp>, from: egui::Pos2, to: egui::Pos2) {
    let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
    h.event(egui::Event::PointerMoved(from));
    h.event(button(from, true));
    h.step();
    h.event(egui::Event::PointerMoved(to));
    h.step();
    h.event(button(to, false));
    h.run_steps(3);
}

#[test]
fn the_menu_item_asks_which_notes_and_select_picks_the_loud_ones() {
    let (mut h, clip) = harness();
    soundcraft_ui_egui::menus::invoke_menu(h.state_mut(), "event.select_split_notes", "Event > MIDI Operations > Select/Split Notes...");
    h.run_steps(3);
    assert!(h.state().ui.show_midi_ops, "the menu item opens the form");
    assert!(h.query_by_label("Velocity from").is_some(), "the form shows its criteria");
    // Velocity is on by default, from 100 up.
    h.get_by_role_and_label(egui::accesskit::Role::Button, "Select").click();
    h.run_steps(3);
    let all = notes(&mut h, clip);
    let selected = h.state().midi.selected.clone();
    assert_eq!(selected.len(), 2, "{selected:?}");
    assert!(selected.iter().all(|i| all[*i]["velocity"].as_u64() >= Some(100)), "{selected:?} {all:?}");
    assert_eq!(all.len(), 4, "selecting changes no notes");
    // The selection shows in the editor, away from the button: the count is announced.
    let said = h.get_by_label_contains("notes selected");
    assert_eq!(said.accesskit_node().live(), egui::accesskit::Live::Polite);
}

#[test]
fn the_actions_menu_moves_the_selected_notes_to_a_new_track() {
    let (mut h, clip) = harness();
    let soft: Vec<usize> = notes(&mut h, clip).iter().enumerate().filter(|(_, n)| n["velocity"].as_u64() < Some(50)).map(|(i, _)| i).collect();
    h.state_mut().midi.selected = soft;
    h.run_steps(2);
    open_actions(&mut h);
    h.get_by_label("Move Selected to New Track").click();
    h.run_steps(3);
    let left = notes(&mut h, clip);
    assert!(left.iter().all(|n| n["velocity"].as_u64() >= Some(100)), "the soft notes left the clip: {left:?}");
    let s = h.state().engine.session();
    assert_eq!(s.tracks.iter().filter(|t| t.kind.is_midi()).count(), 2, "a new track holds them");
    assert!(h.state().midi.selected.is_empty(), "the moved notes are no longer in this clip");
}

/// What the app announced to assistive technology since the last call.
fn announced(h: &Harness<'_, SoundApp>) -> Vec<String> {
    craft_ui::runtime::frame::take_output(&h.ctx).announcements
}

/// The editor's Select… popup, opened from the keyboard, takes the focus and says how many notes
/// its criteria pick as they change, only previewing them; Select then selects those notes,
/// announces it, closes the popup and gives the focus back to its button.
#[test]
fn the_editor_previews_the_notes_then_selects_them() {
    let (mut h, clip) = harness();
    let before = notes(&mut h, clip);
    h.get_by_role_and_label(Role::Button, "Select…").focus();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert!(h.get_by_role_and_label(Role::CheckBox, "Pitch").is_focused(), "opening the popup moves the focus into it");
    let count = h.get_by_label("Matching notes: 2 of 4.");
    assert_eq!(count.accesskit_node().live(), egui::accesskit::Live::Polite, "the count changes away from the focus");

    // Widening the velocity range only previews.
    h.state_mut().ops.split_velocity = (1, 112);
    h.run_steps(3);
    assert!(h.query_by_label("Matching notes: 3 of 4.").is_some(), "the count follows the criteria");
    assert!(h.state().midi.selected.is_empty(), "the preview selected notes");
    assert_eq!(notes(&mut h, clip), before, "the preview changed notes");

    announced(&h);
    h.get_by_role_and_label(Role::Button, "Select").click();
    h.run_steps(3);
    let selected = h.state().midi.selected.clone();
    assert_eq!(selected.len(), 3, "{selected:?}");
    assert!(selected.iter().all(|i| before[*i]["velocity"].as_u64() <= Some(112)), "{selected:?} {before:?}");
    assert_eq!(announced(&h), ["3 notes selected."]);
    assert!(h.query_by_label("Matching notes: 3 of 4.").is_none(), "Select closed the popup");
    assert!(h.get_by_role_and_label(Role::Button, "Select…").is_focused(), "the focus is back on the button");
}

/// Escape closes the popup and keeps the selection. Opened from the keyboard, the popup takes the
/// focus and Escape gives it back to the button; opened with the mouse, the focus goes nowhere, so
/// Space stays with the transport.
#[test]
fn escape_discards_the_preview() {
    for keyboard in [true, false] {
        let (mut h, _) = harness();
        h.state_mut().midi.selected = vec![0];
        let button = h.get_by_role_and_label(Role::Button, "Select…");
        if keyboard {
            button.focus();
            h.run_steps(2);
            h.key_press(Key::Enter);
        } else {
            button.click();
        }
        h.run_steps(3);
        let focused = h.get_by_role_and_label(Role::CheckBox, "Pitch").is_focused();
        assert_eq!(focused, keyboard, "keyboard {keyboard}: opening moved the focus into the popup");
        h.state_mut().ops.split_velocity = (1, 127);
        h.run_steps(2);
        assert!(h.query_by_label("Matching notes: 4 of 4.").is_some(), "keyboard {keyboard}: the popup is open");
        h.key_press(Key::Escape);
        h.run_steps(3);
        assert!(h.query_by_label("Matching notes: 4 of 4.").is_none(), "keyboard {keyboard}: Escape closed the popup");
        assert_eq!(h.state().midi.selected, [0], "keyboard {keyboard}: the preview became the selection");
        let focused = h.get_by_role_and_label(Role::Button, "Select…").is_focused();
        assert_eq!(focused, keyboard, "keyboard {keyboard}: the focus went back to the button");
    }
}

/// A Delete in the window that leaves the editor's clip alone keeps the notes selected there; one
/// that removes notes from it drops the selection, whose indices would point at other notes.
#[test]
fn the_window_drops_the_editors_selection_only_when_it_changes_that_clip() {
    let (mut h, clip) = harness();
    let app = h.state_mut();
    let other = app.run("midi.new_clip", json!({"track": "Strings", "start": 96_000, "end": 192_000})).unwrap()["clip"].as_u64().unwrap();
    app.run("midi.note_add", json!({"clip": other, "pitch": 60, "start_ticks": 0, "length_ticks": 120, "velocity": 10})).unwrap();
    app.run("edit.select", json!({"clips": [clip, other]})).unwrap();
    soundcraft_ui_egui::menus::invoke_menu(app, "event.select_split_notes", "Event > MIDI Operations > Select/Split Notes...");
    h.run_steps(3);
    assert_eq!(h.state().midi.clip.map(|c| c.0), Some(clip), "the editor shows the first clip");
    h.state_mut().midi.selected = vec![0];
    // Only the other clip's note is this soft.
    h.state_mut().ops.split_velocity = (1, 20);
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, "Delete").click();
    h.run_steps(3);
    assert!(notes(&mut h, other).is_empty(), "the other clip's note was deleted");
    assert_eq!(h.state().midi.selected, [0], "the editor's clip lost no notes");
    // Both soft notes of the editor's clip.
    h.state_mut().ops.split_velocity = (1, 50);
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, "Delete").click();
    h.run_steps(3);
    assert_eq!(notes(&mut h, clip).len(), 2, "the soft notes were deleted");
    assert!(h.state().midi.selected.is_empty(), "the selection still points into the changed clip");
}

/// With no criterion on, every note would match: the popup previews none, says why, and its
/// actions are off, so Delete can't empty the clip.
#[test]
fn with_no_criterion_on_the_popup_picks_nothing() {
    let (mut h, clip) = harness();
    let before = notes(&mut h, clip);
    h.get_by_role_and_label(Role::Button, "Select…").click();
    h.run_steps(3);
    h.get_by_role_and_label(Role::CheckBox, "Velocity").click();
    h.run_steps(3);
    assert!(!h.state().ops.split_by_velocity, "the last criterion is off");
    let why = h.get_by_label_contains("Turn on Pitch, Velocity or Duration");
    assert_eq!(why.accesskit_node().live(), egui::accesskit::Live::Polite, "the reason is announced");
    assert!(h.query_by_label_contains("Matching notes").is_none(), "no count of every note");
    let delete = h.get_by_role_and_label(Role::Button, "Delete");
    assert!(delete.accesskit_node().is_disabled(), "Delete is off");
    delete.click();
    h.run_steps(3);
    assert_eq!(notes(&mut h, clip), before, "no note was deleted");
}

/// A Duration field shows the note value its ticks make, and takes one typed in, as the command
/// does.
#[test]
fn a_duration_can_be_typed_as_a_note_value() {
    let (mut h, _) = harness();
    h.state_mut().ops.split_by_length = true;
    soundcraft_ui_egui::menus::invoke_menu(h.state_mut(), "event.select_split_notes", "Event > MIDI Operations > Select/Split Notes...");
    h.run_steps(3);
    h.get_by_label("Duration to").focus();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, Key::A);
    h.get_by_label("Duration to").type_text("1/8t");
    h.key_press(Key::Enter);
    h.run_steps(3);
    let to = h.state().ops.split_length.1;
    assert_eq!(Some(to), soundcraft_engine::cmd::note_value_ticks("1/8t"), "the typed note value set the bound");
    let shown = h.get_by_label("Duration to").accesskit_node().value().unwrap_or_default();
    assert!(shown.contains(&to.to_string()) && shown.contains("(1/8t)"), "the field shows both: {shown}");
}

/// Invert selection in the popup picks the notes its ranges leave out: the preview counts them,
/// and Select selects them.
#[test]
fn invert_selection_picks_the_notes_outside_the_ranges() {
    let (mut h, clip) = harness();
    let before = notes(&mut h, clip);
    h.state_mut().ops.split_velocity = (1, 112);
    h.get_by_role_and_label(Role::Button, "Select…").click();
    h.run_steps(3);
    assert!(h.query_by_label("Matching notes: 3 of 4.").is_some(), "the popup is open on the range");
    h.get_by_role_and_label(Role::CheckBox, "Invert selection").click();
    h.run_steps(3);
    assert!(h.query_by_label("Matching notes: 1 of 4.").is_some(), "the preview counts the notes outside the range");
    h.get_by_role_and_label(Role::Button, "Select").click();
    h.run_steps(3);
    let selected = h.state().midi.selected.clone();
    assert!(!selected.is_empty(), "Select picked notes");
    assert!(selected.iter().all(|i| before[*i]["velocity"].as_u64() > Some(112)), "{selected:?} {before:?}");
}

/// A bound typed as text that doesn't read leaves its number as it was. While the field holds the
/// text, the form says so and its actions are off, so Delete can't run on a number the field
/// doesn't show; once the field gives the text up and shows its number again, they are back.
#[test]
fn an_unreadable_bound_keeps_the_actions_off() {
    let (mut h, clip) = harness();
    let before = notes(&mut h, clip);
    h.state_mut().ops.split_by_length = true;
    let length = h.state().ops.split_length;
    soundcraft_ui_egui::menus::invoke_menu(h.state_mut(), "event.select_split_notes", "Event > MIDI Operations > Select/Split Notes...");
    h.run_steps(3);
    h.get_by_label("Duration to").focus();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, Key::A);
    h.get_by_label("Duration to").type_text("short");
    h.run_steps(3);
    let why = h.get_by_label_contains("can't read “short”");
    assert_eq!(why.accesskit_node().live(), egui::accesskit::Live::Polite, "the reason is announced");
    let delete = h.get_by_role_and_label(Role::Button, "Delete");
    assert!(delete.accesskit_node().is_disabled(), "Delete is off");
    delete.click();
    h.run_steps(3);
    assert_eq!(notes(&mut h, clip), before, "no note was deleted");
    h.key_press(Key::Tab);
    h.run_steps(3);
    assert_eq!(h.state().ops.split_length, length, "the text changed the bound");
    assert!(h.query_by_label_contains("can't read").is_none(), "the field shows its number again");
    assert!(!h.get_by_role_and_label(Role::Button, "Delete").accesskit_node().is_disabled(), "Delete is back");
}

/// Unreadable text in the Select… popup goes with its field: when the editor hides while the
/// field holds it, the MIDI Operations form doesn't refuse over text no field shows.
#[test]
fn an_unreadable_bound_in_a_hidden_popup_keeps_nothing_off() {
    let (mut h, _) = harness();
    h.state_mut().ops.split_by_length = true;
    h.get_by_role_and_label(Role::Button, "Select…").focus();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(3);
    h.get_by_label("Duration to").focus();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, Key::A);
    h.get_by_label("Duration to").type_text("short");
    h.run_steps(3);
    assert!(h.query_by_label_contains("can't read “short”").is_some(), "the popup refuses while its field holds the text");
    h.state_mut().run("window.midi_back", json!({})).unwrap();
    h.run_steps(3);
    soundcraft_ui_egui::menus::invoke_menu(h.state_mut(), "event.select_split_notes", "Event > MIDI Operations > Select/Split Notes...");
    h.run_steps(3);
    assert!(h.query_by_label_contains("can't read").is_none(), "the form refuses over the hidden field's text");
    assert!(!h.get_by_role_and_label(Role::Button, "Delete").accesskit_node().is_disabled(), "Delete is off");
}

/// While the Select… popup is open the roll shows its preview as the selection: Delete deletes
/// neither the notes selected before it opened nor, with none selected, the clip.
#[test]
fn delete_waits_while_the_popup_previews() {
    for selected in [vec![0], vec![]] {
        let (mut h, clip) = harness();
        let before = notes(&mut h, clip);
        h.state_mut().midi.selected = selected.clone();
        h.get_by_role_and_label(Role::Button, "Select…").click();
        h.run_steps(3);
        assert!(h.query_by_label("Matching notes: 2 of 4.").is_some(), "{selected:?}: the popup is open");
        h.key_press(Key::Delete);
        h.run_steps(3);
        assert!(h.state().engine.session().find_clip(soundcraft_model::ClipId(clip)).is_some(), "{selected:?}: Delete cleared the clip");
        assert_eq!(notes(&mut h, clip), before, "{selected:?}: Delete deleted notes");
        assert_eq!(h.state().midi.selected, selected, "{selected:?}: the selection changed");
    }
}

/// When the editor's clip changes while Move Selected to New Track is being clicked, it moves nothing: the
/// selection belonged to the clip it showed before, and its indices would pick other notes in the
/// new one.
#[test]
fn move_to_new_track_never_sends_one_clips_notes_with_another() {
    let (mut h, clip) = harness();
    let app = h.state_mut();
    let other = app.run("midi.new_clip", json!({"track": "Strings", "start": 96_000, "end": 192_000})).unwrap()["clip"].as_u64().unwrap();
    app.run("midi.note_add", json!({"clip": other, "pitch": 60, "start_ticks": 0, "length_ticks": 120, "velocity": 10})).unwrap();
    app.midi.selected = vec![0];
    h.run_steps(2);
    let tracks = h.state().engine.session().tracks.len();
    open_actions(&mut h);
    let pos = h.get_by_label("Move Selected to New Track").rect().center();
    let button = |pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
    h.event(egui::Event::PointerMoved(pos));
    h.event(button(true));
    h.step();
    // The clip changes before the release, between passes, as a queued command changes it.
    h.state_mut().run("edit.select", json!({"clips": [other]})).unwrap();
    h.event(button(false));
    h.run_steps(3);
    assert_eq!(h.state().midi.clip.map(|c| c.0), Some(other), "the editor shows the other clip");
    assert_eq!(notes(&mut h, other).len(), 1, "the other clip's note moved");
    assert_eq!(notes(&mut h, clip).len(), 4, "the first clip lost a note");
    assert_eq!(h.state().engine.session().tracks.len(), tracks, "a new track was made");
}

/// While the popup previews, the roll shows its notes in place of the selection: a drag on the roll
/// neither moves the notes nor replaces the selection with a band.
#[test]
fn a_roll_drag_waits_while_the_popup_previews() {
    let (mut h, clip) = harness();
    let before = notes(&mut h, clip);
    h.state_mut().midi.selected = vec![0];
    h.get_by_role_and_label(Role::Button, "Select…").click();
    h.run_steps(3);
    assert!(h.query_by_label("Matching notes: 2 of 4.").is_some(), "the popup is open");
    let roll = h.get_by(|n| n.role() == Role::Canvas && n.label().is_some_and(|l| l.starts_with("MIDI Editor: "))).rect();
    // Right of the popup, which covers the middle of the roll.
    let from = roll.right_center() - vec2(300.0, 0.0);
    assert!(from.x > h.get_by_label("Matching notes: 2 of 4.").rect().right() + 50.0, "the drag starts on the roll");
    drag(&mut h, from, from + vec2(200.0, 40.0));
    assert_eq!(h.state().midi.selected, vec![0], "the band replaced the selection");
    assert_eq!(notes(&mut h, clip), before, "the drag moved notes");
}

/// The velocity lane shows the preview as the selection too: a drag there, over a stem, changes
/// no velocity and leaves the hidden selection alone.
#[test]
fn a_velocity_drag_waits_while_the_popup_previews() {
    for open in [true, false] {
        let (mut h, clip) = harness();
        let before = notes(&mut h, clip);
        h.state_mut().midi.selected = vec![0];
        if open {
            h.get_by_role_and_label(Role::Button, "Select…").click();
        }
        h.run_steps(3);
        assert_eq!(h.query_by_label("Matching notes: 2 of 4.").is_some(), open);
        // The first notes start at the lane's left edge.
        let lane = h.get_by_role_and_label(Role::Canvas, "Velocity").rect();
        let (from, to) = (lane.left_bottom() + vec2(3.0, -6.0), lane.left_top() + vec2(3.0, 6.0));
        drag(&mut h, from, to);
        assert_eq!(notes(&mut h, clip) == before, open, "popup open {open}: the drag changed a velocity only without the popup");
        if open {
            assert_eq!(h.state().midi.selected, vec![0], "the drag changed the selection");
        }
    }
}

/// Only the piano roll shows which notes are selected. Select from the MIDI Operations window while
/// another view is up goes to the piano roll, so the Delete that follows takes the selected notes
/// and not, as Edit › Clear, the whole clip.
#[test]
fn select_from_another_view_shows_the_piano_roll_and_delete_takes_only_those_notes() {
    for view in ["step_grid", "fretboard"] {
        let (mut h, clip) = harness();
        h.state_mut().run("midi.editor_view", json!({"view": view})).unwrap();
        h.run_steps(3);
        assert!(h.query_by_role_and_label(Role::Button, "Select…").is_none(), "{view} has no selection to preview");
        soundcraft_ui_egui::menus::invoke_menu(h.state_mut(), "event.select_split_notes", "Event > MIDI Operations > Select/Split Notes...");
        h.run_steps(3);
        h.get_by_role_and_label(Role::Button, "Select").click();
        h.run_steps(3);
        assert_eq!(h.state_mut().run("midi.editor_view", json!({})).unwrap()["view"], "piano_roll", "from {view}");
        assert_eq!(h.state().midi.selected.len(), 2, "from {view}");
        h.key_press(Key::Delete);
        h.run_steps(3);
        assert!(h.state().engine.session().find_clip(soundcraft_model::ClipId(clip)).is_some(), "from {view}: Delete cleared the clip");
        let left = notes(&mut h, clip);
        assert_eq!(left.len(), 2, "from {view}: {left:?}");
        assert!(left.iter().all(|n| n["velocity"].as_u64() < Some(100)), "from {view}: only the loud notes went: {left:?}");
    }
}
