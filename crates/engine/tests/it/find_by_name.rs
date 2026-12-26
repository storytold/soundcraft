//! `session.find` (#3016) finds tracks, groups and clips by part of their names.
use serde_json::json;
use soundcraft_engine::demo::demo_engine;

#[test]
fn finds_by_part_of_a_name_and_puts_the_ones_that_start_with_it_first() {
    let mut e = demo_engine();
    let ids: Vec<u64> = e.session().tracks.iter().take(2).map(|t| t.id.0).collect();
    for name in ["Bass Line", "Sub bass", "Drums"] {
        e.execute("track.group", &json!({"name": name, "tracks": ids})).unwrap();
    }
    let (rev, before) = (e.revision, e.session().clone());
    let mut names = |list: &str, text: &str| -> Vec<String> {
        let v = e.execute("session.find", &json!({"list": list, "text": text})).unwrap();
        v["matches"].as_array().unwrap().iter().map(|m| m["name"].as_str().unwrap().to_owned()).collect()
    };
    assert_eq!(names("groups", " BASS "), ["Bass Line", "Sub bass"]);
    assert_eq!(names("tracks", "a"), ["Snare", "Hats", "Bass", "Pad", "Lead", "Master 1"].map(String::from));
    assert_eq!(names("tracks", "s"), ["Snare", "Hats", "Bass", "Keys", "Master 1"].map(String::from));
    assert_eq!(names("tracks", "ma"), ["Master 1"]);
    assert!(names("tracks", "nothing like it").is_empty());
    let clips = e.execute("session.find", &json!({"list": "clips", "text": "kick"})).unwrap();
    let clips = clips["matches"].as_array().unwrap();
    assert!(clips.iter().any(|c| c["file"] == true) && clips.iter().any(|c| c["file"].is_null()), "whole files and clips: {clips:?}");
    assert_eq!((e.revision, e.session()), (rev, &before), "a query changes nothing");
    for bad in [json!({"list": "tracks"}), json!({"list": "tracks", "text": " "}), json!({"text": "a"}), json!({"list": "plugins", "text": "a"})] {
        assert!(e.execute("session.find", &bad).is_err(), "{bad}");
    }
}
