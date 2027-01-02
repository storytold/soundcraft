use serde_json::json;
use soundcraft_engine::Engine;
use soundcraft_model::{ChannelFormat, Session, TrackKind};

fn engine_with_keys() -> Engine {
    let mut session = Session::default();
    session.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let mut engine = Engine::new(session);
    for (at, key) in [(10, "C major"), (48000, "D major"), (100000, "E major")] {
        engine.execute("event.add_key_change", &json!({"key": key, "at": at})).unwrap();
    }
    engine
}

fn keys(engine: &Engine) -> Vec<(u64, String)> {
    engine.session().key_signatures.iter().map(|(at, k)| (*at as u64, k.clone())).collect()
}

fn k(at: u64, key: &str) -> (u64, String) {
    (at, key.to_string())
}

#[test]
fn insert_time_moves_key_signatures() {
    let mut engine = engine_with_keys();
    let original = keys(&engine);
    engine.execute("event.insert_time", &json!({"start": 48000, "length": 1000})).unwrap();
    assert_eq!(keys(&engine), vec![k(10, "C major"), k(49000, "D major"), k(101000, "E major")]);
    engine.undo();
    assert_eq!(keys(&engine), original);
}

/// The music behind the cut keeps its key, also when the change to it was cut out.
#[test]
fn cut_time_moves_key_signatures_and_keeps_the_key_after_the_cut() {
    let (c, d, e_major) = ("C major", "D major", "E major");
    for (start, end, expected) in [
        (20, 60_000, vec![k(10, c), k(20, d), k(40_020, e_major)]),
        // From the start of the session, where nothing before the cut has a key.
        (0, 60_000, vec![k(0, d), k(40_000, e_major)]),
        // Every change is cut out.
        (0, 120_000, vec![k(0, e_major)]),
        // The next change lands on the cut.
        (20, 100_000, vec![k(10, c), k(20, e_major)]),
        // No change is cut out.
        (20, 40_000, vec![k(10, c), k(8_020, d), k(60_020, e_major)]),
    ] {
        let mut engine = engine_with_keys();
        let original = keys(&engine);
        engine.execute("event.cut_time", &json!({"start": start, "end": end})).unwrap();
        assert_eq!(keys(&engine), expected, "{start} to {end} cut");
        engine.undo();
        assert_eq!(keys(&engine), original);
    }
    // Cutting out a passage in another key leaves no change where the keys on both sides are the same.
    let mut engine = engine_with_keys();
    engine.session_mut().key_signatures = [(10, c), (48_000, d), (50_000, c)].map(|(at, key)| (at, key.to_string())).to_vec();
    engine.execute("event.cut_time", &json!({"start": 20, "end": 60_000})).unwrap();
    assert_eq!(keys(&engine), vec![k(10, c)]);
}

#[test]
fn a_key_change_is_edited_moved_and_removed_one_undo_step_each() {
    let mut engine = engine_with_keys();
    let original = keys(&engine);
    for (command, params, after) in [
        ("event.key_change_edit", json!({"at": 48000, "key": "f# minor"}), vec![k(10, "C major"), k(48000, "F# minor"), k(100000, "E major")]),
        ("event.key_change_edit", json!({"at": 48000, "to": 200000}), vec![k(10, "C major"), k(100000, "E major"), k(200000, "D major")]),
        ("event.key_change_remove", json!({"at": 48000}), vec![k(10, "C major"), k(100000, "E major")]),
    ] {
        engine.execute(command, &params).unwrap();
        assert_eq!(keys(&engine), after, "{command} {params}");
        engine.undo();
        assert_eq!(keys(&engine), original, "Undo takes back {command} {params}");
    }
}

#[test]
fn a_key_change_that_cannot_be_made_is_refused_and_changes_nothing() {
    let mut engine = engine_with_keys();
    let original = keys(&engine);
    for (command, params) in [
        ("event.add_key_change", json!({"key": "H major", "at": 5})),
        ("event.add_key_change", json!({"key": 7, "at": 5})),
        ("event.add_key_change", json!({"key": "D major", "at": -5})),
        ("event.key_change_edit", json!({"at": 48000, "to": -5})),
        ("event.key_change_edit", json!({"at": 48000, "key": "loud"})),
        ("event.key_change_edit", json!({"at": 48000, "to": 100000})),
        ("event.key_change_edit", json!({"at": 48001, "key": "A minor"})),
        ("event.key_change_edit", json!({"key": "A minor"})),
        ("event.key_change_remove", json!({"at": 48001})),
        ("event.key_change_remove", json!({})),
    ] {
        assert!(engine.execute(command, &params).is_err(), "{command} {params}");
        assert_eq!(keys(&engine), original, "{command} {params}");
    }
}

/// A session file can hold two changes at one place. The last one is in force and shown, so that is the one to edit.
#[test]
fn of_two_key_changes_at_one_place_the_one_in_force_is_edited() {
    let mut engine = engine_with_keys();
    engine.session_mut().key_signatures = vec![(48000, "C major".to_owned()), (48000, "D major".to_owned())];
    engine.execute("event.key_change_edit", &json!({"at": 48000, "key": "E major"})).unwrap();
    assert_eq!(keys(&engine), [k(48000, "C major"), k(48000, "E major")]);
    // Adding the one in force clears the other one, so that can't come back when this one is removed or moved.
    engine.execute("event.add_key_change", &json!({"at": 48000, "key": "E major"})).unwrap();
    assert_eq!(keys(&engine), [k(48000, "E major")]);
    engine.session_mut().key_signatures = vec![(48000, "C major".to_owned()), (48000, "E major".to_owned())];
    // Adding the one that isn't in force puts it in force.
    engine.execute("event.add_key_change", &json!({"at": 48000, "key": "C major"})).unwrap();
    assert_eq!(keys(&engine), [k(48000, "C major")]);
}

/// Sessions saved before unknown text was refused keep it, and such a change can still be moved, changed and removed.
#[test]
fn a_key_change_with_older_free_text_can_still_be_edited() {
    let mut engine = engine_with_keys();
    engine.session_mut().key_signatures = vec![(500, "my key".into())];
    engine.execute("event.key_change_edit", &json!({"at": 500, "to": 900})).unwrap();
    assert_eq!(keys(&engine), vec![k(900, "my key")], "moving keeps the text");
    engine.execute("event.key_change_edit", &json!({"at": 900, "key": "Bbm"})).unwrap();
    assert_eq!(keys(&engine), vec![k(900, "Bb minor")]);
}

#[test]
fn midi_export_writes_the_key_changes_at_their_ticks() {
    let mut engine = soundcraft_engine::demo::demo_engine();
    // Two flats, three sharps, and both ends of the range a MIDI file has.
    let changes = [(0, "Bb major", -2, false), (48_000, "F# minor", 3, true), (96_000, "Cb major", -7, false), (144_000, "A# minor", 7, true)];
    for (at, key, ..) in changes {
        engine.execute("event.add_key_change", &json!({"key": key, "at": at})).unwrap();
    }
    // A session file can hold text that names no key signature: a MIDI file has no place for it.
    engine.session_mut().key_signatures.push((192_000, "my own key".into()));
    let s = engine.session();
    let expected: Vec<_> = changes.map(|(at, _, sharps, minor)| (s.tempo.samples_to_ticks(at, s.sample_rate), sharps, minor)).to_vec();
    let file = soundcraft_midi::read_smf(&soundcraft_engine::io::export_midi(&engine, None).unwrap()).unwrap();
    assert_eq!(file.key_sigs, expected);
}
