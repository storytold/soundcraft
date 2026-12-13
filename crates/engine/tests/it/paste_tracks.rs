//! Which clipboard track lands on which selected track, and pastes onto tracks that can't hold the clips.

use serde_json::json;
use soundcraft_engine::Engine;
use soundcraft_engine::edit as ops;
use soundcraft_model::{ChannelFormat, Clip, Session, SourceId, TrackId, TrackKind};

struct Rig {
    e: Engine,
    a1: TrackId,
    a2: TrackId,
    keys: TrackId,
    aux: TrackId,
}

/// Two audio tracks with a clip at 0..48000 each, an instrument track with a MIDI clip there, and an Aux.
fn rig() -> Rig {
    let mut s = Session::default();
    let a1 = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("A1"));
    let a2 = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("A2"));
    let keys = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Aux"));
    for t in [a1, a2] {
        let id = s.new_clip_id();
        ops::place_clip(&mut s, t, Clip::audio(id, "c", SourceId(1), 0, 0, 48_000));
    }
    let id = s.new_clip_id();
    ops::place_clip(&mut s, keys, Clip::midi(id, "m", 0, 48_000, soundcraft_midi::Sequence::default()));
    Rig { e: Engine::new(s), a1, a2, keys, aux }
}

fn starts(e: &Engine, t: TrackId) -> Vec<i64> {
    e.session().track(t).map(|t| t.clips().iter().map(|c| c.start).collect()).unwrap_or_default()
}

/// Audio pasted onto an instrument track or an Aux, and MIDI pasted onto an audio track, is refused with a
/// message, and nothing changes: no clip anywhere, no undo step.
#[test]
fn a_paste_onto_a_track_that_cannot_hold_the_clips_is_refused_and_changes_nothing() {
    let mut r = rig();
    r.e.execute("edit.copy", &json!({"tracks": [r.a1.0, r.a2.0], "start": 0, "end": 48_000})).unwrap();
    let audio_targets = [vec![r.keys.0], vec![r.aux.0], vec![r.a1.0, r.keys.0]];
    for targets in audio_targets {
        let before = r.e.session().clone();
        let undo = r.e.undo_label().map(str::to_string);
        let got = r.e.execute("edit.paste", &json!({"tracks": targets, "at": 96_000}));
        assert!(got.is_err(), "audio onto {targets:?} must be refused, got {got:?}");
        assert!(!got.unwrap_err().to_string().is_empty());
        assert_eq!(r.e.session().tracks, before.tracks, "a refused paste changes no track");
        assert_eq!(r.e.undo_label().map(str::to_string), undo, "a refused paste adds no undo step");
    }
    r.e.execute("edit.copy", &json!({"tracks": [r.keys.0], "start": 0, "end": 48_000})).unwrap();
    let before = r.e.session().clone();
    let got = r.e.execute("edit.paste", &json!({"tracks": [r.a1.0], "at": 96_000}));
    assert!(got.is_err(), "MIDI onto an audio track must be refused, got {got:?}");
    assert_eq!(r.e.session().tracks, before.tracks);
}

/// Clipboard track i goes to selected track i: extra copied tracks are left out, and extra selected
/// tracks get nothing.
#[test]
fn copied_tracks_land_one_to_one_on_the_selected_tracks() {
    let mut r = rig();
    r.e.execute("edit.copy", &json!({"tracks": [r.a1.0, r.a2.0], "start": 0, "end": 48_000})).unwrap();
    r.e.execute("edit.paste", &json!({"tracks": [r.a1.0], "at": 96_000})).unwrap();
    assert!(starts(&r.e, r.a1).contains(&96_000));
    assert!(!starts(&r.e, r.a2).contains(&96_000), "the second copied track has no selected track to go to");

    r.e.execute("edit.copy", &json!({"tracks": [r.a1.0], "start": 0, "end": 48_000})).unwrap();
    r.e.execute("edit.paste", &json!({"tracks": [r.a1.0, r.a2.0], "at": 200_000})).unwrap();
    assert!(starts(&r.e, r.a1).contains(&200_000));
    assert!(!starts(&r.e, r.a2).contains(&200_000), "one copied track fills only the first selected track");
}

/// Paste to Fill follows the same rules as Paste.
#[test]
fn repeat_to_fill_maps_tracks_like_paste_and_refuses_the_wrong_kind() {
    let mut r = rig();
    r.e.execute("edit.copy", &json!({"tracks": [r.a1.0], "start": 0, "end": 48_000})).unwrap();
    let before = r.e.session().clone();
    let got = r.e.execute("edit.paste_repeat_to_fill", &json!({"tracks": [r.keys.0], "start": 96_000, "end": 192_000}));
    assert!(got.is_err(), "audio repeated onto an instrument track must be refused, got {got:?}");
    assert_eq!(r.e.session().tracks, before.tracks);
    r.e.execute("edit.paste_repeat_to_fill", &json!({"tracks": [r.a1.0, r.a2.0], "start": 96_000, "end": 192_000})).unwrap();
    assert!(starts(&r.e, r.a1).contains(&96_000));
    assert!(!starts(&r.e, r.a2).contains(&96_000));
}
