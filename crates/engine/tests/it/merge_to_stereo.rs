//! #864: two mono tracks become one stereo track.
use craft_audio::AudioBuffer;
use serde_json::json;
use soundcraft_engine::{Engine, io};
use soundcraft_model::{ChannelFormat, Clip, FileFormat, Session, TrackId, TrackKind};
use soundcraft_time::Range;

/// Two mono tracks with these names, each with its own audio and (start, length) clips.
fn fixture(names: [&str; 2], clips: [&[(i64, i64)]; 2]) -> (Engine, [TrackId; 2]) {
    let mut s = Session::default();
    let mut ids = Vec::new();
    for ((name, clips), level) in names.into_iter().zip(clips).zip([0.2, 0.5]) {
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some(name));
        let buf = AudioBuffer { sample_rate: 48_000, channels: vec![(0..1000).map(|i| level + i as f32 * 0.0001).collect()] };
        let source = io::add_source(&mut s, name, buf, None, FileFormat::Wav);
        for &(start, len) in clips {
            let mut c = Clip::audio(s.new_clip_id(), name, source, 3, start, len);
            c.gain_db = -3.0;
            c.fade_in.len = 5;
            s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(c);
        }
        ids.push(t);
    }
    (Engine::new(s), [ids[0], ids[1]])
}

fn merge(e: &mut Engine, tracks: [TrackId; 2]) -> TrackId {
    let out = e.execute("track.merge_to_stereo", &json!({"tracks": tracks.map(|t| t.0)})).unwrap();
    TrackId(out["track"].as_u64().unwrap())
}

#[test]
fn each_side_plays_what_its_mono_track_played() {
    let (mut e, [a, b]) = fixture(["Left mic", "Right mic"], [&[(10, 100), (500, 50)], &[(60, 100), (800, 50)]]);
    let all = Range::new(0, 1000);
    let sides = [a, b].map(|t| soundcraft_mix::render_clips(e.session(), t, all).remove(0));
    let before = e.session().clone();
    let undo_len = e.undo_history().len();
    let new = merge(&mut e, [a, b]);
    let s = e.session();
    assert_eq!(soundcraft_mix::render_clips(s, new, all), sides);
    let t = s.track(new).unwrap();
    assert_eq!(t.format, ChannelFormat::Stereo);
    assert!(t.name.starts_with("Left mic"), "{}", t.name);
    let spans: Vec<_> = t.clips().iter().map(|c| (c.start, c.end())).collect();
    assert_eq!(spans, [(10, 160), (500, 550), (800, 850)], "clips that overlap become one, the rest stay apart");
    assert_eq!(s.track_index(new), s.track_index(b).map(|i| i + 1), "right below the two");
    for t in [a, b] {
        assert_eq!(s.track(t), before.track(t), "the mono tracks stay as they were");
    }
    assert_eq!(e.undo_history().len(), undo_len + 1);
    assert!(e.undo());
    assert_eq!(e.session(), &before);
}

#[test]
fn names_that_end_in_l_and_r_choose_the_sides() {
    let (mut e, [r, l]) = fixture(["Piano.R", "Piano.L"], [&[(0, 100)], &[(0, 100)]]);
    let all = Range::new(0, 100);
    let sides = [l, r].map(|t| soundcraft_mix::render_clips(e.session(), t, all).remove(0));
    let new = merge(&mut e, [r, l]);
    assert_eq!(soundcraft_mix::render_clips(e.session(), new, all), sides);
    assert_eq!(e.session().track(new).unwrap().name, "Piano");
}

#[test]
fn anything_but_two_mono_audio_tracks_with_clips_is_refused_without_an_edit() {
    let (mut e, [a, b]) = fixture(["A", "B"], [&[], &[]]);
    e.execute("track.new", &json!({"name": "Wide", "format": "stereo"})).unwrap();
    let before = e.session().clone();
    let undo_len = e.undo_history().len();
    for tracks in [json!([a.0]), json!([a.0, "Wide"]), json!([a.0, b.0, "Wide"]), json!([a.0, b.0])] {
        assert!(e.execute("track.merge_to_stereo", &json!({"tracks": tracks})).is_err(), "{tracks}");
    }
    assert_eq!(e.session(), &before);
    assert_eq!(e.undo_history().len(), undo_len);
}

#[test]
fn muted_clips_are_left_out_and_locked_ones_are_not() {
    let (mut e, [a, b]) = fixture(["A", "B"], [&[(0, 100), (200, 100)], &[(0, 100)]]);
    let clips = e.session_mut().track_mut(a).unwrap().playlist_mut().unwrap();
    clips.clips[0].edit_locked = true;
    clips.clips[1].muted = true;
    let before = e.session().track(a).cloned();
    let new = merge(&mut e, [a, b]);
    let t = e.session().track(new).unwrap();
    assert_eq!(t.clips().iter().map(|c| (c.start, c.end())).collect::<Vec<_>>(), [(0, 100)]);
    let audio = soundcraft_mix::render_clips(e.session(), new, Range::new(0, 100));
    assert!(audio.iter().all(|side| side.iter().any(|x| *x != 0.0)), "both sides sound");
    assert_eq!(e.session().track(a).cloned(), before);
}

#[test]
fn the_new_track_goes_through_the_folder_of_the_two() {
    let (mut e, [a, b]) = fixture(["A", "B"], [&[(0, 100)], &[(0, 100)]]);
    e.execute("track.move_to_new_folder", &json!({"tracks": [a.0, b.0], "name": "Pair"})).unwrap();
    let new = merge(&mut e, [a, b]);
    let (new, b) = (e.session().track(new).unwrap(), e.session().track(b).unwrap());
    assert!(b.folder.is_some());
    assert_eq!((new.folder, &new.mixer.output), (b.folder, &b.mixer.output));
}

#[test]
fn missing_audio_and_too_long_a_merge_are_refused_before_any_edit() {
    let half = i64::try_from(io::render_limit(2)).unwrap() * 3 / 5;
    let (mut long, tracks) = fixture(["A", "B"], [&[(0, half)], &[(half + 10, half)]]);
    let (mut missing, gone) = fixture(["A", "B"], [&[(0, 100)], &[(0, 100)]]);
    let source = missing.session().track(gone[1]).unwrap().clips()[0].source().unwrap();
    missing.session_mut().pool.remove(source);
    for (e, tracks) in [(&mut long, tracks), (&mut missing, gone)] {
        let before = e.session().clone();
        let undo_len = e.undo_history().len();
        assert!(e.execute("track.merge_to_stereo", &json!({"tracks": tracks.map(|t| t.0)})).is_err());
        assert_eq!(e.session(), &before);
        assert_eq!(e.undo_history().len(), undo_len);
    }
}
