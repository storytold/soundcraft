//! The Step Sequencer view of the MIDI Editor (#2394): it edits a MIDI clip through `midi.step_set` and, from the velocity lane,
//! `midi.notes_velocity`, and works by keyboard.
use egui::accesskit::{Role, Toggled};
use egui::{Key, Modifiers, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::json;
use soundcraft_engine::cmd::MidiEditorView;
use soundcraft_ui_egui::{Services, SoundApp, menus};

const KICK: &str = "Bass Drum 1 (C1)";
const SNARE: &str = "Acoustic Snare (D1)";
const CLAP: &str = "Hand Clap (D#1)";
/// The app's minimum window width: the MIDI Editor is narrower than the grid there. Below it the dock lays the editor
/// over the track list, whose rows then take the clicks.
const NARROW: f32 = 960.0;

/// A MIDI clip selected, the MIDI Editor open on the Step Sequencer. At 120 bpm 96 000 samples are one bar (16 steps).
fn harness_with(length: i64, open: bool) -> Harness<'static, SoundApp> {
    harness_sized(length, open, 1600.0)
}

fn harness_sized(length: i64, open: bool, width: f32) -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    let r = app.engine.execute("track.new", &json!({"kind": "instrument", "name": "Drums", "instrument": "drum_synth"})).unwrap();
    let track = r["tracks"][0].as_u64().unwrap();
    let clip = app.engine.execute("midi.new_clip", &json!({"track": track, "start": 0, "length": length})).unwrap()["clip"].as_u64().unwrap();
    app.run("edit.select", json!({"clips": [clip]})).unwrap();
    if open {
        app.run("window.step_grid", json!({"value": true})).unwrap();
    }
    let mut h = Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(width, 1000.0)).build_ui_state(
        |ui, app: &mut SoundApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    h.run_steps(4);
    h
}

fn harness() -> Harness<'static, SoundApp> {
    harness_with(96_000, true)
}

fn focused_label(h: &Harness<'_, SoundApp>) -> Option<String> {
    h.query_all_by_role(Role::Cell).find(|n| n.is_focused()).and_then(|n| n.accesskit_node().label())
}

fn notes(h: &Harness<'_, SoundApp>) -> Vec<(u64, i64)> {
    let clip = soundcraft_ui_egui::midi_editor::target_clip(h.state()).unwrap();
    match h.state().engine.session().find_clip(clip).map(|(_, c)| &c.content) {
        Some(soundcraft_model::ClipContent::Midi { sequence }) => sequence.notes.iter().map(|n| (u64::from(n.pitch), n.start)).collect(),
        _ => Vec::new(),
    }
}

fn press(h: &mut Harness<'_, SoundApp>, key: Key) {
    h.key_press(key);
    h.run_steps(3);
}

fn view(h: &Harness<'_, SoundApp>) -> MidiEditorView {
    MidiEditorView::current(h.state().engine.session())
}

#[test]
fn the_event_menu_opens_the_midi_editor_on_the_step_sequencer_with_focus_in_the_grid() {
    let extra = menus::ui_aliases();
    assert_eq!(menus::command_for_path("Event > Step Sequencer", &extra).as_deref(), Some("window.step_grid"));
    let h = harness();
    assert!(h.state().ui.show_midi_editor);
    assert_eq!(view(&h), MidiEditorView::StepGrid);
    assert_eq!(focused_label(&h), Some(format!("{KICK}, step 1")), "focus starts on the first step of the first row");
}

#[test]
fn the_view_switch_goes_to_the_piano_roll_and_back_to_the_grid() {
    let mut h = harness();
    h.get_by_role_and_label(Role::RadioButton, "Piano roll").click();
    h.run_steps(3);
    assert_eq!(view(&h), MidiEditorView::PianoRoll);
    assert!(h.query_all_by_role(Role::Cell).next().is_none(), "the piano roll shows no step cells");
    h.get_by_role_and_label(Role::RadioButton, "Step Sequencer").click();
    h.run_steps(3);
    assert_eq!(view(&h), MidiEditorView::StepGrid);
    h.get_by_role_and_label(Role::Cell, &format!("{KICK}, step 3")).click();
    h.run_steps(3);
    assert_eq!(notes(&h), [(36, 480)], "a click in the grid sets the step");
}

#[test]
fn a_cell_reports_its_row_step_and_state() {
    let mut h = harness();
    let name = format!("{CLAP}, step 5");
    assert_eq!(h.get_by_role_and_label(Role::Cell, &name).accesskit_node().toggled(), Some(Toggled::False));
    h.get_by_role_and_label(Role::Cell, &name).click();
    h.run_steps(3);
    let cell = h.get_by_role_and_label(Role::Cell, &name);
    assert_eq!(cell.accesskit_node().toggled(), Some(Toggled::True));
    assert!(cell.accesskit_node().numeric_value().is_some_and(|v| v > 0.0), "an on step reports its velocity");
}

#[test]
fn arrow_keys_move_real_focus_and_cross_to_the_next_row() {
    let mut h = harness();
    press(&mut h, Key::ArrowRight);
    assert_eq!(focused_label(&h), Some(format!("{KICK}, step 2")));
    press(&mut h, Key::ArrowDown);
    assert_eq!(focused_label(&h), Some(format!("{SNARE}, step 2")), "the next row below the bass drum in the default kit");
    press(&mut h, Key::End);
    assert_eq!(focused_label(&h), Some(format!("{SNARE}, step 16")));
    press(&mut h, Key::Home);
    assert_eq!(focused_label(&h), Some(format!("{SNARE}, step 1")));
    press(&mut h, Key::ArrowUp);
    assert_eq!(focused_label(&h), Some(format!("{KICK}, step 1")));
    assert!(notes(&h).is_empty(), "moving never edits");
}

#[test]
fn enter_toggles_the_step_through_the_command() {
    let mut h = harness();
    press(&mut h, Key::ArrowRight);
    press(&mut h, Key::Enter);
    assert_eq!(notes(&h), [(36, 240)], "step 2 of a sixteenth grid starts a quarter of a quarter in");
    press(&mut h, Key::Enter);
    assert!(notes(&h).is_empty(), "the same key turns it off again");
    press(&mut h, Key::Enter);
    assert_eq!(notes(&h).len(), 1);
    assert!(h.state().engine.can_undo(), "the toggle is an undoable engine edit");
}

/// Play/Stop moved to another key (#2080) plays from the grid by that key, and Space with no command left does not.
#[test]
fn a_key_given_to_play_plays_from_a_focused_cell() {
    let mut h = harness();
    h.state_mut().run("ui.shortcut", json!({"command": "transport.toggle", "shortcut": "P"})).unwrap();
    press(&mut h, Key::ArrowRight);
    press(&mut h, Key::P);
    assert!(h.state().is_playing(), "P starts playback from the grid");
    assert_eq!(focused_label(&h), Some(format!("{KICK}, step 2")), "the cell keeps the focus");
    press(&mut h, Key::P);
    assert!(!h.state().is_playing(), "and stops it");
    // Play and Stop have Space by default too: without them it has no command left.
    for id in ["transport.play", "transport.stop"] {
        h.state_mut().run("ui.shortcut", json!({"command": id, "shortcut": null})).unwrap();
    }
    press(&mut h, Key::Space);
    assert!(!h.state().is_playing(), "Space was let go");
    assert_eq!(notes(&h).len(), 1, "with no command it presses the focused cell, as on any control");
}

/// An arrow key that is held can come in the same pass as the key given to Play. A cell has no text to edit, so that key
/// still plays. After Tab it may be meant for a field.
#[test]
fn a_key_given_to_play_plays_right_after_an_arrow_key() {
    for (first, plays) in [(Key::ArrowRight, true), (Key::Tab, false)] {
        let mut h = harness();
        h.state_mut().run("ui.shortcut", json!({"command": "transport.toggle", "shortcut": "P"})).unwrap();
        for key in [first, Key::P] {
            h.input_mut().events.push(egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE });
        }
        h.run_steps(2);
        assert_eq!(h.state().is_playing(), plays, "{first:?}, then P");
        if plays {
            assert_eq!(focused_label(&h), Some(format!("{KICK}, step 2")), "the arrow key moved on");
        }
    }
}

/// While a pattern is programmed Space stays Play/Stop, as everywhere else in the session: it never edits a step.
#[test]
fn space_on_a_focused_cell_plays_and_stops_and_leaves_the_step_alone() {
    let mut h = harness();
    press(&mut h, Key::ArrowRight);
    press(&mut h, Key::Space);
    assert!(h.state().is_playing(), "Space starts playback from the grid");
    assert!(notes(&h).is_empty(), "and does not toggle the step");
    assert_eq!(focused_label(&h), Some(format!("{KICK}, step 2")), "the cell keeps the focus");
    press(&mut h, Key::Space);
    assert!(!h.state().is_playing(), "Space stops it again");
    assert!(notes(&h).is_empty());
    press(&mut h, Key::Enter);
    assert_eq!(notes(&h), [(36, 240)], "Enter still toggles the focused step");
}

#[test]
fn undo_and_redo_work_from_a_focused_cell() {
    let mut h = harness();
    press(&mut h, Key::Enter);
    assert_eq!(notes(&h).len(), 1);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(2);
    assert!(notes(&h).is_empty(), "Undo takes the step back");
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z);
    h.run_steps(2);
    assert_eq!(notes(&h).len(), 1, "Redo brings it again");
    assert!(focused_label(&h).is_some(), "the cell keeps the focus");
}

/// Undo moved to another key (#2080) works from the grid by that key, and its default keys no longer undo there.
#[test]
fn a_key_given_to_undo_works_from_a_focused_cell() {
    let mut h = harness();
    h.state_mut().run("ui.shortcut", json!({"command": "edit.undo", "shortcut": "Cmd+Alt+Shift+U"})).unwrap();
    press(&mut h, Key::Enter);
    assert_eq!(notes(&h).len(), 1);
    h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
    h.run_steps(2);
    assert_eq!(notes(&h).len(), 1, "the default keys were let go");
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::ALT | Modifiers::SHIFT, Key::U);
    h.run_steps(2);
    assert!(notes(&h).is_empty(), "the new keys take the step back");
    assert!(focused_label(&h).is_some(), "the cell keeps the focus");
}

/// With Shift held the system reports the character, `?` for the key a shortcut names `/`. Undo and Play given such keys
/// work from the grid like any others.
#[test]
fn keys_reported_by_their_shifted_character_work_from_a_focused_cell() {
    let slash = |h: &mut Harness<'_, SoundApp>| {
        for pressed in [true, false] {
            h.event(egui::Event::Key { key: Key::Questionmark, physical_key: Some(Key::Slash), pressed, repeat: false, modifiers: Modifiers::SHIFT });
        }
        h.run_steps(2);
    };
    let mut h = harness();
    press(&mut h, Key::Enter);
    assert_eq!(notes(&h).len(), 1);
    h.state_mut().run("ui.shortcut", json!({"command": "edit.undo", "shortcut": "Shift+/"})).unwrap();
    slash(&mut h);
    assert!(notes(&h).is_empty(), "Shift+/ takes the step back");
    h.state_mut().run("ui.shortcut", json!({"command": "transport.play", "shortcut": "Shift+/"})).unwrap();
    slash(&mut h);
    assert!(h.state().is_playing(), "and plays, once that has it");
}

/// Space given to a command that doesn't run from the grid is the cell's again: it sets the step, as on any focused
/// control, and is not lost.
#[test]
fn space_given_to_another_command_sets_the_focused_step() {
    let mut h = harness();
    h.state_mut().run("ui.shortcut", json!({"command": "window.shortcuts", "shortcut": "Space"})).unwrap();
    press(&mut h, Key::Space);
    assert_eq!(notes(&h).len(), 1);
    assert!(!h.state().ui.show_shortcuts && !h.state().is_playing());
}

/// Save works from a focused cell as Undo does (#2975).
#[test]
fn save_works_from_a_focused_cell() {
    let mut h = harness();
    h.query_all_by_role(Role::Cell).next().unwrap().focus();
    h.run_steps(2);
    assert!(focused_label(&h).is_some(), "a cell has the focus");
    h.key_press_modifiers(Modifiers::COMMAND, Key::S);
    h.run_steps(2);
    assert!(h.state().dialogs.open.is_some(), "Save asks where");
}

/// The frame right after a click on another cell already gives Space to Play/Stop: it never toggles the clicked cell back.
#[test]
fn space_in_the_frame_after_a_click_on_another_cell_plays() {
    let mut h = harness();
    h.get_by_role_and_label(Role::Cell, &format!("{SNARE}, step 3")).click();
    h.run_steps(1);
    assert_eq!(notes(&h), [(38, 480)], "the click sets the step");
    h.key_press(Key::Space);
    h.run_steps(1);
    assert!(h.state().is_playing(), "Space starts playback");
    assert_eq!(notes(&h), [(38, 480)], "and leaves the clicked step on");
}

#[test]
fn plus_and_minus_change_only_the_velocity_of_an_on_step() {
    let mut h = harness();
    press(&mut h, Key::Enter);
    let velocity =
        |h: &Harness<'_, SoundApp>| h.get_by_role_and_label(Role::Cell, &format!("{KICK}, step 1")).accesskit_node().numeric_value().unwrap();
    let v0 = velocity(&h);
    press(&mut h, Key::Minus);
    assert!(velocity(&h) < v0, "minus lowers the velocity");
    press(&mut h, Key::Equals);
    assert_eq!(velocity(&h), v0, "plus raises it back");
    assert_eq!(notes(&h).len(), 1);
}

#[test]
fn the_next_steps_button_moves_the_cursor_so_tab_reaches_a_cell_on_the_new_page() {
    let mut h = harness_with(288_000, true);
    h.get_by_role_and_label(Role::Button, "Next steps").focus();
    h.run_steps(2);
    press(&mut h, Key::Space);
    assert!(h.query_by_label("Steps 17–32 of 48").is_some(), "the page changed");
    press(&mut h, Key::Tab);
    assert_eq!(focused_label(&h), Some(format!("{KICK}, step 17")), "Tab from the button lands on the same column of the new page");
}

#[test]
fn a_button_that_turns_off_hands_its_focus_to_the_cell() {
    let mut h = harness_with(192_000, true);
    h.get_by_role_and_label(Role::Button, "Next steps").focus();
    h.run_steps(2);
    press(&mut h, Key::Space);
    assert_eq!(focused_label(&h), Some(format!("{KICK}, step 17")), "the last page disables Next steps; focus moves into the grid");
}

#[test]
fn a_row_that_vanishes_on_another_page_leaves_a_cell_to_focus() {
    let mut h = harness_with(288_000, true);
    h.get_by_role_and_label(Role::Button, "Next steps").focus();
    h.run_steps(2);
    press(&mut h, Key::Space);
    assert!(h.query_by_label("Steps 17–32 of 48").is_some());
    // High Tom (D2) is not in the default kit: clicking its step turns it on and then off again, and its row goes.
    let clip = soundcraft_ui_egui::midi_editor::target_clip(h.state()).unwrap();
    h.state_mut().engine.execute("midi.step_set", &json!({"clip": clip.0, "pitch": 50, "step": 19, "on": true})).unwrap();
    h.run_steps(3);
    fn cell<'a>(h: &'a Harness<'_, SoundApp>) -> Option<egui_kittest::Node<'a>> {
        h.query_all_by_role(Role::Cell).find(|n| n.accesskit_node().label().is_some_and(|l| l.ends_with("(D2), step 20")))
    }
    assert!(cell(&h).is_some(), "the extra row is shown");
    // In the docked editor the ninth row may sit below the visible rows: reach it by keyboard, which scrolls it in.
    h.get_by_role_and_label(Role::Cell, &format!("{KICK}, step 17")).focus();
    h.run_steps(2);
    for _ in 0..8 {
        press(&mut h, Key::ArrowDown);
    }
    for _ in 0..3 {
        press(&mut h, Key::ArrowRight);
    }
    assert!(focused_label(&h).is_some_and(|l| l.ends_with("(D2), step 20")), "the cursor is on the extra row");
    press(&mut h, Key::Enter);
    h.run_steps(2);
    assert!(cell(&h).is_none(), "the row is gone with its last note");
    assert!(focused_label(&h).is_some(), "a cell keeps the keyboard focus");
    assert!(h.query_by_label("Steps 17–32 of 48").is_some(), "the page stays");
}

#[test]
fn switching_to_a_shorter_clip_leaves_a_cell_to_focus() {
    let mut h = harness_with(288_000, true);
    h.get_by_role_and_label(Role::Button, "Next steps").focus();
    h.run_steps(2);
    press(&mut h, Key::Space);
    press(&mut h, Key::Space);
    assert_eq!(focused_label(&h), Some(format!("{KICK}, step 33")), "the last page hands focus to the cell");
    let clip = soundcraft_ui_egui::midi_editor::target_clip(h.state()).unwrap();
    h.state_mut().engine.execute("edit.trim_clip", &json!({"clip": clip.0, "end": 192_000})).unwrap();
    h.run_steps(4);
    assert!(h.query_by_label("Steps 17–32 of 32").is_some(), "the page follows the clip");
    assert_eq!(focused_label(&h), Some(format!("{KICK}, step 32")), "the cursor moves to the last step");
}

/// Switching the view by command leaves the keyboard focus where it was; only the Event menu moves it into the grid.
#[test]
fn the_view_command_alone_does_not_take_the_focus() {
    let mut h = harness_with(192_000, false);
    h.state_mut().ui.show_midi_editor = true;
    h.state_mut().run("midi.editor_view", json!({"view": "step_grid"})).unwrap();
    h.run_steps(4);
    assert!(h.query_all_by_role(Role::Cell).next().is_some(), "the grid is shown");
    assert_eq!(focused_label(&h), None);
}

/// With no MIDI clip the step view shows the editor's own empty state, not an empty grid, and keeps its view.
#[test]
fn with_no_clip_the_step_view_shows_no_grid_and_keeps_the_view() {
    let mut h = harness();
    h.state_mut().run("edit.select", json!({"clips": [], "tracks": []})).unwrap();
    h.run_steps(3);
    assert!(h.query_all_by_role(Role::Cell).next().is_none());
    assert!(h.query_by_label("Next steps").is_none(), "no page buttons without a clip");
    assert_eq!(view(&h), MidiEditorView::StepGrid);
}

/// Opened with no MIDI clip, the step view does not keep the focus request for later: selecting a clip leaves the focus alone.
#[test]
fn opened_without_a_clip_the_grid_takes_no_focus_when_a_clip_is_selected_later() {
    let mut h = harness_sized(96_000, false, 1600.0);
    let clip = soundcraft_ui_egui::midi_editor::target_clip(h.state()).unwrap();
    h.state_mut().run("edit.select", json!({"clips": [], "tracks": []})).unwrap();
    h.state_mut().run("window.step_grid", json!({"value": true})).unwrap();
    h.run_steps(3);
    assert!(h.query_all_by_role(Role::Cell).next().is_none(), "the editor shows its empty state");
    h.state_mut().run("edit.select", json!({"clips": [clip.0]})).unwrap();
    h.run_steps(3);
    assert!(h.query_all_by_role(Role::Cell).next().is_some(), "the grid is shown");
    assert_eq!(focused_label(&h), None);
}

/// A step edit that moves notes leaves the piano roll's selection on the same note, so a later Delete removes that one.
#[test]
fn a_step_edit_keeps_the_piano_roll_selection_on_its_note() {
    let mut h = harness();
    let clip = soundcraft_ui_egui::midi_editor::target_clip(h.state()).unwrap();
    for step in [0, 4] {
        h.state_mut().run("midi.step_set", json!({"clip": clip.0, "pitch": 36, "step": step, "on": true})).unwrap();
    }
    let later = notes(&h)[1];
    h.state_mut().midi.clip = Some(clip);
    h.state_mut().midi.selected = vec![1];
    h.get_by_role_and_label(Role::Cell, &format!("{KICK}, step 1")).click();
    h.run_steps(3);
    assert_eq!(notes(&h), [later], "the step edit removed the first note");
    assert_eq!(h.state().midi.selected, [0], "the selection follows its note to the new index");
}

/// The same holds for a step edit that comes from outside the grid, such as an agent's `midi.step_set`.
#[test]
fn a_step_edit_from_a_command_keeps_the_piano_roll_selection_on_its_note() {
    let mut h = harness();
    let clip = soundcraft_ui_egui::midi_editor::target_clip(h.state()).unwrap();
    h.state_mut().run("midi.step_set", json!({"clip": clip.0, "pitch": 36, "step": 4, "on": true})).unwrap();
    h.state_mut().midi.clip = Some(clip);
    h.state_mut().midi.selected = vec![0];
    h.state_mut().run("midi.step_set", json!({"clip": clip.0, "pitch": 36, "step": 0, "on": true})).unwrap();
    assert_eq!(notes(&h), [(36, 0), (36, 960)], "the new note comes first");
    assert_eq!(h.state().midi.selected, [1], "the selection follows its note to the new index");
}

#[test]
fn many_rows_scroll_and_the_focused_row_stays_in_view() {
    let mut h = harness();
    let clip = soundcraft_ui_egui::midi_editor::target_clip(h.state()).unwrap();
    for pitch in 50..80 {
        h.state_mut().engine.execute("midi.step_set", &json!({"clip": clip.0, "pitch": pitch, "step": 0, "on": true})).unwrap();
    }
    h.run_steps(3);
    let top = h.get_by_role_and_label(Role::Cell, &format!("{KICK}, step 1")).rect().min.y;
    for _ in 0..40 {
        press(&mut h, Key::ArrowDown);
    }
    let focused = h.query_all_by_role(Role::Cell).find(|n| n.is_focused()).expect("a cell has focus").rect();
    assert!(focused.min.y < top + 10.0 * 29.0, "the grid scrolled the focused row up to {} (first row was at {top})", focused.min.y);
}

/// Steps 1, 5 and 9 of the bass drum row on, at velocity 100.
fn lane_harness() -> Harness<'static, SoundApp> {
    let mut h = harness();
    let clip = soundcraft_ui_egui::midi_editor::target_clip(h.state()).unwrap();
    for step in [0, 4, 8] {
        h.state_mut().engine.execute("midi.step_set", &json!({"clip": clip.0, "pitch": 36, "step": step, "on": true})).unwrap();
    }
    h.run_steps(3);
    h
}

fn bar_rect(h: &Harness<'_, SoundApp>, step: u32) -> egui::Rect {
    h.get_by_role_and_label(Role::Meter, &format!("{KICK}, step {step} velocity")).rect()
}

fn bar_value(h: &Harness<'_, SoundApp>, step: u32) -> Option<f64> {
    h.get_by_role_and_label(Role::Meter, &format!("{KICK}, step {step} velocity")).accesskit_node().numeric_value()
}

fn velocities(h: &Harness<'_, SoundApp>) -> Vec<(i64, u8)> {
    let clip = soundcraft_ui_egui::midi_editor::target_clip(h.state()).unwrap();
    match h.state().engine.session().find_clip(clip).map(|(_, c)| &c.content) {
        Some(soundcraft_model::ClipContent::Midi { sequence }) => sequence.notes.iter().map(|n| (n.start, n.velocity)).collect(),
        _ => Vec::new(),
    }
}

/// One frame with the pointer at `pos`, optionally pressing or releasing the primary button.
fn pointer(h: &mut Harness<'_, SoundApp>, pos: egui::Pos2, pressed: Option<bool>) {
    h.input_mut().events.push(egui::Event::PointerMoved(pos));
    if let Some(pressed) = pressed {
        h.input_mut().events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
    }
    h.run_steps(2);
}

/// The pointer at the height that is `fraction` of the lane, over the column of the bar of `step`.
fn lane_point(h: &Harness<'_, SoundApp>, step: u32, fraction: f32) -> egui::Pos2 {
    let r = bar_rect(h, step);
    egui::pos2(r.center().x, r.max.y - r.height() * fraction)
}

#[test]
fn the_lane_shows_one_bar_per_on_step_of_the_cursor_row() {
    let h = lane_harness();
    assert_eq!(h.query_all_by_role(Role::Meter).count(), 3, "off steps have no bar");
    assert_eq!(bar_value(&h, 5), Some(100.0));
}

#[test]
fn pressing_in_the_lane_sets_the_velocity_of_that_step_only() {
    let mut h = lane_harness();
    let p = lane_point(&h, 5, 0.5);
    pointer(&mut h, p, Some(true));
    pointer(&mut h, p, Some(false));
    let v = bar_value(&h, 5).unwrap();
    assert!((127.0 / 3.0..127.0 * 2.0 / 3.0).contains(&v), "half the lane height is a middle velocity, got {v}");
    assert_eq!(velocities(&h).iter().filter(|(_, v)| *v == 100).count(), 2, "the other steps keep 100");
    assert_eq!(velocities(&h).len(), 3);
}

/// `pointer` over the bar of `step` at `fraction` of the lane height.
fn pointer_at(h: &mut Harness<'_, SoundApp>, step: u32, fraction: f32, pressed: Option<bool>) {
    let p = lane_point(h, step, fraction);
    pointer(h, p, pressed);
}

fn undo(h: &mut Harness<'_, SoundApp>) {
    h.state_mut().engine.execute("edit.undo", &json!({})).unwrap();
}

#[test]
fn a_jump_across_columns_fills_the_on_steps_in_between_as_one_undo_step() {
    let mut h = lane_harness();
    pointer_at(&mut h, 1, 0.8, Some(true));
    // One frame from step 1 straight to step 9: step 5 lies in between and is never under the pointer.
    pointer_at(&mut h, 9, 0.2, None);
    pointer_at(&mut h, 9, 0.2, Some(false));
    let notes = velocities(&h);
    assert_eq!(notes.len(), 3, "off steps stayed off");
    assert!(notes.iter().all(|(_, v)| *v != 100), "every on step the pointer crossed changed: {notes:?}");
    assert!(notes[0].1 > notes[1].1 && notes[1].1 > notes[2].1, "the skipped step lies between the ends: {notes:?}");
    // One undo step puts all three back; the next one undoes the setup, which proves the drag was a single step.
    undo(&mut h);
    assert_eq!(velocities(&h).iter().map(|(_, v)| *v).collect::<Vec<_>>(), [100, 100, 100]);
    undo(&mut h);
    assert_eq!(velocities(&h).len(), 2, "the next undo is the last step that was switched on");
}

#[test]
fn drawing_across_sixteen_on_steps_is_one_undo_step() {
    let mut h = harness();
    let clip = soundcraft_ui_egui::midi_editor::target_clip(h.state()).unwrap();
    for step in 0..16 {
        h.state_mut().engine.execute("midi.step_set", &json!({"clip": clip.0, "pitch": 36, "step": step, "on": true})).unwrap();
    }
    h.run_steps(3);
    pointer_at(&mut h, 1, 0.3, Some(true));
    for step in 2..=16 {
        pointer_at(&mut h, step, 0.3, None);
    }
    pointer_at(&mut h, 16, 0.3, Some(false));
    let changed = velocities(&h).iter().filter(|(_, v)| *v != 100).count();
    assert_eq!(changed, 16, "all sixteen changed: {:?}", velocities(&h));
    undo(&mut h);
    assert!(velocities(&h).iter().all(|(_, v)| *v == 100), "one undo restores all sixteen");
    assert_eq!(velocities(&h).len(), 16);
}

#[test]
fn the_lane_follows_the_page_and_edits_a_step_beyond_the_first_sixteen() {
    let mut h = harness_with(288_000, true);
    let clip = soundcraft_ui_egui::midi_editor::target_clip(h.state()).unwrap();
    h.state_mut().engine.execute("midi.step_set", &json!({"clip": clip.0, "pitch": 36, "step": 19, "on": true})).unwrap();
    h.run_steps(3);
    assert_eq!(h.query_all_by_role(Role::Meter).count(), 0, "page 1 has no bar for a step on page 2");
    h.get_by_role_and_label(Role::Button, "Next steps").click();
    h.run_steps(3);
    let p = lane_point(&h, 20, 0.5);
    pointer(&mut h, p, Some(true));
    pointer(&mut h, p, Some(false));
    let v = bar_value(&h, 20).unwrap();
    assert!((127.0 / 3.0..127.0 * 2.0 / 3.0).contains(&v), "a middle velocity, got {v}");
    assert_eq!(velocities(&h).len(), 1);
}

#[test]
fn two_separate_presses_are_two_undo_steps() {
    let mut h = lane_harness();
    for step in [1, 5] {
        let p = lane_point(&h, step, 0.5);
        pointer(&mut h, p, Some(true));
        pointer(&mut h, p, Some(false));
    }
    let changed = |h: &Harness<'_, SoundApp>| velocities(h).iter().filter(|(_, v)| *v != 100).count();
    assert_eq!(changed(&h), 2);
    undo(&mut h);
    assert_eq!(changed(&h), 1, "one undo takes back the second press only");
}

#[test]
fn a_second_press_right_after_the_first_is_its_own_undo_step() {
    let mut h = lane_harness();
    for step in [1, 5] {
        let pos = lane_point(&h, step, 0.5);
        for pressed in [true, false] {
            let modifiers = Modifiers::NONE;
            h.input_mut().events.push(egui::Event::PointerMoved(pos));
            h.input_mut().events.push(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers });
            h.step();
        }
    }
    h.run_steps(2);
    let changed = |h: &Harness<'_, SoundApp>| velocities(h).iter().filter(|(_, v)| *v != 100).count();
    assert_eq!(changed(&h), 2);
    undo(&mut h);
    assert_eq!(changed(&h), 1);
}

#[test]
fn a_velocity_drag_keeps_the_piano_roll_selection_on_its_note() {
    let mut h = lane_harness();
    let clip = soundcraft_ui_egui::midi_editor::target_clip(h.state()).unwrap();
    // Two notes at the same place: the lane changes the louder one, and below the other's velocity it keeps its place.
    let p = json!({"clip": clip.0, "pitch": 36, "start_ticks": 0, "length_ticks": 240, "velocity": 110});
    h.state_mut().engine.execute("midi.note_add", &p).unwrap();
    h.state_mut().midi.clip = Some(clip);
    let of = |h: &Harness<'_, SoundApp>, i: usize| velocities(h)[i].1;
    let other = (0..2).find(|i| of(&h, *i) == 100).unwrap();
    h.state_mut().midi.selected = vec![other];
    h.run_steps(2);
    // Up, down past the other note's velocity and up again, all in one drag on the step.
    pointer_at(&mut h, 1, 1.0, Some(true));
    pointer_at(&mut h, 1, 0.3, None);
    // Level with the other note, where the two differ in nothing.
    pointer_at(&mut h, 1, 100.0 / 127.0, None);
    pointer_at(&mut h, 1, 1.0, None);
    pointer_at(&mut h, 1, 1.0, Some(false));
    let selected = h.state().midi.selected.clone();
    assert_eq!(selected.len(), 1, "{selected:?} of {:?}", velocities(&h));
    assert_eq!(of(&h, selected[0]), 100, "the other note keeps its velocity: {:?}", velocities(&h));
    assert!(velocities(&h).iter().any(|(start, v)| *start == 0 && *v > 110), "the louder one followed the pointer: {:?}", velocities(&h));
}

#[test]
fn two_downward_drags_past_the_other_note_stay_on_one_note() {
    let mut h = lane_harness();
    let clip = soundcraft_ui_egui::midi_editor::target_clip(h.state()).unwrap();
    let p = json!({"clip": clip.0, "pitch": 36, "start_ticks": 0, "length_ticks": 240, "velocity": 110});
    h.state_mut().engine.execute("midi.note_add", &p).unwrap();
    h.run_steps(2);
    // The first drag takes the louder note (110) below the other (100); the second goes lower still.
    let mut after_first = None;
    for fraction in [0.6, 0.4] {
        pointer_at(&mut h, 1, fraction, Some(true));
        pointer_at(&mut h, 1, fraction, Some(false));
        after_first.get_or_insert_with(|| velocities(&h).iter().filter(|(start, _)| *start == 0).map(|(_, v)| *v).min().unwrap());
    }
    let at_start: Vec<u8> = velocities(&h).iter().filter(|(start, _)| *start == 0).map(|(_, v)| *v).collect();
    let after_first = after_first.unwrap();
    assert!(after_first < 100, "the first drag took the louder note below the other: {after_first}");
    assert!(at_start.iter().copied().min().unwrap() < after_first, "the second drag lowered the same note further: {:?}", velocities(&h));
    assert_eq!(at_start.len(), 2, "{:?}", velocities(&h));
    assert!(at_start.contains(&100), "the quieter note was never touched: {:?}", velocities(&h));
    assert!(at_start.iter().any(|v| *v < 100), "the louder one followed both drags: {:?}", velocities(&h));
    assert_eq!(bar_value(&h, 1).map(|v| v < 100.0), Some(true), "the bar shows the note the drags changed");
}

/// An edit from outside that moves the note a held drag wrote leaves the step's other notes alone.
#[test]
fn a_held_drag_does_not_change_another_note_once_its_own_has_moved() {
    let mut h = lane_harness();
    let clip = soundcraft_ui_egui::midi_editor::target_clip(h.state()).unwrap();
    for velocity in [110, 120] {
        let p = json!({"clip": clip.0, "pitch": 36, "start_ticks": 0, "length_ticks": 240, "velocity": velocity});
        h.state_mut().engine.execute("midi.note_add", &p).unwrap();
    }
    h.run_steps(2);
    // The drag writes the step's loudest note (120), which stays behind the other two.
    pointer_at(&mut h, 1, 1.0, Some(true));
    assert_eq!(velocities(&h)[..3], [(0, 100), (0, 110), (0, 127)], "{:?}", velocities(&h));
    // Another edit removes the first note, so the drag's index points elsewhere.
    h.state_mut().engine.execute("midi.note_delete", &json!({"clip": clip.0, "indices": [0]})).unwrap();
    pointer_at(&mut h, 1, 0.3, None);
    assert_eq!(velocities(&h)[..2], [(0, 110), (0, 127)], "the held drag left the other notes alone: {:?}", velocities(&h));
    pointer_at(&mut h, 1, 0.3, Some(false));
}

/// An edit from outside that changes which note belongs to a column ends a held drag: it writes nothing more.
#[test]
fn a_held_drag_ends_when_the_clip_moves_and_other_notes_fall_in_its_columns() {
    let mut h = lane_harness();
    let clip = soundcraft_ui_egui::midi_editor::target_clip(h.state()).unwrap();
    // Off the grid: the first lies in step 5 and the second in step 6, until the clip starts a little late.
    for start in [1000, 1320] {
        h.state_mut().engine.execute("midi.note_add", &json!({"clip": clip.0, "pitch": 36, "start_ticks": start, "length_ticks": 120})).unwrap();
    }
    h.run_steps(2);
    pointer_at(&mut h, 6, 0.3, Some(true));
    // The clip now starts 110 ticks late, so step 1 starts before it and each step starts 110 ticks later than the note
    // it held: the second note is in step 7, the first in step 6.
    let e = &mut h.state_mut().engine;
    let at = e.session().tempo.tick_to_samples(110, e.session().sample_rate);
    e.session_mut().find_clip_mut(clip).unwrap().start = at;
    h.run_steps(3);
    let before = velocities(&h);
    pointer_at(&mut h, 6, 0.9, None);
    pointer_at(&mut h, 6, 0.9, Some(false));
    assert_eq!(velocities(&h), before, "the drag left the notes of the new columns alone");
}

/// Pointer events that all arrive in one frame.
fn one_frame(h: &mut Harness<'_, SoundApp>, button: egui::PointerButton, events: &[(egui::Pos2, Option<bool>)]) {
    for &(pos, pressed) in events {
        h.input_mut().events.push(egui::Event::PointerMoved(pos));
        if let Some(pressed) = pressed {
            h.input_mut().events.push(egui::Event::PointerButton { pos, button, pressed, modifiers: Modifiers::NONE });
        }
    }
    h.step();
}

#[test]
fn the_last_movement_before_the_release_counts() {
    let mut h = lane_harness();
    let (low, high) = (lane_point(&h, 1, 0.2), lane_point(&h, 1, 0.8));
    pointer(&mut h, low, Some(true));
    one_frame(&mut h, egui::PointerButton::Primary, &[(high, Some(false))]);
    h.run_steps(2);
    let v = bar_value(&h, 1).unwrap();
    assert!(v > 127.0 * 2.0 / 3.0, "the release height, got {v}");
}

#[test]
fn the_secondary_and_middle_buttons_leave_the_lane_alone() {
    let mut h = lane_harness();
    for button in [egui::PointerButton::Secondary, egui::PointerButton::Middle] {
        let (from, to) = (lane_point(&h, 1, 0.5), lane_point(&h, 9, 0.2));
        one_frame(&mut h, button, &[(from, Some(true))]);
        h.run_steps(2);
        one_frame(&mut h, button, &[(to, None)]);
        h.run_steps(2);
        one_frame(&mut h, button, &[(to, Some(false))]);
        h.run_steps(2);
        assert!(velocities(&h).iter().all(|(_, v)| *v == 100), "{button:?}: {:?}", velocities(&h));
    }
}

#[test]
fn tab_from_the_grid_does_not_stop_on_the_lane() {
    let mut h = lane_harness();
    press(&mut h, Key::Tab);
    assert_eq!(focused_label(&h), None, "Tab left the grid");
    let label = format!("Velocity, {KICK}");
    assert!(!h.get_by_role_and_label(Role::Group, &label).is_focused());
}

#[test]
fn a_primary_press_elsewhere_with_another_button_held_on_the_lane_sets_nothing() {
    let mut h = lane_harness();
    let p = lane_point(&h, 1, 0.3);
    one_frame(&mut h, egui::PointerButton::Secondary, &[(p, Some(true))]);
    // Above the lane, in the grid's name column: nothing there takes the press.
    let away = egui::pos2(p.x - 60.0, p.y - 60.0);
    pointer(&mut h, away, Some(true));
    pointer(&mut h, away, Some(false));
    assert!(velocities(&h).iter().all(|(_, v)| *v == 100), "{:?}", velocities(&h));
}

#[test]
fn a_drag_that_left_its_row_stays_ended_back_on_it() {
    let mut h = lane_harness();
    pointer_at(&mut h, 1, 0.3, Some(true));
    let after = velocities(&h);
    let far = lane_point(&h, 9, 0.9);
    press(&mut h, Key::ArrowDown);
    assert_eq!(h.query_all_by_role(Role::Meter).count(), 0, "a row without notes");
    press(&mut h, Key::ArrowUp);
    assert_eq!(h.query_all_by_role(Role::Meter).count(), 3, "back on the row with the notes");
    pointer(&mut h, far, None);
    pointer(&mut h, far, Some(false));
    assert_eq!(velocities(&h), after);
}

#[test]
fn a_press_that_changes_nothing_adds_no_undo_step() {
    let mut h = lane_harness();
    // Pointer height of 100 on a lane where the full height is 127: the velocity stays 100.
    let p = lane_point(&h, 1, 100.0 / 127.0);
    pointer(&mut h, p, Some(true));
    pointer(&mut h, p, Some(false));
    // A press over an off step changes nothing either.
    let on = lane_point(&h, 1, 0.5);
    let off = egui::pos2(on.x + 29.0, on.y);
    pointer(&mut h, off, Some(true));
    pointer(&mut h, off, Some(false));
    assert_eq!(velocities(&h).iter().map(|(_, v)| *v).collect::<Vec<_>>(), [100, 100, 100]);
    h.state_mut().engine.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(velocities(&h).len(), 2, "the only undo step is still the last step switched on");
}

#[test]
fn in_a_narrow_editor_end_and_home_scroll_the_focused_step_into_view() {
    let mut h = harness_sized(96_000, true, NARROW);
    let focused_x = |h: &Harness<'_, SoundApp>| h.query_all_by_role(Role::Cell).find(|n| n.is_focused()).expect("a cell has focus").rect().x_range();
    let body = h.ctx.data(|d| d.get_temp::<egui::Rect>(egui::Id::unique("soundcraft-midi-body"))).expect("the MIDI Editor is drawn");
    let start = focused_x(&h);
    assert!(h.get_by_role_and_label(Role::Cell, &format!("{KICK}, step 16")).rect().max.x > body.max.x, "the grid is wider than the editor");
    press(&mut h, Key::End);
    h.run(); // until the inner area's row scroll settles too
    assert_eq!(focused_label(&h), Some(format!("{KICK}, step 16")));
    let x = focused_x(&h);
    assert!(x.max <= body.max.x, "step 16 scrolled into the editor (right edge {}), its right edge is at {}", body.max.x, x.max);
    press(&mut h, Key::Home);
    h.run();
    assert_eq!(focused_label(&h), Some(format!("{KICK}, step 1")));
    let x = focused_x(&h);
    assert!((x.min - start.min).abs() < 1.0, "step 1 and the row names scrolled all the way back: at {}, was {}", x.min, start.min);
}

#[test]
fn in_a_narrow_editor_a_click_on_a_visible_first_step_does_not_scroll() {
    let mut h = harness_sized(96_000, true, NARROW);
    let step_1 = format!("{KICK}, step 1");
    let start = h.get_by_role_and_label(Role::Cell, &step_1).rect().min.x;
    h.hover_at(h.get_by_role_and_label(Role::Cell, &step_1).rect().center());
    h.run_steps(2);
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(-100.0, 0.0),
        modifiers: egui::Modifiers::NONE,
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
    });
    h.run();
    let scrolled = h.get_by_role_and_label(Role::Cell, &step_1).rect().min.x;
    assert!(scrolled < start - 50.0, "the wheel scrolled the grid: step 1 at {scrolled}, was {start}");
    let was = h.get_by_role_and_label(Role::Cell, &step_1).accesskit_node().toggled();
    h.get_by_role_and_label(Role::Cell, &step_1).click();
    h.run();
    let cell = h.get_by_role_and_label(Role::Cell, &step_1);
    assert_ne!(cell.accesskit_node().toggled(), was, "the click reached the cell");
    assert!(cell.is_focused(), "and focused it");
    let after = cell.rect().min.x;
    assert!((after - scrolled).abs() < 1.0, "the clicked cell stays under the pointer: at {after}, was {scrolled}");
    press(&mut h, Key::Home);
    h.run();
    let home = h.get_by_role_and_label(Role::Cell, &step_1).rect().min.x;
    assert!((home - start).abs() < 1.0, "Home brings the row names back although step 1 is in view: at {home}, was {start}");
}

#[test]
fn the_playing_step_is_exposed_to_screen_readers() {
    let mut h = harness();
    let at = {
        let s = h.state().engine.session();
        s.tempo.tick_to_samples(3 * soundcraft_time::TICKS_PER_QUARTER / 4, s.sample_rate)
    };
    h.state_mut().engine.transport.playing = true;
    h.state_mut().engine.transport.position = at;
    h.run_steps(3);
    let described = |step: u32| h.get_by_role_and_label(Role::Cell, &format!("{KICK}, step {step}")).accesskit_node().description();
    assert_eq!(described(4).as_deref(), Some("Playing"));
    assert_eq!(described(3), None);
}

/// Starts the clip `ticks` after the first bar line, with a drum on in each of the first six steps.
fn harness_off_the_beat(ticks: i64) -> Harness<'static, SoundApp> {
    let mut h = harness();
    let clip = soundcraft_ui_egui::midi_editor::target_clip(h.state()).unwrap();
    let e = &mut h.state_mut().engine;
    let at = e.session().tempo.tick_to_samples(ticks, e.session().sample_rate);
    e.session_mut().find_clip_mut(clip).unwrap().start = at;
    for step in 0..6 {
        e.execute("midi.step_set", &json!({"clip": clip.0, "pitch": 36, "step": step, "on": true})).unwrap();
    }
    h.run_steps(3);
    h
}

fn cell(h: &Harness<'_, SoundApp>, step: u32) -> egui::Rect {
    h.get_by_role_and_label(Role::Cell, &format!("{KICK}, step {step}")).rect()
}

#[test]
fn the_beats_of_the_song_are_set_apart_in_a_clip_that_starts_between_them() {
    // The clip starts on the third sixteenth of a beat: the next beat is its third step.
    let h = harness_off_the_beat(soundcraft_time::TICKS_PER_QUARTER / 2);
    let gap = |step: u32| cell(&h, step + 1).min.x - cell(&h, step).max.x;
    assert!(gap(2) > gap(1) && gap(6) > gap(5) && gap(2) > gap(4), "the wider gaps are where the beats begin");
}

#[test]
fn a_first_step_that_starts_before_the_clip_says_so_and_the_lane_edits_its_note() {
    let h16 = soundcraft_time::TICKS_PER_QUARTER / 4;
    // A third of a step late, so the first step starts before the clip.
    let mut h = harness_off_the_beat(h16 / 3);
    let described =
        |h: &Harness<'_, SoundApp>, step: u32| h.get_by_role_and_label(Role::Cell, &format!("{KICK}, step {step}")).accesskit_node().description();
    assert!(described(&h, 1).is_some_and(|d| d.contains("before the clip")));
    assert_eq!(described(&h, 2), None);
    assert!(bar_rect(&h, 1).width() < bar_rect(&h, 2).width(), "its bar is only as wide as the part in the clip");
    // Left of the bar the step lies before the clip and the lane is empty: a press there changes nothing.
    let (first, before) = (bar_rect(&h, 1), velocities(&h));
    let empty = egui::pos2(first.min.x - 3.0, lane_point(&h, 1, 0.3).y);
    pointer(&mut h, empty, Some(true));
    pointer(&mut h, empty, Some(false));
    assert_eq!(velocities(&h), before, "a press on the empty part of the first column");
    for step in [1, 3] {
        let before = velocities(&h);
        pointer_at(&mut h, step, 0.3, Some(true));
        pointer_at(&mut h, step, 0.3, Some(false));
        let changed: Vec<usize> = velocities(&h).iter().zip(&before).enumerate().filter(|(_, (a, b))| a != b).map(|(i, _)| i).collect();
        assert_eq!(changed, [step as usize - 1], "the bar of step {step} changes that step's note");
    }
}

#[test]
fn the_playing_step_follows_the_beat_in_a_clip_that_starts_off_it() {
    let h16 = soundcraft_time::TICKS_PER_QUARTER / 4;
    let mut h = harness_off_the_beat(h16 / 3);
    for (tick, playing) in [(h16 / 2, 1), (h16 + 4, 2), (2 * h16 - 4, 2), (4 * h16 + 4, 5)] {
        let s = h.state().engine.session();
        let at = s.tempo.tick_to_samples(tick, s.sample_rate);
        h.state_mut().engine.transport.playing = true;
        h.state_mut().engine.transport.position = at;
        h.step();
        let marked: Vec<u32> = (1..7)
            .filter(|step| {
                let label = format!("{KICK}, step {step}");
                h.get_by_role_and_label(Role::Cell, &label).accesskit_node().description().is_some_and(|d| d.contains("Playing"))
            })
            .collect();
        assert_eq!(marked, [playing], "at tick {tick}");
    }
}

#[test]
fn the_last_step_stays_marked_until_the_clip_ends() {
    let h16 = soundcraft_time::TICKS_PER_QUARTER / 4;
    let mut h = harness_off_the_beat(h16 / 3);
    // The clip ends a third of a step after its last step does; a note there belongs to that step.
    let s = h.state().engine.session();
    let at = s.tempo.tick_to_samples(16 * h16 + h16 / 6, s.sample_rate);
    h.state_mut().engine.transport.playing = true;
    h.state_mut().engine.transport.position = at;
    h.step();
    let last = h.get_by_role_and_label(Role::Cell, &format!("{KICK}, step 16")).accesskit_node().description();
    assert!(last.is_some_and(|d| d.contains("Playing")));
}

/// A hit on each step made before the steps followed the beat: they lie one step apart from the clip's start.
#[test]
fn the_lane_and_a_click_change_the_hit_that_the_step_shows() {
    let h16 = soundcraft_time::TICKS_PER_QUARTER / 4;
    // A little more than half a step late, so the first step starts after the clip.
    for ticks in [h16 / 3, h16 * 5 / 8] {
        let mut h = harness();
        let clip = soundcraft_ui_egui::midi_editor::target_clip(h.state()).unwrap();
        let e = &mut h.state_mut().engine;
        let at = e.session().tempo.tick_to_samples(ticks, e.session().sample_rate);
        e.session_mut().find_clip_mut(clip).unwrap().start = at;
        for k in 0..16 {
            e.execute("midi.note_add", &json!({"clip": clip.0, "pitch": 36, "start_ticks": k * h16, "length_ticks": h16})).unwrap();
        }
        h.run_steps(3);
        for step in [1, 2, 16] {
            let before = velocities(&h);
            pointer_at(&mut h, step, 0.3, Some(true));
            pointer_at(&mut h, step, 0.3, Some(false));
            let changed: Vec<usize> = velocities(&h).iter().zip(&before).enumerate().filter(|(_, (a, b))| a != b).map(|(i, _)| i).collect();
            assert_eq!(changed, [step as usize - 1], "the bar of step {step}, clip {ticks} ticks late");
        }
        let count = notes(&h).len();
        h.get_by_role_and_label(Role::Cell, &format!("{KICK}, step 1")).click();
        h.run_steps(3);
        assert_eq!(notes(&h).len(), count - 1, "a click on step 1 takes out one hit, clip {ticks} ticks late");
    }
}

fn click_button(h: &mut Harness<'_, SoundApp>, name: &str) {
    h.get_by_role_and_label(Role::Button, name).click();
    h.run_steps(3);
}

#[test]
fn the_fill_menu_fills_the_row_of_the_cursor() {
    let mut h = harness();
    press(&mut h, Key::ArrowDown);
    assert_eq!(focused_label(&h), Some(format!("{SNARE}, step 1")));
    click_button(&mut h, "Fill");
    click_button(&mut h, "Every 4th step");
    assert_eq!(notes(&h), [(38, 0), (38, 960), (38, 1920), (38, 2880)]);
    click_button(&mut h, "Every 2nd step");
    assert_eq!(notes(&h).len(), 8, "the menu stays open for another try");
    undo(&mut h);
    assert_eq!(notes(&h).len(), 4, "each fill is its own undo step");
}

fn expanded(h: &Harness<'_, SoundApp>, button: &str) -> Option<bool> {
    let node = h.get_by_role_and_label(Role::Button, button).accesskit_node();
    assert!(node.has_popup().is_some(), "{button} says it opens a menu");
    node.data().is_expanded()
}

#[test]
fn the_step_menus_work_by_keyboard_and_escape_gives_it_back_to_the_button() {
    for (button, first, tabs, item) in
        [("Fill", (Role::Button, "Every step"), 3, "Every 4th step"), ("Randomize", (Role::CheckBox, "Steps"), 4, "Randomize every row")]
    {
        let mut h = harness();
        h.get_by_role_and_label(Role::Button, button).focus();
        h.run_steps(2);
        assert_eq!(expanded(&h, button), Some(false));
        press(&mut h, Key::Enter);
        assert_eq!(expanded(&h, button), Some(true));
        assert!(h.get_by_role_and_label(first.0, first.1).is_focused(), "{button}: the first item has the keyboard");
        for _ in 0..tabs {
            press(&mut h, Key::Tab);
        }
        assert!(h.get_by_role_and_label(Role::Button, item).is_focused(), "Tab reaches {item}");
        press(&mut h, Key::Enter);
        assert!(!notes(&h).is_empty(), "{item} ran");
        assert_eq!(expanded(&h, button), Some(true), "{button} stays open for another try");
        press(&mut h, Key::Escape);
        assert_eq!(expanded(&h, button), Some(false));
        assert!(h.get_by_role_and_label(Role::Button, button).is_focused(), "{button} has the keyboard again");
    }
}

#[test]
fn space_plays_after_a_step_menu_was_used_with_the_pointer() {
    for (button, item) in [("Fill", "Every 4th step"), ("Randomize", "Randomize every row")] {
        let mut h = harness();
        click_button(&mut h, button);
        click_button(&mut h, item);
        press(&mut h, Key::Escape);
        assert_eq!(expanded(&h, button), Some(false));
        press(&mut h, Key::Space);
        assert!(h.state().is_playing(), "Space plays after {button}");
        assert_eq!(expanded(&h, button), Some(false), "and does not open the menu again");
    }
}

#[test]
fn space_plays_after_a_number_in_a_step_menu_was_clicked() {
    for then in ["Spread evenly", "Enter", "nothing"] {
        let mut h = harness();
        click_button(&mut h, "Fill");
        h.get_by_role_and_label(Role::SpinButton, "Hits in 16 steps").click();
        h.run_steps(3);
        match then {
            "Enter" => press(&mut h, Key::Enter),
            "nothing" => {}
            button => click_button(&mut h, button),
        }
        press(&mut h, Key::Escape);
        assert_eq!(expanded(&h, "Fill"), Some(false));
        press(&mut h, Key::Space);
        assert!(h.state().is_playing(), "after {then}");
        assert_eq!(expanded(&h, "Fill"), Some(false), "after {then}");
    }
}

#[test]
fn space_plays_after_a_click_on_the_step_menu_item_that_had_the_keyboard() {
    let mut h = harness();
    h.get_by_role_and_label(Role::Button, "Fill").focus();
    h.run_steps(3);
    press(&mut h, Key::Enter);
    assert!(h.get_by_role_and_label(Role::Button, "Every step").is_focused());
    click_button(&mut h, "Every step");
    press(&mut h, Key::Escape);
    press(&mut h, Key::Space);
    assert!(h.state().is_playing());
    assert_eq!(expanded(&h, "Fill"), Some(false));
}

#[test]
fn space_plays_after_the_keyboard_left_an_open_step_menu() {
    let mut h = harness();
    h.get_by_role_and_label(Role::Button, "Fill").focus();
    h.run_steps(3);
    press(&mut h, Key::Enter);
    h.get_by_role_and_label(Role::Button, "Randomize").focus();
    h.run_steps(3);
    assert_eq!(expanded(&h, "Fill"), Some(true));
    press(&mut h, Key::Escape);
    press(&mut h, Key::Space);
    assert!(h.state().is_playing());
    assert_eq!(expanded(&h, "Fill"), Some(false));
}

#[test]
fn escape_gives_the_keyboard_back_after_shift_tab_to_the_button_of_an_open_menu() {
    let mut h = harness();
    h.get_by_role_and_label(Role::Button, "Fill").focus();
    h.run_steps(3);
    press(&mut h, Key::Enter);
    h.key_press_modifiers(egui::Modifiers::SHIFT, Key::Tab);
    h.run_steps(3);
    assert!(h.get_by_role_and_label(Role::Button, "Fill").is_focused());
    assert_eq!(expanded(&h, "Fill"), Some(true));
    press(&mut h, Key::Escape);
    assert_eq!(expanded(&h, "Fill"), Some(false));
    assert!(h.get_by_role_and_label(Role::Button, "Fill").is_focused());
}

#[test]
fn randomize_every_row_keeps_a_row_that_a_try_left_empty() {
    let mut h = harness();
    let clip = soundcraft_ui_egui::midi_editor::target_clip(h.state()).unwrap();
    h.state_mut().run("midi.step_set", json!({"clip": clip.0, "pitch": 50, "step": 0, "on": true})).unwrap();
    h.run_steps(3);
    click_button(&mut h, "Randomize");
    // As a try that gives the row no step.
    h.state_mut().run("midi.step_randomize", json!({"clip": clip.0, "density": 0})).unwrap();
    h.run_steps(3);
    assert!(notes(&h).is_empty());
    let mut on = false;
    // One try at 50 % leaves all 16 steps off once in 65 536 times.
    for _ in 0..2 {
        click_button(&mut h, "Randomize every row");
        on |= notes(&h).iter().any(|n| n.0 == 50);
    }
    assert!(on, "{:?}", notes(&h));
}

#[test]
fn a_click_on_the_other_step_menu_takes_the_keyboard_from_the_first() {
    for (from, to, first) in [("Fill", "Randomize", (Role::CheckBox, "Steps")), ("Randomize", "Fill", (Role::Button, "Every step"))] {
        let mut h = harness();
        h.get_by_role_and_label(Role::Button, from).focus();
        h.run_steps(2);
        press(&mut h, Key::Enter);
        click_button(&mut h, to);
        assert_eq!((expanded(&h, from), expanded(&h, to)), (Some(false), Some(true)));
        assert!(!h.get_by_role_and_label(Role::Button, from).is_focused(), "{from} lost the keyboard");
        press(&mut h, Key::ArrowDown);
        assert!(h.get_by_role_and_label(first.0, first.1).is_focused(), "an arrow key goes into {to}");
    }
}

#[test]
fn space_plays_after_a_step_menu_was_closed_with_its_button() {
    let mut h = harness();
    click_button(&mut h, "Fill");
    h.get_by_role_and_label(Role::SpinButton, "Hits in 16 steps").click();
    h.run_steps(3);
    click_button(&mut h, "Fill");
    assert_eq!(expanded(&h, "Fill"), Some(false));
    press(&mut h, Key::Space);
    assert!(h.state().is_playing());
}

/// High Tom (D2) is not in the default kit, so its row goes with its last step.
#[test]
fn an_open_step_menu_keeps_its_row_when_that_row_goes() {
    let mut h = harness();
    let clip = soundcraft_ui_egui::midi_editor::target_clip(h.state()).unwrap();
    h.state_mut().run("midi.step_set", json!({"clip": clip.0, "pitch": 50, "step": 0, "on": true})).unwrap();
    h.run_steps(3);
    for _ in 0..8 {
        press(&mut h, Key::ArrowDown);
    }
    assert!(focused_label(&h).is_some_and(|l| l.ends_with("(D2), step 1")), "{:?}", focused_label(&h));
    click_button(&mut h, "Fill");
    h.state_mut().run("midi.step_set", json!({"clip": clip.0, "pitch": 50, "step": 0, "on": false})).unwrap();
    h.run_steps(3);
    assert!(notes(&h).is_empty());
    click_button(&mut h, "Every 4th step");
    assert_eq!(notes(&h), [(50, 0), (50, 960), (50, 1920), (50, 2880)]);
    // Opened again it works on the row the cursor is in by then.
    press(&mut h, Key::Escape);
    // The row above, brought into view.
    let above = |n: &egui_kittest::Node<'_>| n.accesskit_node().label().is_some_and(|l| l.ends_with("(F#1), step 2"));
    h.query_all_by_role(Role::Cell).find(above).unwrap().scroll_to_me();
    h.run_steps(3);
    h.query_all_by_role(Role::Cell).find(above).unwrap().click();
    h.run_steps(3);
    click_button(&mut h, "Fill");
    click_button(&mut h, "Every 4th step");
    assert_eq!(notes(&h).iter().filter(|n| n.0 == 42).map(|n| n.1).collect::<Vec<_>>(), [0, 960, 1920, 2880]);
}

/// Hidden while open, by another view or by closing the editor, a menu opens again on the row the cursor is in by then.
#[test]
fn a_step_menu_hidden_while_open_does_not_come_back_on_its_old_row() {
    for (command, hidden, shown) in [
        ("midi.editor_view", json!({"view": "piano_roll"}), json!({"view": "step_grid"})),
        ("window.midi_editor", json!({"value": false}), json!({"value": true})),
    ] {
        let mut h = harness();
        let clip = soundcraft_ui_egui::midi_editor::target_clip(h.state()).unwrap();
        let high_tom = |h: &mut Harness<'_, SoundApp>, on: bool| {
            h.state_mut().run("midi.step_set", json!({"clip": clip.0, "pitch": 50, "step": 0, "on": on})).unwrap();
        };
        high_tom(&mut h, true);
        h.run_steps(3);
        for _ in 0..8 {
            press(&mut h, Key::ArrowDown);
        }
        assert!(focused_label(&h).is_some_and(|l| l.ends_with("(D2), step 1")), "{:?}", focused_label(&h));
        click_button(&mut h, "Fill");
        assert_eq!(expanded(&h, "Fill"), Some(true), "{command}");
        h.state_mut().run(command, hidden).unwrap();
        h.step();
        assert!(h.query_by_role_and_label(Role::Button, "Fill").is_none(), "{command} hides the menu");
        high_tom(&mut h, false);
        h.state_mut().run(command, shown).unwrap();
        h.step();
        assert_eq!(expanded(&h, "Fill"), Some(false), "{command}");
        click_button(&mut h, "Fill");
        click_button(&mut h, "Every 4th step");
        assert!(!notes(&h).is_empty() && notes(&h).iter().all(|n| n.0 != 50), "{command}: {:?}", notes(&h));
    }
}

#[test]
fn randomize_works_on_every_row_shown_and_gives_a_new_pattern_each_time() {
    let mut h = harness();
    click_button(&mut h, "Randomize");
    click_button(&mut h, "Randomize every row");
    let first = notes(&h);
    let rows = |notes: &[(u64, i64)]| notes.iter().map(|n| n.0).collect::<std::collections::HashSet<_>>().len();
    assert!(rows(&first) > 4, "the empty kit rows get steps too: {first:?}");
    click_button(&mut h, "Randomize every row");
    assert_ne!(notes(&h), first);
}

#[test]
fn a_fill_keeps_the_piano_roll_selection_on_its_note() {
    let mut h = harness();
    let clip = soundcraft_ui_egui::midi_editor::target_clip(h.state()).unwrap();
    h.state_mut().run("midi.step_set", json!({"clip": clip.0, "pitch": 38, "step": 5, "on": true})).unwrap();
    h.state_mut().midi.clip = Some(clip);
    h.state_mut().midi.selected = vec![0];
    h.state_mut().run("midi.step_fill", json!({"clip": clip.0, "pitch": 36, "every": 4})).unwrap();
    let selected = h.state().midi.selected.clone();
    assert_eq!(selected.iter().map(|i| notes(&h)[*i]).collect::<Vec<_>>(), [(38, 5 * 240)]);
}

#[test]
fn a_drag_of_the_swing_field_is_one_undo_step() {
    let mut h = harness();
    click_button(&mut h, "Fill");
    click_button(&mut h, "Every step");
    press(&mut h, Key::Escape);
    // By hand, where the off-beats are at the drag's 10 %.
    let clip = soundcraft_ui_egui::midi_editor::target_clip(h.state()).unwrap();
    h.state_mut().run("midi.note_add", json!({"clip": clip.0, "pitch": 40, "start_ticks": 248, "length_ticks": 30})).unwrap();
    h.run_steps(3);
    let straight = notes(&h);
    let from = h.get_by_role_and_label(Role::SpinButton, "Swing").rect().center();
    pointer(&mut h, from, Some(true));
    for dx in [10.0, 20.0, 40.0] {
        pointer(&mut h, from + vec2(dx, 0.0), None);
    }
    assert_eq!(notes(&h), straight, "nothing moves before the drag ends");
    pointer(&mut h, from + vec2(40.0, 0.0), Some(false));
    let swung = notes(&h);
    let of = |list: &[(u64, i64)], pitch: u64| list.iter().filter(|n| n.0 == pitch).map(|n| n.1).collect::<Vec<_>>();
    assert!(of(&swung, 36).iter().zip(of(&straight, 36)).any(|(a, b)| *a > b), "the off-beats moved: {swung:?}");
    assert_eq!(of(&swung, 40), [248], "the note placed by hand stays");
    undo(&mut h);
    assert_eq!(notes(&h), straight);
}

#[test]
fn escape_gives_up_a_drag_of_the_swing_field() {
    let mut h = harness();
    click_button(&mut h, "Fill");
    click_button(&mut h, "Every step");
    press(&mut h, Key::Escape);
    let straight = notes(&h);
    let from = h.get_by_role_and_label(Role::SpinButton, "Swing").rect().center();
    pointer(&mut h, from, Some(true));
    for dx in [20.0, 40.0] {
        pointer(&mut h, from + vec2(dx, 0.0), None);
    }
    press(&mut h, Key::Escape);
    pointer(&mut h, from + vec2(40.0, 0.0), Some(false));
    assert_eq!(notes(&h), straight);
}

#[test]
fn a_swing_typed_in_the_field_is_one_undo_step() {
    let mut h = harness();
    click_button(&mut h, "Fill");
    click_button(&mut h, "Every step");
    press(&mut h, Key::Escape);
    let straight = notes(&h);
    h.get_by_role_and_label(Role::SpinButton, "Swing").click();
    h.run_steps(3);
    for digit in ["6", "0"] {
        h.event(egui::Event::Text(digit.into()));
        h.run_steps(2);
    }
    press(&mut h, Key::Enter);
    assert_eq!(notes(&h)[1], (36, 240 + 48), "60 % of 80 ticks");
    undo(&mut h);
    assert_eq!(notes(&h), straight);
}

#[test]
fn a_swing_typed_for_one_clip_is_not_set_in_the_next() {
    let mut h = harness();
    let first = soundcraft_ui_egui::midi_editor::target_clip(h.state()).unwrap();
    let track = h.state().engine.session().tracks[0].id.0;
    let r = h.state_mut().run("midi.new_clip", json!({"track": track, "start": 96_000, "length": 96_000})).unwrap();
    let next = r["clip"].as_u64().unwrap();
    h.state_mut().run("edit.select", json!({"clips": [first.0]})).unwrap();
    h.run_steps(3);
    h.get_by_role_and_label(Role::SpinButton, "Swing").click();
    h.run_steps(3);
    for digit in ["6", "0"] {
        h.event(egui::Event::Text(digit.into()));
        h.run_steps(2);
    }
    h.state_mut().run("edit.select", json!({"clips": [next]})).unwrap();
    press(&mut h, Key::Enter);
    let grid = h.state_mut().run("midi.step_grid", json!({"clip": next})).unwrap();
    assert_eq!(grid["swing"], 0);
}

/// The session opened next can have a clip of the same id.
#[test]
fn a_swing_typed_before_another_session_opens_is_not_set_in_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Beat.scraft");
    let mut h = harness();
    let clip = soundcraft_ui_egui::midi_editor::target_clip(h.state()).unwrap();
    h.state_mut().run("session.save_as", json!({"path": path})).unwrap();
    h.get_by_role_and_label(Role::SpinButton, "Swing").click();
    h.run_steps(3);
    for digit in ["6", "0"] {
        h.event(egui::Event::Text(digit.into()));
        h.run_steps(2);
    }
    h.state_mut().run("session.open", json!({"path": path})).unwrap();
    h.state_mut().run("edit.select", json!({"clips": [clip.0]})).unwrap();
    press(&mut h, Key::Enter);
    assert!(h.query_by_role_and_label(Role::SpinButton, "Swing").is_some(), "the clip is shown");
    let grid = h.state_mut().run("midi.step_grid", json!({"clip": clip.0})).unwrap();
    assert_eq!(grid["swing"], 0);
}

#[test]
fn a_click_elsewhere_sets_a_swing_typed_in_the_field() {
    let mut h = harness();
    click_button(&mut h, "Fill");
    click_button(&mut h, "Every step");
    press(&mut h, Key::Escape);
    h.get_by_role_and_label(Role::SpinButton, "Swing").click();
    h.run_steps(3);
    for digit in ["6", "0"] {
        h.event(egui::Event::Text(digit.into()));
        h.run_steps(2);
    }
    let elsewhere = h.get_by_role_and_label(Role::SpinButton, "Swing").rect().center() + vec2(700.0, 0.0);
    pointer(&mut h, elsewhere, Some(true));
    pointer(&mut h, elsewhere, Some(false));
    assert!(notes(&h).contains(&(36, 240 + 48)), "{:?}", notes(&h));
}

fn kick_starts(h: &Harness<'_, SoundApp>) -> Vec<i64> {
    notes(h).iter().filter(|n| n.0 == 36).map(|n| n.1).collect()
}

fn kick_cell(h: &mut Harness<'_, SoundApp>, step: u32) {
    h.get_by_role_and_label(Role::Cell, &format!("{KICK}, step {step}")).click();
    h.run_steps(3);
}

fn has_kick_cell(h: &Harness<'_, SoundApp>, step: u32) -> bool {
    h.query_by_role_and_label(Role::Cell, &format!("{KICK}, step {step}")).is_some()
}

/// Types `length` into the cursor row's length field.
fn set_length(h: &mut Harness<'_, SoundApp>, length: &str) {
    type_length(h, length);
    press(h, Key::Enter);
}

/// The kick row, with a hit on its first step, three steps long.
fn three_step_kick() -> Harness<'static, SoundApp> {
    let mut h = harness();
    kick_cell(&mut h, 1);
    set_length(&mut h, "3");
    h
}

#[test]
fn a_row_given_a_length_shows_only_its_steps_and_repeats_them() {
    let mut h = three_step_kick();
    assert_eq!(kick_starts(&h), (0..6).map(|i| 3 * i * 240).collect::<Vec<_>>());
    assert!(has_kick_cell(&h, 3) && !has_kick_cell(&h, 4), "the row has three steps");
    assert!(h.query_by_role_and_label(Role::Cell, &format!("{SNARE}, step 16")).is_some(), "other rows keep the clip's");
    kick_cell(&mut h, 2);
    press(&mut h, Key::End);
    assert_eq!(focused_label(&h), Some(format!("{KICK}, step 3")), "End stops at the row's last step");
    press(&mut h, Key::Enter);
    assert_eq!(kick_starts(&h).len(), 16, "the key sets the step in every repeat");
}

fn has_snare_cell(h: &Harness<'_, SoundApp>, step: u32) -> bool {
    h.query_by_role_and_label(Role::Cell, &format!("{SNARE}, step {step}")).is_some()
}

fn type_length(h: &mut Harness<'_, SoundApp>, length: &str) {
    h.get_by_role_and_label(Role::SpinButton, "Steps in the row").click();
    h.run_steps(3);
    h.event(egui::Event::Text(length.into()));
    h.run_steps(2);
}

#[test]
fn a_length_typed_for_a_row_is_set_by_a_click_in_the_row_above() {
    let mut h = harness();
    h.get_by_role_and_label(Role::Cell, &format!("{SNARE}, step 1")).click();
    h.run_steps(3);
    type_length(&mut h, "3");
    kick_cell(&mut h, 1);
    assert!(has_snare_cell(&h, 3) && !has_snare_cell(&h, 4), "the snare has three steps");
    assert!(has_kick_cell(&h, 16), "the kick keeps the clip's");
}

#[test]
fn escape_gives_up_a_drag_of_the_length_field() {
    let mut h = harness();
    kick_cell(&mut h, 1);
    let from = h.get_by_role_and_label(Role::SpinButton, "Steps in the row").rect().center();
    pointer(&mut h, from, Some(true));
    for dx in [-40.0, -80.0] {
        pointer(&mut h, from + vec2(dx, 0.0), None);
    }
    press(&mut h, Key::Escape);
    pointer(&mut h, from + vec2(-80.0, 0.0), Some(false));
    assert!(has_kick_cell(&h, 16));
    assert_eq!(kick_starts(&h), [0]);
}

#[test]
fn a_length_typed_before_another_session_opens_is_not_set_in_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Beat.scraft");
    let mut h = harness();
    let clip = soundcraft_ui_egui::midi_editor::target_clip(h.state()).unwrap();
    kick_cell(&mut h, 1);
    h.state_mut().run("session.save_as", json!({"path": path})).unwrap();
    type_length(&mut h, "3");
    h.state_mut().run("session.open", json!({"path": path})).unwrap();
    h.state_mut().run("edit.select", json!({"clips": [clip.0]})).unwrap();
    press(&mut h, Key::Enter);
    assert!(has_kick_cell(&h, 16));
}

#[test]
fn the_step_size_menu_takes_the_keyboard_and_gives_it_back() {
    let mut h = three_step_kick();
    h.get_by_role_and_label(Role::Button, "1/16 step size").focus();
    h.run_steps(3);
    press(&mut h, Key::Enter);
    assert!(h.get_by_role_and_label(Role::RadioButton, "1/4").is_focused(), "the first item");
    press(&mut h, Key::Escape);
    assert!(h.query_by_role_and_label(Role::RadioButton, "1/4").is_none(), "Escape closes it");
    assert!(h.get_by_role_and_label(Role::Button, "1/16 step size").is_focused());
}

#[test]
fn a_click_in_a_row_of_another_width_sets_that_step() {
    let mut h = three_step_kick();
    h.get_by_role_and_label(Role::Button, "1/16 step size").click();
    h.run_steps(3);
    h.get_by_role_and_label(Role::RadioButton, "1/8").click();
    h.run_steps(3);
    assert_eq!(kick_starts(&h), [0, 1440, 2880]);
    kick_cell(&mut h, 2);
    assert_eq!(kick_starts(&h), [0, 480, 1440, 1920, 2880, 3360]);
}

#[test]
fn plain_row_brings_the_clips_steps_back_and_keeps_the_notes() {
    let mut h = three_step_kick();
    let repeated = kick_starts(&h);
    h.get_by_role_and_label(Role::Button, "1/16 step size").click();
    h.run_steps(3);
    h.get_by_role_and_label(Role::Button, "Plain row").click();
    h.run_steps(3);
    assert!(has_kick_cell(&h, 16));
    assert_eq!(kick_starts(&h), repeated);
}

#[test]
fn a_lane_bar_of_a_row_with_its_own_length_changes_every_repeat() {
    let mut h = three_step_kick();
    let before = velocities(&h);
    let p = lane_point(&h, 1, 0.5);
    pointer(&mut h, p, Some(true));
    pointer(&mut h, p, Some(false));
    let v = velocities(&h);
    assert!(v[0].1 != 100 && v.iter().all(|n| n.1 == v[0].1), "{v:?}");
    assert_eq!(v.len(), 6);
    undo(&mut h);
    assert_eq!(velocities(&h), before, "one undo step");
}

#[test]
fn a_row_goes_on_to_the_end_of_a_clip_made_longer() {
    let mut h = three_step_kick();
    let clip = soundcraft_ui_egui::midi_editor::target_clip(h.state()).unwrap();
    h.state_mut().run("edit.trim_clip", json!({"clip": clip.0, "end": 192_000})).unwrap();
    h.run_steps(3);
    h.get_by_role_and_label(Role::Button, "1/16 step size").click();
    h.run_steps(3);
    h.get_by_role_and_label(Role::Button, "Repeat to the clip's end").click();
    h.run_steps(3);
    assert_eq!(kick_starts(&h), (0..11).map(|i| 3 * i * 240).collect::<Vec<_>>());
}

#[test]
fn a_velocity_leaves_a_deleted_repeat_out() {
    let mut h = three_step_kick();
    let clip = soundcraft_ui_egui::midi_editor::target_clip(h.state()).unwrap();
    h.state_mut().run("midi.note_delete", json!({"clip": clip.0, "indices": [1]})).unwrap();
    h.run_steps(3);
    let p = lane_point(&h, 1, 0.5);
    pointer(&mut h, p, Some(true));
    pointer(&mut h, p, Some(false));
    let v = velocities(&h);
    assert!(v.len() == 5 && v.iter().all(|n| n.1 != 100), "{v:?}");
    h.get_by_role_and_label(Role::Cell, &format!("{KICK}, step 1")).focus();
    h.run_steps(3);
    press(&mut h, Key::Plus);
    let louder = velocities(&h);
    assert!(louder.len() == 5 && louder[0].1 > v[0].1, "{louder:?}");
}

#[test]
fn a_held_drag_ends_when_the_step_width_of_its_row_changes() {
    let mut h = lane_harness();
    let clip = soundcraft_ui_egui::midi_editor::target_clip(h.state()).unwrap();
    let row = |h: &mut Harness<'_, SoundApp>, params: serde_json::Value| {
        h.state_mut().engine.execute("midi.step_row", &params).unwrap();
        h.run_steps(3);
    };
    row(&mut h, json!({"clip": clip.0, "pitch": 36, "length": 3, "step_size": "1/8"}));
    pointer_at(&mut h, 1, 0.3, Some(true));
    row(&mut h, json!({"clip": clip.0, "pitch": 36, "step_size": "1/16"}));
    let before = velocities(&h);
    pointer_at(&mut h, 1, 0.9, None);
    pointer_at(&mut h, 1, 0.9, Some(false));
    assert_eq!(velocities(&h), before, "the drag left the notes of the new width alone");
}

/// The session opened next can have a clip of the same id and the same row.
#[test]
fn a_held_drag_ends_when_another_session_opens() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Beat.scraft");
    let mut h = three_step_kick();
    let clip = soundcraft_ui_egui::midi_editor::target_clip(h.state()).unwrap();
    h.state_mut().run("session.save_as", json!({"path": path})).unwrap();
    let saved = velocities(&h);
    pointer_at(&mut h, 1, 0.3, Some(true));
    assert_ne!(velocities(&h), saved, "the drag writes");
    h.state_mut().run("session.open", json!({"path": path, "replace": true})).unwrap();
    h.state_mut().run("edit.select", json!({"clips": [clip.0]})).unwrap();
    h.run_steps(2);
    pointer_at(&mut h, 1, 0.9, None);
    pointer_at(&mut h, 1, 0.9, Some(false));
    assert_eq!(velocities(&h), saved, "the drag left the opened session alone");
}

fn row_length(h: &mut Harness<'_, SoundApp>, pitch: u8) -> Option<i64> {
    let clip = soundcraft_ui_egui::midi_editor::target_clip(h.state()).unwrap();
    let grid = h.state_mut().engine.execute("midi.step_grid", &json!({"clip": clip.0})).unwrap();
    grid["rows"].as_array().unwrap().iter().find(|r| r["pitch"] == pitch).and_then(|r| r["length"].as_i64())
}

#[test]
fn a_length_typed_for_a_row_is_set_by_a_click_on_next_steps() {
    let mut h = harness_with(192_000, true);
    kick_cell(&mut h, 1);
    set_length(&mut h, "8");
    kick_cell(&mut h, 1);
    type_length(&mut h, "2");
    let next = h.get_by_role_and_label(Role::Button, "Next steps").rect().center();
    // The kick row ends before the next page, so the click also takes the cursor to another row.
    one_frame(&mut h, egui::PointerButton::Primary, &[(next, Some(true)), (next, Some(false))]);
    h.run_steps(3);
    assert!(has_snare_cell(&h, 17), "the next page shows");
    assert_eq!(row_length(&mut h, 36), Some(2));
}

#[test]
fn a_bar_keeps_its_velocity_when_the_row_cannot_be_written() {
    let mut h = lane_harness();
    let clip = soundcraft_ui_egui::midi_editor::target_clip(h.state()).unwrap();
    let e = &mut h.state_mut().engine;
    e.execute("midi.step_row", &json!({"clip": clip.0, "pitch": 36, "length": 16, "step_size": "1/64T"})).unwrap();
    // A clip pulled out so far that the row's repeats are too many to write: the engine refuses every change to it.
    e.session_mut().find_clip_mut(clip).unwrap().length = 6_000_000_000;
    h.run_steps(3);
    let before = velocities(&h);
    assert_eq!(bar_value(&h, 1), Some(100.0));
    pointer_at(&mut h, 1, 0.3, Some(true));
    assert_eq!(velocities(&h), before, "nothing was written");
    assert_eq!(bar_value(&h, 1), Some(100.0));
    pointer_at(&mut h, 1, 0.3, Some(false));
}

/// 1,200 ticks: five sixteenths, or four eighth triplets, the last of them three quarters inside the clip.
#[test]
fn the_length_field_takes_a_last_step_that_is_mostly_in_the_clip() {
    let mut h = harness_with(30_000, true);
    kick_cell(&mut h, 1);
    let clip = soundcraft_ui_egui::midi_editor::target_clip(h.state()).unwrap();
    h.state_mut().engine.execute("midi.step_row", &json!({"clip": clip.0, "pitch": 36, "length": 2, "step_size": "1/8T"})).unwrap();
    h.run_steps(3);
    set_length(&mut h, "4");
    assert_eq!(row_length(&mut h, 36), Some(4));
}

/// 100 ticks: no room for a sixteenth, so the grid is that of the kick's row of 1/64 steps.
#[test]
fn ordinary_rows_take_no_edit_in_a_clip_too_short_for_a_sixteenth() {
    let mut h = harness_with(2_500, false);
    let clip = soundcraft_ui_egui::midi_editor::target_clip(h.state()).unwrap();
    let e = &mut h.state_mut().engine;
    e.execute("midi.step_row", &json!({"clip": clip.0, "pitch": 36, "length": 2, "step_size": "1/64"})).unwrap();
    e.execute("midi.note_add", &json!({"clip": clip.0, "pitch": 38, "start_ticks": 60, "length_ticks": 30, "velocity": 100})).unwrap();
    h.state_mut().run("window.step_grid", json!({"value": true})).unwrap();
    h.run_steps(4);
    let snare = format!("{SNARE}, step 2");
    assert!(h.get_by_role_and_label(Role::Cell, &snare).accesskit_node().data().is_disabled());
    let before = velocities(&h);
    h.get_by_role_and_label(Role::Cell, &snare).click();
    h.run_steps(3);
    assert_eq!(velocities(&h), before, "a click");
    // Reached with the keys, it shows no bar to drag and takes neither Enter nor Plus.
    kick_cell(&mut h, 2);
    let before = velocities(&h);
    assert_eq!(before.len(), 2, "the kick's own row takes the click");
    press(&mut h, Key::ArrowDown);
    assert_eq!(focused_label(&h), Some(snare));
    assert_eq!(h.query_all_by_role(Role::Meter).count(), 0);
    press(&mut h, Key::Enter);
    press(&mut h, Key::Plus);
    assert_eq!(velocities(&h), before, "the keys");
}
