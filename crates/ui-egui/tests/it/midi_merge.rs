//! The Transport window's MIDI Merge button is dimmed while Loop Record is on, where it has no
//! effect.

use egui::vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_time::Range;
use soundcraft_ui_egui::{Services, SoundApp};

#[test]
fn midi_merge_is_dimmed_while_loop_record_is_on() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.ui.show_transport = true;
    app.run("view.transport_midi_controls", json!({"value": true})).unwrap();
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    assert!(!h.get_by_label("MIDI Merge").accesskit_node().is_disabled());
    h.get_by_label("MIDI Merge").click();
    h.run_steps(2);
    assert!(h.state().engine.session().edit.midi_merge, "the button runs options.midi_merge");
    // An insertion point is not looped by Record: its pass merges, and the button stays enabled.
    h.state_mut().run("options.loop_record", json!({"value": true})).unwrap();
    h.run_steps(2);
    assert!(!h.get_by_label("MIDI Merge").accesskit_node().is_disabled(), "Record would not loop an insertion point");
    h.state_mut().engine.session_mut().edit.selection = Range::new(96_000, 288_000);
    h.run_steps(2);
    assert!(h.get_by_label("MIDI Merge").accesskit_node().is_disabled());
}

/// The MIDI Merge Release Mode is also reachable by keyboard from the Transport window, not only by
/// right-clicking MIDI Merge (AGENTS.md rule 21), and stays reachable while MIDI Merge is dimmed.
#[test]
fn midi_merge_release_mode_is_chosen_by_keyboard_on_the_transport() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.ui.show_transport = true;
    app.run("view.transport_midi_controls", json!({"value": true})).unwrap();
    app.engine.session_mut().edit.selection = Range::new(96_000, 288_000);
    app.run("options.loop_record", json!({"value": true})).unwrap();
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    assert_eq!(h.state().ui.midi_merge_release, soundcraft_engine::io::MergeRelease::LatchUntilNextEvent);
    let button = h.get_by_role_and_label(egui::accesskit::Role::Button, "MIDI Merge Release Mode");
    assert!(!button.accesskit_node().is_disabled(), "reachable while MIDI Merge is dimmed");
    assert_eq!(button.accesskit_node().value().as_deref(), Some("Latch Until Next Event"), "the button reports the current mode");
    button.focus();
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(2);
    assert!(h.get_by_label("Latch Until Next Event").accesskit_node().is_focused(), "opening the menu moves focus to the current mode");
    h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::Tab);
    h.run_steps(2);
    assert!(h.get_by_label("Latch").accesskit_node().is_focused());
    h.key_press(egui::Key::Enter);
    h.run_steps(2);
    assert_eq!(h.state().ui.midi_merge_release, soundcraft_engine::io::MergeRelease::Latch);
}
