//! Export MIDI leaves out the clips that are muted, as playback does.

use serde_json::json;
use soundcraft_engine::Engine;
use soundcraft_engine::demo::demo_engine;
use soundcraft_model::ClipContent;

/// How many notes the clips of the track called `name` have, of those that aren't muted.
fn notes(e: &Engine, name: &str) -> usize {
    let clips = e.session().track_by_name(name).map_or(&[][..], |t| t.clips());
    let count = |c: &soundcraft_model::Clip| match &c.content {
        ClipContent::Midi { sequence } if !c.muted => sequence.notes.len(),
        _ => 0,
    };
    clips.iter().map(count).sum()
}

#[test]
fn a_muted_midi_clip_is_not_in_the_exported_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("song.mid");
    let mut e = demo_engine();
    e.execute("edit.separate", &json!({"tracks": ["Keys"], "start": 600_000, "end": 600_000})).unwrap();
    let all = notes(&e, "Keys");
    let first = e.session().track_by_name("Keys").unwrap().clips()[0].id;
    e.execute("edit.mute_clips", &json!({"clips": [first]})).unwrap();
    let heard = notes(&e, "Keys");
    assert!(heard > 0 && heard < all, "{heard} of {all} notes are heard");

    e.execute("file.export_midi", &json!({"path": path})).unwrap();
    let mut back = Engine::default();
    back.execute("file.import_midi", &json!({"path": path})).unwrap();
    assert_eq!(notes(&back, "Keys"), heard);
    assert_eq!(notes(&back, "Lead"), notes(&e, "Lead"), "the other track is whole");
}
