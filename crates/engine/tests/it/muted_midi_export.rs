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

/// The pedal stays down between clips, but not one that only a muted clip pressed.
#[test]
fn a_muted_clips_pedal_does_not_hold_the_notes_after_it() {
    use soundcraft_midi::{CtrlEvent, CtrlKind};
    let mut e = Engine::default();
    let made = e.execute("track.new", &json!({"kind": "instrument", "name": "Pedal", "instrument": "subtractive_synth"})).unwrap();
    let new_clip = |e: &mut Engine, start| {
        let clip = e.execute("midi.new_clip", &json!({"track": made["tracks"][0], "start": start, "length": 48_000})).unwrap()["clip"].clone();
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 100, "length_ticks": 200})).unwrap();
        clip
    };
    let muted = new_clip(&mut e, 0);
    new_clip(&mut e, 48_000);
    let id = e.session().tracks[0].clips()[0].id;
    if let ClipContent::Midi { sequence } = &mut e.session_mut().find_clip_mut(id).unwrap().content {
        sequence.ctrls = vec![CtrlEvent { tick: 10, channel: 0, kind: CtrlKind::Cc(64), value: 127 }];
    }
    let pedals = |e: &Engine| {
        let smf = soundcraft_midi::read_smf(&soundcraft_engine::io::export_midi(e, None).unwrap()).unwrap();
        smf.tracks[0].sequence.ctrls.iter().filter(|c| c.kind == CtrlKind::Cc(64)).count()
    };
    assert_eq!(pedals(&e), 2, "down, and up at the end");
    e.execute("edit.mute_clips", &json!({"clips": [muted]})).unwrap();
    assert_eq!(pedals(&e), 0);
}
