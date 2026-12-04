use serde_json::json;
use soundcraft_engine::Engine;
use soundcraft_model::{ClipId, Session, TrackId};
use soundcraft_time::Range;

const SOURCE: &str = "let cell = phrase(\"D4:e F4:e r:q\");\nsong({tracks:[track(\"ember\",cell.repeat(2),synth(\"bell\")),track(\"floor\",note(\"D2\",4b),synth(\"pad\"))]})";

#[test]
fn check_then_apply_is_playable_undoable_and_saved_as_editable_source() {
    let mut e = Engine::default();
    let rev = e.revision;
    let checked = e.execute("muz.check", &json!({"source":SOURCE})).unwrap();
    assert_eq!(checked["tracks"].as_array().unwrap().len(), 2);
    assert_eq!(rev, e.revision);
    assert!(!e.can_undo());
    let result = e.execute("muz.apply", &json!({"source": SOURCE})).unwrap();
    let clips = result["clips"].as_array().unwrap();
    let first = clips[0]["clip"].as_u64().unwrap();
    let second = clips[1]["clip"].as_u64().unwrap();
    let pcm = soundcraft_mix::render_range(e.session(), Range::new(0, 12_000), 512);
    assert!(pcm.iter().flatten().any(|v| v.abs() > 1e-6));
    let saved = e.session().to_json().unwrap();
    e.execute("edit.undo", &json!({})).unwrap();
    assert!(e.session().tracks.is_empty());
    e.execute("edit.redo", &json!({})).unwrap();
    assert_eq!(e.session().to_json().unwrap(), saved);

    let mut reopened = Engine::new(Session::from_json(&saved).unwrap());
    let read = reopened.execute("muz.read", &json!({"clip": first})).unwrap();
    assert_eq!(read["source"], SOURCE);
    assert_eq!(read["notes_match_source"], true);
    assert_eq!(reopened.execute("muz.read", &json!({"clip": second})).unwrap()["voice"], "floor");
}

#[test]
fn revision_checked_update_changes_only_the_named_clip_and_keeps_user_comments() {
    let mut e = Engine::default();
    let applied = e.execute("muz.apply", &json!({"source": SOURCE, "at_tick": 960})).unwrap();
    let first = applied["clips"][0]["clip"].as_u64().unwrap();
    let tid = TrackId(applied["clips"][0]["track"].as_u64().unwrap());
    let other_id = TrackId(applied["clips"][1]["track"].as_u64().unwrap());
    let other = e.session().track(other_id).unwrap().clone();
    let original_start = e.session().find_clip(ClipId(first)).unwrap().1.start;
    let stale = e.execute("muz.read", &json!({"clip":first})).unwrap();
    let comment = "Engineer note\r\nTake two\n";
    e.execute("track.comments", &json!({"track":tid,"comments":comment})).unwrap();
    let revised = SOURCE.replace("D4:e", "A4:e");
    assert!(e.execute("muz.apply", &json!({"source":revised,"clip":first,"revision":stale["revision"]})).is_err());
    let read = e.execute("muz.read", &json!({"clip":first})).unwrap();
    e.execute("muz.apply", &json!({"source":revised,"clip":first,"revision":read["revision"]})).unwrap();
    assert_eq!(e.session().find_clip(ClipId(first)).unwrap().1.start, original_start);
    assert_eq!(e.session().track(other_id).unwrap(), &other);
    let comments = &e.session().track(tid).unwrap().comments;
    assert_eq!(comments, comment);
    let read = e.execute("muz.read", &json!({"clip":first})).unwrap();
    assert_eq!(read["source"], revised);
    assert_eq!(read["notes_match_source"], true);
    e.execute("midi.note_edit", &json!({"clip":first,"index":0,"pitch":35})).unwrap();
    assert_eq!(e.execute("muz.read", &json!({"clip":first})).unwrap()["notes_match_source"], false);
}

#[test]
fn a_full_length_source_survives_replacing_comments_and_moving_its_clip_before_save() {
    let mut e = Engine::default();
    let limit = soundcraft_engine::cmd::MAX_MUZ_SOURCE_BYTES;
    let long_source = format!("{}{}", " ".repeat(limit - SOURCE.len()), SOURCE);
    let applied = e.execute("muz.apply", &json!({"source":long_source})).unwrap();
    let clips = applied["clips"].as_array().unwrap();
    let from = TrackId(clips[0]["track"].as_u64().unwrap());
    let to = TrackId(clips[1]["track"].as_u64().unwrap());
    let id = ClipId(clips[0]["clip"].as_u64().unwrap());
    assert!(e.session().track(from).unwrap().comments.is_empty());
    e.execute("track.comments", &json!({"track":from,"comments":"ordinary track notes"})).unwrap();
    e.execute("track.comments", &json!({"track":from,"comments":""})).unwrap();
    let destination = e.session().track(to).unwrap().clips()[0].end();
    e.execute("edit.move_clips", &json!({"clip":id,"track":to,"to":destination})).unwrap();
    let mut reopened = Engine::new(Session::from_json(&e.session().to_json().unwrap()).unwrap());
    let read = reopened.execute("muz.read", &json!({"clip":id})).unwrap();
    assert_eq!(read["track"], to.0);
    assert_eq!(read["voice"], "ember");
    assert_eq!(read["source"], long_source);
    assert_eq!(read["notes_match_source"], true);
}

#[test]
fn overlap_and_locked_clips_fail_without_touching_the_document() {
    let mut e = Engine::default();
    let applied = e.execute("muz.apply", &json!({"source":SOURCE})).unwrap();
    let first = applied["clips"][0]["clip"].as_u64().unwrap();
    let tid = applied["clips"][0]["track"].as_u64().unwrap();
    let end = e.session().find_clip(ClipId(first)).unwrap().1.end();
    e.execute("midi.new_clip", &json!({"track":tid,"start":end,"length":9600})).unwrap();
    let earlier = e.session().to_json().unwrap();
    let long = SOURCE.replace("cell.repeat(2)", "cell.repeat(4)");
    let rev = e.revision;
    assert!(e.execute("muz.apply", &json!({"clip":first,"source":long,"revision":rev})).unwrap_err().to_string().contains("overlap"));
    assert_eq!(e.session().to_json().unwrap(), earlier);
    e.session_mut().find_clip_mut(ClipId(first)).unwrap().edit_locked = true;
    let rev = e.revision;
    assert!(e.execute("muz.apply", &json!({"clip":first,"source":SOURCE,"revision":rev})).unwrap_err().to_string().contains("locked"));
}

#[test]
fn a_score_can_seed_an_empty_conductor_but_cannot_retime_other_music() {
    let mut e = Engine::default();
    let authored = SOURCE.replace("song({tracks", "song({tempo:90,meter:[3,4],tracks");
    e.execute("muz.apply", &json!({"source":authored})).unwrap();
    let old = e.session().to_json().unwrap();
    assert_eq!(e.session().tempo.tempo_at_tick(0), 90.0);
    assert_eq!(e.session().tempo.meter_at_tick(0).numerator, 3);
    let different = authored.replace("tempo:90", "tempo:130");
    assert!(e.execute("muz.apply", &json!({"source":different})).unwrap_err().to_string().contains("existing session"));
    assert_eq!(e.session().to_json().unwrap(), old);
    e.execute("muz.apply", &json!({"source":SOURCE,"at_tick":1920})).unwrap();
    assert_eq!(e.session().tempo.tempo_at_tick(1920), 90.0);
}

#[test]
fn audition_patches_are_distinct_and_never_override_the_editors_instrument_on_revision() {
    let mut e = Engine::default();
    let result = e.execute("muz.apply", &json!({"source":SOURCE})).unwrap();
    let rows = result["clips"].as_array().unwrap();
    let bell = TrackId(rows[0]["track"].as_u64().unwrap());
    let pad = TrackId(rows[1]["track"].as_u64().unwrap());
    let bell_clip = rows[0]["clip"].as_u64().unwrap();
    assert_eq!(rows[0]["native_voicing"], "Bell");
    assert_eq!(rows[1]["native_voicing"], "Pad");
    let bell_attack = e.session().track(bell).unwrap().instrument.as_ref().unwrap().params["amp_attack"];
    let pad_attack = e.session().track(pad).unwrap().instrument.as_ref().unwrap().params["amp_attack"];
    assert!(bell_attack < pad_attack);
    e.execute("mix.instrument_param", &json!({"track":bell,"param":"cutoff","value":750.0})).unwrap();
    let old = e.session().track(bell).unwrap().instrument.clone();
    let rev = e.execute("muz.read", &json!({"clip":bell_clip})).unwrap()["revision"].clone();
    let changed = SOURCE.replace("synth(\"bell\")", "synth(\"pulse-bass\")");
    let out = e.execute("muz.apply", &json!({"clip":bell_clip,"revision":rev,"source":changed})).unwrap();
    assert_eq!(out["clips"][0]["instrument_policy"], "preserved");
    assert_eq!(old, e.session().track(bell).unwrap().instrument);
    let other = SOURCE.replace("synth(\"bell\")", "synth(\"my custom instrument\")");
    assert_eq!(e.execute("muz.check", &json!({"source":other})).unwrap()["tracks"][0]["native_voicing"], "Default");
}
