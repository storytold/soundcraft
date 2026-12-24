//! A take being recorded is never replaced or quit away from.
use serde_json::json;
use soundcraft_engine::{Engine, EngineError};

#[test]
fn nothing_replaces_or_quits_a_session_while_it_records() {
    let mut e = Engine::default();
    let track = e.execute("track.new", &json!({})).unwrap()["tracks"][0].as_u64().unwrap();
    e.transport.recording = true;
    for (id, params) in [
        ("session.new", json!({})),
        ("session.open", json!({"path": "Song.scraft"})),
        ("session.close", json!({})),
        ("session.revert", json!({})),
        ("app.quit", json!({})),
    ] {
        assert!(matches!(e.execute(id, &params), Err(EngineError::Disabled(_, why)) if why == "stop recording first"), "{id}");
    }
    assert!(e.execute("track.rename", &json!({"track": track, "name": "Take"})).is_ok(), "editing goes on");
    e.transport.recording = false;
    assert!(e.execute("session.close", &json!({})).is_ok());
}

/// Play Edit, Play Timeline and Half-Speed Playback start playback over somewhere else, and with an end: a take would go
/// there with them, and stop with them.
#[test]
fn what_starts_playback_over_waits_for_the_take() {
    let mut e = Engine::default();
    let commands = ["transport.play_selection", "edit.play_timeline", "transport.half_speed"];
    e.transport.recording = true;
    for id in commands {
        assert!(e.blocked_while_recording(id), "{id}: the menu item is greyed out");
        assert!(matches!(e.execute(id, &json!({})), Err(EngineError::Disabled(_, why)) if why == "stop recording first"), "{id}");
    }
    assert_eq!(e.transport_requests, [], "the playhead stays with the take, too");
    e.transport.recording = false;
    for id in commands {
        assert!(e.execute(id, &json!({})).is_ok(), "{id}");
    }
}

/// During a record pass the Track menu's commands that add, duplicate, delete, split, merge,
/// commit or bounce tracks wait for Stop, and so does an undo or redo that would take a track away, whether or not that
/// track is in record. An undo that
/// leaves the tracks goes on.
#[test]
fn a_record_pass_keeps_its_tracks() {
    let disabled = |r: Result<serde_json::Value, EngineError>| matches!(r, Err(EngineError::Disabled(_, why)) if why == "stop recording first");
    let mut e = Engine::default();
    let keys = e.execute("track.new", &json!({"name": "Keys", "kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
    e.execute("mix.record_arm", &json!({"tracks": [keys], "value": true})).unwrap();
    let spare = e.execute("track.new", &json!({"name": "Spare"})).unwrap()["tracks"][0].as_u64().unwrap();
    e.execute("track.rename", &json!({"track": keys, "name": "Lead"})).unwrap();
    e.transport.recording = true;
    for (id, params) in [
        ("track.new", json!({"kind": "audio"})),
        ("track.duplicate", json!({"tracks": [keys]})),
        ("track.delete", json!({"tracks": [keys]})),
        ("track.create_click", json!({})),
        ("track.split_into_mono", json!({"tracks": [keys]})),
        ("track.extract_midi", json!({"tracks": [keys]})),
        ("track.move_to_new_folder", json!({"tracks": [keys], "name": "Folder"})),
        ("track.merge_to_stereo", json!({"tracks": [keys, spare]})),
        ("track.commit", json!({"tracks": [keys]})),
        ("track.bounce", json!({"tracks": [keys]})),
    ] {
        assert!(e.blocked_while_recording(id), "{id}: the menu item is greyed out");
        assert!(disabled(e.execute(id, &params)), "{id}");
    }
    assert_eq!(e.session().tracks.len(), 2, "the tracks are still there");
    // The last step (the rename) leaves the tracks: it is undone during the pass.
    assert!(!e.blocked_while_recording("edit.undo"));
    assert_eq!(e.execute("edit.undo", &json!({})).unwrap()["undone"], true);
    // The steps before made the tracks: undoing them waits for Stop.
    assert!(e.blocked_while_recording("edit.undo"), "the menu item is greyed out");
    assert!(disabled(e.execute("edit.undo", &json!({}))));
    assert_eq!(e.session().tracks.len(), 2);
    e.transport.recording = false;
    assert_eq!(e.execute("edit.undo", &json!({})).unwrap()["undone"], true, "after Stop it can be undone");
    assert_eq!(e.session().tracks.len(), 1);
    // A redo that would take a track away waits for Stop as well.
    e.execute("track.delete", &json!({"tracks": [keys]})).unwrap();
    e.execute("edit.undo", &json!({})).unwrap();
    e.transport.recording = true;
    assert!(disabled(e.execute("edit.redo", &json!({}))));
    assert_eq!(e.session().tracks.len(), 1);
}
