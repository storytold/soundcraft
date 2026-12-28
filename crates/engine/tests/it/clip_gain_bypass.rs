//! Clip › Clip Gain › Bypass: the clip's gain isn't heard, but stays with the clip, its pieces and its copies.

use craft_audio::AudioBuffer;
use serde_json::{Value, json};
use soundcraft_dsp::offline::{SpeedRampChange, SpeedRampMap, SpeedRampSelection};
use soundcraft_engine::{Engine, edit, io};
use soundcraft_mix::{clip_gain_bypassed, render_clips};
use soundcraft_model::{AutoParam, ChannelFormat, Clip, ClipContent, ClipId, FileFormat, Session, TrackId, TrackKind};
use soundcraft_time::Range;

const ALL: Range = Range { start: 0, end: 48_000 };

/// A mono clip with fades that a gain and a gain line make quieter.
fn quiet() -> (Engine, TrackId, ClipId) {
    let mut s = Session::default();
    let track = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Voice"));
    let audio = AudioBuffer { sample_rate: 48_000, channels: vec![(0..48_000).map(|i| (i as f32 * 0.05).sin() * 0.5).collect()] };
    let source = io::add_source(&mut s, "Voice", audio, None, FileFormat::Wav);
    let id = s.new_clip_id();
    let mut clip = Clip::audio(id, "Voice", source, 0, 0, 48_000);
    (clip.fade_in.len, clip.fade_out.len) = (2_000, 3_000);
    (clip.gain_db, clip.gain_env) = (-9.0, vec![(0, 0.0), (24_000, -12.0), (48_000, 0.0)]);
    edit::place_clip(&mut s, track, clip);
    (Engine::new(s), track, id)
}

fn bypass(e: &mut Engine, clip: ClipId) {
    e.execute("clip.gain_bypass", &json!({"clips": [clip], "value": true})).unwrap();
}

fn heard(e: &Engine, track: TrackId) -> Vec<Vec<f32>> {
    render_clips(e.session(), track, ALL)
}

fn gain(e: &Engine, clip: ClipId) -> (f32, Vec<(i64, f32)>) {
    let c = e.session().find_clip(clip).unwrap().1;
    (c.gain_db, c.gain_env.clone())
}

/// The largest difference between two renders.
fn apart(a: &[Vec<f32>], b: &[Vec<f32>]) -> f32 {
    assert_eq!(a[0].len(), b[0].len());
    a[0].iter().zip(&b[0]).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max)
}

#[test]
fn bypass_plays_the_clip_without_its_gain_and_brings_it_back() {
    let (mut e, track, clip) = quiet();
    let (quiet_sound, line) = (heard(&e, track), gain(&e, clip));
    let mut plain = e.session().clone();
    let c = plain.find_clip_mut(clip).unwrap();
    c.gain_db = 0.0;
    c.gain_env.clear();
    let plain = render_clips(&plain, track, ALL);

    e.execute("edit.select", &json!({"clips": [clip]})).unwrap();
    e.execute("clip.gain_bypass", &json!({})).unwrap();
    assert_eq!(heard(&e, track), plain, "only the fades are left");
    assert_eq!(gain(&e, clip), line, "the gain is kept");
    assert!(soundcraft_engine::cmd::selected_gain_is_bypassed(&e));

    e.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(heard(&e, track), quiet_sound, "Undo");
    e.execute("edit.redo", &json!({})).unwrap();
    assert_eq!(heard(&e, track), plain, "Redo");
    e.execute("clip.gain_bypass", &json!({})).unwrap();
    assert_eq!(heard(&e, track), quiet_sound, "the same command again");

    // Clearing the gain also ends the bypass, so a gain set later is heard.
    bypass(&mut e, clip);
    e.execute("edit.clear_clip_gain", &json!({"clips": [clip]})).unwrap();
    assert!(!clip_gain_bypassed(e.session(), clip));
    assert!(e.execute("clip.gain_bypass", &json!({"clips": [clip]})).is_err(), "there is no gain to bypass");
}

#[test]
fn a_value_that_is_not_true_or_false_is_refused_and_changes_nothing() {
    let (mut e, _, clip) = quiet();
    for value in [json!("false"), json!(0), json!(null)] {
        assert!(e.execute("clip.gain_bypass", &json!({"clips": [clip], "value": value})).is_err(), "{value}");
        assert!(!clip_gain_bypassed(e.session(), clip), "{value}: the gain was bypassed");
    }
    bypass(&mut e, clip);
    assert!(e.execute("clip.gain_bypass", &json!({"clips": [clip], "value": "true"})).is_err());
    assert!(clip_gain_bypassed(e.session(), clip), "a refused value leaves the bypass as it was");
}

#[test]
fn pieces_copies_and_files_keep_the_bypass() {
    let (_, track, clip) = quiet();
    let dir = tempfile::tempdir().unwrap();
    let path = |name: &str| dir.path().join(name).to_str().unwrap().to_string();
    let part = json!({"tracks": [track], "start": 12_000, "end": 36_000});
    let cases: Vec<Vec<(&str, Value)>> = vec![
        vec![("edit.separate", json!({"tracks": [track], "at": 10_000}))],
        vec![("edit.copy", part), ("edit.paste", json!({"tracks": [track], "at": 60_000}))],
        vec![("edit.duplicate", json!({"tracks": [track], "start": 0, "end": 48_000}))],
        vec![("edit.repeat", json!({"tracks": [track], "start": 12_000, "end": 60_000, "count": 2}))],
        vec![("track.duplicate", json!({"tracks": [track]}))],
        vec![
            ("file.export_clip_groups", json!({"clips": [clip], "path": path("group.scgrp")})),
            ("file.import_clip_groups", json!({"path": path("group.scgrp"), "at": 96_000})),
        ],
    ];
    for steps in cases {
        let mut e = quiet().0;
        bypass(&mut e, clip);
        let before = e.session().all_clips().count();
        for (command, params) in &steps {
            e.execute(command, params).unwrap_or_else(|err| panic!("{command}: {err}"));
        }
        let s = e.session();
        assert!(s.all_clips().count() > before, "{}: it made a clip", steps[0].0);
        for c in s.all_clips() {
            assert!(clip_gain_bypassed(s, c.id), "{}: a clip at {} lost it", steps[0].0, c.start);
        }
    }
    let mut e = quiet().0;
    bypass(&mut e, clip);
    io::save_session(&mut e, &path("Song.scraft")).unwrap();
    let mut reopened = Engine::new(Session::default());
    io::open_session(&mut reopened, path("Song.scraft")).unwrap();
    assert!(clip_gain_bypassed(reopened.session(), clip), "saved and reopened");
    assert_eq!(gain(&reopened, clip), gain(&e, clip));
}

#[test]
fn a_clip_with_clip_effects_too_repeats_whole_with_both_and_in_no_piece() {
    let (mut e, track, clip) = quiet();
    bypass(&mut e, clip);
    e.execute("clip.effects_set", &json!({"clips": [clip], "params": {"gain": -6.0}})).unwrap();
    let before = e.session().clone();
    let part = json!({"tracks": [track], "start": 12_000, "end": 60_000, "count": 2});
    assert!(e.execute("edit.repeat", &part).is_err(), "Clip Effects belong to the whole clip");
    assert_eq!(*e.session(), before, "the refused repeat changes nothing");

    e.execute("edit.repeat", &json!({"tracks": [track], "start": 0, "end": 48_000, "count": 2})).unwrap();
    let s = e.session();
    assert_eq!(s.all_clips().count(), 3);
    for c in s.all_clips() {
        assert!(clip_gain_bypassed(s, c.id), "the clip at {} lost the bypass", c.start);
        assert_eq!(s.edit.values.get(&format!("clip_fx.{}.gain", c.id.0)), Some(&-6.0), "the clip at {} lost its Clip Effects", c.start);
    }
}

#[test]
fn processing_a_clip_renders_what_is_heard_and_keeps_the_bypassed_gain() {
    for (command, params) in [
        ("clip.effects_render", json!({})),
        ("audiosuite.process", json!({"plugin": "duplicate"})),
        ("audiosuite.process", json!({"plugin": "gain", "params": {"db": 0.0}})),
    ] {
        let (mut e, track, clip) = quiet();
        bypass(&mut e, clip);
        let (before, line) = (heard(&e, track), gain(&e, clip));
        let mut params = params;
        params["clips"] = json!([clip]);
        e.execute(command, &params).unwrap();
        assert!(apart(&heard(&e, track), &before) < 1e-4, "{command}: it sounds the same");
        assert_eq!(gain(&e, clip), line, "{command}: the gain is kept");
        assert!(clip_gain_bypassed(e.session(), clip), "{command}");
    }
    let (mut e, track, clip) = quiet();
    bypass(&mut e, clip);
    e.execute("audiosuite.process", &json!({"plugin": "reverse", "clips": [clip]})).unwrap();
    let reversed = e.session().find_clip(clip).unwrap().1;
    assert!(reversed.gain_env.iter().all(|p| (0..48_000).contains(&p.0)), "{:?}", reversed.gain_env);
    let original = quiet().0;
    let original = original.session().find_clip(clip).unwrap().1;
    for at in [0, 10_000, 30_000, 47_999] {
        assert!((reversed.env_db_at(at) - original.env_db_at(47_999 - at)).abs() < 1e-2, "the line is turned around at {at}");
    }
    e.execute("edit.duplicate", &json!({"tracks": [track], "start": 0, "end": 48_000})).unwrap();
    assert!(e.execute("clip.gain_render", &json!({"clips": [clip]})).is_err(), "a bypassed gain has nothing to render");
}

#[test]
fn a_speed_ramp_bends_the_bypassed_gain_line_with_the_audio() {
    let original = quiet().0;
    let clip = original.session().all_clips().next().unwrap().clone();
    for (change, selection) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
        let (mut e, _, id) = quiet();
        bypass(&mut e, id);
        let params = json!({"change": change, "selection": selection});
        e.execute("audiosuite.process", &json!({"plugin": "speed_ramp", "params": params, "clips": [id]})).unwrap();
        let ramped = e.session().find_clip(id).unwrap().1;
        let change = if change == 1 { SpeedRampChange::SpeedUp } else { SpeedRampChange::SlowDown };
        let selection = if selection == 1 { SpeedRampSelection::Extend } else { SpeedRampSelection::FitTo };
        let map = SpeedRampMap::new(48_000, change, selection);
        for n in (0..ramped.length).step_by(500) {
            let played = map.source(n as usize).round() as i64;
            let (now, then) = (ramped.env_db_at(n), clip.env_db_at(played));
            assert!((now - then).abs() < 0.2, "{change:?} {selection:?} at {n}: {now} dB over audio that had {then} dB");
        }
    }
}

#[test]
fn converting_between_clip_gain_and_volume_goes_by_what_is_heard() {
    for command in ["automation.clip_gain_to_volume", "edit.automation_coalesce_clip_gain_to_volume"] {
        let (mut e, track, clip) = quiet();
        bypass(&mut e, clip);
        let line = gain(&e, clip);
        e.execute(command, &json!({"tracks": [track], "start": 0, "end": 48_000})).unwrap();
        assert_eq!(gain(&e, clip), line, "{command}: the bypassed gain stays");
        let lane = e.session().track(track).unwrap().lane(&AutoParam::Volume);
        assert!(lane.is_none_or(|l| l.points.iter().all(|p| p.value.abs() < 1e-3)), "{command}: nothing goes to the volume");
    }
    let (mut e, track, clip) = quiet();
    bypass(&mut e, clip);
    let line = gain(&e, clip);
    e.execute("edit.automation_coalesce_volume_to_clip_gain", &json!({"tracks": [track]})).unwrap();
    assert_eq!(gain(&e, clip), line, "without any volume the bypassed gain stays");
    for command in ["automation.volume_to_clip_gain", "edit.automation_coalesce_volume_to_clip_gain"] {
        let (mut e, track, clip) = quiet();
        bypass(&mut e, clip);
        let lane = e.session_mut().track_mut(track).unwrap().lane_mut(&AutoParam::Volume);
        lane.set_point(0, -6.0);
        lane.set_point(48_000, -6.0);
        e.execute(command, &json!({"tracks": [track], "start": 0, "end": 48_000})).unwrap();
        assert!(!clip_gain_bypassed(e.session(), clip), "{command}: the volume is heard");
        let (db, line) = gain(&e, clip);
        assert!(
            line.iter().all(|p| (db + p.1 + 6.0).abs() < 1e-3) && (db + e.session().find_clip(clip).unwrap().1.env_db_at(0) + 6.0).abs() < 1e-3,
            "{command}: {db} {line:?}"
        );
    }
}

/// The track with a bypassed clip from 0 to 48,000, and one more clip at each of `others`: start, length and gain.
fn beside_bypassed(others: &[(i64, i64, f32)]) -> (Engine, TrackId, ClipId) {
    let (mut e, track, bypassed) = quiet();
    let ClipContent::Audio { source, .. } = e.session().find_clip(bypassed).unwrap().1.content else { unreachable!() };
    bypass(&mut e, bypassed);
    e.session_mut().find_clip_mut(bypassed).unwrap().start = 48_000;
    for &(start, length, db) in others {
        let id = e.session_mut().new_clip_id();
        let mut clip = Clip::audio(id, "Other", source, 0, start, length);
        clip.gain_db = db;
        e.session_mut().track_mut(track).unwrap().playlist_mut().unwrap().clips.push(clip);
    }
    (e, track, bypassed)
}

/// What the whole song sounds like, the volume included.
fn song(s: &Session) -> Vec<Vec<f32>> {
    soundcraft_mix::render_range(s, Range::new(0, 144_000), 1024)
}

#[test]
fn moving_clip_gain_to_the_volume_leaves_the_sound_of_a_bypassed_clip_alone() {
    let layouts: [(&str, &[(i64, i64, f32)]); 7] = [
        ("before it", &[(0, 48_000, -6.0)]),
        ("after it", &[(96_000, 48_000, -6.0)]),
        ("on both sides, apart", &[(0, 40_000, -6.0), (104_000, 40_000, 6.0)]),
        ("over its start", &[(24_000, 48_000, -6.0)]),
        ("over its end", &[(72_000, 48_000, -6.0)]),
        ("over all of it", &[(24_000, 48_000, -6.0), (30_000, 90_000, 4.0)]),
        ("with a clip without a gain over it", &[(0, 48_000, -6.0), (72_000, 48_000, 0.0)]),
    ];
    for command in ["automation.clip_gain_to_volume", "edit.automation_coalesce_clip_gain_to_volume"] {
        for (name, others) in layouts {
            for volume in [&[][..], &[(0, -3.0), (70_000, 2.0), (144_000, -8.0)]] {
                let (mut e, track, bypassed) = beside_bypassed(others);
                for &(at, db) in volume {
                    e.session_mut().track_mut(track).unwrap().lane_mut(&AutoParam::Volume).set_point(at, db);
                }
                let (before, line) = (song(e.session()), gain(&e, bypassed));
                e.execute(command, &json!({"tracks": [track], "start": 0, "end": 144_000})).unwrap();
                let s = e.session();
                assert!(apart(&song(s), &before) < 2e-3, "{command}, {name}, {volume:?}: off by {}", apart(&song(s), &before));
                assert!(s.track(track).unwrap().lane(&AutoParam::Volume).is_some_and(|l| !l.points.is_empty()), "{command}, {name}: nothing moved");
                assert_eq!(gain(&e, bypassed), line, "{command}, {name}: the bypassed gain stays");
                assert!(clip_gain_bypassed(e.session(), bypassed), "{command}, {name}");
            }
        }
    }
}

#[test]
fn a_muted_clips_gain_on_the_volume_leaves_a_bypassed_clip_under_it_alone() {
    for command in ["automation.clip_gain_to_volume", "edit.automation_coalesce_clip_gain_to_volume"] {
        let (mut e, track, _) = beside_bypassed(&[(0, 144_000, -6.0)]);
        e.session_mut().track_mut(track).unwrap().playlist_mut().unwrap().clips.iter_mut().filter(|c| c.name == "Other").for_each(|c| c.muted = true);
        let before = song(e.session());
        e.execute(command, &json!({"tracks": [track], "start": 0, "end": 144_000})).unwrap();
        assert!(apart(&song(e.session()), &before) < 2e-3, "{command}");
    }
}

#[test]
fn a_clip_without_gain_over_a_bypassed_one_does_not_stop_the_conversion() {
    for (command, params) in
        [("automation.clip_gain_to_volume", json!({"start": 0, "end": 96_000})), ("edit.automation_coalesce_clip_gain_to_volume", json!({}))]
    {
        let (mut e, track, bypassed) = quiet();
        let ClipContent::Audio { source, .. } = e.session().find_clip(bypassed).unwrap().1.content else { unreachable!() };
        bypass(&mut e, bypassed);
        let over = e.session_mut().new_clip_id();
        let mut clip = Clip::audio(over, "Over", source, 0, 0, 48_000);
        clip.start = 24_000;
        e.session_mut().track_mut(track).unwrap().playlist_mut().unwrap().clips.push(clip);
        let mut params = params;
        params["tracks"] = json!([track]);
        e.execute(command, &params).unwrap_or_else(|err| panic!("{command}: nothing would move: {err:?}"));
        let lane = e.session().track(track).unwrap().lane(&AutoParam::Volume);
        assert!(lane.is_none_or(|l| l.points.iter().all(|p| p.value == 0.0)), "{command}: the level stays");
    }
}

#[test]
fn a_volume_with_nothing_to_move_leaves_the_bypassed_gain() {
    for command in ["automation.volume_to_clip_gain", "edit.automation_coalesce_volume_to_clip_gain"] {
        for end in [10_000, 48_000] {
            let (mut e, track, clip) = quiet();
            bypass(&mut e, clip);
            let line = gain(&e, clip);
            let lane = e.session_mut().track_mut(track).unwrap().lane_mut(&AutoParam::Volume);
            lane.set_point(0, 0.0);
            lane.set_point(48_000, 0.0);
            let before = song(e.session());
            e.execute(command, &json!({"tracks": [track], "start": 0, "end": end})).unwrap();
            assert_eq!(gain(&e, clip), line, "{command} to {end}: the gain is gone");
            assert!(clip_gain_bypassed(e.session(), clip), "{command} to {end}");
            assert_eq!(song(e.session()), before, "{command} to {end}");
        }
    }
}

#[test]
fn a_volume_that_does_not_play_replaces_no_bypassed_gain() {
    for command in ["automation.volume_to_clip_gain", "edit.automation_coalesce_volume_to_clip_gain"] {
        let (mut e, track, clip) = quiet();
        bypass(&mut e, clip);
        let tr = e.session_mut().track_mut(track).unwrap();
        tr.lane_mut(&AutoParam::Volume).set_point(0, -6.0);
        tr.mixer.automation_mode = soundcraft_model::AutomationMode::Off;
        let before = e.session().clone();
        let convert = json!({"tracks": [track], "start": 0, "end": 48_000});
        assert!(e.execute(command, &convert).is_err(), "{command}");
        assert_eq!(*e.session(), before, "{command}: the refused conversion changes nothing");
        // The volume that isn't heard can still go to a gain that is.
        e.execute("clip.gain_bypass", &json!({"clips": [clip], "value": false})).unwrap();
        e.execute(command, &convert).unwrap();
    }
}

#[test]
fn cutting_a_crossfade_puts_no_fade_on_a_bypassed_gain_line() {
    let (mut e, track, bypassed) = beside_bypassed(&[(90_000, 48_000, 0.0)]);
    e.session_mut().find_clip_mut(bypassed).unwrap().fade_out.len = 6_000;
    let line = gain(&e, bypassed);
    let level = |env: &[(i64, f32)], at: i64| Clip { gain_env: env.to_vec(), ..e.session().find_clip(bypassed).unwrap().1.clone() }.env_db_at(at);
    // Up to the middle of the crossfade.
    let copied = edit::copy_range(e.session(), track, Range::new(48_000, 93_000));
    let piece = copied.iter().find(|c| c.start == 0).unwrap();
    for at in [0, 20_000, 43_000, 44_900] {
        assert!((level(&piece.gain_env, at) - level(&line.1, at)).abs() < 0.01, "at {at}: {:?}", piece.gain_env);
    }
}

#[test]
fn tab_to_transient_goes_by_what_is_heard() {
    let mut s = Session::default();
    let track = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Hits"));
    let hit = |i: usize| if (24_000..26_000).contains(&i) { (i as f32 * 0.3).sin() * 0.9 } else { 0.0 };
    let audio = AudioBuffer { sample_rate: 48_000, channels: vec![(0..48_000).map(hit).collect()] };
    let source = io::add_source(&mut s, "Hits", audio, None, FileFormat::Wav);
    let id = s.new_clip_id();
    let mut clip = Clip::audio(id, "Hits", source, 0, 0, 48_000);
    clip.gain_db = -144.0;
    edit::place_clip(&mut s, track, clip);
    let mut e = Engine::new(s);
    e.execute("options.tab_to_transient", &json!({"value": true})).unwrap();
    let mut tab = |bypassed: bool| {
        e.execute("clip.gain_bypass", &json!({"clips": [id], "value": bypassed})).unwrap();
        e.execute("edit.select", &json!({"tracks": [track], "start": 1_000, "end": 1_000})).unwrap();
        e.execute("edit.tab", &json!({})).unwrap();
        e.session().edit.selection.start
    };
    let silent = tab(false);
    let heard = tab(true);
    assert!((23_000..26_500).contains(&heard), "{heard}");
    assert_ne!(silent, heard);
}
