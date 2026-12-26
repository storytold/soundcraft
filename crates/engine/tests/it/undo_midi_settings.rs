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
