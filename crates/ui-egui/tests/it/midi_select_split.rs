//! Select/Split Notes picks notes by velocity (and pitch or length) into the MIDI Editor's
//! selection, and the editor moves the selected notes to a new track.
use egui::vec2;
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
fn the_toolbar_moves_the_selected_notes_to_a_new_track() {
    let (mut h, clip) = harness();
    let soft: Vec<usize> = notes(&mut h, clip).iter().enumerate().filter(|(_, n)| n["velocity"].as_u64() < Some(50)).map(|(i, _)| i).collect();
    h.state_mut().midi.selected = soft;
    h.run_steps(2);
    h.get_by_label("To New Track").click();
    h.run_steps(3);
    let left = notes(&mut h, clip);
    assert!(left.iter().all(|n| n["velocity"].as_u64() >= Some(100)), "the soft notes left the clip: {left:?}");
    let s = h.state().engine.session();
    assert_eq!(s.tracks.iter().filter(|t| t.kind.is_midi()).count(), 2, "a new track holds them");
    assert!(h.state().midi.selected.is_empty(), "the moved notes are no longer in this clip");
}
