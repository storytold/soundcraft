//! Conform to Tempo records the tempo of a clip's audio. Every copy of the clip knows it too, so conforming the copy later
//! plays it at the same speed as the original.

use craft_audio::AudioBuffer;
use serde_json::{Value, json};
use soundcraft_engine::{Engine, edit, io};
use soundcraft_model::{ChannelFormat, Clip, ClipId, FileFormat, Session, TrackId, TrackKind};

fn at_tempo(e: &mut Engine, bpm: f64) {
    e.session_mut().tempo.set_tempo(0, bpm).unwrap();
}

/// A session at 120 bpm with one clip that was conformed there and again at 60 bpm, so it plays at half speed.
fn slowed() -> (Engine, TrackId, ClipId) {
    let mut s = Session::default();
    let track = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Loop"));
    let audio = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 24_000]; 2] };
    let source = io::add_source(&mut s, "Loop", audio, None, FileFormat::Wav);
    let clip = s.new_clip_id();
    edit::place_clip(&mut s, track, Clip::audio(clip, "Loop", source, 0, 0, 24_000));
    let mut e = Engine::new(s);
    for bpm in [120.0, 60.0] {
        at_tempo(&mut e, bpm);
        e.execute("clip.conform_to_tempo", &json!({"clips": [clip]})).unwrap();
    }
    (e, track, clip)
}

/// Every clip in the session, on all playlists.
fn clips(e: &Engine) -> Vec<Clip> {
    e.session().tracks.iter().flat_map(|t| &t.playlists).flat_map(|p| &p.clips).cloned().collect()
}

/// Conforms every clip that can be heard at 90 bpm, where audio made for 120 bpm has to play a third longer.
fn assert_all_follow(e: &mut Engine, what: &str) {
    let heard: Vec<ClipId> = e.session().tracks.iter().flat_map(|t| t.clips()).map(|c| c.id).collect();
    at_tempo(e, 90.0);
    e.execute("clip.conform_to_tempo", &json!({"clips": heard})).unwrap();
    for id in heard {
        let stretch = e.session().find_clip(id).unwrap().1.stretch;
        assert!((stretch - 120.0 / 90.0).abs() < 1e-9, "clip {} plays at stretch {stretch} after {what}", id.0);
    }
}

#[test]
fn every_copy_of_a_conformed_clip_follows_the_tempo_as_the_clip_does() {
    // Every session that `slowed` makes has the same ids.
    let (_, track, clip) = slowed();
    let part = json!({"tracks": [track], "start": 12_000, "end": 36_000});
    let after = json!({"tracks": [track], "at": 120_000});
    let copy = json!({"clips": [clip], "by": 120_000, "copy": true});
    let cases: Vec<Vec<(&str, Value)>> = vec![
        vec![("edit.copy", part.clone()), ("edit.paste", after.clone())],
        vec![("edit.cut", part.clone()), ("edit.paste", after)],
        vec![("edit.copy", part.clone()), ("edit.paste_repeat_to_fill", json!({"tracks": [track], "start": 120_000, "end": 240_000}))],
        vec![("edit.move_clips", copy.clone())],
        vec![("edit.mode", json!({"mode": "shuffle"})), ("edit.move_clips", copy)],
        vec![("clip.loop", json!({"clips": [clip], "count": 3}))],
        vec![("track.split_into_mono", json!({"tracks": [track]}))],
        vec![("track.playlist_duplicate", json!({"tracks": [track]}))],
        vec![("edit.copy_to_new_playlist", part)],
        vec![
            ("track.playlist_new", json!({"tracks": [track]})),
            ("track.playlist_promote", json!({"track": track, "playlist": 0, "start": 12_000, "end": 36_000})),
        ],
    ];
    for commands in &cases {
        let (mut e, ..) = slowed();
        for (command, params) in commands {
            e.execute(command, params).unwrap();
        }
        assert!(clips(&e).iter().any(|c| c.id != clip), "nothing was copied by {commands:?}");
        assert_all_follow(&mut e, &format!("{commands:?}"));
    }
}

/// The clipboard keeps the tempo the clip had when it was copied, also for another session that has a clip of that number.
#[test]
fn a_clip_pasted_into_another_session_follows_the_tempo() {
    let (mut e, track, _) = slowed();
    e.execute("edit.copy", &json!({"tracks": [track], "start": 0, "end": 48_000})).unwrap();
    let (mut other, _, clip) = slowed();
    other.execute("clip.conform_to_tempo", &json!({"clips": [clip], "source_bpm": 200.0})).unwrap();
    e.replace_session(other.session().clone());
    e.execute("edit.clear", &json!({"tracks": [track], "start": 0, "end": 240_000})).unwrap();
    e.execute("edit.paste", &json!({"tracks": [track], "at": 0})).unwrap();
    assert_all_follow(&mut e, "a paste into another session");
}

#[test]
fn an_imported_track_follows_the_tempo_also_at_another_sample_rate() {
    for rate in [48_000, 96_000] {
        let dir = std::env::temp_dir().join(format!("sc-import-tempo-{rate}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("donor.scraft").to_string_lossy().into_owned();
        io::save_session(&mut slowed().0, &path).unwrap();
        let mut e = Engine::new(Session { sample_rate: soundcraft_time::SampleRate::new(rate).unwrap(), ..Session::default() });
        at_tempo(&mut e, 60.0);
        e.execute("file.import_session_data", &json!({"path": path, "tracks": ["Loop"]})).unwrap();
        assert_eq!(clips(&e).len(), 1);
        assert_all_follow(&mut e, &format!("an import at {rate} Hz"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

/// The audio of a warped clip was rendered at another speed, so the tempo recorded for the original isn't the copy's.
#[test]
fn a_copy_of_a_warped_clip_does_not_take_the_tempo_of_the_original_audio() {
    let (mut e, track, clip) = slowed();
    e.session_mut().edit.values.insert(format!("elastic.{}.src", clip.0), 1.0);
    e.execute("edit.copy", &json!({"tracks": [track], "start": 0, "end": 48_000})).unwrap();
    e.execute("edit.paste", &json!({"tracks": [track], "at": 120_000})).unwrap();
    let copy = clips(&e).iter().find(|c| c.start == 120_000).unwrap().id;
    assert!(!e.session().edit.values.contains_key(&format!("clip.bpm.{}", copy.0)));
}

/// A loop cut in two at 120: at 60 the first half has to stop at the second. A copy of it is whole again at 120, as the half itself is.
#[test]
fn a_copy_of_a_clip_that_was_stopped_short_gets_its_end_back() {
    for how in ["edit.move_clips", "edit.paste", "clip.loop"] {
        let mut s = Session::default();
        let track = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Loop"));
        let audio = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 96_000]; 2] };
        let source = io::add_source(&mut s, "Loop", audio, None, FileFormat::Wav);
        let ids = [0, 48_000].map(|at| {
            let clip = s.new_clip_id();
            edit::place_clip(&mut s, track, Clip::audio(clip, "Loop", source, at, at, 48_000));
            clip
        });
        let mut e = Engine::new(s);
        for bpm in [120.0, 60.0] {
            at_tempo(&mut e, bpm);
            e.execute("clip.conform_to_tempo", &json!({"clips": ids})).unwrap();
        }
        e.execute("edit.copy", &json!({"tracks": [track], "start": 0, "end": 48_000})).unwrap();
        e.execute(how, &json!({"clips": [ids[0]], "copy": true, "to": 480_000, "tracks": [track], "at": 480_000})).unwrap();
        let at = if how == "clip.loop" { 48_000 } else { 480_000 };
        let copy = clips(&e).iter().find(|c| c.start == at).unwrap().id;
        at_tempo(&mut e, 120.0);
        e.execute("clip.conform_to_tempo", &json!({"clips": [ids[0], copy]})).unwrap();
        let length = |id| e.session().find_clip(id).unwrap().1.length;
        assert_eq!((length(ids[0]), length(copy)), (48_000, 48_000), "{how}");
    }
}

/// A copy of a conformed clip that was cut heals as any other clip does, and still follows the tempo as a whole.
#[test]
fn a_cut_copy_of_a_conformed_clip_heals() {
    let (mut e, track, clip) = slowed();
    e.execute("edit.move_clips", &json!({"clips": [clip], "by": 120_000, "copy": true})).unwrap();
    let before = e.session().clone();
    e.execute("edit.separate", &json!({"tracks": [track], "at": 140_000})).unwrap();
    let healed = e.execute("edit.heal", &json!({"tracks": [track], "start": 140_000, "end": 140_000})).unwrap();
    assert_eq!(healed, json!({"healed": 1, "skipped": []}));
    assert_eq!((&e.session().tracks, &e.session().edit.values), (&before.tracks, &before.edit.values));
}
