use serde_json::json;
use soundcraft_engine::Engine;
use soundcraft_model::{ChannelFormat, Clip, Session, SourceId, TrackKind};

#[test]
fn trim_to_selection_keeps_clips_sorted() {
    let mut session = Session::default();
    let track = session.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let long = session.new_clip_id();
    let short = session.new_clip_id();
    session.track_mut(track).unwrap().playlist_mut().unwrap().clips =
        vec![Clip::audio(long, "long", SourceId(1), 0, 0, 30), Clip::audio(short, "short", SourceId(1), 0, 5, 5)];
    let mut engine = Engine::new(session);
    engine.execute("edit.trim_to_selection", &json!({"tracks": [track.0], "start": 15, "end": 20})).unwrap();
    let clips = engine.session().track(track).unwrap().clips();
    assert_eq!(clips.iter().map(|c| (c.id, c.start, c.length)).collect::<Vec<_>>(), vec![(short, 5, 5), (long, 15, 5)]);
    engine.undo();
    let clips = engine.session().track(track).unwrap().clips();
    assert_eq!(clips.iter().map(|c| (c.id, c.start, c.length)).collect::<Vec<_>>(), vec![(long, 0, 30), (short, 5, 5)]);
}

fn three_clip_session() -> (Session, soundcraft_model::TrackId, [soundcraft_model::ClipId; 3]) {
    let mut session = Session::default();
    let track = session.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let ids = [session.new_clip_id(), session.new_clip_id(), session.new_clip_id()];
    session.track_mut(track).unwrap().playlist_mut().unwrap().clips = vec![
        Clip::audio(ids[0], "free", SourceId(1), 0, 0, 100),
        Clip::audio(ids[1], "edit-locked", SourceId(1), 0, 100, 100),
        Clip::audio(ids[2], "time-locked", SourceId(1), 0, 200, 100),
    ];
    let pl = session.track_mut(track).unwrap().playlist_mut().unwrap();
    pl.clips[1].edit_locked = true;
    pl.clips[2].time_locked = true;
    (session, track, ids)
}

#[test]
fn trim_to_selection_leaves_locked_clips_whole() {
    let (session, track, ids) = three_clip_session();
    let mut engine = Engine::new(session);
    let result = engine.execute("edit.trim_to_selection", &json!({"tracks": [track.0], "start": 50, "end": 250})).unwrap();
    let clips = engine.session().track(track).unwrap().clips();
    assert_eq!(clips.iter().map(|c| (c.id, c.start, c.length)).collect::<Vec<_>>(), vec![(ids[0], 50, 50), (ids[1], 100, 100), (ids[2], 200, 100)]);
    assert_eq!(result["trimmed"], json!(1));
    engine.undo();
    assert_eq!(engine.session().track(track).unwrap().clips()[0].length, 100);
}

#[test]
fn edit_trim_skips_locked_clips() {
    let (session, track, ids) = three_clip_session();
    let mut engine = Engine::new(session);
    engine.execute("edit.trim_start_to_insertion", &json!({"tracks": [track.0], "at": 150})).unwrap();
    engine.execute("edit.trim_end_to_insertion", &json!({"tracks": [track.0], "at": 250})).unwrap();
    let clips = engine.session().track(track).unwrap().clips();
    assert_eq!(
        clips.iter().map(|c| (c.id, c.start, c.length)).collect::<Vec<_>>(),
        vec![(ids[0], 0, 100), (ids[1], 100, 100), (ids[2], 200, 100)],
        "only unlocked clips trim; the edit-locked and time-locked ones keep their extent"
    );
}

/// A lock on one clip must not suppress eligible unlocked clips on the same track.
#[test]
fn insertion_trims_still_trim_unlocked_clips_beside_both_lock_kinds() {
    for (command, expected_start) in [("edit.trim_start_to_insertion", 50), ("edit.trim_end_to_insertion", 0)] {
        let (mut session, track, ids) = three_clip_session();
        for clip in &mut session.track_mut(track).unwrap().playlist_mut().unwrap().clips {
            clip.start = 0;
        }
        let mut engine = Engine::new(session);
        let before = engine.session().clone();
        let result = engine.execute(command, &json!({"tracks": [track.0], "at": 50})).unwrap();
        assert_eq!(result["trimmed"], json!(1), "{command}");
        let clips = engine.session().track(track).unwrap().clips();
        let free = clips.iter().find(|c| c.id == ids[0]).unwrap();
        assert_eq!((free.start, free.length), (expected_start, 50), "{command}");
        for id in &ids[1..] {
            let locked = clips.iter().find(|c| c.id == *id).unwrap();
            assert_eq!((locked.start, locked.length), (0, 100), "{command}");
        }
        assert!(engine.undo());
        assert_eq!(engine.session(), &before, "{command} undo");
    }
}

/// The clip gain of the clip at 0, at every tenth sample of its first 1,000.
fn gains(e: &Engine, clip: soundcraft_model::ClipId) -> Vec<f32> {
    let c = e.session().find_clip(clip).unwrap().1;
    (0..1_000).step_by(10).map(|at| c.env_db_at(at - c.start)).collect()
}

#[test]
fn a_start_pulled_back_out_brings_its_clip_gain_back() {
    let mut session = Session::default();
    let track = session.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let audio = soundcraft_engine::io::add_source(
        &mut session,
        "a.wav",
        craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 1_000]] },
        None,
        soundcraft_model::FileFormat::Wav,
    );
    let id = session.new_clip_id();
    let mut clip = Clip::audio(id, "a", audio, 0, 0, 1_000);
    clip.gain_env = vec![(0, 0.0), (200, -12.0), (600, 3.0), (1_000, -6.0)];
    session.track_mut(track).unwrap().playlist_mut().unwrap().clips = vec![clip];
    let whole = Engine::new(session);
    let level = gains(&whole, id);
    let clips = |e: &Engine| e.session().track(track).unwrap().clips().to_vec();

    for (cmd, params) in [
        ("edit.trim_clip", json!({"clip": id.0, "start": 400})),
        ("edit.trim_start_to_insertion", json!({"tracks": [track.0], "at": 400})),
        ("edit.separate", json!({"tracks": [track.0], "at": 400})),
    ] {
        let mut e = Engine::new(whole.session().clone());
        e.execute(cmd, &params).unwrap();
        let right = clips(&e).into_iter().find(|c| c.start == 400).unwrap();
        assert_eq!(gains(&e, right.id)[40..], level[40..], "{cmd}: what still plays keeps its gain");
        // A trimmed clip can still be duplicated.
        let mut copy = Engine::new(e.session().clone());
        copy.execute("edit.duplicate", &json!({"tracks": [track.0], "start": 400, "end": 1_000})).unwrap();
        if right.id != id {
            e.execute("edit.clear", &json!({"tracks": [track.0], "start": 0, "end": 400})).unwrap();
        }
        for (back, params) in [
            ("edit.trim_clip", json!({"clip": right.id.0, "start": 0})),
            ("edit.trim_start_to_fill_selection", json!({"clips": [right.id.0], "start": 0, "end": 1_000})),
        ] {
            let mut e = Engine::new(e.session().clone());
            e.execute(back, &params).unwrap();
            assert_eq!(gains(&e, right.id), level, "{cmd}, then {back}");
        }
    }
}

/// Commands that rebuild a clip's gain keep the points a trim has hidden, and give the volume none of them.
#[test]
fn hidden_clip_gain_survives_a_paste_and_a_coalesce() {
    let build = || {
        let mut session = Session::default();
        let track = session.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let audio = soundcraft_engine::io::add_source(
            &mut session,
            "a.wav",
            craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 1_000]] },
            None,
            soundcraft_model::FileFormat::Wav,
        );
        let id = session.new_clip_id();
        let mut clip = Clip::audio(id, "a", audio, 0, 0, 1_000);
        clip.gain_env = vec![(0, 0.0), (200, -12.0), (500, 3.0), (800, -12.0), (1_000, -6.0)];
        session.track_mut(track).unwrap().playlist_mut().unwrap().clips = vec![clip];
        (Engine::new(session), track, id)
    };
    let (whole, track, id) = build();
    let level = gains(&whole, id);
    for (cmd, params) in [
        ("edit.paste_clip_gain", json!({"tracks": [track.0], "at": 400})),
        ("edit.automation_coalesce_volume_to_clip_gain", json!({"tracks": [track.0]})),
    ] {
        let (mut e, ..) = build();
        // The gain of a stretch in the middle, to paste where it came from: nothing in sight changes.
        e.execute("edit.copy_clip_gain", &json!({"tracks": [track.0], "start": 400, "end": 600})).unwrap();
        e.execute("edit.trim_clip", &json!({"clip": id.0, "start": 400, "end": 600})).unwrap();
        e.execute(cmd, &params).unwrap();
        let near = |a: &[f32], b: &[f32]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.1);
        assert!(near(&gains(&e, id)[40..60], &level[40..60]), "{cmd}: what plays keeps its gain");
        e.execute("edit.trim_clip", &json!({"clip": id.0, "start": 0, "end": 1_000})).unwrap();
        assert!(near(&gains(&e, id), &level), "{cmd}: {:?}", gains(&e, id));
    }

    let (mut e, ..) = build();
    e.execute("edit.trim_clip", &json!({"clip": id.0, "start": 400})).unwrap();
    e.execute("edit.automation_coalesce_clip_gain_to_volume", &json!({"tracks": [track.0]})).unwrap();
    let lane = e.session().track(track).unwrap().lane(&soundcraft_model::AutoParam::Volume).unwrap();
    assert!(lane.points.iter().all(|p| p.at >= 400), "{:?}", lane.points);
}

/// A paste that reaches a trimmed edge, and a Duplicate that cuts a trimmed clip, leave the curve the trim hides as it was.
#[test]
fn hidden_clip_gain_survives_a_paste_at_an_edge_and_a_duplicate_through_the_clip() {
    let build = || {
        let mut session = Session::default();
        let track = session.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let audio = soundcraft_engine::io::add_source(
            &mut session,
            "a.wav",
            craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 1_000]] },
            None,
            soundcraft_model::FileFormat::Wav,
        );
        let id = session.new_clip_id();
        let mut clip = Clip::audio(id, "a", audio, 0, 0, 1_000);
        clip.gain_env = vec![(0, 0.0), (200, -12.0), (500, 3.0), (800, -12.0), (1_000, -6.0)];
        session.track_mut(track).unwrap().playlist_mut().unwrap().clips = vec![clip];
        (Engine::new(session), track, id)
    };
    let near = |a: &[f32], b: &[f32]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.1);
    let (whole, track, id) = build();
    let level = gains(&whole, id);

    // The stretch pasted is another one than the edge had, in each case.
    for (trim, at, hidden) in [(json!({"start": 400}), 400, 0..40), (json!({"end": 600}), 400, 60..100)] {
        let (mut e, ..) = build();
        e.execute("edit.copy_clip_gain", &json!({"tracks": [track.0], "start": 700, "end": 900})).unwrap();
        let mut params = trim;
        params["clip"] = json!(id.0);
        e.execute("edit.trim_clip", &params).unwrap();
        e.execute("edit.paste_clip_gain", &json!({"tracks": [track.0], "at": at})).unwrap();
        e.execute("edit.trim_clip", &json!({"clip": id.0, "start": 0, "end": 1_000})).unwrap();
        assert!(near(&gains(&e, id)[hidden.clone()], &level[hidden]), "paste: {:?}", gains(&e, id));
    }

    // The selection leaves a piece at each side of the destination. Both keep what lies before their starts, and the
    // left one what lies past its end.
    let (mut e, ..) = build();
    e.execute("edit.trim_clip", &json!({"clip": id.0, "start": 400})).unwrap();
    e.execute("edit.duplicate", &json!({"tracks": [track.0], "start": 500, "end": 600})).unwrap();
    assert!(near(&gains(&e, id), &level), "left piece: {:?}", gains(&e, id));
    let right = e.session().track(track).unwrap().clips().iter().find(|c| c.start == 700).unwrap().id;
    assert!(near(&gains(&e, right), &level), "right piece: {:?}", gains(&e, right));
}

/// One 1,000-sample mono clip at 0 with the given clip gain, in a session of its own.
fn one_clip(env: Vec<(i64, f32)>, length: i64) -> (Engine, soundcraft_model::TrackId, soundcraft_model::ClipId) {
    let mut session = Session::default();
    let track = session.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let audio = soundcraft_engine::io::add_source(
        &mut session,
        "a.wav",
        craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 1_000]] },
        None,
        soundcraft_model::FileFormat::Wav,
    );
    let id = session.new_clip_id();
    let mut clip = Clip::audio(id, "a", audio, 0, 0, length);
    clip.gain_env = env;
    session.track_mut(track).unwrap().playlist_mut().unwrap().clips = vec![clip];
    (Engine::new(session), track, id)
}

/// Volume the hidden clip gain lies under, and the level a converted selection or a cut-off paste leaves at an edge,
/// are kept for the edge to be pulled out again.
#[test]
fn hidden_clip_gain_keeps_the_volume_under_it_and_the_curve_at_a_converted_or_pasted_edge() {
    let near = |a: &[f32], b: &[f32]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.1);
    let env = vec![(0, -3.0), (200, -6.0), (600, 3.0), (1_000, -3.0)];
    let (whole, _, id) = one_clip(env.clone(), 1_000);
    let level = gains(&whole, id);

    // Coalesce Volume to Clip Gain: a dip between two hidden points goes into the clip gain with them.
    let (mut e, track, id) = one_clip(env.clone(), 1_000);
    let lane = e.session_mut().track_mut(track).unwrap().lane_mut(&soundcraft_model::AutoParam::Volume);
    for (at, db) in [(0, 0.0), (100, -20.0), (200, 0.0), (600, 0.0)] {
        lane.set_point(at, db);
    }
    let lane = lane.clone();
    e.execute("edit.trim_clip", &json!({"clip": id.0, "start": 400})).unwrap();
    e.execute("edit.automation_coalesce_volume_to_clip_gain", &json!({"tracks": [track.0]})).unwrap();
    e.execute("edit.trim_clip", &json!({"clip": id.0, "start": 0})).unwrap();
    let want: Vec<f32> = level.iter().enumerate().map(|(i, db)| db + lane.value_at(i as i64 * 10, 0.0)).collect();
    assert!(near(&gains(&e, id)[..40], &want[..40]), "{:?}", gains(&e, id));

    // Convert Volume to Clip Gain over a selection that starts at the clip's start leaves the curve before it as it was.
    let (mut e, track, id) = one_clip(env, 1_000);
    let lane = e.session_mut().track_mut(track).unwrap().lane_mut(&soundcraft_model::AutoParam::Volume);
    lane.set_point(0, -6.0);
    lane.set_point(1_000, -6.0);
    e.execute("edit.trim_clip", &json!({"clip": id.0, "start": 400})).unwrap();
    e.execute("automation.volume_to_clip_gain", &json!({"track": track.0, "start": 400, "end": 1_000})).unwrap();
    e.execute("edit.trim_clip", &json!({"clip": id.0, "start": 0})).unwrap();
    assert!(near(&gains(&e, id)[..40], &level[..40]), "{:?}", gains(&e, id));

    // The same from a selection that reaches the clip's end leaves the curve past it as it was.
    let (mut e, track, id) = one_clip(vec![(0, -3.0), (200, -6.0), (600, 3.0), (1_000, -3.0)], 1_000);
    let lane = e.session_mut().track_mut(track).unwrap().lane_mut(&soundcraft_model::AutoParam::Volume);
    lane.set_point(0, -6.0);
    lane.set_point(1_000, -6.0);
    e.execute("edit.trim_clip", &json!({"clip": id.0, "end": 400})).unwrap();
    e.execute("automation.volume_to_clip_gain", &json!({"track": track.0, "start": 0, "end": 400})).unwrap();
    e.execute("edit.trim_clip", &json!({"clip": id.0, "end": 1_000})).unwrap();
    assert!(near(&gains(&e, id)[40..], &level[40..]), "{:?}", gains(&e, id));

    // A paste longer than an end-trimmed clip still plays the clipboard's level up to the clip's end.
    let (mut e, track, id) = one_clip(vec![(0, 0.0), (100, -12.0)], 100);
    let mut other = one_clip(Vec::new(), 100).0;
    other.session_mut().track_mut(track).unwrap().playlist_mut().unwrap().clips[0].gain_db = -12.0;
    e.execute("edit.trim_clip", &json!({"clip": id.0, "end": 50})).unwrap();
    other.execute("edit.copy_clip_gain", &json!({"tracks": [track.0], "start": 0, "end": 100})).unwrap();
    e.clipboard = other.clipboard.clone();
    e.execute("edit.paste_clip_gain", &json!({"tracks": [track.0], "at": 0})).unwrap();
    let c = e.session().find_clip(id).unwrap().1;
    assert!((c.env_db_at(25) + 12.0).abs() < 0.1, "{:?}", c.gain_env);
    e.execute("edit.trim_clip", &json!({"clip": id.0, "end": 100})).unwrap();
    let c = e.session().find_clip(id).unwrap().1;
    assert!((c.env_db_at(75) + 9.0).abs() < 0.1, "{:?}", c.gain_env);
}

/// A copied range that reaches past the last clip it holds, or starts before the first, is a clipboard with a gap: the
/// paste keeps the level of its nearest pasted point up to a trimmed edge, instead of sloping towards the hidden curve.
#[test]
fn a_paste_with_a_gap_in_the_clipboard_holds_its_level_up_to_a_trimmed_edge() {
    // A clipboard of 100 samples: a clip at -12 dB, 20 long, from `start`, and nothing else.
    let clipboard = |start| {
        let mut other = one_clip(Vec::new(), 20).0;
        let track = other.session().tracks[0].id;
        let c = &mut other.session_mut().track_mut(track).unwrap().playlist_mut().unwrap().clips[0];
        (c.start, c.gain_db) = (start, -12.0);
        other.execute("edit.copy_clip_gain", &json!({"tracks": [track.0], "start": 0, "end": 100})).unwrap();
        other.clipboard.clone()
    };

    // The end: its hidden curve runs from -6 dB at 50 to -12 dB at 100.
    let (mut e, track, id) = one_clip(vec![(0, 0.0), (100, -12.0)], 100);
    e.execute("edit.trim_clip", &json!({"clip": id.0, "end": 50})).unwrap();
    e.clipboard = clipboard(20);
    e.execute("edit.paste_clip_gain", &json!({"tracks": [track.0], "at": 0})).unwrap();
    let c = e.session().find_clip(id).unwrap().1;
    assert!((c.env_db_at(45) + 12.0).abs() < 0.1, "{:?}", c.gain_env);
    assert!((c.env_db_at(75) + 9.0).abs() < 0.1, "the hidden curve stays: {:?}", c.gain_env);

    // The start: the clip begins at 50, and the clipboard's first point lies 10 samples after it.
    let (mut e, track, id) = one_clip(vec![(0, 0.0), (100, -12.0)], 100);
    e.execute("edit.trim_clip", &json!({"clip": id.0, "start": 50})).unwrap();
    e.clipboard = clipboard(60);
    e.execute("edit.paste_clip_gain", &json!({"tracks": [track.0], "at": 0})).unwrap();
    let c = e.session().find_clip(id).unwrap().1;
    assert!((c.env_db_at(5) + 12.0).abs() < 0.1, "{:?}", c.gain_env);
    assert!((c.env_db_at(-25) + 3.0).abs() < 0.2, "the hidden curve stays: {:?}", c.gain_env);
}

/// A cut clip whose track volume went into the clip gain as a whole plays the same level on both sides of a crossfade at the cut.
#[test]
fn a_crossfade_after_volume_to_clip_gain_keeps_the_level_of_both_clips() {
    let (mut e, track, _) = one_clip(vec![(0, 0.0), (1_000, 0.0)], 1_000);
    let lane = e.session_mut().track_mut(track).unwrap().lane_mut(&soundcraft_model::AutoParam::Volume);
    lane.set_point(0, -12.0);
    lane.set_point(1_000, -12.0);
    e.execute("edit.separate", &json!({"tracks": [track.0], "at": 500})).unwrap();
    e.execute("automation.volume_to_clip_gain", &json!({"track": track.0, "start": 0, "end": 1_000})).unwrap();
    e.execute("edit.fades_create", &json!({"tracks": [track.0], "start": 400, "end": 600})).unwrap();
    for c in e.session().track(track).unwrap().clips() {
        let level = [0, c.length / 2, c.length - 1].map(|at| c.env_db_at(at));
        assert!(level.iter().all(|db| (db + 12.0).abs() < 0.1), "the clip at {} plays {level:?} dB", c.start);
    }
}

/// Lane plus clip gain of the clip at `at` (a timeline sample), with a fader at 0 dB.
fn total_db(e: &Engine, track: soundcraft_model::TrackId, clip: soundcraft_model::ClipId, at: i64) -> f32 {
    let tr = e.session().track(track).unwrap();
    let c = e.session().find_clip(clip).unwrap().1;
    tr.lane(&soundcraft_model::AutoParam::Volume).map_or(0.0, |l| l.value_at(at, 0.0)) + c.gain_db + c.env_db_at(at - c.start)
}

/// An edge pulled out again past the selection and the gain points the trim hid does not count the volume twice: the
/// lane keeps it outside the selection, so the clip gain must not hold it there.
#[test]
fn a_trimmed_end_pulled_out_past_the_converted_selection_plays_the_volume_once() {
    // The volume is at -12 dB from 0 on; the clip's flat gain line stops at 600, and a trim cuts the clip to 400.
    for (lane_points, selection_end) in [(vec![0, 1_000], 600), (vec![0, 1_000], 800), (vec![0, 1_000], 1_000), (vec![0], 600), (vec![0], 1_000)] {
        let (mut e, track, id) = one_clip(vec![(0, 0.0), (600, 0.0)], 1_000);
        let lane = e.session_mut().track_mut(track).unwrap().lane_mut(&soundcraft_model::AutoParam::Volume);
        for at in &lane_points {
            lane.set_point(*at, -12.0);
        }
        e.execute("edit.trim_clip", &json!({"clip": id.0, "end": 400})).unwrap();
        e.execute("automation.volume_to_clip_gain", &json!({"track": track.0, "start": 0, "end": selection_end})).unwrap();
        e.execute("edit.trim_clip", &json!({"clip": id.0, "end": 1_000})).unwrap();
        for at in (0..1_000).step_by(50).chain([599, 600, 799, 800, 999]) {
            let db = total_db(&e, track, id, at);
            assert!((db + 12.0).abs() < 0.1, "lane {lane_points:?}, selection to {selection_end}: {db} dB at {at}");
        }
    }
}

/// The same at the start: a selection that starts at the first point the trim hid leaves the volume to the lane before it.
#[test]
fn a_trimmed_start_pulled_out_before_the_converted_selection_plays_the_volume_once() {
    for selection_start in [200, 400, 600] {
        let mut session = Session::default();
        let track = session.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let audio = soundcraft_engine::io::add_source(
            &mut session,
            "a.wav",
            craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 1_000]] },
            None,
            soundcraft_model::FileFormat::Wav,
        );
        let id = session.new_clip_id();
        let mut clip = Clip::audio(id, "a", audio, 200, 200, 800);
        clip.gain_env = vec![(0, 0.0), (800, 0.0)];
        session.track_mut(track).unwrap().playlist_mut().unwrap().clips = vec![clip];
        let mut e = Engine::new(session);
        let lane = e.session_mut().track_mut(track).unwrap().lane_mut(&soundcraft_model::AutoParam::Volume);
        lane.set_point(0, -12.0);
        lane.set_point(1_000, -12.0);
        e.execute("edit.trim_clip", &json!({"clip": id.0, "start": 600})).unwrap();
        e.execute("automation.volume_to_clip_gain", &json!({"track": track.0, "start": selection_start, "end": 1_000})).unwrap();
        e.execute("edit.trim_clip", &json!({"clip": id.0, "start": 100})).unwrap();
        for at in (100..1_000).step_by(50).chain([199, 200, 201, 399, 400, 599, 600]) {
            let db = total_db(&e, track, id, at);
            assert!((db + 12.0).abs() < 0.1, "selection from {selection_start}: {db} dB at {at}");
        }
    }
}
