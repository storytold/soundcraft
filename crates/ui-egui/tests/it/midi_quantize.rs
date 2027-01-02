//! The MIDI Editor's Quantize button snaps to the grid the editor shows.
use egui::accesskit::{Live, Role};
use egui::vec2;
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};

fn quantize_on(grid: &str) -> i64 {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"name": "Grid Check", "kind": "midi"})).unwrap();
    let clip = app.run("midi.new_clip", json!({"track": "Grid Check", "start": 0, "end": 96_000})).unwrap()["clip"].clone();
    app.run("midi.note_add", json!({"clip": clip, "pitch": 60, "start_ticks": 300, "length_ticks": 240})).unwrap();
    app.run("edit.select", json!({"clips": [clip]})).unwrap();
    app.run("view.grid", json!({"value": grid})).unwrap();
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
    h.get_by_label("Quantize").click();
    h.run_steps(3);
    let notes = h.state_mut().run("midi.notes", json!({"clip": clip})).unwrap();
    assert_eq!(notes["notes"][0]["length"], 240, "{notes}");
    notes["notes"][0]["start"].as_i64().unwrap()
}

#[test]
fn quantize_follows_a_quarter_note_grid() {
    assert_eq!(quantize_on("1/4"), 0);
}

#[test]
fn quantize_follows_a_sixteenth_note_grid() {
    assert_eq!(quantize_on("1/16"), 240);
}

/// A note whose nearest grid line is outside the clip stays where it is. The editor says how many did, on the status line
/// and to screen readers. The line goes once a Quantize leaves none.
#[test]
fn quantize_says_how_many_notes_stayed_in_place() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"name": "Bar", "kind": "midi"})).unwrap();
    // It ends at tick 3840, a line of the quarter-note grid.
    let clip = app.run("midi.new_clip", json!({"track": "Bar", "start": 0, "end": 96_000})).unwrap()["clip"].clone();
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
    let one = "Quantize left 1 note in place: its grid line is outside the clip.";
    let two = "Quantize left 2 notes in place: their grid lines are outside the clip.";
    let rounds: [(&[i64], &[i64], &str, &str); 4] = [
        (&[950, 1_900], &[960, 1_920], "", "Done: Quantize"),
        (&[950, 3_700], &[960, 3_700], one, one),
        (&[950, 3_500, 3_700], &[960, 3_500, 3_700], two, two),
        (&[950, 1_900], &[960, 1_920], "", "Done: Quantize"),
    ];
    for (starts, after, status, spoken) in rounds {
        for start in starts {
            h.state_mut().run("midi.note_add", json!({"clip": clip, "pitch": 60, "start_ticks": start, "length_ticks": 100})).unwrap();
        }
        h.run_steps(5);
        h.get_by_label("Quantize").click();
        h.run_steps(3);
        let notes = h.state_mut().run("midi.notes", json!({"clip": clip})).unwrap()["notes"].as_array().unwrap().clone();
        assert_eq!(notes.iter().map(|n| n["start"].as_i64().unwrap()).collect::<Vec<_>>(), after);
        assert_eq!(h.state().ui.status, status, "{starts:?}");
        let live = h.query_all_by_role(Role::Label).filter(|n| n.accesskit_node().live() == Live::Polite);
        assert!(live.filter_map(|n| n.accesskit_node().label()).any(|words| words == spoken), "{starts:?}: {spoken}");
        let indices: Vec<usize> = (0..notes.len()).collect();
        h.state_mut().run("midi.note_delete", json!({"clip": clip, "indices": indices})).unwrap();
    }
    // The line is about this session's notes, so another session doesn't show it.
    h.state_mut().run("midi.note_add", json!({"clip": clip, "pitch": 60, "start_ticks": 3_700, "length_ticks": 100})).unwrap();
    h.run_steps(5);
    h.get_by_label("Quantize").click();
    h.run_steps(3);
    assert_eq!(h.state().ui.status, one);
    h.state_mut().run("session.new", json!({"replace": true})).unwrap();
    h.run_steps(3);
    assert_eq!(h.state().ui.status, "");
}
