//! The MIDI Editor toolbar's menus: Actions runs operations on the edited clip, Grid sets the grid
//! the editor snaps to and names it, and the strength and swing beside Quantize go to the quantize
//! command. Each menu opens from the keyboard.
use egui::accesskit::{Live, Role};
use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::{Value, json};
use soundcraft_ui_egui::{Services, SoundApp};

/// A MIDI clip with one note at `start` ticks, selected and open in the MIDI Editor.
fn harness(start: i64) -> (Harness<'static, SoundApp>, Value) {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"name": "Menus", "kind": "midi"})).unwrap();
    let clip = app.run("midi.new_clip", json!({"track": "Menus", "start": 0, "end": 96_000})).unwrap()["clip"].clone();
    app.run("midi.note_add", json!({"clip": clip, "pitch": 60, "start_ticks": start, "length_ticks": 240, "velocity": 80})).unwrap();
    app.run("edit.select", json!({"clips": [clip]})).unwrap();
    app.run("view.grid", json!({"value": "1/4"})).unwrap();
    app.ui.show_midi_editor = true;
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(5);
    (h, clip)
}

fn press(h: &mut Harness<'_, SoundApp>, key: Key) {
    h.event(Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(1);
    h.event(Event::Key { key, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE });
    h.run_steps(2);
}

/// Focus the toolbar menu button named `name` and open it with the keyboard.
fn open(h: &mut Harness<'_, SoundApp>, name: &str) {
    h.get_by_role_and_label(Role::Button, name).focus();
    h.run_steps(2);
    press(h, Key::Space);
}

fn note(h: &mut Harness<'_, SoundApp>, clip: &Value) -> Value {
    h.state_mut().run("midi.notes", json!({"clip": clip})).unwrap()["notes"][0].clone()
}

#[test]
fn actions_change_the_edited_clip() {
    let (mut h, clip) = harness(480);
    open(&mut h, "Actions");
    h.get_by_label("Transpose up a semitone").click();
    h.run_steps(3);
    assert_eq!(note(&mut h, &clip)["pitch"], 61);
    let said = announced(&h);
    assert!(said.iter().any(|w| w.contains("Transpose up a semitone")), "the result is announced: {said:?}");
}

/// What the editor's live region says.
fn announced(h: &Harness<'_, SoundApp>) -> Vec<String> {
    h.query_all_by_role(Role::Label).filter(|n| n.accesskit_node().live() == Live::Polite).filter_map(|n| n.accesskit_node().label()).collect()
}

#[test]
fn an_action_that_removes_notes_drops_the_selection() {
    let (mut h, clip) = harness(0);
    // The note at 0 twice, then two later ones; the third note is selected. Once the duplicate is
    // gone, index 2 is the last note: a kept selection would point Delete at it.
    for start in [0, 1920, 3840] {
        h.state_mut().run("midi.note_add", json!({"clip": clip, "pitch": 60, "start_ticks": start, "length_ticks": 240})).unwrap();
    }
    h.state_mut().midi.selected = vec![2];
    h.run_steps(2);
    open(&mut h, "Actions");
    h.get_by_label("Remove Duplicate Notes").click();
    h.run_steps(3);
    let left = h.state_mut().run("midi.notes", json!({"clip": clip})).unwrap()["notes"].as_array().unwrap().len();
    assert_eq!(left, 3, "one duplicate removed");
    assert!(h.state().midi.selected.is_empty(), "the old indices would name other notes");
}

#[test]
fn a_velocity_change_keeps_the_selection() {
    let (mut h, clip) = harness(0);
    h.state_mut().run("midi.note_add", json!({"clip": clip, "pitch": 64, "start_ticks": 960, "length_ticks": 240, "velocity": 80})).unwrap();
    h.state_mut().midi.selected = vec![1];
    h.run_steps(2);
    open(&mut h, "Actions");
    h.get_by_role_and_label(Role::Button, "Vel +10").click();
    h.run_steps(3);
    let notes = h.state_mut().run("midi.notes", json!({"clip": clip})).unwrap()["notes"].clone();
    assert!(notes[1]["velocity"].as_i64().unwrap() > 80, "the velocity went up: {notes}");
    assert_eq!(h.state().midi.selected, vec![1], "no note moved, so the same note stays selected");
}

#[test]
fn the_grid_menu_names_and_sets_the_editor_grid() {
    let (mut h, _) = harness(480);
    open(&mut h, "Grid: 1/4");
    h.get_by_label("1/8 note").click();
    h.run_steps(3);
    // The menu's name follows, in the words of its items, so the value is heard without opening it.
    h.get_by_role_and_label(Role::Button, "Grid: 1/8");
    open(&mut h, "Grid: 1/8");
    h.get_by_label("Triplet").click();
    h.run_steps(3);
    h.get_by_role_and_label(Role::Button, "Grid: 1/8, triplet");
}

#[test]
fn quantize_uses_the_strength_typed_beside_it() {
    // Three quarters of a beat in, on a quarter-note grid: full strength would land on the beat.
    let quarter = soundcraft_time::TICKS_PER_QUARTER;
    let from = quarter * 3 / 4;
    let (mut h, clip) = harness(from);
    h.get_by_label("Strength").focus();
    h.run_steps(2);
    h.event(Event::Text("50".into()));
    h.run_steps(1);
    press(&mut h, Key::Enter);
    h.get_by_role_and_label(Role::Button, "Quantize").click();
    h.run_steps(3);
    let start = note(&mut h, &clip)["start"].as_i64().unwrap();
    assert!(from < start && start < quarter, "half strength moves the note part of the way: {start}");
}

/// A note with room for it shows its pitch name inside its rectangle (#2118); a short one shows none.
/// Actions › Show Note Names hides them from the keyboard, and says whether they are shown.
#[test]
fn notes_show_their_names_until_the_menu_hides_them() {
    let (mut h, clip) = harness(480);
    h.state_mut().run("midi.note_edit", json!({"clip": clip, "index": 0, "pitch": 61})).unwrap();
    h.state_mut().run("midi.note_add", json!({"clip": clip, "pitch": 63, "start_ticks": 960, "length_ticks": 10, "velocity": 80})).unwrap();
    h.run_steps(3);
    let painted = |h: &Harness<'_, SoundApp>, name: &str| {
        h.output()
            .shapes
            .iter()
            .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == name && s.clip_rect.contains(t.visual_bounding_rect().center())))
    };
    assert!(painted(&h, "C#3"), "the long note is named");
    assert!(!painted(&h, "D#3"), "a note narrower than its name is not");

    let box_state = |h: &Harness<'_, SoundApp>| h.get_by_role_and_label(Role::CheckBox, "Show Note Names").accesskit_node().toggled();
    // Edited while the names show, so Undo below goes back to a session that shows them.
    h.state_mut().run("midi.note_edit", json!({"clip": clip, "index": 0, "velocity": 50})).unwrap();
    let steps = h.state().engine.undo_history().len();
    open(&mut h, "Actions");
    assert_eq!(box_state(&h), Some(egui::accesskit::Toggled::True));
    assert!(painted(&h, "Show Note Names"), "the Actions menu paints the checkbox label");
    h.get_by_role_and_label(Role::CheckBox, "Show Note Names").focus();
    h.run_steps(2);
    press(&mut h, Key::Space);
    assert_eq!(h.state_mut().run("midi.editor_note_names", json!({"value": false})).unwrap()["value"], false);
    assert!(!painted(&h, "C#3"), "hidden");
    assert_eq!(h.state().engine.undo_history().len(), steps, "how the editor looks is no undo step");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(2);
    assert!(!painted(&h, "C#3"), "edit.undo leaves them hidden");
    h.state_mut().run("midi.editor_note_names", json!({})).unwrap();
    h.run_steps(2);
    assert!(painted(&h, "C#3"), "the command turns them back on");
    // The step to redo was saved with the names hidden; the newer choice stays.
    h.state_mut().run("edit.redo", json!({})).unwrap();
    h.run_steps(2);
    assert!(painted(&h, "C#3"), "edit.redo leaves them shown");
}

/// The fretboard always names its notes, so its Actions menu doesn't offer to hide them.
#[test]
fn the_fretboard_does_not_offer_to_hide_note_names() {
    let (mut h, _) = harness(480);
    for (view, offered) in [("fretboard", false), ("piano_roll", true)] {
        h.state_mut().run("midi.editor_view", json!({"view": view})).unwrap();
        h.run_steps(3);
        open(&mut h, "Actions");
        assert_eq!(h.query_by_role_and_label(Role::CheckBox, "Show Note Names").is_some(), offered, "{view}");
        press(&mut h, Key::Escape);
    }
}
