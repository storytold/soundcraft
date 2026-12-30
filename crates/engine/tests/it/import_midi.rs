//! MIDI parts that come in with Import Session Data play, and can be restored, as in the session they come from.

use serde_json::{Value, json};
use soundcraft_engine::Engine;
use soundcraft_engine::demo::demo_engine;
use soundcraft_model::{Clip, ClipContent, Track};
use std::path::Path;

/// Saves `donor` in `dir` and imports its `tracks` into `e`.
fn import(e: &mut Engine, donor: &mut Engine, dir: &Path, tracks: &[&str]) -> Value {
    let path = dir.join("donor.scraft");
    donor.execute("session.save_as", &json!({"path": path})).unwrap();
    e.execute("file.import_session_data", &json!({"path": path, "tracks": tracks})).unwrap()
}

fn track<'a>(e: &'a Engine, name: &str) -> &'a Track {
    e.session().track_by_name(name).unwrap()
}

fn notes(clip: &Clip) -> &soundcraft_midi::Sequence {
    let ClipContent::Midi { sequence } = &clip.content else { panic!("{} is a MIDI clip", clip.name) };
    sequence
}

#[test]
fn an_imported_clip_can_go_back_to_its_performance() {
    let dir = tempfile::tempdir().unwrap();
    let mut donor = demo_engine();
    let clip = track(&donor, "Keys").clips()[0].id;
    let played = notes(&track(&donor, "Keys").clips()[0]).clone();
    donor.execute("event.flatten_performance", &json!({"clips": [clip]})).unwrap();
    let ClipContent::Midi { sequence } = &mut donor.session_mut().find_clip_mut(clip).unwrap().content else { panic!() };
    sequence.notes.iter_mut().for_each(|n| n.start += 100);

    let mut e = demo_engine();
    let reply = import(&mut e, &mut donor, dir.path(), &["Keys"]);
    let id = soundcraft_model::TrackId(reply["tracks"][0].as_u64().unwrap());
    let imported = e.session().track(id).unwrap().clips()[0].clone();
    assert_ne!(notes(&imported), &played);
    e.execute("event.restore_performance", &json!({"clips": [imported.id]})).unwrap();
    assert_eq!(notes(&e.session().track(id).unwrap().clips()[0]), &played);
}
