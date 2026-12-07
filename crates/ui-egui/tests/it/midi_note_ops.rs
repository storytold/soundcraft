//! Reverse Notes and Invert Pitches in the MIDI Editor act on the selected notes and keep them
//! selected, or on the whole clip when no note is selected.
use egui::vec2;
use egui_kittest::{Harness, kittest::Queryable};
use serde_json::{Value, json};
use soundcraft_ui_egui::{Services, SoundApp};

/// A MIDI clip open in the MIDI Editor with notes of `(pitch, start, length)` in ticks.
fn editor(notes: &[(u8, i64, i64)]) -> (Harness<'static, SoundApp>, Value) {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"name": "Melody", "kind": "midi"})).unwrap();
    let clip = app.run("midi.new_clip", json!({"track": "Melody", "start": 0, "end": 192_000})).unwrap()["clip"].clone();
    for (pitch, start, length) in notes {
        app.run("midi.note_add", json!({"clip": clip, "pitch": pitch, "start_ticks": start, "length_ticks": length})).unwrap();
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
    (h, clip)
}

/// The clip's notes, in order.
fn notes(h: &mut Harness<'_, SoundApp>, clip: &Value) -> Vec<Value> {
    h.state_mut().run("midi.notes", json!({"clip": clip})).unwrap()["notes"].as_array().unwrap().clone()
}

fn pitch(note: &Value) -> u64 {
    note["pitch"].as_u64().unwrap()
}

#[test]
fn reversing_the_selected_notes_keeps_them_selected() {
    // The long first note makes the reversed pair land on different indices than it started on.
    let (mut h, clip) = editor(&[(60, 0, 1800), (62, 960, 480), (64, 1920, 480), (65, 2880, 480)]);
    h.state_mut().midi.selected = vec![0, 2];
    h.run_steps(2);
    let before = notes(&mut h, &clip);
    h.get_by_label("Reverse Notes").click();
    h.run_steps(3);
    let after = notes(&mut h, &clip);
    for unselected in [&before[1], &before[3]] {
        assert!(after.contains(unselected), "{unselected} moved");
    }
    let selected: Vec<u64> = h.state().midi.selected.iter().map(|&i| pitch(&after[i])).collect();
    assert_eq!(selected, [64, 60], "the selection follows its two notes, now in reverse order: {after:?}");
}

#[test]
fn with_no_selection_invert_pitches_flips_the_whole_clip() {
    let (mut h, clip) = editor(&[(60, 0, 480), (62, 960, 480), (64, 1920, 480), (65, 2880, 480)]);
    let before = notes(&mut h, &clip);
    h.get_by_label("Invert Pitches").click();
    h.run_steps(3);
    let after = notes(&mut h, &clip);
    let (low, high) = (60, 65);
    for (b, a) in before.iter().zip(&after) {
        assert_eq!(pitch(a), low + high - pitch(b), "every note mirrors between the lowest and highest: {after:?}");
    }
}
