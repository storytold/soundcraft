//! The MIDI Editor's Humanize popup: the keyboard opens it with the focus inside, its sliders only
//! preview, Apply changes only the selected notes and closes it, and Escape discards the preview;
//! either way the focus goes back to its button, but only if the button had it when it opened.
use egui::accesskit::Role;
use egui::{Key, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::{Value, json};
use soundcraft_ui_egui::{Services, SoundApp};

/// A MIDI clip of six notes (pitches 60..=65) open in the editor, with notes 1 and 3 selected.
fn harness() -> (Harness<'static, SoundApp>, Value) {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"name": "Keys", "kind": "midi"})).unwrap();
    let clip = app.run("midi.new_clip", json!({"track": "Keys", "start": 0, "end": 96_000})).unwrap()["clip"].clone();
    for i in 0..6 {
        app.run("midi.note_add", json!({"clip": clip, "pitch": 60 + i, "start_ticks": i * 240, "length_ticks": 120})).unwrap();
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
    h.run_steps(5);
    h.state_mut().midi.selected = vec![1, 3];
    h.run_steps(2);
    (h, clip)
}

fn notes(h: &mut Harness<'_, SoundApp>, clip: &Value) -> Vec<Value> {
    h.state_mut().run("midi.notes", json!({"clip": clip})).unwrap()["notes"].as_array().unwrap().clone()
}

fn by_pitch(notes: &[Value], pitch: u64) -> Value {
    notes.iter().find(|n| n["pitch"] == pitch).cloned().unwrap()
}

#[test]
fn humanize_by_keyboard_previews_then_changes_only_the_selected_notes() {
    let (mut h, clip) = harness();
    let before = notes(&mut h, &clip);
    let session = h.state().engine.session().clone();

    h.get_by_role_and_label(Role::Button, "Humanize…").focus();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert!(h.get_by_role_and_label(Role::Slider, "Velocity").is_focused(), "opening the popup moves the focus into it");
    assert!(h.query_by_label("Humanize 2 selected notes").is_some(), "the popup says what it applies to");

    // Moving a slider only previews.
    h.key_press(Key::ArrowRight);
    h.run_steps(3);
    assert_eq!(h.state().ops.humanize_velocity, 11, "the arrow moved the slider");
    assert!(*h.state().engine.session() == session, "the preview changed the session");

    h.get_by_role_and_label(Role::Button, "Apply").click();
    h.run_steps(3);
    let after = notes(&mut h, &clip);
    for pitch in [60, 62, 64, 65] {
        assert_eq!(by_pitch(&after, pitch), by_pitch(&before, pitch), "pitch {pitch} was not selected");
    }
    assert!([61, 63].iter().any(|&p| by_pitch(&after, p) != by_pitch(&before, p)), "the selected notes changed");
    let selected: Vec<u64> = h.state().midi.selected.iter().map(|&i| after[i]["pitch"].as_u64().unwrap()).collect();
    assert_eq!(selected, [61, 63], "the humanized notes stay selected");
    assert!(h.query_by_role_and_label(Role::Button, "Apply").is_none(), "Apply closed the popup");
    assert!(h.get_by_role_and_label(Role::Button, "Humanize…").is_focused(), "the focus is back on the button");
}

#[test]
fn escape_discards_the_preview() {
    let (mut h, _) = harness();
    let session = h.state().engine.session().clone();
    h.get_by_role_and_label(Role::Button, "Humanize…").focus();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(3);
    h.key_press(Key::ArrowRight);
    h.run_steps(3);
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::Button, "Apply").is_none(), "Escape closed the popup");
    assert!(*h.state().engine.session() == session, "nothing was applied");
    assert!(h.get_by_role_and_label(Role::Button, "Humanize…").is_focused(), "the focus is back on the button");
}

/// Opened with the mouse, the popup leaves the focus nowhere when it closes, by Apply or by
/// Escape, so Space goes back to the transport instead of reopening it.
#[test]
fn space_plays_after_a_popup_opened_by_mouse_closes() {
    for close in ["Apply", "Escape"] {
        let (mut h, _) = harness();
        h.get_by_role_and_label(Role::Button, "Humanize…").click();
        h.run_steps(3);
        if close == "Apply" {
            h.get_by_role_and_label(Role::Button, "Apply").click();
        } else {
            h.key_press(Key::Escape);
        }
        h.run_steps(3);
        assert!(h.query_by_role_and_label(Role::Button, "Apply").is_none(), "{close} closed the popup");
        assert!(!h.get_by_role_and_label(Role::Button, "Humanize…").is_focused(), "{close} gave the button the focus");
        h.key_press(Key::Space);
        h.run_steps(3);
        assert!(h.query_by_role_and_label(Role::Button, "Apply").is_none(), "Space after {close} reopened the popup");
        assert!(h.state().engine.transport.playing, "Space after {close} started playback");
    }
}
