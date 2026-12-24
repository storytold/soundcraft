//! Copies of a MIDI or instrument track play their notes as the track does, with its MIDI Real-Time Properties and its
//! MIDI Track Offset, and its keys have the same names.

use serde_json::{Map, Value, json};
use soundcraft_engine::{Engine, demo::demo_engine};

/// The demo session with Keys played a fifth higher, softer, shorter, a bit later and 10 ms late, and one of its keys named.
fn keys_changed() -> Engine {
    let mut e = demo_engine();
    e.execute("event.midi_rtp", &json!({"tracks": ["Keys"], "transpose": 7, "velocity": -10, "duration": 50, "delay": 120})).unwrap();
    e.execute("event.midi_track_offsets", &json!({"track": "Keys", "offset": 480})).unwrap();
    e.execute("midi.key_names", &json!({"track": "Keys", "names": {"36": "Thumb = low"}})).unwrap();
    e
}

fn key_names(e: &mut Engine, track: &Value) -> Value {
    e.execute("midi.key_names", &json!({"track": track})).unwrap()["names"].clone()
}

/// The Real-Time Properties and the Track Offset of `track`.
fn midi_settings(e: &mut Engine, track: &Value) -> (Map<String, Value>, Value) {
    let all = e.execute("event.midi_rtp", &json!({"tracks": []})).unwrap()["rtp"].clone();
    let of_track = |(key, value): (&String, &Value)| Some((key.strip_prefix(&format!("{track}."))?.to_string(), value.clone()));
    let offsets = e.execute("event.midi_track_offsets", &json!({})).unwrap()["offsets"].clone();
    let offset = offsets.as_array().unwrap().iter().find(|o| o["track"] == *track).unwrap()["offset"].clone();
    (all.as_object().unwrap().iter().filter_map(of_track).collect(), offset)
}

#[test]
fn a_duplicate_track_has_the_midi_settings_of_its_track() {
    let mut e = keys_changed();
    let keys = json!(e.session().track_by_name("Keys").unwrap().id);
    let copy = e.execute("track.duplicate", &json!({"tracks": ["Keys"]})).unwrap()["tracks"][0].clone();
    let settings = midi_settings(&mut e, &keys);
    assert_eq!(settings.0.len(), 4);
    assert_eq!(midi_settings(&mut e, &copy), settings);
    assert_eq!(key_names(&mut e, &copy), json!({"36": "Thumb = low"}));
}

/// The offset stays the same time in a session at another sample rate.
#[test]
fn an_imported_track_has_the_midi_settings_it_had_in_its_session() {
    let dir = std::env::temp_dir().join(format!("sc-import-midi-settings-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("donor.scraft").to_string_lossy().into_owned();
    let mut donor = keys_changed();
    donor.execute("session.save_as", &json!({"path": path})).unwrap();
    let keys = json!(donor.session().track_by_name("Keys").unwrap().id);
    let mut e = Engine::default();
    e.execute("session.new", &json!({"sample_rate": 96_000})).unwrap();
    let imported = e.execute("file.import_session_data", &json!({"path": path, "tracks": ["Keys"]})).unwrap()["tracks"][0].clone();
    assert_eq!(midi_settings(&mut e, &imported), (midi_settings(&mut donor, &keys).0, json!(960.0)));
    assert_eq!(key_names(&mut e, &imported), json!({"36": "Thumb = low"}));
    let _ = std::fs::remove_dir_all(&dir);
}
