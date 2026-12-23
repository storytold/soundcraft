//! The Step Sequencer view of the MIDI Editor (#2394): it edits a MIDI clip only through `midi.step_set`, and works by keyboard.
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
