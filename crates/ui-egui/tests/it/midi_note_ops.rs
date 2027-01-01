//! Reverse Notes and Invert Pitches in the MIDI Editor act on the selected notes and keep them
//! selected, or on the whole clip when no note is selected. The editor says when notes are past
//! the clip's end, where it doesn't draw them.
use egui::accesskit::{Live, Role};
use egui::vec2;
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::{Value, json};
use soundcraft_ui_egui::{MainWindow, Services, SoundApp};

/// A MIDI clip open in the MIDI Editor with notes of `(pitch, start, length)` in ticks.
pub(crate) fn editor(notes: &[(u8, i64, i64)]) -> (Harness<'static, SoundApp>, Value) {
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

/// Run `item` from the editor's Actions menu.
fn action(h: &mut Harness<'_, SoundApp>, item: &str) {
    h.get_by_role_and_label(Role::Button, "Actions").click();
    h.run_steps(3);
    h.get_by_label(item).click();
    h.run_steps(3);
}

/// What the editor's live region says.
fn announced(h: &Harness<'_, SoundApp>) -> Vec<String> {
    h.query_all_by_role(Role::Label).filter(|n| n.accesskit_node().live() == Live::Polite).filter_map(|n| n.accesskit_node().label()).collect()
}

#[test]
fn reversing_the_selected_notes_keeps_them_selected() {
    // The long first note makes the reversed pair land on different indices than it started on.
    let (mut h, clip) = editor(&[(60, 0, 1800), (62, 960, 480), (64, 1920, 480), (65, 2880, 480)]);
    h.state_mut().midi.selected = vec![0, 2];
    h.run_steps(2);
    let before = notes(&mut h, &clip);
    action(&mut h, "Reverse Notes");
    let after = notes(&mut h, &clip);
    for unselected in [&before[1], &before[3]] {
        assert!(after.contains(unselected), "{unselected} moved");
    }
    let selected: Vec<u64> = h.state().midi.selected.iter().map(|&i| pitch(&after[i])).collect();
    assert_eq!(selected, [64, 60], "the selection follows its two notes, now in reverse order: {after:?}");
    let said = announced(&h);
    assert!(said.iter().any(|w| w.contains("Reverse Notes")), "the result is announced: {said:?}");
}

#[test]
fn with_no_selection_invert_pitches_flips_the_whole_clip() {
    let (mut h, clip) = editor(&[(60, 0, 480), (62, 960, 480), (64, 1920, 480), (65, 2880, 480)]);
    let before = notes(&mut h, &clip);
    action(&mut h, "Invert Pitches");
    let after = notes(&mut h, &clip);
    assert_eq!(after.len(), before.len(), "no note is added or removed: {after:?}");
    let (low, high) = (60, 65);
    for (b, a) in before.iter().zip(&after) {
        assert_eq!(pitch(a), low + high - pitch(b), "every note mirrors between the lowest and highest: {after:?}");
    }
}

/// Out of sight, the notes selected on the piano roll are not a target: the menu acts on the selected clip, and the
/// selection goes with its note.
#[test]
fn from_the_menu_with_the_piano_roll_out_of_sight_the_whole_clip_changes() {
    for hide in ["the editor", "the piano roll", "the Edit window"] {
        for (id, label) in [("event.reverse_notes", "Reverse Notes"), ("event.invert_pitches", "Invert Pitches")] {
            // A chord, then a note: both operations reorder the chord's notes in the clip.
            let (mut h, clip) = editor(&[(60, 0, 480), (64, 0, 480), (67, 0, 480), (62, 960, 480)]);
            h.state_mut().midi.selected = vec![0];
            let before = notes(&mut h, &clip);
            match hide {
                "the editor" => h.state_mut().ui.show_midi_editor = false,
                "the piano roll" => {
                    h.state_mut().run("midi.editor_view", json!({"view": "step_grid"})).unwrap();
                }
                // The Mix window in its place leaves the editor open, but not drawn.
                _ => h.state_mut().ui.window = MainWindow::Mix,
            }
            h.run_steps(2);
            soundcraft_ui_egui::menus::invoke_menu(h.state_mut(), id, &format!("Event > MIDI Operations > {label}"));
            h.run_steps(3);
            let after = notes(&mut h, &clip);
            let unselected = |notes: &[Value], p: u64| notes.iter().find(|n| pitch(n) == p).cloned();
            assert_ne!(unselected(&after, 62), unselected(&before, 62), "{label} without {hide}: the whole clip changes: {after:?}");
            // Reversed, the note keeps its pitch; inverted, the chord's lowest note is its highest.
            let expected = if id == "event.reverse_notes" { 60 } else { 67 };
            let selected: Vec<u64> = h.state().midi.selected.iter().map(|&i| pitch(&after[i])).collect();
            assert_eq!(selected, [expected], "{label} without {hide}: the selection stays on its note: {after:?}");
        }
    }
}

#[test]
fn from_the_menu_with_the_editor_hidden_the_selection_does_not_land_on_other_notes() {
    for (id, label) in [("event.reverse_notes", "Reverse Notes"), ("event.invert_pitches", "Invert Pitches")] {
        // A chord, then a note: both operations reorder the chord's notes in the clip.
        let (mut h, clip) = editor(&[(60, 0, 480), (64, 0, 480), (67, 0, 480), (62, 960, 480)]);
        h.state_mut().midi.selected = vec![0];
        let before = notes(&mut h, &clip);
        h.state_mut().ui.show_midi_editor = false;
        h.run_steps(2);
        // Hidden, the editor's selection isn't a target, so the menu acts on the selected clip.
        soundcraft_ui_egui::menus::invoke_menu(h.state_mut(), id, &format!("Event > MIDI Operations > {label}"));
        h.state_mut().ui.show_midi_editor = true;
        h.run_steps(3);
        let after = notes(&mut h, &clip);
        assert_ne!(after, before, "{label} ran on the clip");
        // The selected note, the first of the chord, is now at the chord's new place: the chord's
        // lowest note comes back as itself after Reverse and as the highest after Invert.
        let selected: Vec<u64> = h.state().midi.selected.iter().map(|&i| pitch(&after[i])).collect();
        let expected = if id == "event.reverse_notes" { 60 } else { 67 };
        assert_eq!(selected, [expected], "{label}: the selection names other notes: {after:?}");
    }
}

#[test]
fn the_editor_says_a_note_is_past_the_clips_end_for_as_long_as_it_is_there() {
    // The next clip starts where this one ends, so Double Length can't lengthen it, and the note
    // at tick 4800 lands past its end, where the roll no longer draws it.
    let (mut h, clip) = editor(&[(60, 0, 480), (64, 4800, 480)]);
    h.state_mut().run("midi.new_clip", json!({"track": "Melody", "start": 192_000, "end": 384_000})).unwrap();
    h.state_mut().run("edit.select", json!({"clips": [clip]})).unwrap();
    h.run_steps(3);
    let warned = |h: &Harness<'_, SoundApp>| {
        let past = "1 note starts past the clip's end and won't play";
        let drawn = h.output().shapes.iter().any(|c| matches!(&c.shape, egui::Shape::Text(t) if t.galley.text().starts_with(past)));
        let read = h.query_by(|n| n.role() == Role::Label && n.value().is_some_and(|v| v.starts_with(past))).is_some();
        assert_eq!(drawn, read, "the warning is drawn {drawn} but read {read}");
        drawn
    };
    assert!(!warned(&h), "every note plays before Double Length");
    action(&mut h, "Double Length");
    assert!(warned(&h), "the header doesn't say the note past the end won't play");
    h.state_mut().ui.status.clear();
    h.run_steps(3);
    assert!(warned(&h), "the warning went with the status line while the note is still past the end");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(3);
    assert!(!warned(&h), "the warning stays after Undo brought the note back inside the clip");
}
