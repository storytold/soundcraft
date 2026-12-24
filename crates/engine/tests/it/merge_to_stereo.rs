//! #864: two mono tracks become one stereo track.
use craft_audio::AudioBuffer;
use serde_json::json;
use soundcraft_engine::{Engine, io};
use soundcraft_model::{AutoParam, AutomationMode, ChannelFormat, Clip, FileFormat, Session, TrackId, TrackKind};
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

/// What the two tracks share stays: merging what Split into Mono would make sounds the same.
#[test]
fn what_the_two_tracks_share_is_kept() {
    let (mut e, tracks) = fixture(["Pad.L", "Pad.R"], [&[(0, 900)], &[(0, 900)]]);
    for (cmd, params) in [
        ("mix.new_bus", json!({"name": "Verb Bus"})),
        ("track.new", json!({"kind": "aux", "name": "Verb"})),
        ("track.input", json!({"tracks": ["Verb"], "input": "Verb Bus"})),
    ] {
        e.execute(cmd, &params).unwrap();
    }
    for (t, pan) in tracks.into_iter().zip([-1.0, 1.0]) {
        for (cmd, params) in [
            ("mix.volume", json!({"tracks": [t.0], "db": -12.0})),
            ("mix.pan", json!({"tracks": [t.0], "pan": pan})),
            ("mix.phase_invert", json!({"track": t.0, "value": true})),
            ("mix.send", json!({"track": t.0, "slot": 0, "bus": "Verb Bus", "level_db": -6.0})),
            ("mix.send_level", json!({"track": t.0, "slot": 0, "pan": pan})),
        ] {
            e.execute(cmd, &params).unwrap();
        }
        for (param, value) in [("volume", -20.0), ("send_a_level", -3.0)] {
            e.execute("automation.set_point", &json!({"track": t.0, "param": param, "at": 400, "value": value})).unwrap();
        }
    }
    let heard = |e: &Engine, on: &[TrackId], off: &[TrackId]| {
        let mut s = e.session().clone();
        for (ids, mute) in [(on, false), (off, true)] {
            ids.iter().for_each(|t| s.track_mut(*t).unwrap().mixer.mute = mute);
        }
        soundcraft_mix::render_range(&s, Range::new(0, 900), 64)
    };
    let before = heard(&e, &tracks, &[]);
    let out = e.execute("track.merge_to_stereo", &json!({"tracks": tracks.map(|t| t.0)})).unwrap();
    assert_eq!((&out["started_fresh"], &out["plugins_left_out"]), (&json!([]), &json!(0)));
    let new = TrackId(out["track"].as_u64().unwrap());
    assert_eq!(heard(&e, &[new], &tracks), before);
}

#[test]
fn what_differs_starts_fresh_and_is_named() {
    let (mut e, [a, b]) = fixture(["A", "B"], [&[(0, 100)], &[(0, 100)]]);
    e.execute("mix.insert", &json!({"track": a.0, "plugin": "gain"})).unwrap();
    let s = e.session_mut();
    s.track_mut(a).unwrap().mixer.volume_db = -6.0;
    s.track_mut(b).unwrap().mixer.trim_db = 3.0;
    let mixer = &mut s.track_mut(b).unwrap().mixer;
    mixer.solo_safe = true;
    mixer.pan = vec![0.5];
    let out = e.execute("track.merge_to_stereo", &json!({"tracks": [a.0, b.0]})).unwrap();
    assert_eq!((&out["started_fresh"], &out["plugins_left_out"]), (&json!(["level", "solo", "trim"]), &json!(1)));
    let new = e.session().track(TrackId(out["track"].as_u64().unwrap())).unwrap();
    let fresh = soundcraft_model::Mixer::new(ChannelFormat::Stereo);
    assert_eq!((new.mixer.volume_db, new.mixer.trim_db, new.mixer.solo_safe), (fresh.volume_db, fresh.trim_db, fresh.solo_safe));
    assert_eq!(new.mixer.pan, [0.0, 0.5], "each side keeps its pan");
    assert!(new.mixer.inserts.iter().all(Option::is_none));
}

/// Tracks nobody has panned become the two sides of a stereo track; a pan or its automation stays with its side.
#[test]
fn unpanned_tracks_go_left_and_right() {
    for automated in [false, true] {
        let (mut e, [a, b]) = fixture(["A", "B"], [&[(0, 100)], &[(0, 100)]]);
        if automated {
            e.execute("automation.set_point", &json!({"track": b.0, "param": "pan", "at": 50, "value": 0.25})).unwrap();
        }
        let new = merge(&mut e, [a, b]);
        let new = e.session().track(new).unwrap();
        let lanes: Vec<_> = new.automation.iter().filter(|l| !l.points.is_empty()).map(|l| l.param.clone()).collect();
        if automated {
            assert_eq!((&new.mixer.pan, lanes), (&vec![0.0, 0.0], vec![AutoParam::Pan(1)]));
        } else {
            assert_eq!((&new.mixer.pan, lanes), (&vec![-1.0, 1.0], vec![]));
        }
    }
}

/// Two faders at different heights under the same automation sound the same, so the merge keeps that automation. If only
/// one track plays its automation, they don't, and the merge says so.
#[test]
fn a_fader_under_the_same_automation_does_not_count_as_different() {
    for off in [false, true] {
        let (mut e, tracks) = fixture(["Pad.L", "Pad.R"], [&[(0, 900)], &[(0, 900)]]);
        for t in tracks {
            e.execute("automation.set_point", &json!({"track": t.0, "param": "volume", "at": 400, "value": -20.0})).unwrap();
        }
        let right = &mut e.session_mut().track_mut(tracks[1]).unwrap().mixer;
        right.volume_db = -11.0;
        if off {
            right.automation_mode = AutomationMode::Off;
        }
        let out = e.execute("track.merge_to_stereo", &json!({"tracks": tracks.map(|t| t.0)})).unwrap();
        assert_eq!(out["started_fresh"], if off { json!(["level", "automation"]) } else { json!([]) });
        let new = e.session().track(TrackId(out["track"].as_u64().unwrap())).unwrap();
        assert_eq!(new.automation.iter().any(|lane| lane.param == AutoParam::Volume), !off);
    }
}

/// Whether the merged track plays what the two did, and what the merge named.
fn merged_sounds_the_same(e: &mut Engine, tracks: [TrackId; 2]) -> (bool, serde_json::Value) {
    let heard = |e: &Engine, off: &[TrackId]| {
        let mut s = e.session().clone();
        off.iter().for_each(|t| s.track_mut(*t).unwrap().inactive = true);
        soundcraft_mix::render_range(&s, Range::new(0, 900), 64)
    };
    let before = heard(e, &[]);
    let out = e.execute("track.merge_to_stereo", &json!({"tracks": tracks.map(|t| t.0)})).unwrap();
    let after = heard(e, &tracks);
    let same = before.iter().flatten().zip(after.iter().flatten()).all(|(a, b)| (a - b).abs() < 1e-4);
    (same, out["started_fresh"].clone())
}

/// The mixer decides when a volume lane is heard: also with `enabled` off, but not in Write.
#[test]
fn shared_automation_is_judged_as_the_mixer_plays_it() {
    use AutomationMode::{Read, Write};
    for (modes, enabled, named) in
        [([Read, Read], false, json!([])), ([Write, Write], true, json!(["level"])), ([Write, Read], true, json!(["level", "automation"]))]
    {
        let (mut e, tracks) = fixture(["Pad.L", "Pad.R"], [&[(0, 900)], &[(0, 900)]]);
        for ((t, pan), (mode, db)) in tracks.into_iter().zip([-1.0, 1.0]).zip(modes.into_iter().zip([-6.0, -11.0])) {
            e.execute("automation.set_point", &json!({"track": t.0, "param": "volume", "at": 400, "value": -20.0})).unwrap();
            let track = e.session_mut().track_mut(t).unwrap();
            track.automation.iter_mut().for_each(|lane| lane.enabled = enabled);
            (track.mixer.automation_mode, track.mixer.volume_db, track.mixer.pan) = (mode, db, vec![pan]);
        }
        let (same, fresh) = merged_sounds_the_same(&mut e, tracks);
        assert_eq!((same, fresh), (named == json!([]), named), "{modes:?}");
    }
}

/// A difference in the trim automation leaves the shared level alone, and a mute lane does not hide a mute button.
#[test]
fn trim_and_mute_are_named_for_themselves() {
    let trim = AutoParam::Plugin { slot: u8::MAX, param: "trim".into() };
    for what in ["trim", "mute"] {
        let (mut e, tracks) = fixture(["A", "B"], [&[(0, 100)], &[(0, 100)]]);
        for t in tracks {
            e.execute("mix.volume", &json!({"tracks": [t.0], "db": -6.0})).unwrap();
            e.execute("automation.set_point", &json!({"track": t.0, "param": "mute", "at": 50, "value": 0.0})).unwrap();
        }
        let left = e.session_mut().track_mut(tracks[0]).unwrap();
        if what == "trim" {
            let lane = left.automation[0].clone();
            left.automation.push(soundcraft_model::AutomationLane { param: trim.clone(), ..lane });
        } else {
            left.mixer.mute = true;
        }
        let out = e.execute("track.merge_to_stereo", &json!({"tracks": tracks.map(|t| t.0)})).unwrap();
        assert_eq!(out["started_fresh"], json!([what]));
        let new = e.session().track(TrackId(out["track"].as_u64().unwrap())).unwrap();
        assert_eq!((new.mixer.volume_db, new.mixer.mute), (-6.0, false));
    }
}

/// Two mono ambiences on the rear speakers of a 5.1 mix: the stereo track plays there too, LFE send and sends included.
/// Where no stereo track can stand, the merge says so.
#[test]
fn merging_a_rear_pair_stays_in_the_rear() {
    let (wide, middle, one_side) = ([-1.0, 1.0], [0.0, 0.0], [1.0, 1.0]);
    let kept = json!([]);
    let lost = json!(["pan"]);
    for (sides, own, named) in [(wide, false, &kept), (wide, true, &kept), (middle, false, &lost), (one_side, false, &lost)] {
        let (mut e, tracks) = fixture(["Amb.L", "Amb.R"], [&[(0, 900)], &[(0, 900)]]);
        for (cmd, params) in [
            ("setup.main_format", json!({"format": "5.1"})),
            ("mix.new_bus", json!({"name": "Rear", "format": "5.1"})),
            ("track.new", json!({"kind": "aux", "name": "Verb", "format": "5.1"})),
            ("track.input", json!({"tracks": ["Verb"], "input": "Rear"})),
        ] {
            e.execute(cmd, &params).unwrap();
        }
        for (t, x) in tracks.into_iter().zip(sides) {
            e.execute("mix.surround_pan", &json!({"tracks": [t.0], "x": x, "y": -1.0, "lfe_db": -16.0})).unwrap();
            e.execute("mix.send", &json!({"track": t.0, "slot": 0, "bus": "Rear", "level_db": -6.0})).unwrap();
            let mixer = &mut e.session_mut().track_mut(t).unwrap().mixer;
            let at = mixer.surround.unwrap();
            let send = mixer.sends[0].as_mut().unwrap();
            // A send of its own place, in front, or one that stays out of the surround field.
            send.surround = own.then_some(soundcraft_model::SurroundPan { y: 1.0, ..at });
            (send.follow_main_pan, send.pan) = (false, x);
        }
        assert_eq!(merged_sounds_the_same(&mut e, tracks), (*named == kept, named.clone()), "{sides:?} {own}");
    }
}

/// Two tracks that are switched off don't come back as one that plays.
#[test]
fn merging_inactive_tracks_stays_silent() {
    let (mut e, tracks) = fixture(["A", "B"], [&[(0, 100)], &[(0, 100)]]);
    e.execute("track.make_inactive", &json!({"tracks": tracks.map(|t| t.0), "inactive": true})).unwrap();
    merge(&mut e, tracks);
    let mix = soundcraft_mix::render_range(e.session(), Range::new(0, 100), 64);
    assert!(mix.iter().flatten().all(|x| *x == 0.0));
}

/// The sends stay, but a stereo track's sends have no pan, so its automation is named.
#[test]
fn lost_send_pan_automation_is_named() {
    let (mut e, tracks) = fixture(["A", "B"], [&[(0, 100)], &[(0, 100)]]);
    e.execute("mix.new_bus", &json!({"name": "Verb", "format": "stereo"})).unwrap();
    for t in tracks {
        e.execute("mix.send", &json!({"track": t.0, "slot": 0, "bus": "Verb", "level_db": -6.0})).unwrap();
    }
    e.session_mut().track_mut(tracks[0]).unwrap().lane_mut(&AutoParam::SendPan(0)).set_point(50, 0.5);
    let out = e.execute("track.merge_to_stereo", &json!({"tracks": tracks.map(|t| t.0)})).unwrap();
    assert_eq!(out["started_fresh"], json!(["send_pan"]));
    assert!(e.session().track(TrackId(out["track"].as_u64().unwrap())).unwrap().mixer.sends[0].is_some());
}
