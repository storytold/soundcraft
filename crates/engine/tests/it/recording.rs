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
    assert!(e.execute("session.close", &json!({"replace": true})).is_ok());
}

/// The commands that start playback over somewhere else, three of them with an end: a take would go there with them, and
/// stop with them.
fn what_starts_playback_over() -> [(&'static str, serde_json::Value); 4] {
    [
        ("transport.play_selection", json!({})),
        ("edit.play_timeline", json!({})),
        ("transport.half_speed", json!({})),
        ("transport.play", json!({"from": 48_000})),
    ]
}

/// A script can queue all three commands before the host takes any of them.
#[test]
fn record_ready_queued_play_protects_the_take_from_a_restart() {
    for (id, params) in what_starts_playback_over() {
        let mut e = Engine::default();
        e.execute("track.new", &json!({})).unwrap();
        e.execute("mix.record_arm", &json!({"value": true})).unwrap();
        e.execute("transport.record_ready", &json!({})).unwrap();
        assert!(!e.blocked_while_recording(id), "armed only: {id}");
        e.execute("transport.play", &json!({})).unwrap();
        let before = e.transport_requests.clone();
        let result = e.execute(id, &params);
        assert!(matches!(result, Err(EngineError::Disabled(_, why)) if why == "stop recording first"), "{id}");
        assert_eq!(e.transport_requests, before, "{id} must not queue a restart");
        e.execute("transport.stop", &json!({})).unwrap();
        assert!(e.execute(id, &params).is_ok(), "{id} after Stop");
    }
}

/// What refuses or warns about a Record that waits for the host does so for a pass that Play starts in Record Ready.
#[test]
fn a_pass_waiting_in_record_ready_counts_as_a_waiting_record() {
    for start in [&["transport.record"][..], &["transport.record_ready", "transport.play"][..]] {
        let mut e = Engine::default();
        let keys = e.execute("track.new", &json!({"kind": "instrument", "name": "Keys"})).unwrap()["tracks"][0].clone();
        let clip = e.execute("midi.new_clip", &json!({"track": keys, "start": 0})).unwrap()["clip"].clone();
        e.execute("mix.record_arm", &json!({"tracks": [keys], "value": true})).unwrap();
        e.execute("markers.add", &json!({"name": "Verse", "at": 96_000})).unwrap();
        for id in start {
            e.execute(id, &json!({})).unwrap();
            assert!(soundcraft_engine::cmd::needs_window(id), "{id}");
        }
        let waiting = e.transport_requests.clone();
        for id in ["markers.next", "markers.previous"] {
            assert!(e.execute(id, &json!({})).is_err(), "{start:?}: {id} would end the take");
        }
        let fret = json!({"clip": clip, "string": 1, "fret": 3});
        assert!(e.execute("midi.fret_write", &fret).is_err(), "{start:?}: a write at the insertion point");
        assert_eq!(e.transport_requests, waiting, "{start:?}");
    }
}

/// The Record button says which tracks can't be recorded, as Record does, unless it only disarms.
#[test]
fn record_ready_names_the_tracks_that_cannot_be_recorded() {
    let mut e = Engine::default();
    let tracks = json!([e.execute("track.new", &json!({"name": "Vox"})).unwrap()["tracks"][0]]);
    e.execute("track.input", &json!({"tracks": tracks, "input": "Mix", "create_bus": true})).unwrap();
    e.execute("mix.record_arm", &json!({"tracks": tracks, "value": true})).unwrap();
    e.execute("track.output", &json!({"tracks": tracks, "output": "Mix"})).unwrap();
    let ready = e.execute("transport.record_ready", &json!({})).unwrap();
    assert!(ready["warnings"][0].as_str().is_some_and(|w| w.contains("Vox")), "{ready}");
    e.transport_requests.clear();
    assert_eq!(ready, e.execute("transport.record", &json!({})).unwrap());
    // Pressed again from stop it only disarms: nothing to warn about.
    e.transport_requests.clear();
    e.execute("transport.record_ready", &json!({})).unwrap();
    assert_eq!(e.execute("transport.record_ready", &json!({})).unwrap(), json!({}));
}

/// Half-Speed is refused in Record Ready, judged by the requests still waiting: a Record button queued before it
/// arms, and a Stop queued after that disarms again.
#[test]
fn half_speed_is_refused_in_record_ready_after_the_waiting_requests() {
    for (before, refused) in [(&["transport.record_ready"][..], true), (&["transport.record_ready", "transport.stop"][..], false)] {
        let mut e = Engine::default();
        e.execute("track.new", &json!({})).unwrap();
        e.execute("mix.record_arm", &json!({"value": true})).unwrap();
        for id in before {
            e.execute(id, &json!({})).unwrap();
        }
        let result = e.execute("transport.half_speed", &json!({}));
        assert_eq!(result.is_err(), refused, "{before:?}: {result:?}");
    }
}

#[test]
fn what_starts_playback_over_waits_for_the_take() {
    let mut e = Engine::default();
    e.transport.recording = true;
    for (id, params) in what_starts_playback_over() {
        assert!(matches!(e.execute(id, &params), Err(EngineError::Disabled(_, why)) if why == "stop recording first"), "{id}");
        // Play without a position does nothing while playing: it is not greyed out.
        assert_eq!(e.blocked_while_recording(id), id != "transport.play", "{id}");
    }
    assert_eq!(e.transport_requests, [], "the playhead stays with the take, too");
    e.transport.recording = false;
    for (id, params) in what_starts_playback_over() {
        assert!(e.execute(id, &params).is_ok(), "{id}");
    }
}

/// A script's commands can come faster than the host takes their requests up. What starts playback over goes by the
/// requests before it: it doesn't wait for a take that one of them ends, and does for one that a Record starts.
#[test]
fn what_starts_playback_over_goes_by_the_requests_before_it() {
    let requests: [(bool, &[&str], bool); 11] = [
        (true, &["transport.stop"], true),
        (true, &["transport.pause"], true),
        (true, &["transport.toggle"], true),
        (true, &["transport.record"], true),
        (true, &["transport.stop", "transport.record"], false),
        (false, &["transport.record"], false),
        // A jump ends the take.
        (true, &["transport.rtz"], true),
        (true, &["transport.go_to_end"], true),
        (true, &["transport.fast_forward"], true),
        (true, &["transport.rtz", "transport.record"], false),
        (false, &["transport.record", "transport.rtz"], true),
    ];
    for (recording, before, goes_on) in requests {
        for (id, params) in what_starts_playback_over() {
            let mut e = Engine::default();
            (e.transport.playing, e.transport.recording) = (recording, recording);
            for request in before {
                e.execute(request, &json!({})).unwrap();
            }
            assert_eq!(e.execute(id, &params).is_ok(), goes_on, "recording: {recording}, {before:?}, then {id}");
        }
    }
}

/// A script reads from the list which commands it can run: what waits for the take is off there, with the reason.
#[test]
fn the_command_list_shows_what_waits_for_the_take() {
    let mut e = Engine::default();
    for (recording, listed) in [(true, json!([false, "stop recording first"])), (false, json!([true, null]))] {
        e.transport.recording = recording;
        let list = e.execute("engine.commands", &json!({})).unwrap();
        let entry = |id: &str| list.as_array().unwrap().iter().find(|c| c["id"] == id).map(|c| json!([c["enabled"], c["disabled_reason"]])).unwrap();
        for id in ["transport.play_selection", "edit.play_timeline", "transport.half_speed", "session.new"] {
            assert_eq!(entry(id), listed, "{id}, recording: {recording}");
        }
        assert_eq!(entry("transport.play"), json!([true, null]), "without a position it does nothing while playing");
    }
}

/// Stop only asks the host to end the take. Until it has, the session with the take can't be replaced.
#[test]
fn a_new_session_waits_until_the_take_has_ended() {
    let mut e = Engine::default();
    e.transport.recording = true;
    e.execute("transport.stop", &json!({})).unwrap();
    assert!(e.blocked_while_recording("session.new"));
    e.transport.recording = false;
    assert!(!e.blocked_while_recording("session.new"));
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

/// Deleting an unused playlist moves the shown playlist to another index, not to another
/// playlist: undoing or redoing that during a pass goes on.
#[test]
fn undoing_a_deleted_unused_playlist_goes_on_during_a_pass() {
    let mut e = Engine::default();
    let vox = e.execute("track.new", &json!({"name": "Vox"})).unwrap()["tracks"][0].as_u64().unwrap();
    e.execute("track.playlist_new", &json!({"tracks": [vox]})).unwrap();
    e.execute("track.playlist_delete_unused", &json!({"tracks": [vox]})).unwrap();
    let shown = |e: &Engine| {
        let t = &e.session().tracks[0];
        (t.playlists.len(), t.playlists[t.active_playlist].name.clone())
    };
    assert_eq!(shown(&e), (1, "Vox.02".to_string()));
    e.transport.recording = true;
    assert!(!e.blocked_while_recording("edit.undo"));
    assert_eq!(e.execute("edit.undo", &json!({})).unwrap()["undone"], true);
    assert_eq!(shown(&e), (2, "Vox.02".to_string()), "the same playlist is shown");
    assert!(!e.blocked_while_recording("edit.redo"));
    e.execute("edit.redo", &json!({})).unwrap();
    assert_eq!(shown(&e), (1, "Vox.02".to_string()));
    // Undoing New Playlist would show another one: that still waits for Stop.
    e.execute("edit.undo", &json!({})).unwrap();
    assert!(e.blocked_while_recording("edit.undo"));
}
