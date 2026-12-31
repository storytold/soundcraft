//! Undo and Redo of an edit leave the MIDI Track Offsets and MIDI Real-Time Properties as they are now: setting them
//! makes no undo step, so the user could not get them back.

use serde_json::{Value, json};
use soundcraft_engine::Engine;

fn run(e: &mut Engine, id: &str, params: Value) -> Value {
    e.execute(id, &params).unwrap_or_else(|err| panic!("{id}: {err}"))
}

fn new_track(e: &mut Engine) -> u64 {
    run(e, "track.new", json!({"kind": "instrument"}))["tracks"][0].as_u64().unwrap()
}

/// The offset of `track` in samples, and its transposition.
fn settings(e: &Engine, track: u64) -> (f64, f64) {
    let edit = &e.session().edit;
    (edit.value(&format!("midi.offset.{track}"), 0.0), edit.value(&format!("rtp.{track}.transpose"), 0.0))
}

fn set(e: &mut Engine, track: u64, offset: i64, transpose: i64) {
    run(e, "event.midi_track_offsets", json!({"track": track, "offset": offset}));
    run(e, "event.midi_rtp", json!({"track": track, "transpose": transpose}));
}

fn undo(e: &mut Engine) {
    run(e, "edit.undo", json!({}));
}

fn redo(e: &mut Engine) {
    run(e, "edit.redo", json!({}));
}

#[test]
fn undo_and_redo_of_another_edit_leave_them_alone() {
    let mut e = Engine::default();
    let t = new_track(&mut e);
    set(&mut e, t, 100, 1);
    run(&mut e, "track.rename", json!({"track": t, "name": "Lead"}));
    set(&mut e, t, -480, 7);

    undo(&mut e);
    assert_ne!(e.session().tracks[0].name, "Lead");
    assert_eq!(settings(&e, t), (-480.0, 7.0), "Undo");
    set(&mut e, t, 240, 0);
    redo(&mut e);
    assert_eq!(e.session().tracks[0].name, "Lead");
    assert_eq!(settings(&e, t), (240.0, 0.0), "Redo");

    // Real-Time Properties taken off since stay off.
    run(&mut e, "event.midi_rtp", json!({"track": t, "transpose": 5}));
    run(&mut e, "track.rename", json!({"track": t, "name": "Pad"}));
    run(&mut e, "event.midi_rtp", json!({"track": t, "clear": true}));
    undo(&mut e);
    assert_eq!(settings(&e, t), (240.0, 0.0), "cleared");
}

/// Writing Real-Time Properties into the notes takes them off the track. That is part of the edit, so they come back
/// with the old notes; otherwise the track would play them neither way.
#[test]
fn what_the_edit_itself_changed_still_goes_back() {
    let mut e = Engine::default();
    let t = new_track(&mut e);
    set(&mut e, t, 0, 7);
    let clip = run(&mut e, "midi.new_clip", json!({"track": t, "start": 0, "length": 96_000}))["clip"].clone();
    run(&mut e, "midi.note_add", json!({"clip": clip, "pitch": 60, "start_ticks": 0, "length_ticks": 960, "velocity": 100}));
    run(&mut e, "track.write_midi_rtp", json!({"tracks": [t]}));
    assert_eq!(settings(&e, t).1, 0.0);
    run(&mut e, "event.midi_track_offsets", json!({"track": t, "offset": 480}));

    undo(&mut e);
    assert_eq!(settings(&e, t), (480.0, 7.0), "Undo");
    redo(&mut e);
    assert_eq!(settings(&e, t), (480.0, 0.0), "Redo");
}

/// Track numbers are used again after Undo: a new track must not start with the offset of the one that went.
#[test]
fn a_track_that_undo_removes_takes_its_settings_along() {
    let mut e = Engine::default();
    let t = new_track(&mut e);
    set(&mut e, t, 480, 7);
    undo(&mut e);
    assert!(e.session().tracks.is_empty());
    redo(&mut e);
    assert_eq!(settings(&e, t), (480.0, 7.0), "Redo brings the track back as it was");
    undo(&mut e);
    let new = new_track(&mut e);
    assert_eq!(new, t, "the number is used again");
    assert_eq!(settings(&e, new), (0.0, 0.0));
}

/// Redo of that edit takes the properties off again, also when they were set anew after the Undo. Otherwise the track
/// would play the ones in the notes and the new ones on top.
#[test]
fn redo_of_writing_them_into_the_notes_never_plays_them_twice() {
    let mut e = Engine::default();
    let t = new_track(&mut e);
    let clip = run(&mut e, "midi.new_clip", json!({"track": t, "start": 0, "length": 96_000}))["clip"].clone();
    run(&mut e, "midi.note_add", json!({"clip": clip, "pitch": 60, "start_ticks": 0, "length_ticks": 960, "velocity": 100}));
    set(&mut e, t, 0, 7);
    run(&mut e, "track.write_midi_rtp", json!({"tracks": [t]}));
    undo(&mut e);
    set(&mut e, t, 0, 3);
    redo(&mut e);
    assert_eq!(settings(&e, t).1, 0.0, "the notes have them");
    undo(&mut e);
    assert_eq!(settings(&e, t).1, 3.0, "the new setting comes back with the old notes");
}

/// A property stored at its neutral value was not written into the notes, the same as one never set: Redo keeps what was
/// set for it since.
#[test]
fn redo_of_writing_them_keeps_what_was_neutral_when_written() {
    let mut e = Engine::default();
    let t = new_track(&mut e);
    let clip = run(&mut e, "midi.new_clip", json!({"track": t, "start": 0, "length": 96_000}))["clip"].clone();
    run(&mut e, "midi.note_add", json!({"clip": clip, "pitch": 60, "start_ticks": 0, "length_ticks": 960, "velocity": 100}));
    run(&mut e, "event.midi_rtp", json!({"track": t, "transpose": 7, "velocity": 0, "duration": 100, "delay": 0}));
    run(&mut e, "track.write_midi_rtp", json!({"tracks": [t]}));
    undo(&mut e);
    run(&mut e, "event.midi_rtp", json!({"track": t, "velocity": -20, "duration": 50, "delay": 240}));
    redo(&mut e);
    let value = |name: &str, d: f64| e.session().edit.value(&format!("rtp.{t}.{name}"), d);
    let now = (value("transpose", 0.0), value("velocity", 0.0), value("duration", 100.0), value("delay", 0.0));
    assert_eq!(now, (0.0, -20.0, 50.0, 240.0));
}

/// Undo of the write gives the transpose back, also after an Undo and Redo with the same value set on the track.
#[test]
fn undoing_the_write_later_still_gives_the_transpose_back() {
    let mut e = Engine::default();
    let t = new_track(&mut e);
    let clip = run(&mut e, "midi.new_clip", json!({"track": t, "start": 0, "length": 96_000}))["clip"].clone();
    run(&mut e, "midi.note_add", json!({"clip": clip, "pitch": 60, "start_ticks": 0, "length_ticks": 960, "velocity": 100}));
    set(&mut e, t, 0, 7);
    run(&mut e, "track.write_midi_rtp", json!({"tracks": [t]}));
    set(&mut e, t, 0, 7);
    undo(&mut e);
    redo(&mut e);
    run(&mut e, "event.midi_rtp", json!({"track": t, "clear": true}));
    undo(&mut e);
    assert_eq!(settings(&e, t).1, 7.0, "back on the track with the old notes");
}

/// A deleted track comes back with its own settings, also when all edit settings were reset meanwhile.
#[test]
fn a_track_that_comes_back_has_its_settings_after_a_reset() {
    let mut e = Engine::default();
    let t = new_track(&mut e);
    set(&mut e, t, 100, 5);
    run(&mut e, "track.delete", json!({"tracks": [t]}));
    run(&mut e, "setup.reset_edit_state", json!({}));
    undo(&mut e);
    assert_eq!(settings(&e, t), (100.0, 5.0));
}

/// What the MIDI input, beat clock and click windows show.
fn setup(e: &mut Engine) -> Vec<Value> {
    [
        "event.input_quantize",
        "setup.midi_input_filter",
        "setup.midi_input_devices",
        "setup.midi_beat_clock",
        "setup.midi_studio",
        "setup.click_countoff",
    ]
    .map(|id| run(e, id, json!({})))
    .to_vec()
}

#[test]
fn undo_and_redo_of_another_edit_leave_the_midi_and_click_setup_alone() {
    let mut e = Engine::default();
    let t = new_track(&mut e);
    run(&mut e, "setup.midi_beat_clock", json!({"enabled": true, "destination": "Synth"}));
    run(&mut e, "setup.midi_input_filter", json!({"mode": "all_except", "kinds": ["sysex"]}));
    let first = setup(&mut e);
    run(&mut e, "track.rename", json!({"track": t, "name": "Lead"}));
    run(&mut e, "event.input_quantize", json!({"enabled": true, "grid": "1/8", "strength": 80, "swing": 20}));
    run(&mut e, "setup.midi_input_filter", json!({"mode": "only", "kinds": ["notes", "cc"]}));
    run(&mut e, "setup.midi_input_devices", json!({"enable": ["Keys"]}));
    run(&mut e, "setup.midi_beat_clock", json!({"enabled": false, "offset": 120, "destination": "Drums"}));
    run(&mut e, "setup.midi_studio", json!({"devices": ["Keys", "Drums"]}));
    run(&mut e, "setup.click_countoff", json!({"volume_db": -12.0, "note_value": 8, "only_during_record": true, "countoff_bars": 4}));
    let set = setup(&mut e);
    for (id, (a, b)) in first.iter().zip(&set).enumerate() {
        assert_ne!(a, b, "setting {id} was changed");
    }

    undo(&mut e);
    assert_ne!(e.session().tracks[0].name, "Lead");
    assert_eq!(setup(&mut e), set, "Undo");

    run(&mut e, "event.input_quantize", json!({"enabled": false}));
    run(&mut e, "setup.click_countoff", json!({"note_value": null}));
    let set = setup(&mut e);
    redo(&mut e);
    assert_eq!(e.session().tracks[0].name, "Lead");
    assert_eq!(setup(&mut e), set, "Redo");
}

fn new_audio_track(e: &mut Engine) -> u64 {
    run(e, "track.new", json!({"kind": "audio"}))["tracks"][0].as_u64().unwrap()
}

/// What the other windows of the Setup menu show.
fn machine_setup(e: &mut Engine) -> Vec<Value> {
    let start = e.session().feet_frames_start();
    let mut shown: Vec<Value> = [
        "setup.video_sync_offset",
        "setup.external_timecode_offset",
        "setup.hardware",
        "setup.disk_allocation",
        "setup.peripherals",
        "setup.transcription_settings",
    ]
    .map(|id| run(e, id, json!({})))
    .to_vec();
    shown.push(json!(start));
    // The track's name, which Undo does change.
    shown[3]["tracks"][0]["name"].take();
    shown
}

#[test]
fn undo_and_redo_of_a_rename_leave_the_rest_of_the_setup_alone() {
    let mut e = Engine::default();
    let t = new_audio_track(&mut e);
    let first = machine_setup(&mut e);
    run(&mut e, "track.rename", json!({"track": t, "name": "Lead"}));
    run(&mut e, "setup.video_sync_offset", json!({"samples": 4_000}));
    run(&mut e, "setup.external_timecode_offset", json!({"samples": -300}));
    run(&mut e, "setup.hardware", json!({"device": "Interface", "buffer_size": 256}));
    run(&mut e, "setup.disk_allocation", json!({"path": "Takes"}));
    run(&mut e, "setup.disk_allocation", json!({"path": "Vocals", "track": t}));
    run(&mut e, "setup.peripherals", json!({"settings": {"mmc.enabled": true, "mmc.id": 5, "surface.name": "Faders"}}));
    run(&mut e, "setup.transcription_settings", json!({"enabled": true, "language": "de"}));
    run(&mut e, "setup.current_feet_frames", json!({"feet_frames": "10+08"}));
    let set = machine_setup(&mut e);
    for (id, (a, b)) in first.iter().zip(&set).enumerate() {
        assert_ne!(a, b, "setting {id} was changed");
    }

    undo(&mut e);
    assert_ne!(e.session().tracks[0].name, "Lead");
    assert_eq!(machine_setup(&mut e), set, "Undo");

    run(&mut e, "setup.video_sync_offset", json!({"samples": 0}));
    run(&mut e, "setup.disk_allocation", json!({"path": "Other takes"}));
    run(&mut e, "setup.transcription_settings", json!({"enabled": false}));
    let set = machine_setup(&mut e);
    redo(&mut e);
    assert_eq!(e.session().tracks[0].name, "Lead");
    assert_eq!(machine_setup(&mut e), set, "Redo");
}

#[test]
fn a_new_track_does_not_take_over_the_record_folder_of_one_undo_removed() {
    let mut e = Engine::default();
    let t = new_audio_track(&mut e);
    run(&mut e, "setup.disk_allocation", json!({"path": "Vocals", "track": t}));
    undo(&mut e);
    let new = new_audio_track(&mut e);
    assert_eq!(new, t, "Undo freed the number");
    assert_eq!(run(&mut e, "setup.disk_allocation", json!({}))["tracks"][0]["path"], "Audio Files");
}

#[test]
fn a_peripherals_name_keeps_its_flag_text_and_number_through_undo_and_redo() {
    let mut e = Engine::default();
    let t = new_audio_track(&mut e);
    for value in [json!(true), json!(1), json!("USB")] {
        run(&mut e, "setup.peripherals", json!({"settings": {"surface.port": value}}));
    }
    let set = run(&mut e, "setup.peripherals", json!({}));
    run(&mut e, "track.rename", json!({"track": t, "name": "Lead"}));

    // Another setting changed since the step makes Undo and Redo put the settings back.
    run(&mut e, "video.online", json!({"value": false}));
    undo(&mut e);
    assert_ne!(e.session().tracks[0].name, "Lead");
    assert_eq!(run(&mut e, "setup.peripherals", json!({})), set, "Undo");

    run(&mut e, "video.online", json!({"value": true}));
    redo(&mut e);
    assert_eq!(e.session().tracks[0].name, "Lead");
    assert_eq!(run(&mut e, "setup.peripherals", json!({})), set, "Redo");
}
