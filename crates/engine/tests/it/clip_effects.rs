//! The Clip Effects of a clip go with every piece and every copy of it.

use craft_audio::AudioBuffer;
use serde_json::{Value, json};
use soundcraft_engine::{Engine, edit, io};
use soundcraft_model::{ChannelFormat, Clip, ClipId, FileFormat, Session, TrackId, TrackKind};
use soundcraft_time::Range;
use std::collections::BTreeSet;

/// A stereo track with one clip, 48,000 samples long and silent from 20,000 to 30,000, whose Clip Effects have `gain`.
fn voice(gain: f64, bypassed: bool) -> (Engine, TrackId, ClipId) {
    let mut s = Session::default();
    let track = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Voice"));
    let samples: Vec<f32> = (0..48_000).map(|i| if (20_000..30_000).contains(&i) { 0.0 } else { 0.25 }).collect();
    let source =
        io::add_source(&mut s, "Voice", AudioBuffer { sample_rate: 48_000, channels: vec![samples.clone(), samples] }, None, FileFormat::Wav);
    let clip = s.new_clip_id();
    edit::place_clip(&mut s, track, Clip::audio(clip, "Voice", source, 0, 0, 48_000));
    let mut e = Engine::new(s);
    e.execute("clip.effects_set", &json!({"clips": [clip], "params": {"gain": gain, "eq.low_gain": 3.0}})).unwrap();
    e.execute("clip.effects_bypass", &json!({"clips": [clip], "value": bypassed})).unwrap();
    (e, track, clip)
}

/// The settings a clip has, and whether they are bypassed.
fn effects(e: &Engine, clip: ClipId) -> (Vec<(String, f64)>, bool) {
    let prefix = format!("clip_fx.{}.", clip.0);
    let edit = &e.session().edit;
    let settings = edit.values.iter().filter_map(|(key, value)| Some((key.strip_prefix(&prefix)?.to_string(), *value))).collect();
    (settings, edit.flag(&format!("clip_fx.bypass.{}", clip.0)))
}

fn all_clips(e: &Engine) -> BTreeSet<ClipId> {
    e.session().tracks.iter().flat_map(|t| &t.playlists).flat_map(|p| &p.clips).map(|c| c.id).collect()
}

/// The clips that the session keeps Clip Effects for.
fn with_effects(e: &Engine) -> BTreeSet<ClipId> {
    let edit = &e.session().edit;
    let keys = edit.values.keys().chain(&edit.flags).filter_map(|key| key.strip_prefix("clip_fx."));
    keys.filter_map(|key| key.split('.').find_map(|part| part.parse().ok()).map(ClipId)).collect()
}

fn clip_at(e: &Engine, track: TrackId, start: i64) -> ClipId {
    e.session().track(track).unwrap().clips().iter().find(|c| c.start == start).unwrap().id
}

#[test]
fn every_piece_and_every_copy_of_a_clip_has_its_clip_effects() {
    // Every session that `voice` makes has the same ids.
    let (_, track, clip) = voice(-6.0, false);
    let part = json!({"tracks": [track], "start": 12_000, "end": 36_000});
    let after = json!({"tracks": [track], "at": 60_000});
    let copy = json!({"clips": [clip], "by": 60_000, "copy": true});
    let cases: Vec<Vec<(&str, Value)>> = vec![
        vec![("edit.separate", json!({"tracks": [track], "at": 10_000}))],
        vec![("edit.strip_silence", json!({"tracks": [track], "start": 0, "end": 48_000}))],
        vec![("edit.clear", part.clone())],
        vec![("edit.copy", part.clone()), ("edit.paste", after.clone())],
        vec![("edit.cut", part.clone()), ("edit.paste", after.clone())],
        vec![("edit.copy", part.clone()), ("edit.paste_repeat_to_fill", json!({"tracks": [track], "start": 60_000, "end": 120_000}))],
        vec![("edit.copy", part.clone()), ("edit.paste_merge_midi", after)],
        vec![("edit.move_clips", copy.clone())],
        vec![("edit.mode", json!({"mode": "shuffle"})), ("edit.move_clips", copy)],
        vec![("clip.loop", json!({"clips": [clip], "count": 3}))],
        vec![("track.split_into_mono", json!({"tracks": [track]}))],
        vec![("track.playlist_duplicate", json!({"tracks": [track]}))],
        vec![("edit.copy_to_new_playlist", part.clone())],
        vec![("edit.copy_to_duplicate_playlist", part)],
        vec![
            ("track.playlist_new", json!({"tracks": [track]})),
            ("track.playlist_promote", json!({"track": track, "playlist": 0, "start": 12_000, "end": 36_000})),
        ],
    ];
    for commands in &cases {
        for bypassed in [false, true] {
            let (mut e, _, clip) = voice(-6.0, bypassed);
            let expected = effects(&e, clip);
            for (command, params) in commands {
                e.execute(command, params).unwrap();
            }
            let clips = all_clips(&e);
            assert!(clips.len() > 1, "{commands:?} makes a clip");
            assert_eq!(with_effects(&e), clips, "a piece that is gone leaves nothing behind after {commands:?}");
            for clip in clips {
                assert_eq!(effects(&e, clip), expected, "clip {} after {commands:?}", clip.0);
            }
        }
    }
}

/// There is no MIDI clip at that place to merge it into.
#[test]
fn a_midi_clip_that_merge_midi_places_has_its_clip_effects() {
    let mut s = Session::default();
    let track = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, Some("Keys"));
    let clip = s.new_clip_id();
    edit::place_clip(&mut s, track, Clip::midi(clip, "Keys", 0, 48_000, Default::default()));
    let mut e = Engine::new(s);
    e.execute("clip.effects_set", &json!({"clips": [clip], "params": {"gain": -6.0}})).unwrap();
    e.execute("edit.copy", &json!({"tracks": [track], "start": 0, "end": 48_000})).unwrap();
    e.execute("edit.paste_merge_midi", &json!({"tracks": [track], "at": 60_000})).unwrap();
    assert_eq!(effects(&e, clip_at(&e, track, 60_000)), (vec![("gain".to_string(), -6.0)], false));
}

#[test]
fn a_clip_that_is_taken_out_leaves_no_clip_effects_behind_and_undo_brings_them_back() {
    let (_, track, clip) = voice(-6.0, false);
    let cases = [
        ("edit.clear", json!({"tracks": [track], "start": 0, "end": 0, "clips": [clip]})),
        ("edit.clear", json!({"tracks": [track], "start": 0, "end": 48_000})),
        ("track.delete", json!({"tracks": [track]})),
    ];
    for (command, params) in cases {
        for bypassed in [false, true] {
            let (mut e, _, clip) = voice(-6.0, bypassed);
            let before = effects(&e, clip);
            e.execute(command, &params).unwrap();
            assert!(all_clips(&e).is_empty() && with_effects(&e).is_empty(), "{command} {params}");
            assert!(e.undo());
            assert_eq!(effects(&e, clip), before, "{command} {params}");
        }
    }
}

#[test]
fn separating_a_clip_does_not_change_its_level() {
    let (mut e, track, clip) = voice(-6.0, false);
    e.execute("clip.effects_set", &json!({"clips": [clip], "params": {"eq.low_gain": 0.0}})).unwrap();
    let range = Range::new(0, 48_000);
    let before = soundcraft_mix::render_clips(e.session(), track, range);
    e.execute("edit.separate", &json!({"tracks": [track], "at": 10_000})).unwrap();
    assert_eq!(soundcraft_mix::render_clips(e.session(), track, range), before);
}

/// What a clip's id means can change after the copy: the clip gets other settings, or another session with a clip of
/// that number is opened.
#[test]
fn a_pasted_clip_has_the_clip_effects_it_was_copied_with() {
    for other_session in [false, true] {
        let (mut e, track, clip) = voice(-6.0, false);
        let copied = effects(&e, clip);
        e.execute("edit.copy", &json!({"tracks": [track], "start": 0, "end": 48_000})).unwrap();
        if other_session {
            e.replace_session(voice(3.0, true).0.session().clone());
        } else {
            e.execute("clip.effects_set", &json!({"clips": [clip], "params": {"gain": 3.0}})).unwrap();
        }
        e.execute("edit.paste", &json!({"tracks": [track], "at": 60_000})).unwrap();
        assert_eq!(effects(&e, clip_at(&e, track, 60_000)), copied, "another session: {other_session}");
    }
}

#[test]
fn imported_tracks_keep_the_clip_effects_of_their_clips() {
    let dir = std::env::temp_dir().join(format!("sc-import-clip-effects-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("donor.scraft").to_string_lossy().into_owned();
    let (mut donor, _, clip) = voice(-6.0, true);
    io::save_session(&mut donor, &path).unwrap();
    // A clip here has the number of the donor's clip, and other settings.
    let (mut e, track, _) = voice(3.0, false);
    e.execute("file.import_session_data", &json!({"path": path, "tracks": ["Voice"]})).unwrap();
    let imported = e.session().tracks.iter().find(|t| t.id != track).unwrap().id;
    assert_eq!(effects(&e, clip_at(&e, imported, 0)), effects(&donor, clip));
    std::fs::remove_dir_all(&dir).unwrap();
}
