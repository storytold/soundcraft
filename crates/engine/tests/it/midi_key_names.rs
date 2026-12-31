//! `midi.key_names`: names for the keys of one MIDI track, kept with the session.
use serde_json::{Value, json};
use soundcraft_engine::Engine;

fn two_tracks() -> Engine {
    let mut e = Engine::default();
    for name in ["Drums", "Bass"] {
        e.execute("track.new", &json!({"kind": "midi", "name": name})).unwrap();
    }
    e
}

fn run(e: &mut Engine, params: Value) -> Value {
    e.execute("midi.key_names", &params).unwrap()["names"].clone()
}

#[test]
fn a_track_keeps_the_names_of_its_keys_through_undo_and_a_save() {
    let mut e = two_tracks();
    let named = json!({"36": "Boom", "38": "Crack snare top"});
    assert_eq!(run(&mut e, json!({"track": "Drums", "names": {"36": " Boom\n", "38": "Crack\u{2028}snare\ttop", "40": " "}})), named, "on one line");
    assert_eq!(run(&mut e, json!({"track": "Bass"})), json!({}), "another track");
    let steps = e.undo_history().len();
    assert_eq!(run(&mut e, json!({"track": "Drums", "names": {"36": "Boom"}})), named);
    assert_eq!(e.undo_history().len(), steps, "the same name again is no undo step");
    assert_eq!(run(&mut e, json!({"track": "Drums", "names": {"36": null}})), json!({"38": "Crack snare top"}));
    e.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(run(&mut e, json!({"track": "Drums"})), named, "undone");

    let dir = std::env::temp_dir().join(format!("sc-key-names-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("named.scraft").to_string_lossy().into_owned();
    e.execute("session.save_as", &json!({"path": path})).unwrap();
    let mut opened = Engine::default();
    opened.execute("session.open", &json!({"path": path})).unwrap();
    assert_eq!(run(&mut opened, json!({"track": "Drums"})), named, "saved");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_track_made_from_the_notes_of_another_has_the_names_of_its_keys() {
    let named = json!({"36": "Boom", "38": "Crack snare"});
    for command in ["track.extract_midi", "event.select_split_notes"] {
        let mut e = two_tracks();
        run(&mut e, json!({"track": "Drums", "names": named}));
        let clip = e.execute("midi.new_clip", &json!({"track": "Drums", "start": 0, "end": 96_000})).unwrap()["clip"].clone();
        e.execute("midi.step_set", &json!({"clip": clip, "pitch": 38, "step": 0, "on": true})).unwrap();
        e.execute("edit.select", &json!({"tracks": ["Drums"], "clips": [clip]})).unwrap();
        e.execute(command, &json!({"pitch_from": 38, "pitch_to": 38, "action": "split"})).unwrap();
        let new = e.session().tracks.iter().map(|t| t.id).max().unwrap();
        assert_eq!(run(&mut e, json!({"track": new})), named, "{command}");
    }
}

#[test]
fn the_names_of_a_track_that_is_left_out_or_deleted_go_with_it() {
    let mut e = two_tracks();
    for (track, name) in [("Drums", "Boom"), ("Bass", "Slap")] {
        run(&mut e, json!({"track": track, "names": {"36": name}}));
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("part.scraft").to_string_lossy().into_owned();
    e.execute("file.export_selected_tracks_as_session", &json!({"path": path, "tracks": ["Drums"]})).unwrap();
    let mut part = Engine::default();
    part.execute("session.open", &json!({"path": path})).unwrap();
    assert_eq!(run(&mut part, json!({"track": "Drums"})), json!({"36": "Boom"}));
    let kept = |e: &Engine| e.session().edit.flags.iter().any(|flag| flag.contains("Slap"));
    assert!(!kept(&part) && kept(&e), "Selected Tracks as New Session leaves them out, the open session has them");
    e.execute("track.delete", &json!({"tracks": ["Bass"]})).unwrap();
    assert!(!kept(&e), "deleted");
    assert_eq!(run(&mut e, json!({"track": "Drums"})), json!({"36": "Boom"}));
    e.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(run(&mut e, json!({"track": "Bass"})), json!({"36": "Slap"}), "undone");
}

#[test]
fn names_a_session_file_has_are_read_tidied_and_reading_changes_nothing() {
    let mut e = two_tracks();
    e.execute("track.new", &json!({"kind": "audio", "name": "Vocal"})).unwrap();
    let id = |e: &Engine, name: &str| e.session().track_by_name(name).unwrap().id;
    let (drums, vocal) = (id(&e, "Drums"), id(&e, "Vocal"));
    let long = "Boom ".repeat(100_000);
    for name in [format!("36=\n {long}"), "037=Stick".into(), "38=".into(), "39= \u{7}".into(), "128=High".into(), "x=Low".into()] {
        e.session_mut().edit.flags.insert(format!("midi.key_name.{}.{name}", drums.0));
    }
    e.execute("edit.select", &json!({"tracks": [vocal, drums]})).unwrap();
    let (steps, before) = (e.undo_history().len(), e.session().edit.clone());
    let names = run(&mut e, json!({}));
    assert_eq!(names.as_object().unwrap().keys().collect::<Vec<_>>(), ["36", "37"], "of the first selected MIDI track");
    let boom = names["36"].as_str().unwrap();
    assert!(boom.starts_with("Boom Boom") && boom.len() < 100 && !boom.ends_with(' '), "{boom:?}");
    assert_eq!((e.undo_history().len(), &e.session().edit), (steps, &before));
    assert_eq!(run(&mut e, json!({"names": {"36": boom}})), names, "a name it gave is one it takes");
    assert_eq!(e.undo_history().len(), steps);
}

#[test]
fn the_general_midi_drum_names_leave_a_name_of_your_own_alone() {
    let mut e = two_tracks();
    run(&mut e, json!({"track": "Drums", "names": {"36": "Boom", "100": "Riser"}}));
    let names = run(&mut e, json!({"track": "Drums", "general_midi": true}));
    assert_eq!((&names["36"], &names["100"]), (&json!("Boom"), &json!("Riser")));
    assert_eq!(names["38"], json!(soundcraft_midi::gm_drum_name(38)));
    assert_eq!(run(&mut e, json!({"track": "Drums", "clear": true, "names": {"40": "Rim"}})), json!({"40": "Rim"}));
}

#[test]
fn a_wrong_key_name_or_track_changes_nothing() {
    let mut e = two_tracks();
    e.execute("track.new", &json!({"kind": "audio", "name": "Vocal"})).unwrap();
    run(&mut e, json!({"track": "Drums", "names": {"36": "Boom"}}));
    for wrong in [
        json!({"track": "Drums", "clear": true, "names": {"128": "High"}}),
        json!({"track": "Drums", "clear": true, "names": {"C1": "Kick"}}),
        json!({"track": "Drums", "clear": true, "names": {"36": 7}}),
        json!({"track": "Drums", "clear": true, "names": ["Kick"]}),
        json!({"track": "Drums", "clear": "yes"}),
        json!({"track": "Vocal", "names": {"36": "Boom"}}),
    ] {
        assert!(e.execute("midi.key_names", &wrong).is_err(), "{wrong}");
        assert_eq!(run(&mut e, json!({"track": "Drums"})), json!({"36": "Boom"}), "{wrong}");
    }
}
