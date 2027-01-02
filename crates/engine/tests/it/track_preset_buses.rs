//! A track preset's sends find their bus by name when recalled, since bus ids are per session. As
//! in Pro Tools, a bus the session doesn't have is made with the preset's name and format.

use serde_json::{Value, json};
use soundcraft_engine::Engine;
use soundcraft_model::{ChannelFormat, Route};

fn preset_path(name: &str) -> String {
    std::env::temp_dir().join(format!("sc-preset-buses-{name}-{}.json", std::process::id())).to_string_lossy().into_owned()
}

/// A session where "Vox" sends A to `bus` (made after other ids were taken), saved as a preset.
fn save_vox_sending_to(bus: &str, format: ChannelFormat, name: &str) -> String {
    let mut e = Engine::default();
    // Tracks and buses share one id counter: these give the saved bus an id that differs from the
    // same-named bus in `session_with`, so the tests see whether recall matches by name.
    e.execute("track.new", &json!({"count": 3})).unwrap();
    e.execute("track.new", &json!({"name": "Vox"})).unwrap();
    e.session_mut().add_bus(bus, format);
    e.execute("mix.send", &json!({"track": "Vox", "slot": 0, "bus": bus, "level_db": -6.0})).unwrap();
    let path = preset_path(name);
    e.execute("track.save_preset", &json!({"path": path, "track": "Vox"})).unwrap();
    path
}

/// A fresh session with one track, "Lead", and the given buses.
fn session_with(buses: &[&str]) -> Engine {
    let mut e = Engine::default();
    for b in buses {
        e.session_mut().add_bus(b, ChannelFormat::Stereo);
    }
    e.execute("track.new", &json!({"name": "Lead"})).unwrap();
    e
}

fn send_a(e: &Engine) -> Option<(Route, f32)> {
    e.session().track_by_name("Lead").unwrap().mixer.sends[0].as_ref().map(|s| (s.target.clone(), s.level_db))
}

#[test]
fn a_send_is_recalled_onto_the_bus_of_the_same_name() {
    let path = save_vox_sending_to("Verb", ChannelFormat::Stereo, "same-name");
    let mut e = session_with(&["Drums", "Verb"]);
    let verb = e.session().bus_by_name("Verb").unwrap().id;
    let r = e.execute("track.load_preset", &json!({"path": path, "tracks": ["Lead"]})).unwrap();
    assert_eq!(send_a(&e), Some((Route::Bus(verb), -6.0)));
    assert_eq!(e.session().busses.len(), 2, "no bus is made");
    assert_eq!((&r["created_buses"], &r["skipped_sends"]), (&json!([]), &json!([])));
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_missing_bus_is_made_with_the_presets_name_and_format_in_the_same_undo_step() {
    let path = save_vox_sending_to("Vocal Verb", ChannelFormat::Mono, "missing");
    let mut e = session_with(&["Verb"]);
    let r = e.execute("track.load_preset", &json!({"path": path, "tracks": ["Lead"]})).unwrap();
    let bus = e.session().bus_by_name("Vocal Verb").cloned().expect("the bus is made");
    assert_eq!(bus.format, ChannelFormat::Mono);
    assert_eq!(send_a(&e), Some((Route::Bus(bus.id), -6.0)));
    assert_eq!(r["created_buses"], json!(["Vocal Verb"]));
    e.execute("edit.undo", &json!({})).unwrap();
    assert!(e.session().bus_by_name("Vocal Verb").is_none() && send_a(&e).is_none(), "one Undo takes back the bus and the send");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_preset_saved_without_bus_names_leaves_its_bus_sends_out() {
    let path = save_vox_sending_to("Verb", ChannelFormat::Stereo, "old");
    let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    v.as_object_mut().unwrap().remove("send_buses");
    std::fs::write(&path, v.to_string()).unwrap();
    let mut e = session_with(&["Verb"]);
    let r = e.execute("track.load_preset", &json!({"path": path, "tracks": ["Lead"]})).unwrap();
    assert_eq!(send_a(&e), None, "its bus id means nothing in another session");
    assert_eq!(r["skipped_sends"], json!(["a"]));
    let _ = std::fs::remove_file(&path);
}

/// With one send whose bus is there and one whose bus isn't, each slot gets its own bus, and two
/// sends to the same missing bus make it once.
#[test]
fn found_and_missing_buses_in_one_preset_are_matched_slot_by_slot() {
    let mut src = Engine::default();
    src.execute("track.new", &json!({"count": 3})).unwrap();
    src.execute("track.new", &json!({"name": "Vox"})).unwrap();
    for b in ["Room", "Verb"] {
        src.session_mut().add_bus(b, ChannelFormat::Stereo);
    }
    for (slot, bus) in [(0, "Room"), (1, "Room"), (2, "Verb")] {
        src.execute("mix.send", &json!({"track": "Vox", "slot": slot, "bus": bus})).unwrap();
    }
    let path = preset_path("mixed");
    src.execute("track.save_preset", &json!({"path": path, "track": "Vox"})).unwrap();
    let mut e = session_with(&["Verb"]);
    let r = e.execute("track.load_preset", &json!({"path": path, "tracks": ["Lead"]})).unwrap();
    let (room, verb) = (e.session().bus_by_name("Room").unwrap().id, e.session().bus_by_name("Verb").unwrap().id);
    let targets: Vec<Option<Route>> =
        e.session().track_by_name("Lead").unwrap().mixer.sends[..3].iter().map(|s| s.as_ref().map(|s| s.target.clone())).collect();
    assert_eq!(targets, [Some(Route::Bus(room)), Some(Route::Bus(room)), Some(Route::Bus(verb))]);
    assert_eq!(r["created_buses"], json!(["Room"]));
    assert_eq!(e.session().busses.len(), 2);
    let _ = std::fs::remove_file(&path);
}

/// "Vox" in the session that saves and recalls: the saved bus has `name`, and "Lead" is recalled onto.
fn recall_in_the_saving_session(e: &mut Engine, name: &str) -> Value {
    let path = preset_path(name);
    e.execute("track.save_preset", &json!({"path": path, "track": "Vox"})).unwrap();
    let r = e.execute("track.load_preset", &json!({"path": path, "tracks": ["Lead"]})).unwrap();
    let _ = std::fs::remove_file(&path);
    r
}

#[test]
fn a_bus_name_with_spaces_is_found_as_saved() {
    let mut e = Engine::default();
    e.execute("track.new", &json!({"name": "Vox"})).unwrap();
    e.execute("track.new", &json!({"name": "Lead"})).unwrap();
    let padded = e.session_mut().add_bus(" Verb ", ChannelFormat::Stereo);
    e.session_mut().add_bus("Verb", ChannelFormat::Stereo);
    e.execute("mix.send", &json!({"track": "Vox", "slot": 0, "bus": " Verb "})).unwrap();
    let r = recall_in_the_saving_session(&mut e, "padded");
    assert_eq!(send_a(&e).map(|s| s.0), Some(Route::Bus(padded)), "the send stays on the bus it was saved from");
    assert_eq!(e.session().busses.len(), 2, "no bus is made");
    assert_eq!(r["created_buses"], json!([]));
}

#[test]
fn buses_that_differ_only_in_case_keep_their_sends() {
    let mut e = Engine::default();
    e.execute("track.new", &json!({"name": "Vox"})).unwrap();
    e.execute("track.new", &json!({"name": "Lead"})).unwrap();
    let upper = e.session_mut().add_bus("Verb", ChannelFormat::Stereo);
    e.execute("mix.send", &json!({"track": "Vox", "slot": 0, "bus": "Verb"})).unwrap();
    // A loaded session can hold `verb` before `Verb`.
    let lower = e.session_mut().add_bus("Other", ChannelFormat::Stereo);
    e.session_mut().busses.iter_mut().find(|b| b.id == lower).unwrap().name = "verb".into();
    e.session_mut().busses.swap(0, 1);
    recall_in_the_saving_session(&mut e, "case");
    assert_eq!(send_a(&e).map(|s| s.0), Some(Route::Bus(upper)), "the bus of the exact name, not the first that matches ignoring case");
}

#[test]
fn a_bus_named_like_an_output_path_is_not_made() {
    let path = save_vox_sending_to("Cue", ChannelFormat::Stereo, "output-name");
    let mut e = session_with(&[]);
    e.execute("setup.io", &json!({"action": "create_output", "name": "Out"})).unwrap();
    e.execute("setup.io", &json!({"action": "create_output", "name": "cue", "first_channel": 2})).unwrap();
    let r = e.execute("track.load_preset", &json!({"path": path, "tracks": ["Lead"]})).unwrap();
    assert!(e.session().bus_by_name("Cue").is_none(), "one name can't be a bus and an output path");
    assert_eq!(send_a(&e), None);
    assert_eq!((&r["created_buses"], &r["skipped_sends"]), (&json!([]), &json!([])));
    assert_eq!((r["refused_sends"][0]["slot"].clone(), r["refused_sends"][0]["bus"].clone()), (json!("a"), json!("Cue")));
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_bus_named_like_a_built_in_route_is_not_made() {
    let path = save_vox_sending_to("Verb", ChannelFormat::Stereo, "built-in");
    let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    v["send_buses"][0]["name"] = json!(" Master ");
    std::fs::write(&path, v.to_string()).unwrap();
    let mut e = session_with(&[]);
    let r = e.execute("track.load_preset", &json!({"path": path, "tracks": ["Lead"]})).unwrap();
    assert!(e.session().busses.is_empty());
    assert_eq!(send_a(&e), None);
    assert_eq!(r["refused_sends"][0]["bus"], json!("Master"));
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_send_left_out_keeps_the_tracks_own_send_and_its_automation() {
    let path = save_vox_sending_to("Verb", ChannelFormat::Stereo, "own-send");
    let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    v.as_object_mut().unwrap().remove("send_buses");
    std::fs::write(&path, v.to_string()).unwrap();
    let mut e = session_with(&["Room"]);
    e.execute("mix.send", &json!({"track": "Lead", "slot": 0, "bus": "Room", "level_db": -12.0})).unwrap();
    e.execute("automation.set_point", &json!({"track": "Lead", "param": "send_a_level", "at": 0, "value": -3.0})).unwrap();
    let lanes = e.session().track_by_name("Lead").unwrap().automation.len();
    assert!(lanes > 0);
    let room = e.session().bus_by_name("Room").unwrap().id;
    let r = e.execute("track.load_preset", &json!({"path": path, "tracks": ["Lead"]})).unwrap();
    assert_eq!(r["skipped_sends"], json!(["a"]));
    assert_eq!(send_a(&e), Some((Route::Bus(room), -12.0)), "the track's own send stays");
    assert_eq!(e.session().track_by_name("Lead").unwrap().automation.len(), lanes, "and so does its automation");
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_master_or_vca_track_alone_makes_no_bus() {
    let path = save_vox_sending_to("Vocal Verb", ChannelFormat::Stereo, "no-sends");
    for kind in ["master", "vca"] {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"name": "Dest", "kind": kind})).unwrap();
        let r = e.execute("track.load_preset", &json!({"path": path, "tracks": ["Dest"]})).unwrap();
        assert!(e.session().busses.is_empty(), "no bus for a {kind} track");
        let refused = e.execute("track.load_preset", &json!({"path": path, "tracks": ["Dest"], "only": "sends"}));
        assert!(refused.is_err(), "Recall Sends says so");
        assert_eq!((&r["created_buses"], &r["skipped_sends"], &r["refused_sends"]), (&json!([]), &json!([]), &json!([])));
    }
    let _ = std::fs::remove_file(&path);
}
