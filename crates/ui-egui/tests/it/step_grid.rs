//! The Step Sequencer window (#2394): it edits a MIDI clip only through `midi.step_set`, and works by keyboard.
use egui::accesskit::{Role, Toggled};
use egui::{Key, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp, menus};

const KICK: &str = "Bass Drum 1 (C1)";
const SNARE: &str = "Acoustic Snare (D1)";
const CLAP: &str = "Hand Clap (D#1)";

/// A MIDI clip selected, the Step Sequencer open. At 120 bpm 96 000 samples are one bar (16 steps).
fn harness_with(length: i64, open: bool) -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    let r = app.engine.execute("track.new", &json!({"kind": "instrument", "name": "Drums", "instrument": "drum_synth"})).unwrap();
    let track = r["tracks"][0].as_u64().unwrap();
    let clip = app.engine.execute("midi.new_clip", &json!({"track": track, "start": 0, "length": length})).unwrap()["clip"].as_u64().unwrap();
    app.run("edit.select", json!({"clips": [clip]})).unwrap();
    if open {
        app.run("window.step_grid", json!({"value": true})).unwrap();
    }
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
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

#[test]
fn the_window_opens_from_the_event_menu_and_takes_focus_in_the_grid() {
    let extra = menus::ui_aliases();
    assert_eq!(menus::command_for_path("Event > Step Sequencer", &extra).as_deref(), Some("window.step_grid"));
    let h = harness();
    assert!(h.state().ui.show_step_grid);
    assert_eq!(focused_label(&h), Some(format!("{KICK}, step 1")), "focus starts on the first step of the first row");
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
fn space_and_enter_toggle_the_step_through_the_command() {
    let mut h = harness();
    press(&mut h, Key::ArrowRight);
    press(&mut h, Key::Space);
    assert_eq!(notes(&h), [(36, 240)], "step 2 of a sixteenth grid starts a quarter of a quarter in");
    press(&mut h, Key::Enter);
    assert!(notes(&h).is_empty(), "the same key turns it off again");
    press(&mut h, Key::Space);
    assert_eq!(notes(&h).len(), 1);
    assert!(h.state().engine.can_undo(), "the toggle is an undoable engine edit");
}

#[test]
fn plus_and_minus_change_only_the_velocity_of_an_on_step() {
    let mut h = harness();
    press(&mut h, Key::Space);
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
    cell(&h).expect("the extra row is shown").click();
    h.run_steps(4);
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

#[test]
fn escape_closes_from_a_button_and_gives_focus_back_to_where_it_was() {
    let mut h = harness_with(192_000, false);
    // Focus a control of the main window, then open the Step Sequencer.
    let label = h.query_all_by_role(Role::Button).find_map(|n| n.accesskit_node().label()).expect("the main window has a button");
    h.get_all_by_role_and_label(Role::Button, &label).next().unwrap().focus();
    h.run_steps(2);
    h.state_mut().run("window.step_grid", json!({"value": true})).unwrap();
    h.run_steps(4);
    assert!(h.state().ui.show_step_grid);
    h.get_by_role_and_label(Role::Button, "Next steps").focus();
    h.run_steps(2);
    assert!(h.get_by_role_and_label(Role::Button, "Next steps").is_focused(), "Escape starts from the button, not a cell");
    press(&mut h, Key::Escape);
    assert!(!h.state().ui.show_step_grid);
    assert!(h.query_all_by_role(Role::Cell).next().is_none(), "no cells are left behind");
    assert!(h.get_all_by_role_and_label(Role::Button, &label).any(|n| n.is_focused()), "focus is back on {label}");
}

/// With no MIDI clip there is no grid to focus; Escape still closes the window, as the help text says.
#[test]
fn escape_closes_the_window_when_there_is_no_clip() {
    let mut h = harness();
    h.state_mut().run("edit.select", json!({"clips": [], "tracks": []})).unwrap();
    h.run_steps(3);
    assert!(h.query_by_label("Select a MIDI clip.").is_some(), "the window shows its empty state");
    press(&mut h, Key::Escape);
    assert!(!h.state().ui.show_step_grid);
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
