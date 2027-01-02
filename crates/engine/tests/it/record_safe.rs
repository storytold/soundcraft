//! Record Safe: nothing arms a protected track, and it says so.

use serde_json::{Value, json};
use soundcraft_engine::{Engine, demo::demo_engine, record_safe};

fn track(e: &Engine, name: &str) -> soundcraft_model::TrackId {
    e.session().track_by_name(name).unwrap().id
}

fn safe(e: &Engine, name: &str) -> bool {
    record_safe::is_on(e.session(), track(e, name))
}

fn armed(e: &Engine, name: &str) -> bool {
    e.session().track_by_name(name).unwrap().mixer.record_arm
}

fn run(e: &mut Engine, id: &str, params: Value) -> Value {
    e.execute(id, &params).unwrap()
}

#[test]
fn a_safe_track_leaves_record_and_refuses_to_be_armed_until_it_is_released() {
    let mut e = demo_engine();
    run(&mut e, "mix.record_arm", json!({"track": "Kick", "value": true}));
    run(&mut e, "mix.record_safe", json!({"track": "Kick"}));
    assert!(safe(&e, "Kick") && !armed(&e, "Kick"));
    for params in [json!({"track": "Kick"}), json!({"track": "Kick", "value": true})] {
        let why = e.execute("mix.record_arm", &params).unwrap_err().to_string();
        assert!(why.contains("Record Safe"), "{why}");
        assert!(!armed(&e, "Kick"));
    }
    run(&mut e, "mix.record_safe", json!({"track": "Kick"}));
    run(&mut e, "mix.record_arm", json!({"track": "Kick"}));
    assert!(armed(&e, "Kick"));
}

/// The others switch as if the safe track weren't there, also back off, and it is named in the result.
#[test]
fn arming_several_tracks_or_a_group_leaves_the_safe_one_out() {
    for grouped in [false, true] {
        let mut e = demo_engine();
        let targets = if grouped {
            run(&mut e, "track.group", json!({"tracks": ["Kick", "Snare"], "attributes": ["record"]}));
            json!(["Kick"])
        } else {
            json!(["Kick", "Snare"])
        };
        run(&mut e, "mix.record_safe", json!({"track": "Snare"}));
        let done = run(&mut e, "mix.record_arm", json!({"tracks": targets}));
        assert!(armed(&e, "Kick") && !armed(&e, "Snare"), "grouped: {grouped}");
        assert_eq!(done["record_safe"], json!([track(&e, "Snare")]));
        run(&mut e, "mix.record_arm", json!({"tracks": targets}));
        assert!(!armed(&e, "Kick"), "grouped: {grouped}");
    }
}

/// A track that can't record neither keeps the others from switching off nor hides the refusal.
#[test]
fn a_bus_among_the_tracks_has_no_say_in_arming() {
    let mut e = demo_engine();
    run(&mut e, "track.new", json!({"kind": "aux", "name": "Room"}));
    let both = json!({"tracks": ["Kick", "Room"]});
    run(&mut e, "mix.record_arm", both.clone());
    assert!(armed(&e, "Kick"));
    run(&mut e, "mix.record_arm", both.clone());
    assert!(!armed(&e, "Kick"));
    run(&mut e, "mix.record_safe", json!({"track": "Kick"}));
    assert!(e.execute("mix.record_arm", &both).is_err());
}

#[test]
fn a_value_that_is_no_switch_arms_nothing() {
    let mut e = demo_engine();
    assert!(e.execute("mix.record_arm", &json!({"track": "Kick", "value": "false"})).is_err());
    assert!(!armed(&e, "Kick"));
}

#[test]
fn resetting_the_edit_settings_keeps_tracks_protected() {
    let mut e = demo_engine();
    run(&mut e, "mix.record_safe", json!({"track": "Kick"}));
    run(&mut e, "setup.reset_edit_state", json!({}));
    assert!(safe(&e, "Kick") && !safe(&e, "Snare"));
    assert!(e.execute("mix.record_arm", &json!({"track": "Kick"})).is_err());
}

/// Arming is no undo step, so a track armed after Undo must not stay armed when Redo protects it again.
#[test]
fn undo_and_redo_of_record_safe_never_leave_a_safe_track_armed() {
    let mut e = demo_engine();
    run(&mut e, "mix.record_arm", json!({"tracks": ["Kick", "Snare"], "value": true}));
    run(&mut e, "mix.record_safe", json!({"track": "Kick"}));
    run(&mut e, "edit.undo", json!({}));
    assert!(!safe(&e, "Kick") && !armed(&e, "Kick"), "Undo gives the choice back, it doesn't arm");
    run(&mut e, "mix.record_arm", json!({"track": "Kick", "value": true}));
    run(&mut e, "edit.redo", json!({}));
    assert!(safe(&e, "Kick") && !armed(&e, "Kick"));
    assert!(armed(&e, "Snare"), "the other track stays as it is");
}

#[test]
fn record_safe_is_saved_and_goes_with_copies_of_the_track() {
    let dir = std::env::temp_dir().join(format!("sc-record-safe-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("song.scraft").to_string_lossy().into_owned();
    let mut e = demo_engine();
    run(&mut e, "session.save_as", json!({"path": path}));
    run(&mut e, "mix.record_safe", json!({"track": "Kick"}));
    assert!(e.is_dirty(), "a session with a newly protected track asks to be saved");
    run(&mut e, "session.save", json!({}));

    let mut opened = Engine::default();
    run(&mut opened, "session.open", json!({"path": path}));
    assert!(safe(&opened, "Kick") && !safe(&opened, "Snare"));
    run(&mut opened, "track.duplicate", json!({"tracks": ["Kick", "Snare"]}));
    assert!(safe(&opened, "Kick.dup") && !safe(&opened, "Snare.dup"));

    let mut other = Engine::default();
    run(&mut other, "session.new", json!({}));
    run(&mut other, "file.import_session_data", json!({"path": path, "tracks": ["Kick", "Snare"]}));
    assert!(safe(&other, "Kick") && !safe(&other, "Snare"));
    let _ = std::fs::remove_dir_all(&dir);
}

fn input(e: &Engine, name: &str) -> soundcraft_model::Route {
    e.session().track_by_name(name).unwrap().mixer.input.clone()
}

/// What a pass records is settled when it starts: a recording audio track put in Record Safe
/// leaves record but keeps the input its take file holds, against `track.input`, Undo and Redo,
/// also once it is released, until the next pass.
#[test]
fn a_recording_audio_track_put_in_record_safe_keeps_its_input_to_the_end_of_the_pass() {
    let mut e = demo_engine();
    run(&mut e, "track.input", json!({"tracks": ["Kick"], "input": "In 2"}));
    let recorded = input(&e, "Kick");
    run(&mut e, "mix.record_arm", json!({"track": "Kick", "value": true}));
    e.begin_record_pass();
    run(&mut e, "mix.record_safe", json!({"track": "Kick", "value": true}));
    assert!(safe(&e, "Kick") && !armed(&e, "Kick"));
    assert!(e.execute("track.input", &json!({"tracks": ["Kick"], "input": "In 3"})).is_err(), "its take file holds the input");
    e.undo();
    assert!(!safe(&e, "Kick"), "Undo released it");
    assert_eq!(input(&e, "Kick"), recorded, "released, it is still recorded");
    assert!(e.execute("track.input", &json!({"tracks": ["Kick"], "input": "In 3"})).is_err());
    e.undo();
    assert_eq!(input(&e, "Kick"), recorded, "Undo of the input change before the pass keeps it too");
    e.transport.recording = false;
    e.begin_record_pass();
    run(&mut e, "track.input", json!({"tracks": ["Kick"], "input": "In 3"}));
    assert_ne!(input(&e, "Kick"), recorded, "the next pass doesn't record it");
}

/// Redo protecting a track armed during a pass leaves its take, and so its input, as they are.
#[test]
fn redo_of_record_safe_during_a_pass_keeps_the_recording_audio_tracks_input() {
    let mut e = demo_engine();
    run(&mut e, "mix.record_safe", json!({"track": "Kick", "value": true}));
    e.undo();
    run(&mut e, "mix.record_arm", json!({"track": "Kick", "value": true}));
    e.begin_record_pass();
    e.redo();
    assert!(safe(&e, "Kick") && !armed(&e, "Kick"));
    assert!(e.execute("track.input", &json!({"tracks": ["Kick"], "input": "In 3"})).is_err(), "its take file holds the input");
    assert!(e.safe_takes().contains(&track(&e, "Kick")));
    e.transport.recording = false;
    assert!(e.safe_takes().is_empty(), "outside a pass nothing records");
}
