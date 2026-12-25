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
