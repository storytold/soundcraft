use serde_json::{Value, json};
use soundcraft_engine::Engine;
use soundcraft_engine::edit::SHUFFLE_LOCK;
use soundcraft_model::{AutoParam, AutomationKind, Clip, ClipId, EditMode, Session, Source, SourceAudio, SourceId, TrackHeight, TrackId, ZoomToggle};

fn source(id: u64, frames: u64) -> Source {
    Source {
        id: SourceId(id),
        name: "src".into(),
        path: "src.wav".into(),
        channels: 1,
        frames,
        sample_rate: 48_000,
        format: soundcraft_model::FileFormat::Wav,
        media_identity: None,
        original_media_identity: None,
        reference: Default::default(),
        time_reference: 0,
        unsaved: false,
    }
}

fn new_track(e: &mut Engine) -> TrackId {
    TrackId(e.execute("track.new", &json!({"count": 1})).unwrap()["tracks"][0].as_u64().unwrap())
}

fn engine(mode: &str) -> (Engine, TrackId, [ClipId; 2]) {
    let mut e = Engine::default();
    let t = new_track(&mut e);
    let s = e.session_mut();
    s.sources.push(source(7, 10_000));
    let ids = [s.new_clip_id(), s.new_clip_id()];
    s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips =
        vec![Clip::audio(ids[0], "a", SourceId(7), 0, 0, 1000), Clip::audio(ids[1], "b", SourceId(7), 1000, 2000, 1000)];
    e.execute("edit.mode", &json!({"mode": mode})).unwrap();
    (e, t, ids)
}

/// A track of clips (start, length, offset) on a long file, source 8.
fn long(mode: &str, spans: &[(i64, i64, i64)]) -> (Engine, TrackId, Vec<ClipId>) {
    let mut e = Engine::default();
    let t = new_track(&mut e);
    let s = e.session_mut();
    s.sources.push(source(8, 1_000_000));
    let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 1_000_000]] };
    s.pool.insert(SourceId(8), std::sync::Arc::new(SourceAudio::new(audio)));
    let ids: Vec<ClipId> = spans.iter().map(|_| s.new_clip_id()).collect();
    s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips =
        spans.iter().zip(&ids).map(|(&(start, len, offset), id)| Clip::audio(*id, "c", SourceId(8), offset, start, len)).collect();
    e.execute("edit.mode", &json!({"mode": mode})).unwrap();
    (e, t, ids)
}

fn clips(e: &Engine, t: TrackId) -> Vec<(i64, i64)> {
    e.session().track(t).unwrap().clips().iter().map(|c| (c.start, c.length)).collect()
}

/// Each clip's id, length and file offset, in id order: what a move must never change.
fn material(e: &Engine, t: TrackId) -> Vec<(u64, i64, i64)> {
    let mut v: Vec<_> = e.session().track(t).unwrap().clips().iter().map(|c| (c.id.0, c.length, c.source_offset())).collect();
    v.sort_unstable();
    v
}

fn start(e: &Engine, id: ClipId) -> i64 {
    e.session().find_clip(id).unwrap().1.start
}

fn points(e: &Engine, t: TrackId) -> Vec<i64> {
    e.session().track(t).unwrap().lane(&AutoParam::Volume).map(|l| l.points.iter().map(|p| p.at).collect()).unwrap_or_default()
}

fn set_points(e: &mut Engine, t: TrackId, at: &[i64]) {
    for a in at {
        run(e, "automation.set_point", json!({"track": t.0, "param": "volume", "at": a, "value": -6.0}));
    }
}

fn run(e: &mut Engine, id: &str, p: Value) {
    e.execute(id, &p).unwrap();
}

#[test]
fn insert_silence_pushes_in_shuffle_and_clears_otherwise() {
    for (mode, want) in [("shuffle", vec![(0, 500), (700, 500), (2200, 1000)]), ("slip", vec![(0, 500), (700, 300), (2000, 1000)])] {
        let (mut e, t, _) = engine(mode);
        run(&mut e, "edit.insert_silence", json!({"tracks": [t.0], "start": 500, "end": 700}));
        assert_eq!(clips(&e, t), want, "{mode}");
    }
}

#[test]
fn duplicate_and_repeat_make_room_in_shuffle() {
    let (mut e, t, _) = engine("shuffle");
    run(&mut e, "edit.duplicate", json!({"tracks": [t.0], "start": 0, "end": 1000}));
    assert_eq!(clips(&e, t), vec![(0, 1000), (1000, 1000), (3000, 1000)]);
    let (mut e, t, _) = engine("shuffle");
    run(&mut e, "edit.repeat", json!({"tracks": [t.0], "start": 0, "end": 1000, "count": 2}));
    assert_eq!(clips(&e, t), vec![(0, 1000), (1000, 1000), (2000, 1000), (4000, 1000)]);
    let (mut e, t, _) = engine("slip");
    run(&mut e, "edit.duplicate", json!({"tracks": [t.0], "start": 0, "end": 1000}));
    assert_eq!(clips(&e, t), vec![(0, 1000), (1000, 1000), (2000, 1000)]);
}

#[test]
fn shuffle_paste_replaces_the_selection() {
    let (mut e, t, _) = engine("shuffle");
    run(&mut e, "edit.copy", json!({"tracks": [t.0], "start": 0, "end": 1000}));
    run(&mut e, "edit.select", json!({"tracks": [t.0], "start": 2000, "end": 2500}));
    run(&mut e, "edit.paste", json!({}));
    assert_eq!(clips(&e, t), vec![(0, 1000), (2000, 1000), (3000, 500)]);
}

#[test]
fn clip_list_drops_land_on_a_clip_boundary_in_shuffle() {
    let (mut e, t, [_, b]) = engine("shuffle");
    run(&mut e, "clip.place_source", json!({"source": 7, "track": t.0, "at": 1900}));
    assert_eq!(clips(&e, t), vec![(0, 1000), (2000, 10_000), (12_000, 1000)]);
    e.session_mut().find_clip_mut(b).unwrap().time_locked = true;
    assert!(e.execute("clip.place_source", &json!({"source": 7, "track": t.0, "at": 0})).is_err());
    assert_eq!(clips(&e, t).len(), 3);
}

#[test]
fn grid_moves_to_a_position_snap_or_keep_their_offset() {
    let (mut e, t, [_, b]) = engine("grid");
    let s = e.session();
    let step = s.edit.grid.step_samples(0, s.sample_rate, &s.tempo, s.frame_rate);
    run(&mut e, "edit.move_clips", json!({"clips": [b.0], "to": step + 1000}));
    assert_eq!(clips(&e, t)[1].0, step);
    run(&mut e, "edit.mode", json!({"mode": "relative_grid"}));
    run(&mut e, "edit.move_clips", json!({"clips": [b.0], "to": 2 * step + 2000}));
    assert_eq!(clips(&e, t)[1].0, 2 * step);
    run(&mut e, "edit.move_clips", json!({"clips": [b.0], "by": 200}));
    run(&mut e, "edit.move_clips", json!({"clips": [b.0], "to": 3 * step}));
    assert_eq!(clips(&e, t)[1].0, 3 * step + 200);
}

#[test]
fn clips_cannot_move_onto_tracks_without_a_playlist() {
    let (mut e, t, [a, _]) = engine("slip");
    let aux = e.execute("track.new", &json!({"kind": "aux"})).unwrap()["tracks"][0].clone();
    assert!(e.execute("edit.move_clips", &json!({"clips": [a.0], "by": 0, "track": aux})).is_err());
    assert_eq!(clips(&e, t).len(), 2);
}

#[test]
fn trim_clip_needs_an_edge_and_an_unlocked_clip() {
    let (mut e, t, [a, b]) = engine("slip");
    assert!(e.execute("edit.trim_clip", &json!({"clip": a.0})).is_err());
    e.session_mut().find_clip_mut(b).unwrap().edit_locked = true;
    assert!(e.execute("edit.trim_clip", &json!({"clip": b.0, "end": 2500})).is_err());
    run(&mut e, "edit.trim_clip", json!({"clip": a.0, "end": 5000}));
    assert_eq!(clips(&e, t), vec![(0, 2000), (2000, 1000)]);
}

#[test]
fn shuffle_lock_keeps_shuffle_mode_out() {
    let (mut e, _, _) = engine("slip");
    run(&mut e, "edit.shuffle_lock", json!({}));
    assert!(e.execute("edit.mode", &json!({"mode": "shuffle"})).is_err());
    run(&mut e, "edit.mode", json!({"mode": "grid"}));
    run(&mut e, "edit.shuffle_lock", json!({"value": false}));
    run(&mut e, "edit.mode", json!({"mode": "shuffle"}));
    assert!(e.execute("edit.shuffle_lock", &json!({})).is_err());
}

#[test]
fn snap_to_grid_rides_along_with_the_other_modes() {
    let (mut e, _, _) = engine("slip");
    let snap = |e: &Engine| e.session().edit.flag(soundcraft_engine::edit::SNAP_TO_GRID);
    run(&mut e, "edit.snap_to_grid", json!({}));
    assert!(snap(&e));
    run(&mut e, "edit.mode", json!({"mode": "spot", "snap_to_grid": true}));
    assert!(snap(&e));
    run(&mut e, "edit.mode", json!({"mode": "shuffle"}));
    assert!(!snap(&e));
    run(&mut e, "edit.mode", json!({"mode": "grid", "snap_to_grid": true}));
    assert!(!snap(&e));
    assert!(e.execute("edit.snap_to_grid", &json!({})).is_err());
}

#[test]
fn shuffle_edits_that_would_push_a_locked_clip_are_refused() {
    let (mut e, t, [_, b]) = engine("shuffle");
    e.session_mut().find_clip_mut(b).unwrap().time_locked = true;
    for id in ["edit.insert_silence", "edit.duplicate"] {
        let err = e.execute(id, &json!({"tracks": [t.0], "start": 0, "end": 1500})).unwrap_err().to_string();
        assert!(err.contains("locked clip"), "{id}: {err}");
    }
    run(&mut e, "edit.insert_silence", json!({"tracks": [t.0], "start": 0, "end": 1000}));
    assert_eq!(clips(&e, t), vec![(1000, 1000), (2000, 1000)]);
    run(&mut e, "event.cut_time", json!({"start": 0, "end": 1000}));
    assert_eq!(clips(&e, t), vec![(0, 1000), (1000, 1000)]);
}

#[test]
fn clips_dragged_from_several_tracks_keep_their_tracks_apart() {
    let (mut e, t, [a, _]) = engine("slip");
    let new = e.execute("track.new", &json!({"count": 2})).unwrap()["tracks"].clone();
    let [t2, t3] = [0, 1].map(|i| TrackId(new[i].as_u64().unwrap()));
    let s = e.session_mut();
    let d = s.new_clip_id();
    s.track_mut(t2).and_then(|t| t.playlist_mut()).unwrap().clips.push(Clip::audio(d, "d", SourceId(7), 0, 5000, 500));
    run(&mut e, "edit.move_clips", json!({"clips": [a.0, d.0], "by": 0, "track": t2.0}));
    assert_eq!(clips(&e, t), vec![(2000, 1000)]);
    assert_eq!(clips(&e, t2), vec![(0, 1000)]);
    assert_eq!(clips(&e, t3), vec![(5000, 500)]);
    assert!(e.execute("edit.move_clips", &json!({"clips": [a.0, d.0], "by": 0, "track": t3.0})).is_err());
}

#[test]
fn relative_grid_pastes_keep_the_offset_from_the_grid() {
    let (mut e, t, [_, b]) = engine("relative_grid");
    let s = e.session();
    let step = s.edit.grid.step_samples(0, s.sample_rate, &s.tempo, s.frame_rate);
    run(&mut e, "edit.select", json!({"clips": [b.0]}));
    run(&mut e, "edit.copy", json!({}));
    run(&mut e, "edit.select", json!({"tracks": [t.0], "start": 3 * step}));
    run(&mut e, "edit.paste", json!({}));
    assert_eq!(clips(&e, t).last(), Some(&(3 * step + 2000, 1000)));
    run(&mut e, "edit.mode", json!({"mode": "slip"}));
    run(&mut e, "edit.select", json!({"tracks": [t.0], "start": 5 * step}));
    run(&mut e, "edit.paste", json!({}));
    assert_eq!(clips(&e, t).last(), Some(&(5 * step, 1000)));
}

/// A relative paste restores the insertion point even when Cut creates a new boundary there.
#[test]
fn relative_grid_cut_pastes_back_at_its_insertion_boundary() {
    let (mut e, t, _) = long("relative_grid", &[(1_000, 2_000, 0)]);
    run(&mut e, "view.grid", json!({"format": "clips_markers", "follow_main": false}));
    run(&mut e, "edit.cut", json!({"tracks": [t.0], "start": 1_500, "end": 2_000}));
    run(&mut e, "edit.paste", json!({"tracks": [t.0]}));
    assert_eq!(e.session().edit.selection.start, 1_500);
    assert!(clips(&e, t).contains(&(1_500, 500)), "{:?}", clips(&e, t));
}

/// Moving a group excludes all its clips from Clips/Markers snap candidates.
#[test]
fn clips_markers_grid_ignores_every_clip_being_moved() {
    let (mut e, _, ids) = long("grid", &[(1_000, 1_000, 0), (4_000, 500, 2_000)]);
    e.session_mut().add_marker("Target", soundcraft_model::MarkerKind::Marker, 2_500, 2_500);
    run(&mut e, "view.grid", json!({"format": "clips_markers", "follow_main": false}));
    run(&mut e, "edit.move_clips", json!({"clips": [ids[0].0, ids[1].0], "to": 1_000}));
    assert_eq!([start(&e, ids[0]), start(&e, ids[1])], [1_000, 4_000]);
    run(&mut e, "edit.move_clips", json!({"clips": [ids[0].0, ids[1].0], "to": 2_200}));
    assert_eq!(start(&e, ids[0]), 2_500);
    assert_eq!(start(&e, ids[1]), 5_500);
}

/// Zero and clamped moves preserve overlaps while off-grid quantization still changes position.
#[test]
fn zero_distance_move_keeps_overlapping_material_and_quantize_still_moves() {
    let (mut e, t, ids) = long("slip", &[(1_000, 1_000, 0), (1_500, 1_000, 2_000)]);
    let before = material(&e, t);
    run(&mut e, "edit.move_clips", json!({"clips": [ids[0].0], "by": 0}));
    assert_eq!(material(&e, t), before);

    run(&mut e, "edit.select", json!({"clips": [ids[0].0]}));
    run(&mut e, "clip.quantize_to_grid", json!({}));
    assert_eq!(start(&e, ids[0]), 0);

    let (mut e, t, ids) = long("slip", &[(0, 1_000, 0), (500, 1_000, 2_000)]);
    let before = material(&e, t);
    run(&mut e, "edit.move_clips", json!({"clips": [ids[0].0], "by": -1_000}));
    assert_eq!(material(&e, t), before);
}

/// A vertical move remains a real edit and snaps its off-grid start on the destination track.
#[test]
fn zero_horizontal_grid_move_to_another_track_still_snaps() {
    let (mut e, _, [_, clip]) = engine("grid");
    let destination = new_track(&mut e);
    run(&mut e, "edit.move_clips", json!({"clips": [clip.0], "to": 2_000, "track": destination.0}));
    let (track, moved) = e.session().find_clip(clip).unwrap();
    assert_eq!(track, destination);
    assert_eq!(moved.start, 0);
}

/// Nudge and quantization must preserve overlapping material when the clip cannot move.
#[test]
fn stationary_nudges_and_quantization_preserve_overlaps() {
    for (command, params) in [("edit.nudge", json!({"direction": -1})), ("clip.quantize_to_grid", json!({}))] {
        let (mut e, t, ids) = long("slip", &[(0, 1_000, 0), (500, 1_000, 2_000)]);
        run(&mut e, "edit.select", json!({"clips": [ids[0].0]}));
        let before = e.session().track(t).unwrap().clips().to_vec();
        let result = e.execute(command, &params).unwrap();
        assert_eq!(e.session().track(t).unwrap().clips(), before, "{command}");
        if command == "edit.nudge" {
            assert_eq!(result["moved"], 0);
        }
    }
}

/// Every Nudge scale shifts clips and insertion across a tempo change and drop-frame rates.
#[test]
fn every_nudge_scale_moves_by_its_selected_increment() {
    use soundcraft_time::{FrameRate, SampleRate, TICKS_PER_QUARTER};
    for rate in [FrameRate::Fps30, FrameRate::Fps29_97Drop, FrameRate::Fps59_94Drop] {
        for at in [48_000, 144_000] {
            let cases = [
                (json!("1/4"), if at < 96_000 { 24_000 } else { 32_000 }),
                (json!({"seconds": 0.5}), 24_000),
                (json!({"timecode": "5_frames"}), rate.samples_at_frame(5, SampleRate::HZ_48000)),
                (json!({"feet_frames": "foot"}), rate.samples_at_frame(16, SampleRate::HZ_48000)),
                (json!({"samples": 100}), 100),
            ];
            for (value, expected) in cases {
                let (mut e, track, ids) = long("slip", &[(at, 1_000, 0)]);
                e.session_mut().frame_rate = rate;
                e.session_mut().tempo.set_tempo(TICKS_PER_QUARTER * 4, 90.0).unwrap();
                run(&mut e, "edit.select", json!({"tracks": [track.0], "clips": [ids[0].0], "start": at, "end": at}));
                run(&mut e, "view.nudge", json!({"value": value, "follow_main": false}));
                let result = e.execute("edit.nudge", &json!({"direction": 1})).unwrap();
                assert_eq!(result["by"], expected, "{rate:?} at {at}");
                assert_eq!(result["moved"], 1);
                assert_eq!(start(&e, ids[0]), at + expected);
                assert_eq!(e.session().edit.selection.start, at + expected);
            }
        }
    }
}

/// Separation refuses oversized numeric grids before splitting any material.
#[test]
fn separate_on_grid_refuses_a_truncated_boundary_set() {
    let (mut e, t, _) = long("grid", &[(0, 20_000, 0)]);
    run(&mut e, "view.grid", json!({"value": {"samples": 1}, "follow_main": false}));
    assert!(e.execute("edit.separate_on_grid", &json!({"tracks": [t.0], "start": 0, "end": 10_002})).is_err());
    assert_eq!(clips(&e, t), [(0, 20_000)]);
}

/// Display thinning must never hide an oversized Clips/Markers separation request.
#[test]
fn separate_on_grid_refuses_dense_markers_before_changing_clips() {
    let (mut e, track, _) = long("grid", &[(0, 100_000, 0)]);
    let s = e.session_mut();
    for at in 1..=10_001 {
        s.add_marker("Boundary", soundcraft_model::MarkerKind::Marker, at, at);
    }
    run(&mut e, "view.grid", json!({"format": "clips_markers", "follow_main": false}));
    let before = e.session().clone();
    let undo_len = e.undo_history().len();
    let error = e.execute("edit.separate_on_grid", &json!({"tracks": [track.0], "start": 0, "end": 100_000})).unwrap_err();
    assert!(error.to_string().contains("10,000"), "{error}");
    assert_eq!(e.session(), &before);
    assert_eq!(e.undo_history().len(), undo_len);
}

#[test]
fn shuffle_moves_keep_crossfade_partners_whole() {
    let (mut e, t, ids) = long("slip", &[(0, 1000, 10_000), (1000, 1000, 20_000), (2000, 1000, 30_000)]);
    run(&mut e, "edit.fades_create", json!({"tracks": [t.0], "start": 900, "end": 1100}));
    run(&mut e, "edit.mode", json!({"mode": "shuffle"}));
    let whole = material(&e, t);
    let [a, b, c] = [ids[0], ids[1], ids[2]];
    run(&mut e, "edit.move_clips", json!({"clips": [a.0], "by": 5000}));
    assert_eq!(material(&e, t), whole);
    assert_eq!([start(&e, b), start(&e, c), start(&e, a)], [0, 1100, 2100]);
    let (mut e, t, ids) = long("slip", &[(0, 1000, 10_000), (1000, 1000, 20_000), (2000, 1000, 30_000)]);
    run(&mut e, "edit.fades_create", json!({"tracks": [t.0], "start": 900, "end": 1100}));
    run(&mut e, "edit.mode", json!({"mode": "shuffle"}));
    for by in [2500, -2500] {
        run(&mut e, "edit.move_clips", json!({"clips": [ids[0].0, ids[1].0], "by": by}));
        assert_eq!(material(&e, t), whole, "{by}");
        assert_eq!(start(&e, ids[1]) - start(&e, ids[0]), 900, "{by}");
    }
    assert_eq!([start(&e, ids[0]), start(&e, ids[2])], [0, 2000]);
    run(&mut e, "edit.mode", json!({"mode": "slip"}));
    run(&mut e, "edit.move_clips", json!({"clips": [ids[0].0, ids[1].0], "by": 5000}));
    assert_eq!(material(&e, t), whole);
}

#[test]
fn pasting_copied_automation_in_shuffle_leaves_the_clips_alone() {
    let (mut e, t, ids) = long("slip", &[(0, 1000, 0), (1000, 1000, 0), (2000, 1000, 0)]);
    set_points(&mut e, t, &[200]);
    run(&mut e, "edit.copy_all_automation", json!({"tracks": [t.0], "start": 0, "end": 500}));
    run(&mut e, "edit.mode", json!({"mode": "shuffle"}));
    run(&mut e, "edit.select", json!({"clips": [ids[1].0]}));
    run(&mut e, "edit.paste", json!({}));
    assert_eq!(clips(&e, t), vec![(0, 1000), (1000, 1000), (2000, 1000)]);
}

#[test]
fn automation_follows_shuffle_moves_trims_and_drops() {
    let setup = || {
        let (mut e, t, ids) = long("shuffle", &[(0, 1000, 0), (1000, 1000, 0), (2000, 1000, 0)]);
        set_points(&mut e, t, &[500, 1500, 2500]);
        (e, t, ids)
    };
    let (mut e, t, ids) = setup();
    run(&mut e, "edit.move_clips", json!({"clips": [ids[0].0], "by": 3000}));
    assert_eq!(points(&e, t), [500, 1500, 2500]);
    assert_eq!([start(&e, ids[1]), start(&e, ids[2]), start(&e, ids[0])], [0, 1000, 2000]);
    let (mut e, t, ids) = setup();
    run(&mut e, "edit.trim_clip", json!({"clip": ids[0].0, "end": 500}));
    assert_eq!(points(&e, t), [1000, 2000]);
    let (mut e, t, _) = setup();
    run(&mut e, "clip.place_source", json!({"source": 8, "track": t.0, "at": 1000}));
    assert_eq!(points(&e, t), [500, 1_001_500, 1_002_500]);
}

#[test]
fn a_shuffle_move_keeps_the_levels_around_the_lift() {
    for (ramp, across, closes) in [(true, false, true), (false, true, true), (false, true, false)] {
        let (mut e, t, ids) = long("shuffle", &[(0, 1000, 0), (1000, 1000, 0), (2000, 1000, 0), (3000, 1000, 0)]);
        let dest = if across { new_track(&mut e) } else { t };
        e.session_mut().find_clip_mut(ids[3]).unwrap().time_locked = true;
        e.session_mut().find_clip_mut(ids[2]).unwrap().time_locked = !closes;
        let lane = e.session_mut().track_mut(t).unwrap().lane_mut(&AutoParam::Volume);
        lane.set_point(1500, 0.1);
        if ramp {
            lane.set_point(2500, 1.0);
        }
        let before = lane.clone();
        run(&mut e, "edit.move_clips", json!({"clips": [ids[1].0], "by": 1000, "track": dest.0}));
        let next = if closes { 1000 } else { 2000 };
        assert_eq!([start(&e, ids[0]), start(&e, ids[2]), start(&e, ids[3])], [0, next, 3000]);
        let (track, moved) = e.session().find_clip(ids[1]).unwrap();
        assert_eq!((track, moved.start), (dest, if across { 0 } else { 2000 }));
        let landed = e.session().track(dest).unwrap().lane(&AutoParam::Volume).unwrap();
        assert!(landed.points.iter().any(|p| p.at == moved.start + 500 && p.value == 0.1));
        let after = e.session().track(t).unwrap().lane(&AutoParam::Volume).unwrap();
        for (old, new) in [(0, 0), (2000, next), (3000, 3000)] {
            for i in 0..1000 {
                let expected = before.value_at(old + i, 0.0);
                let actual = after.value_at(new + i, 0.0);
                assert!((actual - expected).abs() < 1e-4, "ramp {ramp}, closes {closes}, sample {}: {expected} became {actual}", new + i);
            }
        }
        assert!(e.undo());
        assert_eq!(e.session().track(t).unwrap().lane(&AutoParam::Volume).unwrap(), &before);
    }
}

#[test]
fn shuffle_insert_keeps_the_neighbours_levels_after_copied_points_land() {
    for paste in [false, true] {
        let (mut e, to, _) = long("shuffle", &[(0, 1000, 0), (1000, 1000, 0)]);
        let from = new_track(&mut e);
        let s = e.session_mut();
        let clip = s.new_clip_id();
        s.track_mut(from).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(clip, "copy", SourceId(8), 0, 0, 1000));
        set_points(&mut e, to, &[500, 1500]);
        run(&mut e, "automation.set_point", json!({"track": from.0, "param": "volume", "at": 500, "value": 0.0}));
        if paste {
            run(&mut e, "edit.copy", json!({"tracks": [from.0], "start": 0, "end": 1000}));
            run(&mut e, "edit.paste", json!({"tracks": [to.0], "at": 1000}));
        } else {
            run(&mut e, "edit.move_clips", json!({"clips": [clip.0], "track": to.0, "by": 1000, "copy": true}));
        }
        assert_eq!(clips(&e, to), [(0, 1000), (1000, 1000), (2000, 1000)]);
        let lane = e.session().track(to).unwrap().lane(&AutoParam::Volume).unwrap();
        assert_eq!(lane.value_at(1500, 0.0), 0.0);
        for at in (0..1000).chain(2000..3000) {
            assert_eq!(lane.value_at(at, 0.0), -6.0, "paste {paste}, sample {at}");
        }
    }
}

#[test]
fn shuffle_insert_on_an_unautomated_lane_leaves_the_neighbours_at_the_static_level() {
    for how in ["paste", "copy", "move"] {
        let (mut e, to, _) = long("shuffle", &[(0, 1000, 0), (1000, 1000, 0)]);
        e.session_mut().track_mut(to).unwrap().mixer.volume_db = -3.0;
        let from = new_track(&mut e);
        let s = e.session_mut();
        let clip = s.new_clip_id();
        s.track_mut(from).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(clip, "in", SourceId(8), 0, 0, 1000));
        run(&mut e, "automation.set_point", json!({"track": from.0, "param": "volume", "at": 500, "value": -12.0}));
        if how == "paste" {
            run(&mut e, "edit.copy", json!({"tracks": [from.0], "start": 0, "end": 1000}));
            run(&mut e, "edit.paste", json!({"tracks": [to.0], "at": 1000}));
        } else {
            run(&mut e, "edit.move_clips", json!({"clips": [clip.0], "track": to.0, "by": 1000, "copy": how == "copy"}));
        }
        assert_eq!(clips(&e, to), [(0, 1000), (1000, 1000), (2000, 1000)], "{how}");
        let lane = e.session().track(to).unwrap().lane(&AutoParam::Volume).unwrap();
        for at in 0..3000 {
            let level = if (1000..2000).contains(&at) { -12.0 } else { -3.0 };
            assert_eq!(lane.value_at(at, 0.0), level, "{how}, sample {at}");
        }
        assert!(e.undo());
        assert!(points(&e, to).is_empty(), "{how}");
    }
}

#[test]
fn shuffle_start_trim_moves_the_automation_and_undo_puts_it_back() {
    let (mut e, t, ids) = long("shuffle", &[(0, 1000, 0), (1000, 1000, 1000), (2000, 1000, 0)]);
    set_points(&mut e, t, &[500, 1700, 2500]);
    run(&mut e, "edit.trim_clip", json!({"clip": ids[1].0, "start": 1400}));
    assert_eq!(points(&e, t), [500, 1300, 2100], "the points under and after the clip move with its audio");
    assert!(e.undo());
    assert_eq!(points(&e, t), [500, 1700, 2500]);

    // The clip's level, set in the trimmed head, holds; undo takes away the points that kept it.
    let (mut e, t, ids) = long("shuffle", &[(0, 1000, 0), (1000, 1000, 1000), (2000, 1000, 0)]);
    for (at, value) in [(999, 0.0), (1000, -20.0)] {
        run(&mut e, "automation.set_point", json!({"track": t.0, "param": "volume", "at": at, "value": value}));
    }
    run(&mut e, "edit.trim_clip", json!({"clip": ids[1].0, "start": 1400}));
    let level = |e: &Engine, at| e.session().track(t).unwrap().lane(&AutoParam::Volume).unwrap().value_at(at, 0.0);
    assert!(level(&e, 1000) < -19.0 && level(&e, 999) > -1.0, "{:?}", points(&e, t));
    assert!(e.undo());
    assert_eq!(points(&e, t), [999, 1000]);
}

#[test]
fn shuffle_automation_stops_at_locked_clips_and_needs_automation_follows_edit() {
    let (mut e, t, ids) = long("shuffle", &[(0, 1000, 0), (1000, 1000, 0), (3000, 1000, 0)]);
    e.session_mut().find_clip_mut(ids[2]).unwrap().time_locked = true;
    set_points(&mut e, t, &[3500]);
    run(&mut e, "edit.insert_silence", json!({"tracks": [t.0], "start": 0, "end": 500}));
    run(&mut e, "edit.cut", json!({"tracks": [t.0], "start": 0, "end": 500}));
    assert_eq!((start(&e, ids[2]), points(&e, t)), (3000, vec![3500]));
    let (mut e, t, _) = long("shuffle", &[(0, 1000, 0), (1000, 1000, 0)]);
    set_points(&mut e, t, &[300, 1500, 5000]);
    e.session_mut().edit.automation_follows_edit = false;
    run(&mut e, "edit.duplicate", json!({"tracks": [t.0], "start": 0, "end": 1000}));
    run(&mut e, "edit.insert_silence", json!({"tracks": [t.0], "start": 0, "end": 100}));
    assert_eq!(points(&e, t), [300, 1500, 5000]);
}

#[test]
fn clearing_grabbed_clip_lets_mute_find_the_pasted_clip() {
    let (mut e, track, [selected, other]) = engine("slip");
    run(&mut e, "edit.select", json!({"clips": [selected.0]}));
    let span = e.session().edit.selection;
    let undo_depth = e.undo_history().len();
    run(&mut e, "edit.copy", json!({}));
    let result = e.execute("edit.clear", &json!({})).unwrap();
    assert_eq!(result["removed"], 1);
    assert!(e.session().find_clip(selected).is_none());
    assert!(e.session().edit.selected_clips.is_empty());
    assert_eq!(e.session().edit.selection, span);
    assert_eq!(e.session().edit.selected_tracks, [track]);
    assert_eq!(e.undo_history().len(), undo_depth + 1);

    assert!(e.undo());
    assert!(e.session().find_clip(selected).is_some());
    assert_eq!(e.session().edit.selected_clips, [selected]);
    assert!(e.redo());
    assert!(e.session().edit.selected_clips.is_empty());

    run(&mut e, "edit.paste", json!({}));
    let pasted = e.session().track(track).unwrap().clips().iter().find(|clip| clip.range() == span).unwrap().id;
    assert_ne!(pasted, selected);
    run(&mut e, "edit.mute_clips", json!({}));
    assert!(e.session().find_clip(pasted).unwrap().1.muted);
    assert!(!e.session().find_clip(other).unwrap().1.muted);
}

#[test]
fn pasting_after_explicit_clear_lets_mute_find_both_replacement_clips() {
    for mode in ["slip", "shuffle"] {
        let (mut e, track, [a, b]) = engine(mode);
        run(&mut e, "edit.select", json!({"clips": [a.0, b.0]}));
        let span = e.session().edit.selection;
        run(&mut e, "edit.copy", json!({}));
        run(&mut e, "edit.clear", json!({"clips": [b.0], "tracks": [track.0], "start": 0}));
        assert_eq!(e.session().edit.selected_clips, [a]);
        assert!(e.session().find_clip(b).is_none());

        let undo_depth = e.undo_history().len();
        let result = e.execute("edit.paste", &json!({})).unwrap();
        assert_eq!(result["pasted"], 2);
        assert!(e.session().find_clip(a).is_none());
        assert!(e.session().edit.selected_clips.is_empty());
        assert_eq!(e.session().edit.selection, span);
        assert_eq!(e.session().edit.selected_tracks, [track]);
        assert_eq!(e.undo_history().len(), undo_depth + 1);
        assert_eq!(clips(&e, track), [(0, 1000), (2000, 1000)]);
        let pasted = material(&e, track);

        assert!(e.undo());
        assert!(e.session().find_clip(a).is_some());
        assert!(e.session().find_clip(b).is_none());
        assert_eq!(e.session().edit.selected_clips, [a]);
        assert_eq!(e.session().edit.selection, span);
        assert!(e.redo());
        assert!(e.session().edit.selected_clips.is_empty());
        assert_eq!(e.session().edit.selection, span);
        assert_eq!(material(&e, track), pasted);

        run(&mut e, "edit.mute_clips", json!({}));
        assert!(e.session().track(track).unwrap().clips().iter().all(|clip| clip.muted), "{mode}");
    }
}

#[test]
fn paste_keeps_selected_clips_that_survive_overwrite_or_shuffle_insert() {
    for mode in ["slip", "shuffle"] {
        let (mut e, track, ids) = long(mode, &[(0, 1000, 0), (2000, 1000, 0), (4000, 1000, 0)]);
        run(&mut e, "edit.select", json!({"clips": [ids[1].0]}));
        run(&mut e, "edit.copy", json!({}));
        run(&mut e, "edit.select", json!({"clips": [ids[0].0, ids[2].0]}));
        run(&mut e, "edit.paste", json!({"at": 0}));

        if mode == "shuffle" {
            assert_eq!(e.session().edit.selected_clips, [ids[0], ids[2]]);
            assert_eq!(start(&e, ids[0]), 1000);
            assert_eq!(start(&e, ids[2]), 5000);
        } else {
            assert!(e.session().find_clip(ids[0]).is_none());
            assert_eq!(e.session().edit.selected_clips, [ids[2]]);
            assert_eq!(start(&e, ids[2]), 4000);
        }
        assert_eq!(e.session().edit.selection, soundcraft_time::Range::new(0, 1000));
        assert_eq!(e.session().edit.selected_tracks, [track]);
    }
}

#[test]
fn pasting_silence_over_a_shuffle_selection_drops_the_removed_clip_id() {
    let (mut e, track, [a, b]) = engine("shuffle");
    run(&mut e, "edit.copy", json!({"tracks": [track.0], "start": 1000, "end": 2000}));
    run(&mut e, "edit.select", json!({"clips": [a.0]}));

    let result = e.execute("edit.paste", &json!({})).unwrap();
    assert_eq!(result["pasted"], 0);
    assert!(e.session().find_clip(a).is_none());
    assert!(e.session().edit.selected_clips.is_empty());
    assert_eq!(start(&e, b), 2000);
    assert_eq!(e.session().edit.selection, soundcraft_time::Range::new(0, 1000));
}

#[test]
fn clearing_a_range_keeps_selected_clips_whose_ids_survive() {
    let (mut e, track, ids) = long("slip", &[(0, 1000, 0), (1500, 100, 0), (3000, 1000, 0)]);
    let s = e.session_mut();
    let alternate = s.new_clip_id();
    s.track_mut(track).unwrap().playlists.push(soundcraft_model::Playlist {
        name: "Alternate".into(),
        clips: vec![Clip::audio(alternate, "alternate clip", SourceId(8), 0, 4000, 100)],
    });
    run(&mut e, "edit.select", json!({"clips": [ids[2].0, ids[0].0, ids[1].0]}));
    // Model a selection containing an ID left over from an inactive playlist.
    e.session_mut().edit.selected_clips.insert(1, alternate);
    let before = e.session_arc();
    let span = before.edit.selection;
    run(&mut e, "edit.clear", json!({"tracks": [track.0], "start": 500, "end": 2000}));

    assert_eq!(clips(&e, track), [(0, 500), (3000, 1000)]);
    assert!(e.session().find_clip(ids[1]).is_none());
    assert_eq!(e.session().track(track).unwrap().playlists.last().unwrap().clips[0].id, alternate);
    assert_eq!(e.session().edit.selected_clips, [ids[2], ids[0]]);
    assert_eq!(e.session().edit.selection, span);
    assert_eq!(e.session().edit.selected_tracks, [track]);
    assert!(e.undo());
    assert_eq!(e.session(), before.as_ref());
}

#[test]
fn shuffle_clear_moves_automation_with_the_clips() {
    let (mut e, t, _) = long("shuffle", &[(0, 10_000, 0), (20_000, 10_000, 0)]);
    set_points(&mut e, t, &[0, 9_000, 20_000, 29_000]);
    run(&mut e, "edit.clear", json!({"track": t.0, "start": 4_000, "end": 6_000}));
    assert_eq!(clips(&e, t), [(0, 4_000), (4_000, 4_000), (18_000, 10_000)]);
    assert_eq!(points(&e, t), [0, 7_000, 18_000, 27_000]);
    assert!(e.session().edit.selected_clips.is_empty());
}

/// Clearing selected clips by id closes their gaps in Shuffle, as clearing their ranges does, and moves the
/// automation with the clips.
#[test]
fn shuffle_clear_by_clip_id_closes_each_gap() {
    for (mode, want, want_points) in [
        ("shuffle", [(0, 10_000), (20_000, 10_000)], [0, 9_000, 20_000, 29_000]),
        ("slip", [(0, 10_000), (40_000, 10_000)], [0, 9_000, 40_000, 49_000]),
    ] {
        let (mut e, t, ids) = long(mode, &[(0, 10_000, 0), (20_000, 10_000, 0), (30_000, 10_000, 0), (40_000, 10_000, 0)]);
        set_points(&mut e, t, &[0, 9_000, 40_000, 49_000]);
        run(&mut e, "edit.select", json!({"clips": [ids[0].0, ids[1].0, ids[3].0]}));
        run(&mut e, "edit.clear", json!({"clips": [ids[1].0, ids[2].0], "tracks": [t.0], "start": 0}));
        assert_eq!(clips(&e, t), want, "{mode}");
        assert_eq!(points(&e, t), want_points, "{mode}");
        assert_eq!(e.session().edit.selected_clips, [ids[0], ids[3]], "{mode}");
    }
}

/// Clear and Cut with `clips` take those clips alone: one that overlaps them on the same track stays whole,
/// also when only a part of the clip is asked for, and Cut puts none of it on the clipboard.
#[test]
fn clear_and_cut_of_given_clips_leave_an_overlapping_clip_whole() {
    for mode in ["slip", "shuffle"] {
        for cmd in ["edit.clear", "edit.cut"] {
            for (range, left) in [(json!({}), vec![]), (json!({"start": 6_000, "end": 8_000}), vec![(0, 6_000), (8_000, 2_000)])] {
                let (mut e, t, ids) = long(mode, &[(0, 10_000, 0), (5_000, 10_000, 0)]);
                run(&mut e, "edit.select", json!({"clips": [ids[0].0]}));
                let mut params = range.clone();
                params["clips"] = json!([ids[0].0]);
                run(&mut e, cmd, params);
                let (_, other) = e.session().find_clip(ids[1]).expect("the other clip stays");
                assert_eq!(other.length, 10_000, "{mode} {cmd} {range}");
                let mut kept = clips(&e, t);
                kept.retain(|c| c.1 != 10_000);
                if mode == "slip" {
                    assert_eq!(kept, left, "{cmd} {range}");
                }
                assert_eq!(kept.iter().map(|c| c.1).sum::<i64>(), left.iter().map(|c| c.1).sum::<i64>(), "{mode} {cmd} {range}");
                if cmd == "edit.cut" {
                    let result = e.execute("edit.paste", &json!({"tracks": [t.0], "at": 50_000})).unwrap();
                    assert_eq!(result["pasted"], 1, "{mode} {range}: only the clip that was cut");
                }
            }
        }
    }
}

/// Cut takes the automation under the clip with it, but not where another clip that stays overlaps it.
#[test]
fn cutting_a_clip_by_id_keeps_the_automation_under_an_overlapping_clip() {
    for mode in ["slip", "shuffle"] {
        let (mut e, t, ids) = long(mode, &[(0, 10_000, 0), (5_000, 10_000, 0)]);
        set_points(&mut e, t, &[2_000, 7_000, 12_000]);
        run(&mut e, "edit.cut", json!({"clips": [ids[1].0]}));
        // What's before and after the part that went keeps its level, so there is a point at each edge.
        let left: &[i64] = if mode == "slip" { &[2_000, 7_000, 10_000, 15_000] } else { &[2_000, 7_000, 9_999, 15_000] };
        assert_eq!(points(&e, t), left, "{mode}");
    }
}

/// A locked clip can't be cut, and what was copied before stays on the clipboard.
#[test]
fn cutting_a_locked_clip_by_id_keeps_the_clipboard() {
    let (mut e, t, ids) = long("slip", &[(0, 10_000, 0), (5_000, 10_000, 0)]);
    run(&mut e, "edit.copy", json!({"tracks": [t.0], "start": 12_000, "end": 15_000}));
    e.session_mut().find_clip_mut(ids[0]).unwrap().edit_locked = true;
    let before = clips(&e, t);
    run(&mut e, "edit.select", json!({"clips": [ids[0].0]}));
    assert!(e.execute("edit.cut", &json!({"clips": [ids[0].0]})).is_err());
    assert_eq!(clips(&e, t), before);
    assert_eq!(e.clipboard.length, 3_000);
}

#[test]
fn relative_grid_pastes_land_on_grid_lines_at_any_tempo() {
    let (mut e, t, [a, _]) = engine("relative_grid");
    run(&mut e, "event.tempo", json!({"bpm": 90, "at": 0}));
    run(&mut e, "edit.select", json!({"clips": [a.0]}));
    run(&mut e, "edit.copy", json!({}));
    run(&mut e, "edit.select", json!({"tracks": [t.0], "start": 128_000}));
    run(&mut e, "edit.paste", json!({}));
    assert!(clips(&e, t).contains(&(128_000, 1000)), "{:?}", clips(&e, t));
    run(&mut e, "edit.paste", json!({"tracks": [t.0], "at": 50_000}));
    assert!(clips(&e, t).contains(&(50_000, 1000)), "{:?}", clips(&e, t));
}

#[test]
fn start_trims_keep_the_sync_point_on_its_audio() {
    let (mut e, t, ids) = long("slip", &[(0, 10_000, 0)]);
    let sync = |e: &Engine| e.session().find_clip(ids[0]).unwrap().1.sync_point;
    e.session_mut().find_clip_mut(ids[0]).unwrap().sync_point = 5000;
    run(&mut e, "edit.trim_clip", json!({"clip": ids[0].0, "start": 2000}));
    assert_eq!(sync(&e), 3000);
    run(&mut e, "edit.trim_clip", json!({"clip": ids[0].0, "start": 8000}));
    assert_eq!(sync(&e), 0);
    run(&mut e, "edit.mode", json!({"mode": "grid"}));
    run(&mut e, "edit.move_clips", json!({"clips": [ids[0].0], "to": 30_000}));
    assert_eq!(clips(&e, t), vec![(30_000, 2000)]);
}

#[test]
fn imported_time_stamps_count_at_the_session_rate() {
    use craft_audio::{AudioBuffer, BwfInfo, EncodeOptions};
    let mut e = Engine::default();
    let opts = EncodeOptions::default().with_bwf(BwfInfo::default().with_time_reference(1_587_600_000));
    let bytes = craft_audio::encode(&AudioBuffer::new(44_100, 1, 441), &opts).unwrap();
    soundcraft_engine::io::import_audio_bytes(&mut e, "stamped.wav", &bytes, None, None, 0).unwrap();
    assert_eq!(e.session().sources[0].time_reference, 1_728_000_000);
}

#[test]
fn shuffle_trims_stop_at_a_locked_crossfade_and_stay_inside_the_file() {
    let (mut e, t, ids) = long("slip", &[(0, 1000, 500), (1000, 1000, 5000)]);
    run(&mut e, "edit.fades_create", json!({"tracks": [t.0], "start": 950, "end": 1050}));
    e.session_mut().find_clip_mut(ids[1]).unwrap().time_locked = true;
    run(&mut e, "edit.mode", json!({"mode": "shuffle"}));
    let before = material(&e, t);
    run(&mut e, "edit.trim_clip", json!({"clip": ids[0].0, "end": 1500}));
    run(&mut e, "edit.trim_clip", json!({"clip": ids[0].0, "start": 0}));
    assert_eq!(material(&e, t), before);
    let (mut e, _, [_, b]) = engine("shuffle");
    run(&mut e, "edit.trim_clip", json!({"clip": b.0, "start": 2500, "end": 20_000}));
    let c = e.session().find_clip(b).unwrap().1;
    assert_eq!((c.source_offset(), c.source_offset() + c.length), (1500, 10_000));
}

#[test]
fn duplicate_and_extend_makes_room_in_shuffle() {
    let (mut e, t, _) = long("shuffle", &[(0, 1000, 0), (1000, 1000, 0)]);
    run(&mut e, "edit.duplicate_extend", json!({"tracks": [t.0], "start": 0, "end": 1000}));
    assert_eq!(clips(&e, t), vec![(0, 1000), (1000, 1000), (2000, 1000)]);
    let (mut e, t, ids) = long("shuffle", &[(0, 1000, 0), (1000, 1000, 0)]);
    e.session_mut().find_clip_mut(ids[1]).unwrap().time_locked = true;
    assert!(e.execute("edit.duplicate_extend", &json!({"tracks": [t.0], "start": 0, "end": 1000})).is_err());
    assert_eq!(clips(&e, t), vec![(0, 1000), (1000, 1000)]);
}

#[test]
fn undo_leaves_the_edit_mode_and_shuffle_lock_alone() {
    let (mut e, t, _) = engine("shuffle");
    run(&mut e, "edit.cut", json!({"tracks": [t.0], "start": 0, "end": 500}));
    run(&mut e, "edit.mode", json!({"mode": "slip"}));
    run(&mut e, "edit.shuffle_lock", json!({}));
    for step in [Engine::undo, Engine::redo] {
        assert!(step(&mut e));
        assert_eq!((e.session().edit.edit_mode, e.session().edit.flag(SHUFFLE_LOCK)), (EditMode::Slip, true));
    }
}

/// The Options settings make no undo step, so Undo and Redo of an earlier edit leave them as set.
#[test]
fn undo_and_redo_leave_the_options_settings_alone() {
    let (mut e, t, _) = engine("slip");
    // The AFL and PFL solo modes need an AFL/PFL path, an undo step of its own made before the cut.
    run(&mut e, "setup.io", json!({"action": "create_output", "name": "Phones", "first_channel": 2}));
    run(&mut e, "setup.afl_pfl_path", json!({"path": "Phones"}));
    let before = clips(&e, t);
    run(&mut e, "edit.cut", json!({"tracks": [t.0], "start": 0, "end": 500}));
    let cut = clips(&e, t);
    let edit = |e: &Engine| serde_json::to_value(&e.session().edit).unwrap();
    // Each round gives every Options setting a new value, then undoes or redoes the cut.
    for (round, step, clips_now) in [(0, Engine::undo as fn(&mut Engine) -> bool, &before), (1, Engine::redo, &cut)] {
        let mut changed = std::collections::BTreeSet::new();
        let is_option = |id: &str| id.starts_with("options.") || id == "video.online";
        for spec in soundcraft_engine::command_specs().iter().filter(|s| is_option(s.id) && !s.undoable) {
            let p = match (spec.id, round) {
                ("options.scrolling", 0) => json!({"mode": "center"}),
                ("options.scrolling", _) => json!({"mode": "page"}),
                ("options.solo_mode", 0) => json!({"xor": true}),
                ("options.solo_mode", _) => json!({"xor": false}),
                ("options.keyboard_focus", 0) => json!({"focus": "clips"}),
                ("options.keyboard_focus", _) => json!({"focus": "groups"}),
                ("options.pre_roll" | "options.post_roll", r) => json!({"length": 4800 * (r + 1)}),
                _ => json!({}),
            };
            let was = edit(&e);
            run(&mut e, spec.id, p);
            let now = edit(&e);
            let keys: Vec<String> = now.as_object().unwrap().iter().filter(|&(k, v)| was[k.as_str()] != *v).map(|(k, _)| k.clone()).collect();
            assert!(!keys.is_empty(), "{} changes a setting", spec.id);
            changed.extend(keys);
        }
        let set = edit(&e);
        assert!(step(&mut e));
        assert_eq!(&clips(&e, t), clips_now, "the cut moves");
        let now = edit(&e);
        for k in &changed {
            assert_eq!(now[k.as_str()], set[k.as_str()], "{k} stays as set (round {round})");
        }
    }
}

/// The switches under "Enabled parameters" in the Automation window are settings as well: they make
/// no undo step, and Undo and Redo of an earlier edit leave them as set.
#[test]
fn undo_and_redo_leave_the_enabled_automation_parameters_alone() {
    let (mut e, t, _) = engine("slip");
    let before = clips(&e, t);
    run(&mut e, "edit.cut", json!({"tracks": [t.0], "start": 0, "end": 500}));
    let cut = clips(&e, t);
    let switches = |e: &Engine| AutomationKind::ALL.map(|k| k.enabled(&e.session().edit));
    // All off before the Undo, all on again before the Redo.
    for (step, clips_now) in [(Engine::undo as fn(&mut Engine) -> bool, &before), (Engine::redo, &cut)] {
        let was = switches(&e);
        for kind in AutomationKind::ALL {
            run(&mut e, "automation.enable", json!({"param": kind.label()}));
        }
        let set = switches(&e);
        assert_eq!(set, was.map(|on| !on));
        assert!(step(&mut e));
        assert_eq!(&clips(&e, t), clips_now, "the cut moves");
        assert_eq!(switches(&e), set);
    }
}

/// An undoable step that changes a setting takes it with it, unless the setting was changed since.
#[test]
fn undoing_create_click_track_turns_click_back_off() {
    let (mut e, _, _) = engine("slip");
    let click = |e: &Engine| e.session().edit.click;
    let tracks = |e: &Engine| e.session().tracks.len();
    let (n, was) = (tracks(&e), click(&e));
    assert!(!was);
    run(&mut e, "track.create_click", json!({}));
    assert!(click(&e));
    assert!(e.undo());
    assert_eq!((tracks(&e), click(&e)), (n, false), "the Click track and Click go back together");
    assert!(e.redo());
    assert!(tracks(&e) > n && click(&e), "Redo brings both back");
    // Turned off by hand after the step: Undo leaves it off.
    run(&mut e, "options.click", json!({"value": false}));
    assert!(e.undo());
    assert_eq!((tracks(&e), click(&e)), (n, false));
    assert!(e.redo());
    assert!(tracks(&e) > n && !click(&e), "Redo restores the track but respects manual Click off");
    assert!(e.undo());
    // Start a fresh step so Redo also has a Click change to preserve against.
    run(&mut e, "track.create_click", json!({}));
    assert!(e.undo());
    assert!(!click(&e));
    // Turned on by hand after Undo: Redo leaves it on.
    run(&mut e, "options.click", json!({"value": true}));
    assert!(e.redo());
    assert!(click(&e), "Click stays as set");
    assert!(e.undo());
    assert!(click(&e), "Undo respects manual Click on after Redo");
}

#[test]
fn undo_and_redo_leave_the_view_alone() {
    let (mut e, t, _) = engine("slip");
    let other = new_track(&mut e);
    let before = e.session().edit.zoom;
    let heights = |e: &Engine| e.session().tracks.iter().map(|t| (t.id, t.height)).collect::<Vec<_>>();
    run(&mut e, "edit.cut", json!({"tracks": [t.0], "start": 0, "end": 500}));
    run(&mut e, "edit.select", json!({"tracks": [t.0], "start": 0, "end": 4000}));
    run(&mut e, "view.zoom_in", json!({}));
    run(&mut e, "view.scroll", json!({"by_px": 300}));
    run(&mut e, "view.zoom_toggle", json!({}));
    let view = |e: &Engine| (e.session().edit.zoom.samples_per_px, e.session().edit.zoom.scroll);
    let kept = view(&e);
    assert_ne!(kept, (before.samples_per_px, before.scroll), "the view changed after the edit");
    let cut = clips(&e, t);
    for step in [Engine::undo, Engine::redo] {
        assert!(step(&mut e));
        assert_eq!(view(&e), kept);
    }
    assert_eq!(clips(&e, t), cut, "redo brought the cut back");
    // A height change the user made is still an edit that undoes.
    run(&mut e, "track.height", json!({"tracks": [other.0], "height": "large"}));
    let sized = heights(&e);
    assert!(e.undo());
    assert_ne!(heights(&e), sized, "undo reverted the height change");
    assert!(e.undo());
    assert_ne!(clips(&e, t), cut, "undo reverted the cut");
}

/// The View settings and the tool make no undo step, so Undo and Redo of an edit leave them as set.
#[test]
fn undo_and_redo_leave_the_view_settings_and_the_tool_alone() {
    let edit = |e: &Engine| serde_json::to_value(&e.session().edit).unwrap();
    let is_setting = |s: &&soundcraft_engine::cmd::CommandSpec| s.journal && !s.undoable && (s.id == "edit.tool" || s.id.starts_with("view."));
    let settings: Vec<_> = soundcraft_engine::command_specs().iter().filter(is_setting).collect();
    assert!(!settings.is_empty());
    for spec in settings {
        let values = match spec.id {
            "edit.tool" => vec![json!({"tool": "pencil"})],
            "view.ruler" => vec![json!({"ruler": "timecode"})],
            "view.main_counter" | "view.sub_counter" => vec![json!({"format": "timecode"})],
            "view.grid" => vec![json!({"format": "clips_markers"}), json!({"follow_main": true})],
            "view.nudge" => vec![json!({"value": "1/16"}), json!({"follow_main": true})],
            "view.groups_display" => vec![json!({"show": "edit"}), json!({"show": "mix"})],
            _ => vec![json!({})],
        };
        // Where a new session has what the command sets, the one that sets the opposite runs first.
        let opposite = match spec.id {
            "view.edit_minimal" => Some("view.edit_all"),
            "view.expanded_sends_none" => Some("view.expanded_sends_all"),
            "view.waveform_peak" => Some("view.waveform_power"),
            "view.zoom_toggle_cancel" => Some("view.zoom_toggle"),
            _ => None,
        };
        for (value, step) in values.iter().flat_map(|v| [(v, "undo"), (v, "redo")]) {
            let (mut e, t, _) = engine("slip");
            run(&mut e, "edit.select", json!({"tracks": [t.0], "start": 0, "end": 4000}));
            if let Some(id) = opposite {
                run(&mut e, id, json!({}));
            }
            run(&mut e, "edit.cut", json!({"tracks": [t.0], "start": 0, "end": 500}));
            assert!(step == "undo" || e.undo());
            let (was, clips_were) = (edit(&e), clips(&e, t));
            run(&mut e, spec.id, value.clone());
            let set = edit(&e);
            assert_ne!(set, was, "{} {value} changes a setting", spec.id);
            assert!(if step == "undo" { e.undo() } else { e.redo() });
            assert_ne!(clips(&e, t), clips_were, "the cut moves");
            let now = edit(&e);
            for (k, v) in set.as_object().unwrap().iter().filter(|&(k, v)| was[k.as_str()] != *v) {
                assert_eq!(now[k.as_str()], *v, "{k} stays as {} {value} set it, after {step}", spec.id);
            }
        }
    }
}

/// The height the Edit window draws track `t` at.
fn shown(e: &Engine, t: TrackId) -> Option<TrackHeight> {
    e.session().track(t).map(|tr| e.shown_height(tr))
}

#[test]
fn undo_leaves_zoom_toggle_and_the_heights_it_fitted_alone() {
    let (mut e, t, _) = engine("slip");
    let start = shown(&e, t);
    run(&mut e, "track.height", json!({"tracks": [t.0], "height": "small"}));
    let small = shown(&e, t);
    run(&mut e, "edit.select", json!({"tracks": [t.0], "start": 0, "end": 4000}));
    run(&mut e, "view.zoom_toggle", json!({}));
    let (fitted, toggle) = (shown(&e, t), e.session().edit.zoom_toggle.clone());
    assert_ne!(fitted, small, "Zoom Toggle fitted the track");
    run(&mut e, "track.rename", json!({"track": t.0, "name": "Renamed"}));
    // Undo the rename, then the Small edit made before the toggle.
    for step in ["the rename", "the Small edit"] {
        assert!(e.undo());
        assert_eq!(shown(&e, t), fitted, "undoing {step} keeps the fitted height");
        assert_eq!(e.session().edit.zoom_toggle, toggle, "undoing {step} keeps Zoom Toggle on");
    }
    assert_eq!(e.session().track(t).map(|t| t.height), start, "the track's own height was undone");
    run(&mut e, "view.zoom_toggle", json!({}));
    assert_eq!(shown(&e, t), start, "turning the toggle off shows the height undo restored");
    assert!(e.redo());
    assert_eq!(shown(&e, t), small, "redo makes the Small edit again");
}

#[test]
fn a_hand_height_on_a_fitted_track_undoes_and_redoes() {
    // Starting at Large, the hand-set height equals the track's own height.
    for start in ["medium", "large"] {
        let (mut e, t, _) = engine("slip");
        run(&mut e, "track.height", json!({"tracks": [t.0], "height": start}));
        let own = shown(&e, t);
        run(&mut e, "edit.select", json!({"tracks": [t.0], "start": 0, "end": 4000}));
        run(&mut e, "view.zoom_toggle", json!({}));
        assert_ne!(shown(&e, t), own, "Zoom Toggle fitted the track (from {start})");
        run(&mut e, "track.height", json!({"tracks": [t.0], "height": "large"}));
        let large = shown(&e, t);
        assert_eq!(large, Some(TrackHeight::Large), "the hand-set height shows (from {start})");
        run(&mut e, "view.zoom_toggle_cancel", json!({}));
        assert!(e.undo());
        let own_now = e.session().track(t).map(|t| t.height);
        assert_eq!(shown(&e, t), own_now, "after undo the track shows its own height, not the fit (from {start})");
        if start == "medium" {
            assert_eq!(shown(&e, t), Some(TrackHeight::Medium), "undo put back Medium");
        }
        assert!(e.redo());
        assert_eq!(shown(&e, t), large, "redo shows the hand-set height again (from {start})");
    }
}

#[test]
fn undo_into_a_cancelled_zoom_toggle_round_keeps_the_round_that_is_on() {
    let (mut e, t, _) = engine("slip");
    run(&mut e, "edit.select", json!({"tracks": [t.0], "start": 0, "end": 4000}));
    // First round: fit, rename (an unrelated edit), cancel, keeping the fitted height.
    run(&mut e, "view.zoom_toggle", json!({"height_px": 400.0}));
    let first = shown(&e, t);
    run(&mut e, "track.rename", json!({"track": t.0, "name": "Renamed"}));
    run(&mut e, "view.zoom_toggle_cancel", json!({}));
    // Second round is on while the rename is undone.
    run(&mut e, "view.zoom_toggle", json!({"height_px": 200.0}));
    let (second, toggle) = (shown(&e, t), e.session().edit.zoom_toggle.clone());
    assert_ne!(second, first);
    assert!(e.undo());
    assert_eq!((shown(&e, t), &e.session().edit.zoom_toggle), (second, &toggle), "undo kept the second round as it is");
    run(&mut e, "view.zoom_toggle", json!({}));
    assert_eq!(shown(&e, t), first, "turning it off goes back to the height the cancelled round left");
}

#[test]
fn cancelled_zoom_toggle_height_survives_undo_of_an_earlier_edit_and_save() {
    let (mut e, t, _) = engine("slip");
    run(&mut e, "edit.select", json!({"tracks": [t.0], "start": 0, "end": 4000}));
    run(&mut e, "view.zoom_toggle", json!({"height_px": 400.0}));
    let fitted = shown(&e, t).unwrap();
    let original_name = e.session().track(t).unwrap().name.clone();
    run(&mut e, "track.rename", json!({"track": t.0, "name": "Renamed"}));
    run(&mut e, "view.zoom_toggle_cancel", json!({}));

    assert!(e.undo());
    assert_eq!(e.session().track(t).unwrap().name, original_name);
    assert_eq!(e.session().track(t).unwrap().height, fitted);
    assert_eq!(shown(&e, t), Some(fitted));

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cancelled-after-undo.scraft");
    soundcraft_engine::io::save_session(&mut e, path.to_str().unwrap()).unwrap();
    let mut reopened = Engine::default();
    soundcraft_engine::io::open_session(&mut reopened, &path).unwrap();
    assert_eq!(reopened.session().track(t).unwrap().height, fitted);
    assert_eq!(shown(&reopened, t), Some(fitted));
}

#[test]
fn undo_after_cancel_still_restores_a_manual_height_change() {
    let (mut e, t, _) = engine("slip");
    let original = e.session().track(t).unwrap().height;
    run(&mut e, "track.height", json!({"tracks": [t.0], "height": "large"}));
    run(&mut e, "edit.select", json!({"tracks": [t.0], "start": 0, "end": 4000}));
    run(&mut e, "view.zoom_toggle", json!({"height_px": 400.0}));
    let fitted = shown(&e, t).unwrap();
    run(&mut e, "view.zoom_toggle_cancel", json!({}));

    assert!(e.undo());
    assert_eq!(e.session().track(t).unwrap().height, original);
    assert_eq!(shown(&e, t), Some(fitted), "Undo changes document height but keeps the current view");
}

#[test]
fn repeated_zoom_cancels_preserve_manual_height_boundaries_through_undo_and_redo() {
    let (mut e, track, _) = engine("slip");
    run(&mut e, "edit.select", json!({"tracks": [track.0], "start": 0, "end": 4000}));
    let document_height = |e: &Engine| e.session().track(track).unwrap().height;
    let keep_fit = |e: &mut Engine, height_px| {
        run(e, "view.zoom_toggle", json!({"height_px": height_px}));
        let fitted = shown(e, track).unwrap();
        run(e, "view.zoom_toggle_cancel", json!({}));
        assert_eq!(document_height(e), fitted);
        fitted
    };

    let original_fit = keep_fit(&mut e, 400.0);
    run(&mut e, "track.height", json!({"tracks": [track.0], "height": "large"}));
    assert_ne!(document_height(&e), original_fit);
    assert_eq!(keep_fit(&mut e, 400.0), original_fit, "the two sides of the edit now have the same height");

    assert!(e.undo());
    assert_eq!(document_height(&e), original_fit);
    let before_edit = keep_fit(&mut e, 200.0);

    assert!(e.redo());
    assert_eq!(document_height(&e), original_fit, "Cancel on the older side cannot rewrite Redo");
    assert_eq!(keep_fit(&mut e, 200.0), before_edit);
    let after_edit = keep_fit(&mut e, 300.0);

    assert!(e.undo());
    assert_eq!(document_height(&e), before_edit, "Cancel on the newer side cannot rewrite Undo");
    assert!(e.redo());
    assert_eq!(document_height(&e), after_edit);
}

#[test]
fn undoing_a_merged_zoom_cancel_restores_document_heights_and_keeps_the_view() {
    let (mut e, track, _) = engine("slip");
    let state = |e: &Engine| {
        let track = e.session().track(track).unwrap();
        (track.height, track.mixer.volume_db)
    };
    let original = state(&e);
    run(&mut e, "mix.volume", json!({"track": track.0, "db": -5.0}));
    assert!(e.undo());
    assert!(e.redo_label().is_some());

    run(&mut e, "edit.select", json!({"tracks": [track.0], "start": 0, "end": 4000}));
    run(&mut e, "view.zoom_toggle", json!({"height_px": 400.0}));
    let fitted = shown(&e, track).unwrap();
    assert_ne!(fitted, original.0);
    let before_gesture = e.journal.clone();
    e.execute_merged("mix.volume", &json!({"track": track.0, "db": -2.0}), "fader").unwrap();
    assert!(e.redo_label().is_none());
    e.execute_merged("view.zoom_toggle_cancel", &json!({}), "fader").unwrap();
    assert_eq!(state(&e), (fitted, -2.0));

    assert!(e.cancel_merge("fader"));
    assert_eq!(state(&e), original);
    assert_eq!(shown(&e, track), Some(fitted));
    assert_eq!(e.journal, before_gesture);
    assert!(e.redo());
    assert_eq!(state(&e), (original.0, -5.0));
    assert_eq!(shown(&e, track), Some(fitted));
}

#[test]
fn zoom_toggle_off_after_undo_and_redo_of_a_new_track_shows_its_own_height() {
    let (mut e, ..) = engine("slip");
    let made = new_track(&mut e);
    let own = shown(&e, made);
    run(&mut e, "edit.select", json!({"tracks": [made.0], "start": 0, "end": 4000}));
    run(&mut e, "view.zoom_toggle", json!({}));
    let fitted = shown(&e, made);
    assert!(e.undo());
    assert_eq!(shown(&e, made), None, "undo removed the track");
    assert_ne!(fitted, own);
    assert!(e.redo());
    assert_eq!(shown(&e, made), own, "the fit left with the track, so the recreated track has its own height");
    run(&mut e, "view.zoom_toggle", json!({}));
    assert_eq!(shown(&e, made), own, "turning the toggle off keeps it");
}

#[test]
fn a_track_made_after_undoing_a_fitted_one_shows_its_own_height() {
    let (mut e, ..) = engine("slip");
    let first = new_track(&mut e);
    run(&mut e, "edit.select", json!({"tracks": [first.0], "start": 0, "end": 4000}));
    run(&mut e, "view.zoom_toggle", json!({}));
    assert!(e.undo());
    assert!(e.session().track(first).is_none(), "undo removed the fitted track");
    let second = new_track(&mut e);
    assert_eq!(second, first, "the new track reuses the undone track's ID");
    assert_eq!(shown(&e, second), e.session().track(second).map(|t| t.height), "it doesn't inherit the fit");
}

#[test]
fn a_session_saved_with_fitted_heights_opens_with_the_heights_to_go_back_to() {
    let open: [fn(Session) -> Engine; 2] = [Engine::new, |s| {
        let mut e = Engine::default();
        e.replace_session(s);
        e
    }];
    for (how, open) in open.into_iter().enumerate() {
        // Earlier versions saved a fitted height in the track and the height to go back to in the toggle.
        let (e, t, _) = engine("slip");
        let mut s = e.session().clone();
        let back = s.edit.zoom;
        s.track_mut(t).unwrap().height = TrackHeight::Fit(300);
        s.edit.zoom_toggle = Some(ZoomToggle { samples_per_px: back.samples_per_px, scroll: back.scroll, heights: vec![(t, TrackHeight::Large)] });
        s.edit.zoom.samples_per_px = back.samples_per_px / 4.0;
        let mut e = open(s);
        assert_eq!(e.session().edit.zoom_toggle, None, "it opens with Zoom Toggle off ({how})");
        assert_eq!(e.session().edit.zoom.samples_per_px, back.samples_per_px, "at the zoom the toggle went back to ({how})");
        assert_eq!(e.session().track(t).map(|t| t.height), Some(TrackHeight::Large), "with the saved height ({how})");
        assert_eq!(shown(&e, t), Some(TrackHeight::Large), "({how})");
        assert!(!e.is_dirty(), "opening doesn't modify the session ({how})");
        run(&mut e, "track.rename", json!({"track": t.0, "name": "Renamed"}));
        assert!(e.undo());
        assert_eq!(shown(&e, t), Some(TrackHeight::Large), "undo doesn't bring the fitted height back ({how})");
    }
}

#[test]
fn an_older_session_keeps_a_height_set_by_hand_while_the_toggle_was_on() {
    // Earlier versions: Medium, toggle on, set Large by hand, save. The track holds Large and the
    // toggle the Medium it would have gone back to.
    let (e, t, _) = engine("slip");
    let mut s = e.session().clone();
    let back = s.edit.zoom;
    s.track_mut(t).unwrap().height = TrackHeight::Large;
    s.edit.zoom_toggle = Some(ZoomToggle { samples_per_px: back.samples_per_px, scroll: back.scroll, heights: vec![(t, TrackHeight::Medium)] });
    let e = Engine::new(s);
    assert_eq!(e.session().track(t).map(|t| t.height), Some(TrackHeight::Large), "the hand-set height stays");
    assert_eq!(e.session().edit.zoom_toggle, None);
}

#[test]
fn undoing_the_only_edit_with_zoom_toggle_on_leaves_the_session_unmodified() {
    let (mut e, t, _) = engine("slip");
    e.mark_clean();
    run(&mut e, "track.rename", json!({"track": t.0, "name": "Renamed"}));
    run(&mut e, "edit.select", json!({"tracks": [t.0], "start": 0, "end": 4000}));
    run(&mut e, "view.zoom_toggle", json!({}));
    assert!(e.is_dirty());
    assert!(e.undo());
    assert!(e.session().edit.zoom_toggle.is_some(), "undo kept Zoom Toggle on");
    assert!(!e.is_dirty(), "the rename was the only edit");
}

#[test]
fn setting_a_fitted_track_to_its_own_height_ends_the_fit_without_an_undo_step() {
    let (mut e, t, _) = engine("slip");
    run(&mut e, "track.height", json!({"tracks": [t.0], "height": "large"}));
    run(&mut e, "track.rename", json!({"track": t.0, "name": "Renamed"}));
    assert!(e.undo());
    run(&mut e, "edit.select", json!({"tracks": [t.0], "start": 0, "end": 4000}));
    run(&mut e, "view.zoom_toggle", json!({}));
    assert_ne!(shown(&e, t), Some(TrackHeight::Large));
    let steps = e.undo_history().len();
    run(&mut e, "track.height", json!({"tracks": [t.0], "height": "large"}));
    assert_eq!(shown(&e, t), Some(TrackHeight::Large), "the track shows its own height again");
    assert_eq!(e.undo_history().len(), steps, "no undo step for a height that didn't change");
    assert!(e.redo(), "the rename can still be redone");
    assert_eq!(e.session().track(t).map(|t| t.name.as_str()), Some("Renamed"));
}

#[test]
fn a_session_saved_with_zoom_toggle_on_reopens_with_it_off() {
    let (mut e, t, _) = engine("slip");
    let (zoom, own) = (e.session().edit.zoom, shown(&e, t));
    run(&mut e, "edit.select", json!({"tracks": [t.0], "start": 0, "end": 4000}));
    run(&mut e, "view.zoom_toggle", json!({}));
    assert_ne!((e.session().edit.zoom.samples_per_px, shown(&e, t)), (zoom.samples_per_px, own));
    let saved = e.session().clone();
    e.replace_session(saved);
    assert_eq!(e.session().edit.zoom_toggle, None, "it reopens with Zoom Toggle off");
    assert_eq!(
        (e.session().edit.zoom.samples_per_px, e.session().edit.zoom.scroll),
        (zoom.samples_per_px, zoom.scroll),
        "at the zoom before the toggle"
    );
    assert_eq!(shown(&e, t), own, "with the track's own height");
}

#[test]
fn shuffle_cuts_reaching_before_the_session_start_keep_the_spacing() {
    let (mut e, t, _) = long("shuffle", &[(0, 1000, 0), (1000, 1000, 0), (2000, 1000, 0)]);
    run(&mut e, "edit.cut", json!({"tracks": [t.0], "start": -5000, "end": 500}));
    assert_eq!(clips(&e, t), vec![(0, 500), (500, 1000), (1500, 1000)]);
}

#[test]
fn shuffle_never_pulls_a_crossfade_apart() {
    let (mut e, t, ids) = long("slip", &[(0, 9000, 0), (9000, 11_000, 100_000), (20_000, 5000, 200_000)]);
    run(&mut e, "edit.fades_create", json!({"tracks": [t.0], "start": 8000, "end": 10_000}));
    run(&mut e, "edit.mode", json!({"mode": "shuffle"}));
    let err = e.execute("edit.duplicate", &json!({"tracks": [t.0], "start": 5000, "end": 9000})).unwrap_err().to_string();
    assert!(err.contains("crossfade"), "{err}");
    run(&mut e, "clip.place_source", json!({"source": 8, "track": t.0, "at": 7900}));
    assert_eq!(clips(&e, t)[0], (0, 1_000_000));
    assert_eq!([start(&e, ids[0]), start(&e, ids[1])], [1_000_000, 1_008_000]);
}

#[test]
fn clips_move_to_and_from_hidden_tracks() {
    let (mut e, t, [a, _]) = engine("slip");
    let hidden = new_track(&mut e);
    run(&mut e, "track.hide", json!({"tracks": [hidden.0], "hidden": true}));
    run(&mut e, "edit.move_clips", json!({"clips": [a.0], "by": 0, "track": hidden.0}));
    assert_eq!(clips(&e, hidden), vec![(0, 1000)]);
    run(&mut e, "edit.move_clips", json!({"clips": [a.0], "by": 0, "track": t.0}));
    assert_eq!(clips(&e, t).len(), 2);
}

#[test]
fn shuffle_lock_and_snap_rules_hold_when_a_call_names_tracks() {
    let (mut e, t, _) = engine("shuffle");
    assert!(e.execute("edit.shuffle_lock", &json!({"value": true, "tracks": [t.0]})).is_err());
    run(&mut e, "edit.mode", json!({"mode": "grid"}));
    assert!(e.execute("edit.snap_to_grid", &json!({"tracks": [t.0]})).is_err());
}

fn selection_marker(e: &mut Engine, start: i64, end: i64) -> usize {
    run(e, "markers.add", json!({"kind": "selection", "start": start, "end": end}));
    e.session().markers.len() - 1
}

#[test]
fn cut_and_insert_time_move_the_end_of_a_spanning_selection_memory_location() {
    let (mut e, _, _) = engine("slip");
    let a = selection_marker(&mut e, 1000, 5000);
    let b = selection_marker(&mut e, 1000, 2500);
    run(&mut e, "event.cut_time", json!({"start": 2000, "end": 3000}));
    let m = &e.session().markers;
    assert_eq!((m[a].start, m[a].end), (1000, 4000));
    assert_eq!((m[b].start, m[b].end), (1000, 2000));
    run(&mut e, "event.insert_time", json!({"start": 2000, "length": 1000}));
    let m = &e.session().markers;
    assert_eq!((m[a].start, m[a].end), (1000, 5000));
    assert_eq!((m[b].start, m[b].end), (1000, 2000));
}

#[test]
fn moving_a_group_left_past_zero_keeps_its_spacing() {
    let (mut e, t, ids) = long("slip", &[(500, 100, 0), (2000, 100, 0)]);
    run(&mut e, "edit.move_clips", json!({"clips": [ids[0].0, ids[1].0], "by": -1000}));
    assert_eq!(clips(&e, t), [(0, 100), (1500, 100)]);
}

#[test]
fn separate_and_range_edits_leave_locked_clips_whole() {
    let edits = [
        ("edit.separate", json!({"at": 24_000})),
        ("edit.separate", json!({"start": 12_000, "end": 36_000})),
        ("edit.separate_on_grid", json!({"start": 12_000, "end": 36_000})),
        ("edit.clear", json!({"start": 12_000, "end": 36_000})),
        ("edit.insert_silence", json!({"start": 24_000, "end": 25_000})),
    ];
    for lock in [None, Some("clip.edit_lock"), Some("clip.time_lock")] {
        for (cmd, p) in &edits {
            let (mut e, t, ids) = long("slip", &[(0, 48_000, 0)]);
            if let Some(lock) = lock {
                run(&mut e, lock, json!({"clips": [ids[0].0]}));
            }
            let mut p = p.clone();
            p["tracks"] = json!([t.0]);
            run(&mut e, cmd, p);
            if lock.is_some() {
                assert_eq!(clips(&e, t), vec![(0, 48_000)], "{lock:?} {cmd}");
            } else {
                assert_ne!(clips(&e, t), vec![(0, 48_000)], "unlocked control {cmd}");
            }
        }
    }
}

/// Separate leaves a time- or edit-locked clip whole and says how many it left: a locked clip counts
/// once however many cut points fall inside it, and a point on its edge does not count.
#[test]
fn separate_reports_the_locked_clips_it_leaves_whole() {
    let s = 48_000;
    let separate = |e: &mut Engine, cmd: &str, tracks: &[TrackId], mut p: Value| {
        p["tracks"] = json!(tracks.iter().map(|t| t.0).collect::<Vec<_>>());
        let out = e.execute(cmd, &p).unwrap();
        (out["separated"].as_u64().unwrap(), out["skipped_locked"].as_u64())
    };
    // A 0-2 s, B 2-4 s (locked), C 4-6 s.
    let spans = [(0, 2 * s, 0), (2 * s, 2 * s, 0), (4 * s, 2 * s, 0)];
    for lock in ["clip.time_lock", "clip.edit_lock"] {
        let (mut e, t, ids) = long("slip", &spans);
        run(&mut e, lock, json!({"clips": [ids[1].0]}));
        // A cut taken back, so there is a Redo step for the no-op cut to keep.
        assert_eq!(separate(&mut e, "edit.separate", &[t], json!({"at": s})).0, 1);
        assert!(e.undo());
        let (before, undo_len, dirty, redo) = (e.session().clone(), e.undo_history().len(), e.is_dirty(), e.redo_label().map(str::to_owned));
        assert!(redo.is_some(), "{lock}: a Redo step before the no-op cut");
        assert_eq!(separate(&mut e, "edit.separate", &[t], json!({"at": 3 * s})), (0, Some(1)), "{lock}: a point inside");
        assert_eq!((e.session(), e.undo_history().len()), (&before, undo_len), "{lock}: cutting nothing is no edit");
        assert_eq!((e.is_dirty(), e.redo_label().map(str::to_owned)), (dirty, redo), "{lock}: nor marks the session or drops Redo");
        let both_ends = json!({"start": 2 * s + 100, "end": 4 * s - 100});
        assert_eq!(separate(&mut e, "edit.separate", &[t], both_ends), (0, Some(1)), "{lock}: both ends inside count once");
        assert_eq!(separate(&mut e, "edit.separate", &[t], json!({"at": 2 * s})), (0, Some(0)), "{lock}: on its edge");
        assert_eq!(separate(&mut e, "edit.separate", &[t], json!({"start": s, "end": 3 * s})), (1, Some(1)), "{lock}: mixed");
        // Grid lines every half second: A and C are cut, B counts once and stays whole.
        run(&mut e, "view.grid", json!({"value": {"samples": s / 2}, "follow_main": false}));
        let (cut, left) = separate(&mut e, "edit.separate_on_grid", &[t], json!({"start": 0, "end": 6 * s}));
        assert!(cut >= 2, "{lock}: the unlocked clips are cut");
        assert_eq!(left, Some(1), "{lock}: grid");
        assert!(e.session().track(t).unwrap().clips().iter().any(|c| (c.start, c.length) == (2 * s, 2 * s)), "{lock}: B whole");
        // A locked clip on each of two tracks: counted across tracks.
        let u = new_track(&mut e);
        let mut copy = e.session().find_clip(ids[1]).unwrap().1.clone();
        copy.id = e.session_mut().new_clip_id();
        e.session_mut().track_mut(u).and_then(|x| x.playlist_mut()).unwrap().clips = vec![copy];
        assert_eq!(separate(&mut e, "edit.separate", &[t, u], json!({"at": 3 * s})), (0, Some(2)), "{lock}: two tracks");
    }
    // Without a lock the clip is cut and none is left.
    let (mut e, t, _) = long("slip", &spans);
    assert_eq!(separate(&mut e, "edit.separate", &[t], json!({"at": 3 * s})), (1, Some(0)));
}

/// Separate On Grid checks for locked clips in one pass over each track, not once per grid line:
/// 100 tracks of 3,550 clips with a grid line on every clip edge, so nothing is cut, and one locked
/// clip moved half a clip later so that a line falls inside it. Checking every clip at every line
/// takes billions of steps here; one pass looks at each of the 355,000 clips once.
#[test]
fn separate_on_grid_checks_a_dense_session_in_one_pass() {
    let (tracks, per, len) = (100, 3_550, 480);
    let mut e = Engine::default();
    let ids: Vec<TrackId> = (0..tracks).map(|_| new_track(&mut e)).collect();
    let s = e.session_mut();
    s.sources.push(source(9, (per * len) as u64));
    for &t in &ids {
        let clips: Vec<Clip> = (0..per).map(|i| Clip::audio(s.new_clip_id(), "c", SourceId(9), i * len, i * len, len)).collect();
        s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips = clips;
    }
    let pl = e.session_mut().track_mut(ids[tracks / 2]).and_then(|t| t.playlist_mut()).unwrap();
    pl.clips[per as usize / 2].start += len / 2;
    pl.sort();
    let moved = pl.clips.iter().find(|c| c.start % len != 0).unwrap().id;
    run(&mut e, "clip.edit_lock", json!({"clips": [moved.0]}));
    run(&mut e, "view.grid", json!({"value": {"samples": len}, "follow_main": false}));
    let undo_len = e.undo_history().len();
    let p = json!({"tracks": ids.iter().map(|t| t.0).collect::<Vec<_>>(), "start": 0, "end": per * len});
    let visits = soundcraft_engine::edit::separate_preview_visits();
    let out = e.execute("edit.separate_on_grid", &p).unwrap();
    let visits = soundcraft_engine::edit::separate_preview_visits() - visits;
    assert_eq!((out["separated"].as_u64(), out["skipped_locked"].as_u64()), (Some(0), Some(1)), "the line inside the locked clip is seen");
    assert_eq!(e.undo_history().len(), undo_len, "nothing cut, no undo step");
    // Every clip is looked at, and the work grows with clips plus points, not clips times points.
    let (all, lines) = (tracks as u64 * per as u64, tracks as u64 * (per as u64 + 1));
    assert!((all..=all + lines).contains(&visits), "{visits} clip visits for {all} clips");
}

/// Event time edits move the entire timeline, including clips protected from ordinary edits.
#[test]
fn event_time_edits_split_and_move_locked_clips() {
    for lock in ["clip.edit_lock", "clip.time_lock"] {
        for (command, expected) in [
            ("event.insert_time", vec![(0, 12_000, 0), (36_000, 36_000, 12_000)]),
            ("event.cut_time", vec![(0, 12_000, 0), (12_000, 12_000, 36_000)]),
        ] {
            let (mut e, t, ids) = long("slip", &[(0, 48_000, 0)]);
            run(&mut e, lock, json!({"clips": [ids[0].0]}));
            run(&mut e, command, json!({"start": 12_000, "end": 36_000}));
            let actual: Vec<_> = e.session().track(t).unwrap().clips().iter().map(|c| (c.start, c.length, c.source_offset())).collect();
            assert_eq!(actual, expected, "{lock} {command}");
            assert!(e.session().track(t).unwrap().clips().iter().all(soundcraft_engine::edit::locked));
        }
    }
}

/// Insert Time and Cut Time move the clips on every playlist of a track, not only the one it shows.
#[test]
fn event_time_edits_change_every_playlist() {
    for command in ["event.insert_time", "event.cut_time"] {
        let (mut e, t, _) = long("slip", &[(0, 48_000, 0), (50_000, 1_000, 0)]);
        run(&mut e, "track.playlist_duplicate", json!({"track": t.0}));
        let shown = e.session().track(t).unwrap().active_playlist;
        run(&mut e, command, json!({"start": 12_000, "end": 36_000}));
        let track = e.session().track(t).unwrap();
        assert_eq!(track.active_playlist, shown);
        let spans: Vec<Vec<_>> = track.playlists.iter().map(|pl| pl.clips.iter().map(|c| (c.start, c.length)).collect()).collect();
        assert_eq!(spans[0].len(), 3, "{command}: split where the time goes in or out");
        assert_eq!(spans[0], spans[1], "{command}");
    }
}

/// The automation on either side of the time that goes in or out keeps its values, whatever it does in between.
#[test]
fn event_time_edits_keep_the_automation_around_them() {
    let curves: [(&str, &[(i64, f64)]); 5] = [
        ("volume", &[(0, 0.0), (60_000, -20.0)]),
        ("volume", &[(20_000, 0.0), (24_000, -20.0)]),
        ("volume", &[(1_000, -3.0), (11_999, -3.0), (12_000, -9.0), (36_000, -30.0), (40_000, 0.0)]),
        ("mute", &[(0, 0.0), (20_000, 1.0)]),
        ("volume", &[(5_000, -6.0)]),
    ];
    for (param, points) in curves {
        for (command, start, by) in [("event.insert_time", 12_000, 24_000), ("event.cut_time", 36_000, -24_000), ("event.cut_time", 24_000, -24_000)]
        {
            let (mut e, t, _) = long("slip", &[(0, 60_000, 0)]);
            for (at, value) in points {
                run(&mut e, "automation.set_point", json!({"track": t.0, "param": param, "at": at, "value": value}));
            }
            let lane = |e: &Engine| e.session().track(t).unwrap().automation.iter().find(|l| l.param.label() == param).unwrap().clone();
            let before = lane(&e);
            let range = if by > 0 { (start, start + by) } else { (start + by, start) };
            run(&mut e, command, json!({"start": range.0, "end": range.1}));
            let after = lane(&e);
            let level = |l: &soundcraft_model::AutomationLane, at: i64| l.value_at(at, 0.0);
            let what = format!("{param} {points:?} {command} {range:?}");
            for at in (0..range.0).step_by(500).chain([range.0 - 1]).filter(|at| (0..range.0).contains(at)) {
                assert!((level(&before, at) - level(&after, at)).abs() < 1e-3, "{what}: before it, at {at}");
            }
            for at in (start..70_000).step_by(500) {
                assert!((level(&before, at) - level(&after, at + by)).abs() < 1e-3, "{what}: after it, at {at}");
            }
            if points.len() == 1 {
                assert_eq!(after.points.len(), 1, "a level that never changes needs no more points");
            }
        }
    }
}

/// Clear and Cut in Shuffle close the gap, and what closes up keeps its automation, whether a range or a clip goes. A locked
/// clip stays where it is, and so does its automation; right after what goes, it keeps the gap open.
#[test]
fn deleting_in_shuffle_keeps_the_automation_of_what_closes_up() {
    let curves: [&[(i64, f64)]; 3] = [
        &[(0, 0.0), (100_000, -20.0)],
        &[(0, 0.0), (15_000, 0.0), (16_000, -20.0)],
        &[(0, 0.0), (15_000, -20.0), (30_000, -20.0), (45_000, 0.0), (55_000, -10.0)],
    ];
    for points in curves {
        // The clip to lock, if any: the last one, or the one right after what goes.
        for locked in [None, Some(3), Some(2)] {
            for (command, select) in
                [("edit.clear", "range"), ("edit.clear", "clip"), ("edit.cut", "range"), ("edit.cut", "clip"), ("edit.cut", "named")]
            {
                let (mut e, t, ids) = long("shuffle", &[(0, 10_000, 0), (10_000, 10_000, 0), (20_000, 20_000, 0), (50_000, 10_000, 0)]);
                if let Some(id) = locked.and_then(|i: usize| ids.get(i)) {
                    run(&mut e, "clip.edit_lock", json!({"clips": [id.0]}));
                }
                for (at, value) in points {
                    run(&mut e, "automation.set_point", json!({"track": t.0, "param": "volume", "at": at, "value": value}));
                }
                let before = e.session().track(t).unwrap().automation[0].clone();
                match select {
                    "range" => run(&mut e, command, json!({"tracks": [t.0], "start": 10_000, "end": 20_000})),
                    "named" => run(&mut e, command, json!({"clips": [ids[1].0]})),
                    _ => {
                        run(&mut e, "edit.select", json!({"clips": [ids[1].0]}));
                        run(&mut e, command, json!({}))
                    }
                };
                let (third, last) = match locked {
                    None => (10_000, 40_000),
                    Some(3) => (10_000, 50_000),
                    _ => (20_000, 50_000),
                };
                assert_eq!(clips(&e, t), [(0, 10_000), (third, 20_000), (last, 10_000)], "{command} {select}");
                let after = &e.session().track(t).unwrap().automation[0];
                let same = |old: i64, new: i64| {
                    let (old_level, level) = (before.value_at(old, 0.0), after.value_at(new, 0.0));
                    assert!(
                        (old_level - level).abs() < 1e-3,
                        "{points:?} locked {locked:?}, {command} {select}: {old} at {old_level}, now {new} at {level}"
                    );
                };
                for at in (0..10_000).step_by(500).chain([9_999]) {
                    same(at, at);
                }
                for at in (20_000..40_000).step_by(500).chain([39_999]) {
                    same(at, third + at - 20_000);
                }
                for at in (50_000..60_000).step_by(500) {
                    same(at, last + at - 50_000);
                }
                // Cut leaves a line between the edge values over a gap that stays open. Clear over a selection leaves the curve.
                if locked == Some(2) && command == "edit.cut" {
                    let (from, to) = (before.value_at(10_000, 0.0), before.value_at(20_000, 0.0));
                    for at in (10_000..20_000).step_by(500) {
                        let want = from + (to - from) * (at - 10_000) as f32 / 10_000.0;
                        let level = after.value_at(at, 0.0);
                        assert!((level - want).abs() < 1e-3, "{points:?}, {command} {select}: {at} at {level}, not {want}");
                    }
                }
            }
        }
    }
}

/// Cutting the end of the last clip in Shuffle leaves the level before the cut, and pasting it back leaves a fade-out as
/// it was up to its last point.
#[test]
fn cutting_the_end_in_shuffle_and_pasting_it_back_keeps_the_fade() {
    let (mut e, t, _) = long("shuffle", &[(0, 48_000, 0)]);
    for (at, value) in [(10_000, 0.0), (40_000, -60.0)] {
        run(&mut e, "automation.set_point", json!({"track": t.0, "param": "volume", "at": at, "value": value}));
    }
    let level = |e: &Engine, at: i64| e.session().track(t).unwrap().automation[0].value_at(at, 0.0);
    run(&mut e, "edit.cut", json!({"tracks": [t.0], "start": 30_000, "end": 48_000}));
    for at in (0..30_000).step_by(1_000) {
        assert!((level(&e, at) - (at - 10_000).max(0) as f32 * -0.002).abs() < 0.01, "after Cut, at {at}: {}", level(&e, at));
    }
    run(&mut e, "edit.paste", json!({"tracks": [t.0], "at": 30_000}));
    for at in (0..48_000).step_by(1_000) {
        assert!((level(&e, at) - ((at - 10_000).max(0) as f32 * -0.002).max(-60.0)).abs() < 0.01, "after Paste, at {at}: {}", level(&e, at));
    }
}

/// Clear and Cut over a range leave a time- or edit-locked clip inside it whole, in Slip and Shuffle, while the
/// unlocked clips in the range go. Pro Tools: an Edit-locked clip "cannot be moved, deleted, or edited". In
/// Shuffle the clip after the range stays put, since a locked clip and everything after it are not displaced.
/// Undo brings the removed clips back.
#[test]
fn range_clear_and_cut_leave_a_locked_clip_inside_the_range() {
    for lock in ["clip.edit_lock", "clip.time_lock"] {
        for cmd in ["edit.clear", "edit.cut"] {
            for mode in ["slip", "shuffle"] {
                let (mut e, t, ids) = long(mode, &[(2_000, 2_000, 0), (10_000, 10_000, 0), (25_000, 3_000, 0), (40_000, 5_000, 0)]);
                run(&mut e, lock, json!({"clips": [ids[1].0]}));
                let before = clips(&e, t);
                let out = e.execute(cmd, &json!({"tracks": [t.0], "start": 0, "end": 30_000})).unwrap();
                assert_eq!(clips(&e, t), [(10_000, 10_000), (40_000, 5_000)], "{lock} {cmd} {mode}");
                assert_eq!(start(&e, ids[1]), 10_000, "{lock} {cmd} {mode}: the locked clip keeps its id");
                if cmd == "edit.clear" {
                    assert_eq!(out["removed"], 2, "{lock} {mode}");
                }
                assert!(e.undo());
                assert_eq!(clips(&e, t), before, "{lock} {cmd} {mode}");
            }
        }
    }
}

/// A Shuffle clear next to a locked clip still closes up: only a locked clip covering part of the range holds
/// the clips after it.
#[test]
fn shuffle_clear_is_held_only_by_a_locked_clip_in_the_range() {
    let cases = [
        // Locked clip overlapping the range's start, kept whole by Separate: the clip after the range stays.
        ((0, 48_000), (12_000, 36_000), vec![(0, 48_000), (50_000, 2_000)]),
        // Locked clip ending where the range starts: the clip after the range closes the gap.
        ((0, 10_000), (10_000, 20_000), vec![(0, 10_000), (40_000, 2_000)]),
    ];
    for ((lock_start, lock_len), (from, to), want) in cases {
        let (mut e, t, ids) = long("shuffle", &[(lock_start, lock_len, 0), (50_000, 2_000, 0)]);
        run(&mut e, "clip.time_lock", json!({"clips": [ids[0].0]}));
        run(&mut e, "edit.clear", json!({"tracks": [t.0], "start": from, "end": to}));
        assert_eq!(clips(&e, t), want, "clear {from}..{to}");
    }
}

/// A 24 000-sample mono WAV of silence at 48 kHz.
fn wav_24k() -> Vec<u8> {
    craft_audio::encode(&craft_audio::AudioBuffer::new(48_000, 1, 24_000), &craft_audio::EncodeOptions::default()).unwrap()
}

/// Every path that places one clip (an import, Place Audio File, a paste) overlaps a locked clip it covers
/// completely and leaves it whole, while an unlocked clip there is still overwritten, as a recorded take does.
/// Undo takes the new clip away again. A take recorded over a locked clip never overlaps it: see
/// `recording_over_a_locked_clip_never_overlaps_it`.
#[test]
fn placing_over_a_locked_clip_overlaps_it() {
    let dir = std::env::temp_dir().join(format!("soundcraft-locked-place-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let take = dir.join("Take_01.wav");
    std::fs::write(&take, wav_24k()).unwrap();
    for lock in [None, Some("clip.edit_lock"), Some("clip.time_lock")] {
        for path in ["import", "record", "place_source", "paste"] {
            if path == "record" && lock.is_some() {
                continue;
            }
            let (mut e, t, ids) = long("slip", &[(16_000, 16_000, 0), (200_000, 24_000, 0)]);
            e.session_mut().sources.push(source(9, 24_000));
            if let Some(lock) = lock {
                run(&mut e, lock, json!({"clips": [ids[0].0]}));
            }
            let before = clips(&e, t);
            match path {
                "import" => {
                    soundcraft_engine::io::import_audio_bytes(&mut e, "new.wav", &wav_24k(), None, Some(t), 12_000).unwrap();
                }
                "record" => assert_eq!(soundcraft_engine::io::add_recording(&mut e, 12_000, vec![(t, take.clone())], None).len(), 1),
                "place_source" => run(&mut e, "clip.place_source", json!({"source": 9, "track": t.0, "at": 12_000})),
                _ => {
                    run(&mut e, "edit.copy", json!({"tracks": [t.0], "start": 200_000, "end": 224_000}));
                    run(&mut e, "edit.paste", json!({"tracks": [t.0], "at": 12_000}));
                }
            }
            let want =
                if lock.is_some() { vec![(12_000, 24_000), (16_000, 16_000), (200_000, 24_000)] } else { vec![(12_000, 24_000), (200_000, 24_000)] };
            assert_eq!(clips(&e, t), want, "{lock:?} {path}");
            if lock.is_some() {
                assert_eq!(start(&e, ids[0]), 16_000, "{lock:?} {path}: the locked clip keeps its id");
            }
            if path != "import" {
                assert!(e.undo());
                assert_eq!(clips(&e, t), before, "{lock:?} {path}");
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Whether no two clips on the track overlap.
fn no_overlap(e: &Engine, t: TrackId) -> bool {
    let c = e.session().track(t).unwrap().clips().to_vec();
    c.windows(2).all(|w| w[0].end() <= w[1].start)
}

/// The (start, length, time-locked, edit-locked) of each clip on the track.
fn locks(e: &Engine, t: TrackId) -> Vec<(i64, i64, bool, bool)> {
    e.session().track(t).unwrap().clips().iter().map(|c| (c.start, c.length, c.time_locked, c.edit_locked)).collect()
}

/// A take recorded over part of a locked clip never lies on top of it, where both would play. Time lock keeps
/// the clip's position, not its content: the take replaces what it covers and the clip is cut around it, each
/// piece keeping its lock and position. Edit lock keeps the content: by default the take is not placed (its file
/// stays in the Clip List) and no undo step is made, until `transport.place_held_takes`, or a pass recorded with
/// `over_edit_locked: "place"`, cuts the clip the same way, the pieces staying edit-locked.
#[test]
fn recording_over_a_locked_clip_never_overlaps_it() {
    let dir = std::env::temp_dir().join(format!("soundcraft-locked-record-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let take = dir.join("Take_01.wav");
    std::fs::write(&take, wav_24k()).unwrap();
    // (lock, the pass's `over_edit_locked`, whether Place Held Takes is chosen afterwards)
    let cases =
        [("clip.time_lock", None, false), ("clip.edit_lock", None, false), ("clip.edit_lock", None, true), ("clip.edit_lock", Some("place"), false)];
    for (lock, over, place_later) in cases {
        let (mut e, t, ids) = long("slip", &[(0, 48_000, 0), (200_000, 24_000, 0)]);
        run(&mut e, lock, json!({"clips": [ids[0].0]}));
        if let Some(over) = over {
            run(&mut e, "transport.record", json!({"over_edit_locked": over}));
        }
        let before = locks(&e, t);
        let steps = e.undo_history().len();
        let placed = soundcraft_engine::io::add_recording(&mut e, 12_000, vec![(t, take.clone())], None);
        let case = format!("{lock} {over:?} {place_later}");
        assert!(no_overlap(&e, t), "{case}: {:?}", locks(&e, t));
        if lock == "clip.edit_lock" && over.is_none() {
            // Held: the locked clip and the history are as they were, and the take's file is in the Clip List.
            assert!(placed.is_empty(), "{case}");
            assert_eq!(locks(&e, t), before, "{case}");
            assert_eq!(e.undo_history().len(), steps, "{case}: no undo step");
            assert!(e.session().sources.iter().any(|s| s.name == "Take_01"), "{case}: the take is in the Clip List");
            let held = e.execute("transport.held_takes", &json!({})).unwrap();
            assert_eq!(held["takes"].as_array().map(Vec::len), Some(1), "{case}: {held}");
            if !place_later {
                continue;
            }
            e.execute("transport.place_held_takes", &json!({})).unwrap();
            assert!(no_overlap(&e, t), "{case}: {:?}", locks(&e, t));
        } else {
            assert_eq!(placed.len(), 1, "{case}");
        }
        let after = locks(&e, t);
        let lock_flags = (lock == "clip.time_lock", lock == "clip.edit_lock");
        // The take sits where it was recorded, between two pieces of the locked clip that keep their place and lock.
        let at = after.iter().position(|c| c.0 == 12_000).expect("the take is placed at its start");
        assert!(at > 0 && after[at].1 == 24_000 && !after[at].2 && !after[at].3, "{case}: {after:?}");
        let (left, right) = (after[at - 1], after[at + 1]);
        assert_eq!((left.0, left.0 + left.1, right.0, right.0 + right.1), (0, 12_000, 36_000, 48_000), "{case}: {after:?}");
        assert!([left, right].iter().all(|c| (c.2, c.3) == lock_flags), "{case}: the pieces keep the lock: {after:?}");
        assert_eq!(e.undo_history().len(), steps + 1, "{case}: one undo step");
        assert!(e.undo());
        assert_eq!(locks(&e, t), before, "{case}");
        assert_eq!(start(&e, ids[0]), 0, "{case}: undo brings the locked clip back whole");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A WAV file of `frames` silent samples at 48 kHz.
fn wav_of(frames: usize) -> Vec<u8> {
    craft_audio::encode(&craft_audio::AudioBuffer::new(48_000, 1, frames), &craft_audio::EncodeOptions::default()).unwrap()
}

/// A held take of two files is placed whole or not at all: when one of its files has left the session
/// meanwhile, Place Held Takes leaves out the whole take and the edit-locked clip stays as it was.
#[test]
fn a_held_take_missing_one_of_its_files_is_left_out_whole() {
    let dir = std::env::temp_dir().join(format!("soundcraft-held-files-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (a, b) = (dir.join("Take_A.wav"), dir.join("Take_B.wav"));
    std::fs::write(&a, wav_24k()).unwrap();
    std::fs::write(&b, wav_24k()).unwrap();
    let (mut e, t, ids) = long("slip", &[(0, 96_000, 0)]);
    run(&mut e, "clip.edit_lock", json!({"clips": [ids[0].0]}));
    let before = locks(&e, t);
    assert!(soundcraft_engine::io::add_recording(&mut e, 12_000, vec![(t, a), (t, b)], None).is_empty());
    assert_eq!(e.locked_takes.held.len(), 2, "one take, a clip per file");
    e.session_mut().sources.retain(|s| s.name != "Take_B");
    let placed = e.execute("transport.place_held_takes", &json!({})).unwrap();
    assert_eq!((placed["placed"].as_u64(), placed["left_out"].as_u64()), (Some(0), Some(1)), "{placed}");
    assert_eq!(locks(&e, t), before, "no part of the take is placed");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A held take is placed only on the track it was recorded on. Undo can take that track away and roll the
/// track ids back, so a track made afterwards takes its id: the take is never placed there, and its file is not
/// kept in the Clip List for it.
#[test]
fn a_held_take_never_lands_on_a_new_track_that_took_its_tracks_id() {
    let dir = std::env::temp_dir().join(format!("soundcraft-held-new-track-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (base, take) = (dir.join("Base_01.wav"), dir.join("Take_01.wav"));
    std::fs::write(&base, wav_of(96_000)).unwrap();
    std::fs::write(&take, wav_24k()).unwrap();
    let mut e = Engine::default();
    let t = new_track(&mut e);
    assert_eq!(soundcraft_engine::io::add_recording(&mut e, 0, vec![(t, base)], None).len(), 1);
    let locked = e.session().track(t).unwrap().clips()[0].id;
    run(&mut e, "clip.edit_lock", json!({"clips": [locked.0]}));
    assert!(soundcraft_engine::io::add_recording(&mut e, 48_000, vec![(t, take)], None).is_empty());
    assert_eq!(e.locked_takes.held.len(), 1);
    while e.session().track(t).is_some() {
        assert!(e.undo());
    }
    assert!(e.locked_takes.held.is_empty(), "the take was let go when its track went");
    assert!(!e.session().sources.iter().any(|s| s.name == "Take_01"), "its file is not kept for it");
    assert_eq!(new_track(&mut e), t, "the new track took the old id, which is the hazard");
    assert!(e.execute("transport.place_held_takes", &json!({})).is_err(), "nothing to place");
    assert!(e.session().track(t).unwrap().clips().is_empty(), "nothing lands on the new track");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A take held over an edit-locked clip keeps its file in the Clip List while it is held: Undo of a step made
/// before the pass, Redo, and Undo further back (past the lock) all keep the file and the take placeable, and the
/// file's id is never given to another file imported afterwards. Place Held Takes then places it with its own audio.
#[test]
fn a_held_take_keeps_its_file_in_the_clip_list_through_undo_and_redo() {
    let dir = std::env::temp_dir().join(format!("soundcraft-held-undo-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let take = dir.join("Take_01.wav");
    std::fs::write(&take, wav_24k()).unwrap();
    let (mut e, t, ids) = long("slip", &[(0, 96_000, 0)]);
    run(&mut e, "clip.edit_lock", json!({"clips": [ids[0].0]}));
    // One more step before the pass, on another track.
    new_track(&mut e);
    assert!(soundcraft_engine::io::add_recording(&mut e, 12_000, vec![(t, take)], None).is_empty());
    let held = |e: &Engine| e.session().sources.iter().filter(|s| s.name == "Take_01").map(|s| s.id).collect::<Vec<_>>();
    let id = held(&e);
    assert_eq!(id.len(), 1, "the take's file is in the Clip List");
    for (step, undo) in [("undo the step before the pass", true), ("redo it", false), ("undo it again", true), ("undo the lock", true)] {
        assert!(if undo { e.undo() } else { e.redo() }, "{step}");
        assert_eq!(held(&e), id, "{step}: the file stays in the Clip List");
        assert!(e.session().pool.get(id[0]).is_some(), "{step}: with its audio");
        assert_eq!(e.locked_takes.held.len(), 1, "{step}: the take is still held");
    }
    assert!(e.session().next_id > id[0].0, "a later file never takes the held file's id");
    // A file imported now gets an id of its own, and the take is placed with its own audio.
    soundcraft_engine::io::import_audio_bytes(&mut e, "Other.wav", &wav_24k(), None, Some(t), 200_000).unwrap();
    let other = e.session().sources.iter().find(|s| s.name == "Other").map(|s| s.id).unwrap();
    assert_ne!(other, id[0], "the import never reuses the held file's id");
    let placed = e.execute("transport.place_held_takes", &json!({})).unwrap();
    assert_eq!((placed["placed"].as_u64(), placed["left_out"].as_u64()), (Some(1), Some(0)), "{placed}");
    assert!(no_overlap(&e, t), "{:?}", locks(&e, t));
    let at = e.session().track(t).unwrap().clips().iter().find(|c| c.start == 12_000).and_then(Clip::source);
    assert_eq!(at, Some(id[0]), "the take plays its own file");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A held take's file keeps its own entry when Redo brings back a step whose file had the same id. A pass whose
/// takes are all held makes no undo step, so the Redo list stays, and a step undone before the pass can hold a
/// file of the id the take's file got. Redo then brings that file back, and the take's file is kept beside it
/// under a new id: the take is placed with its own audio, and the other file is left as it was.
#[test]
fn a_held_take_keeps_its_own_file_when_redo_brings_back_another_of_its_id() {
    let dir = std::env::temp_dir().join(format!("soundcraft-held-redo-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (take, other) = (dir.join("Take_01.wav"), dir.join("Other_01.wav"));
    std::fs::write(&take, wav_24k()).unwrap();
    std::fs::write(&other, wav_24k()).unwrap();
    let (mut e, t, ids) = long("slip", &[(0, 96_000, 0)]);
    run(&mut e, "clip.edit_lock", json!({"clips": [ids[0].0]}));
    let t2 = new_track(&mut e);
    assert_eq!(soundcraft_engine::io::add_recording(&mut e, 0, vec![(t2, other)], None).len(), 1);
    let named = |e: &Engine, name: &str| e.session().sources.iter().filter(|s| s.name == name).map(|s| s.id).collect::<Vec<_>>();
    let other_id = named(&e, "Other_01");
    assert!(e.undo(), "undo the other file's pass");
    assert!(soundcraft_engine::io::add_recording(&mut e, 12_000, vec![(t, take)], None).is_empty(), "the take is held");
    assert_eq!(named(&e, "Take_01"), other_id, "the take's file got the id the undone file had");
    assert!(e.redo(), "the Redo list is still there");
    assert_eq!(named(&e, "Other_01"), other_id, "the other file is back as it was");
    let take_id = named(&e, "Take_01");
    assert_eq!(take_id.len(), 1, "the take's file stays in the Clip List");
    assert_ne!(take_id, other_id, "under an id of its own");
    assert!(e.session().pool.get(take_id[0]).is_some(), "with its audio");
    assert!(e.session().next_id > take_id[0].0.max(other_id[0].0));
    let placed = e.execute("transport.place_held_takes", &json!({})).unwrap();
    assert_eq!((placed["placed"].as_u64(), placed["left_out"].as_u64()), (Some(1), Some(0)), "{placed}");
    let at = e.session().track(t).unwrap().clips().iter().find(|c| c.start == 12_000).and_then(Clip::source);
    assert_eq!(at, Some(take_id[0]), "the take plays its own file");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Redo can bring back another recording under the held take's id and path: an undone take whose file left the
/// folder, so the next take was written under its name. The held take keeps its own audio: its file is put back
/// under a new id and Place Held Takes places the samples it recorded.
#[test]
fn a_held_take_keeps_its_own_audio_when_redo_brings_back_another_recording_at_its_path() {
    let dir = std::env::temp_dir().join(format!("soundcraft-held-same-path-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("Take_01.wav");
    let wav = |v: f32| {
        let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![v; 24_000]] };
        craft_audio::encode(&buf, &craft_audio::EncodeOptions::default()).unwrap()
    };
    std::fs::write(&path, wav(0.25)).unwrap();
    let (mut e, t, ids) = long("slip", &[(0, 96_000, 0)]);
    run(&mut e, "clip.edit_lock", json!({"clips": [ids[0].0]}));
    let t2 = new_track(&mut e);
    assert_eq!(soundcraft_engine::io::add_recording(&mut e, 0, vec![(t2, path.clone())], None).len(), 1, "the first take is placed");
    let first = e.session().sources.iter().find(|s| s.name == "Take_01").map(|s| s.id).unwrap();
    assert!(e.undo(), "undo the first take");
    // The first take's file leaves the folder, and the next take is written under its name.
    std::fs::write(&path, wav(0.5)).unwrap();
    assert!(soundcraft_engine::io::add_recording(&mut e, 12_000, vec![(t, path.clone())], None).is_empty(), "the take is held");
    let held = e.session().sources.iter().find(|s| s.name == "Take_01").map(|s| s.id).unwrap();
    assert_eq!(held, first, "the held take's file got the id the undone take had");
    assert!(e.redo(), "the Redo list is still there");
    let placed = e.execute("transport.place_held_takes", &json!({})).unwrap();
    assert_eq!((placed["placed"].as_u64(), placed["left_out"].as_u64()), (Some(1), Some(0)), "{placed}");
    let (src, samples) = placed_take(&e, t);
    assert_ne!(src, first, "the held take's file is under an id of its own");
    assert!(samples.iter().all(|v| (v - 0.5).abs() < 1e-3), "the take plays the samples it recorded");
    let first_clip = e.session().track(t2).unwrap().clips().iter().find_map(Clip::source);
    assert_eq!(first_clip, Some(first), "the first take is back as it was");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Undo of a pass that placed one take and held another takes the placed take away but keeps the held one with its
/// file: a file imported afterwards gets an id of its own, and Place Held Takes places the take's own audio, not the
/// imported file's.
#[test]
fn undo_of_a_pass_then_an_import_never_gives_the_held_take_the_imported_file() {
    let dir = std::env::temp_dir().join(format!("soundcraft-held-undo-pass-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (held, placed) = (dir.join("Held_01.wav"), dir.join("Placed_01.wav"));
    std::fs::write(&held, wav_24k()).unwrap();
    std::fs::write(&placed, wav_24k()).unwrap();
    let (mut e, t, ids) = long("slip", &[(0, 96_000, 0)]);
    run(&mut e, "clip.edit_lock", json!({"clips": [ids[0].0]}));
    let t2 = new_track(&mut e);
    assert_eq!(soundcraft_engine::io::add_recording(&mut e, 12_000, vec![(t, held), (t2, placed)], None).len(), 1, "one placed");
    assert_eq!(e.locked_takes.held.len(), 1, "one held");
    let named = |e: &Engine, name: &str| e.session().sources.iter().filter(|s| s.name == name).map(|s| s.id).collect::<Vec<_>>();
    let id = named(&e, "Held_01");
    assert!(e.undo(), "undo the pass");
    assert!(named(&e, "Placed_01").is_empty(), "the placed take went with the pass");
    assert_eq!(named(&e, "Held_01"), id, "the held take's file stays");
    soundcraft_engine::io::import_audio_bytes(&mut e, "Imported.wav", &wav_24k(), None, Some(t2), 200_000).unwrap();
    assert_ne!(named(&e, "Imported"), id, "the import gets an id of its own");
    let done = e.execute("transport.place_held_takes", &json!({})).unwrap();
    assert_eq!((done["placed"].as_u64(), done["left_out"].as_u64()), (Some(1), Some(0)), "{done}");
    let at = e.session().track(t).unwrap().clips().iter().find(|c| c.start == 12_000).and_then(Clip::source);
    assert_eq!(at, Some(id[0]), "the take plays its own file");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The pass's choice for a take over an edit-locked clip is made by the call that starts the pass: a
/// `transport.record` that punches out keeps the choice the pass started with.
#[test]
fn the_record_call_that_ends_a_pass_keeps_its_choice_over_edit_locked_clips() {
    use soundcraft_engine::io::OverEditLocked;
    for (start, end) in [("place", json!({})), ("keep", json!({"over_edit_locked": "place"})), ("ask", json!({"over_edit_locked": "keep"}))] {
        let mut e = Engine::default();
        run(&mut e, "transport.record", json!({"over_edit_locked": start}));
        // The host takes the request and starts the pass.
        e.transport_requests.clear();
        e.transport.recording = true;
        let r = e.execute("transport.record", &end).unwrap();
        assert_eq!(e.over_edit_locked, OverEditLocked::parse(start).unwrap(), "{start} then {end}");
        assert_eq!(r["over_edit_locked"], start, "{start} then {end}: returns the choice in effect");
    }
    let mut e = Engine::default();
    assert!(e.execute("transport.record", &json!({"over_edit_locked": "nope"})).is_err(), "a bad choice is still refused");
}

/// A MIDI take recorded over an edit-locked MIDI clip is never held and never asks: inside the clip it replaces the
/// clip's notes over the recorded range, and the clip keeps its place, its id and its lock. A note of the clip that
/// starts before the take and still sounds when it begins ends there. A part of the take outside the clip becomes a
/// clip of its own, as over unlocked material. One undo step, which brings the clip back as it was.
#[test]
fn a_midi_take_over_an_edit_locked_clip_replaces_its_notes_and_keeps_the_lock() {
    use soundcraft_engine::io::{MidiTakeEvent, add_midi_recording};
    use soundcraft_time::Range;
    let note = |at, len| {
        [
            MidiTakeEvent { at, device: 0, status: 0x90, data1: 60, data2: 100, echo: false },
            MidiTakeEvent { at: at + len, device: 0, status: 0x80, data1: 60, data2: 0, echo: false },
        ]
    };
    for over in [None, Some("place"), Some("ask")] {
        let mut e = Engine::default();
        let t = TrackId(e.execute("track.new", &json!({"name": "Keys", "kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap());
        run(&mut e, "mix.record_arm", json!({"tracks": [t.0], "value": true}));
        // Notes at 0.25 s, 1.25 s (long: still sounding at 1.5 s) and 1.75 s.
        let base = [note(12_000, 2_400), note(60_000, 24_000), note(84_000, 2_400)].concat();
        add_midi_recording(&mut e, Range::new(0, 96_000), &base, &[], false);
        let locked = e.session().track(t).unwrap().clips()[0].id;
        run(&mut e, "clip.edit_lock", json!({"clips": [locked.0]}));
        if let Some(over) = over {
            run(&mut e, "transport.record", json!({"over_edit_locked": over}));
        }
        let steps = e.undo_history().len();
        let before = e.session().track(t).unwrap().clips().to_vec();
        // A take from 1.5 s to 2.5 s with notes at 1.6 s (inside the clip) and 2.2 s (after it).
        let take = add_midi_recording(&mut e, Range::new(72_000, 120_000), &[note(76_800, 2_400), note(105_600, 2_400)].concat(), &[], false);
        let case = format!("{over:?}");
        assert!(e.locked_takes.held.is_empty(), "{case}: nothing is held");
        let s = e.session();
        let ticks = |at: i64| s.tempo.samples_to_ticks(at, s.sample_rate);
        let clips = s.track(t).unwrap().clips().to_vec();
        assert_eq!(clips.len(), 2, "{case}: {clips:?}");
        let (inside, after) = (&clips[0], &clips[1]);
        assert_eq!((inside.id, inside.start, inside.length, inside.edit_locked), (locked, 0, 96_000, true), "{case}: the clip keeps place and lock");
        assert_eq!((after.start, after.length, after.edit_locked), (96_000, 24_000, false), "{case}: the part after the clip");
        let notes = |c: &Clip| match &c.content {
            soundcraft_model::ClipContent::Midi { sequence } => sequence.notes.iter().map(|n| (n.start, n.end())).collect::<Vec<_>>(),
            _ => Vec::new(),
        };
        let starts: Vec<i64> = notes(inside).iter().map(|n| n.0).collect();
        assert_eq!(starts, [ticks(12_000), ticks(60_000), ticks(76_800)], "{case}: the note at 1.75 s is replaced by the new one");
        assert_eq!(notes(inside)[1].1, ticks(72_000), "{case}: the note still sounding at 1.5 s ends there");
        assert_eq!(notes(after).iter().map(|n| n.0).collect::<Vec<_>>(), [ticks(105_600) - ticks(96_000)], "{case}");
        assert_eq!(take.clips.len(), 2, "{case}: the take went into two clips");
        assert_eq!(e.undo_history().len(), steps + 1, "{case}: one undo step");
        assert!(e.undo());
        assert_eq!(e.session().track(t).unwrap().clips(), before.as_slice(), "{case}: undo brings the clip back");
    }
}

/// A MIDI instrument track and its first clip, recorded over `range` with one short note at its start.
fn midi_clip(range: soundcraft_time::Range) -> (Engine, TrackId, ClipId) {
    use soundcraft_engine::io::{MidiTakeEvent, add_midi_recording};
    let mut e = Engine::default();
    let t = TrackId(e.execute("track.new", &json!({"name": "Keys", "kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap());
    run(&mut e, "mix.record_arm", json!({"tracks": [t.0], "value": true}));
    let note = [
        MidiTakeEvent { at: range.start, device: 0, status: 0x90, data1: 48, data2: 100, echo: false },
        MidiTakeEvent { at: range.start + 2_400, device: 0, status: 0x80, data1: 48, data2: 0, echo: false },
    ];
    add_midi_recording(&mut e, range, &note, &[], false);
    let id = e.session().track(t).unwrap().clips()[0].id;
    (e, t, id)
}

/// Each clip of `t`: (start, end, its notes of pitch 60 as (start, end) in session ticks).
fn midi_notes(e: &Engine, t: TrackId) -> Vec<(i64, i64, Vec<(i64, i64)>)> {
    let s = e.session();
    let at = |c: &Clip, tick: i64| s.tempo.samples_to_ticks(c.start, s.sample_rate) + tick;
    s.track(t)
        .unwrap()
        .clips()
        .iter()
        .map(|c| {
            let notes = match &c.content {
                soundcraft_model::ClipContent::Midi { sequence } => {
                    sequence.notes.iter().filter(|n| n.pitch == 60).map(|n| (at(c, n.start), at(c, n.end()))).collect()
                }
                _ => Vec::new(),
            };
            (c.start, c.end(), notes)
        })
        .collect()
}

/// A note of a MIDI take that sounds across the start or the end of the edit-locked clip it is recorded into
/// keeps sounding to its end: the piece of the take on the other side of that edge holds the rest of it.
#[test]
fn a_midi_note_held_across_an_edit_locked_clips_edge_keeps_sounding() {
    use soundcraft_engine::io::{MidiTakeEvent, add_midi_recording};
    use soundcraft_time::Range;
    let note = |at, end| {
        [
            MidiTakeEvent { at, device: 0, status: 0x90, data1: 60, data2: 100, echo: false },
            MidiTakeEvent { at: end, device: 0, status: 0x80, data1: 60, data2: 0, echo: false },
        ]
    };
    // (the take, its note, what the track holds after it): across the clip's end, then across its start.
    let cases = [
        (
            Range::new(72_000, 120_000),
            note(84_000, 108_000),
            vec![(48_000, 96_000, vec![(84_000, 96_000)]), (96_000, 120_000, vec![(96_000, 108_000)])],
        ),
        (Range::new(24_000, 72_000), note(36_000, 60_000), vec![(24_000, 48_000, vec![(36_000, 48_000)]), (48_000, 96_000, vec![(48_000, 60_000)])]),
    ];
    for (take, played, expected) in cases {
        let (mut e, t, id) = midi_clip(Range::new(48_000, 96_000));
        run(&mut e, "clip.edit_lock", json!({"clips": [id.0]}));
        add_midi_recording(&mut e, take, &played, &[], false);
        let ticks = |at: i64| e.session().tempo.samples_to_ticks(at, e.session().sample_rate);
        let expected: Vec<_> =
            expected.into_iter().map(|(a, b, n)| (a, b, n.into_iter().map(|(x, y)| (ticks(x), ticks(y))).collect::<Vec<_>>())).collect();
        assert_eq!(midi_notes(&e, t), expected, "{take:?}");
    }
}

/// A MIDI take recorded into an edit-locked MIDI clip replaces what every clip over the recorded range holds: a
/// clip laid over the locked one (an ordinary paste keeps a locked clip whole), time-locked or not, is cut around
/// the take and keeps its lock, so it never plays with the take.
#[test]
fn a_midi_take_into_an_edit_locked_clip_also_clears_a_clip_laid_over_it() {
    use soundcraft_engine::io::{MidiTakeEvent, add_midi_recording};
    use soundcraft_time::Range;
    for lock in [None, Some("clip.time_lock")] {
        let (mut e, t, host) = midi_clip(Range::new(0, 96_000));
        // Another clip with a note of pitch 60 every quarter second, over 0.5–1.5 s of the first one.
        let notes: Vec<MidiTakeEvent> = (0..4)
            .flat_map(|k| {
                let at = 24_000 + 12_000 * k;
                [
                    MidiTakeEvent { at, device: 0, status: 0x90, data1: 60, data2: 100, echo: false },
                    MidiTakeEvent { at: at + 2_400, device: 0, status: 0x80, data1: 60, data2: 0, echo: false },
                ]
            })
            .collect();
        run(&mut e, "clip.edit_lock", json!({"clips": [host.0]}));
        let t2 = TrackId(e.execute("track.new", &json!({"name": "Other", "kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap());
        run(&mut e, "mix.record_arm", json!({"tracks": [t.0], "value": false}));
        run(&mut e, "mix.record_arm", json!({"tracks": [t2.0], "value": true}));
        add_midi_recording(&mut e, Range::new(24_000, 72_000), &notes, &[], false);
        let mut over = e.session().track(t2).unwrap().clips()[0].clone();
        over.id = e.session_mut().new_clip_id();
        e.session_mut().track_mut(t).unwrap().playlist_mut().unwrap().clips.push(over.clone());
        e.session_mut().track_mut(t).unwrap().playlist_mut().unwrap().sort();
        if let Some(lock) = lock {
            run(&mut e, lock, json!({"clips": [over.id.0]}));
        }
        run(&mut e, "mix.record_arm", json!({"tracks": [t2.0], "value": false}));
        run(&mut e, "mix.record_arm", json!({"tracks": [t.0], "value": true}));
        // A take from 0.75 to 1.25 s with a note of pitch 61.
        let take = [
            MidiTakeEvent { at: 40_000, device: 0, status: 0x90, data1: 61, data2: 100, echo: false },
            MidiTakeEvent { at: 42_400, device: 0, status: 0x80, data1: 61, data2: 0, echo: false },
        ];
        add_midi_recording(&mut e, Range::new(36_000, 60_000), &take, &[], false);
        let case = format!("{lock:?}");
        let laid: Vec<_> = midi_notes(&e, t).into_iter().filter(|c| c.0 != 0 || c.1 != 96_000).collect();
        let ticks = |at: i64| e.session().tempo.samples_to_ticks(at, e.session().sample_rate);
        let starts: Vec<i64> = laid.iter().flat_map(|c| c.2.iter().map(|n| n.0)).collect();
        assert_eq!(starts, [ticks(24_000), ticks(60_000)], "{case}: the laid-over clip lost its notes in the take: {laid:?}");
        assert_eq!(laid.iter().map(|c| (c.0, c.1)).collect::<Vec<_>>(), [(24_000, 36_000), (60_000, 72_000)], "{case}: cut around the take");
        let clips = e.session().track(t).unwrap().clips().to_vec();
        let host_clip = clips.iter().find(|c| c.id == host).unwrap();
        assert!(host_clip.edit_locked && (host_clip.start, host_clip.end()) == (0, 96_000), "{case}: the locked clip keeps place and lock");
        assert!(clips.iter().filter(|c| c.id != host).all(|c| c.time_locked == lock.is_some()), "{case}: the pieces keep their lock");
    }
}

/// A MIDI clip that is both edit- and time-locked counts as edit-locked: a MIDI take is recorded into it, the clip
/// is not cut, and it keeps both locks.
#[test]
fn a_midi_take_is_recorded_into_a_clip_with_both_locks() {
    use soundcraft_engine::io::{MidiTakeEvent, add_midi_recording};
    use soundcraft_time::Range;
    let (mut e, t, id) = midi_clip(Range::new(0, 96_000));
    run(&mut e, "clip.edit_lock", json!({"clips": [id.0]}));
    run(&mut e, "clip.time_lock", json!({"clips": [id.0]}));
    let take = [
        MidiTakeEvent { at: 40_000, device: 0, status: 0x90, data1: 60, data2: 100, echo: false },
        MidiTakeEvent { at: 42_400, device: 0, status: 0x80, data1: 60, data2: 0, echo: false },
    ];
    add_midi_recording(&mut e, Range::new(36_000, 60_000), &take, &[], false);
    let clips = e.session().track(t).unwrap().clips().to_vec();
    assert_eq!(clips.len(), 1, "recorded into the clip, not cut: {clips:?}");
    assert_eq!((clips[0].id, clips[0].start, clips[0].end(), clips[0].edit_locked, clips[0].time_locked), (id, 0, 96_000, true, true));
    let ticks = |at: i64| e.session().tempo.samples_to_ticks(at, e.session().sample_rate);
    assert_eq!(midi_notes(&e, t)[0].2, [(ticks(40_000), ticks(42_400))]);
    assert!(e.locked_takes.held.is_empty());
}

/// The last take of a loop recording, held over an edit-locked clip, goes back to the playlist it was recorded
/// on: the earlier take got a new playlist of its own, and placing the held take leaves that one as it is.
#[test]
fn a_held_loop_pass_is_placed_on_the_playlist_it_was_recorded_on() {
    let dir = std::env::temp_dir().join(format!("soundcraft-held-playlist-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let take = dir.join("Take_01.wav");
    std::fs::write(&take, wav_of(48_000)).unwrap();
    let (mut e, t, ids) = long("slip", &[(0, 96_000, 0)]);
    run(&mut e, "clip.edit_lock", json!({"clips": [ids[0].0]}));
    let plan = soundcraft_engine::io::Recording {
        start: 12_000,
        pass: Some(24_000),
        punch: None,
        placement_offset: 0,
        record_offset: 0,
        rate: 48_000,
        takes: Vec::new(),
        new_playlists: true,
        placed: Vec::new(),
    };
    let placed = soundcraft_engine::io::place_recording(&mut e, &plan, vec![(t, take)]);
    assert_eq!(placed.clips.len(), 1, "the first take, on its new playlist");
    assert_eq!(e.locked_takes.held.len(), 1, "the last take is held");
    let track = |e: &Engine| e.session().track(t).unwrap().clone();
    assert_eq!((track(&e).active_playlist, track(&e).playlists.len()), (0, 2));
    let first: Vec<_> = track(&e).playlists[1].clips.iter().map(|c| (c.id, c.start, c.length)).collect();
    e.execute("transport.place_held_takes", &json!({})).unwrap();
    let after = track(&e);
    assert_eq!(after.active_playlist, 0, "the playlist shown stays");
    assert_eq!(after.playlists[1].clips.iter().map(|c| (c.id, c.start, c.length)).collect::<Vec<_>>(), first, "the first take stays");
    let last: Vec<_> = after.playlists[0].clips.iter().map(|c| (c.start, c.length, c.edit_locked)).collect();
    assert_eq!(last, [(0, 12_000, true), (12_000, 24_000, false), (36_000, 60_000, true)], "the last take cuts the locked clip");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A held take goes back to the playlist it was recorded on even when Delete Unused Playlists has moved that
/// playlist to another place among the track's playlists; when it deleted that playlist, the take is left out
/// and nothing lands on the playlist kept.
#[test]
fn a_held_take_follows_its_playlist_when_unused_playlists_are_deleted() {
    let dir = std::env::temp_dir().join(format!("soundcraft-held-compacted-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let take = dir.join("Take_01.wav");
    std::fs::write(&take, wav_24k()).unwrap();
    for keep_recorded in [true, false] {
        let (mut e, t, ids) = long("slip", &[(0, 96_000, 0)]);
        run(&mut e, "clip.edit_lock", json!({"clips": [ids[0].0]}));
        // A second playlist, a copy of the first with its edit-locked clip, shown when the take is recorded.
        run(&mut e, "track.playlist_duplicate", json!({"track": t.0}));
        assert!(soundcraft_engine::io::add_recording(&mut e, 12_000, vec![(t, take.clone())], None).is_empty());
        assert_eq!(e.locked_takes.held[0].playlist, Some(1));
        if !keep_recorded {
            run(&mut e, "track.playlist_select", json!({"track": t.0, "index": 0}));
        }
        run(&mut e, "track.playlist_delete_unused", json!({"track": t.0}));
        let before = locks(&e, t);
        let placed = e.execute("transport.place_held_takes", &json!({})).unwrap();
        let tr = e.session().track(t).unwrap();
        assert_eq!(tr.playlists.len(), 1, "{keep_recorded}");
        if keep_recorded {
            assert_eq!((placed["placed"].as_u64(), placed["left_out"].as_u64()), (Some(1), Some(0)), "{placed}");
            let got: Vec<_> = tr.playlists[0].clips.iter().map(|c| (c.start, c.length, c.edit_locked)).collect();
            assert_eq!(got, [(0, 12_000, true), (12_000, 24_000, false), (36_000, 60_000, true)], "placed on its own playlist, now first");
        } else {
            assert_eq!((placed["placed"].as_u64(), placed["left_out"].as_u64()), (Some(0), Some(1)), "{placed}");
            assert_eq!(locks(&e, t), before, "its playlist is gone: nothing lands on the one kept");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Playlists can share a name (Duplicate Playlist takes any name), so a held take finds its playlist by where it
/// is, followed through Delete Unused Playlists and its Undo and Redo, never by its name: shown on another
/// playlist of the same name, the take still goes to its own; when Delete Unused Playlists moved its playlist,
/// it goes there; when it deleted it, the take is left out and nothing lands on the same-named playlist kept, until
/// Undo brings its playlist back: the take goes there again, and Redo leaves it out again.
#[test]
fn a_held_take_finds_its_playlist_among_playlists_of_one_name() {
    let dir = std::env::temp_dir().join(format!("soundcraft-held-same-name-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let take = dir.join("Take_01.wav");
    std::fs::write(&take, wav_24k()).unwrap();
    let cut = [(0, 12_000, true), (12_000, 24_000, false), (36_000, 60_000, true)];
    let whole = [(0, 96_000, false, true)];
    for case in ["shown elsewhere", "moved", "deleted", "moved, undone", "moved, undone, redone", "deleted, undone", "deleted, undone, redone"] {
        let (mut e, t, ids) = long("slip", &[(0, 96_000, 0)]);
        run(&mut e, "clip.edit_lock", json!({"clips": [ids[0].0]}));
        let name = e.session().track(t).unwrap().playlists[0].name.clone();
        // A second playlist of the same name, a copy of the first with its edit-locked clip, shown when the take
        // is recorded.
        run(&mut e, "track.playlist_duplicate", json!({"track": t.0, "name": name}));
        assert!(soundcraft_engine::io::add_recording(&mut e, 12_000, vec![(t, take.clone())], None).is_empty());
        let deleted = case.starts_with("deleted");
        if case == "shown elsewhere" || deleted {
            run(&mut e, "track.playlist_select", json!({"track": t.0, "index": 0}));
        }
        if case != "shown elsewhere" {
            run(&mut e, "track.playlist_delete_unused", json!({"track": t.0}));
        }
        if case.contains("undone") {
            assert!(e.undo(), "{case}");
            assert_eq!(e.session().track(t).unwrap().playlists.len(), 2, "{case}");
        }
        if case.contains("redone") {
            assert!(e.redo(), "{case}");
        }
        let placed = e.execute("transport.place_held_takes", &json!({})).unwrap();
        let tr = e.session().track(t).unwrap();
        let on = |i: usize| -> Vec<(i64, i64, bool)> { tr.playlists[i].clips.iter().map(|c| (c.start, c.length, c.edit_locked)).collect() };
        let untouched = |i: usize| -> Vec<(i64, i64, bool, bool)> {
            tr.playlists[i].clips.iter().map(|c| (c.start, c.length, c.time_locked, c.edit_locked)).collect()
        };
        let counts = (placed["placed"].as_u64(), placed["left_out"].as_u64());
        match case {
            "shown elsewhere" | "moved, undone" | "deleted, undone" => {
                assert_eq!(counts, (Some(1), Some(0)), "{case}: {placed}");
                assert_eq!(on(1), cut, "{case}: placed on its own playlist");
                assert_eq!(untouched(0), whole, "{case}: the other playlist of that name stays");
            }
            "moved" | "moved, undone, redone" => {
                assert_eq!(counts, (Some(1), Some(0)), "{case}: {placed}");
                assert_eq!(tr.playlists.len(), 1, "{case}");
                assert_eq!(on(0), cut, "{case}: placed on its own playlist, now first");
            }
            _ => {
                assert_eq!(counts, (Some(0), Some(1)), "{case}: {placed}");
                for i in 0..tr.playlists.len() {
                    assert_eq!(untouched(i), whole, "{case}: its playlist was deleted: nothing lands on playlist {i}");
                }
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Consolidate and Prepare DPE Tracks render a locked clip's material into the new clip, so they are refused
/// with nothing changed rather than keep the clip whole under its own render.
#[test]
fn consolidating_over_a_locked_clip_is_refused() {
    for lock in [None, Some("clip.edit_lock"), Some("clip.time_lock")] {
        for (cmd, p) in [("edit.consolidate", json!({"start": 6_000, "end": 30_000})), ("options.prepare_dpe_tracks", json!({}))] {
            let (mut e, t, ids) = long("slip", &[(0, 4_000, 0), (10_000, 10_000, 0)]);
            let mut p = p.clone();
            p["tracks"] = json!([t.0]);
            let Some(lock) = lock else {
                run(&mut e, cmd, p);
                assert!(e.session().find_clip(ids[1]).is_none(), "unlocked control {cmd}");
                continue;
            };
            run(&mut e, lock, json!({"clips": [ids[1].0]}));
            let before = (clips(&e, t), e.undo_history());
            let err = e.execute(cmd, &p).unwrap_err().to_string();
            assert!(err.contains("locked clip"), "{lock} {cmd}: {err}");
            assert_eq!((clips(&e, t), e.undo_history()), before, "{lock} {cmd}");
        }
    }
}

/// Event > Cut Time removes the whole span, locked clips included, as it moves the whole timeline.
#[test]
fn cut_time_removes_a_locked_clip_inside_the_range() {
    for lock in ["clip.edit_lock", "clip.time_lock"] {
        let (mut e, t, ids) = long("slip", &[(12_000, 12_000, 0), (40_000, 5_000, 0)]);
        run(&mut e, lock, json!({"clips": [ids[0].0]}));
        run(&mut e, "event.cut_time", json!({"start": 6_000, "end": 30_000}));
        assert_eq!(clips(&e, t), [(16_000, 5_000)], "{lock}");
    }
}

#[test]
fn cut_prunes_removed_clip_ids_but_keeps_the_selected_left_fragment() {
    for (mode, next_start) in [("slip", 3000), ("shuffle", 1500)] {
        let (mut e, track, ids) = long(mode, &[(0, 1000, 0), (1500, 100, 2000), (3000, 1000, 0)]);
        run(&mut e, "edit.select", json!({"clips": [ids[0].0, ids[1].0]}));
        let before = e.session().edit.selection;
        let undo_depth = e.undo_history().len();

        let result = e.execute("edit.cut", &json!({"start": 500, "end": 2000})).unwrap();
        assert_eq!(result, json!({"clips": 2, "length": 1500}), "{mode}");
        assert!(e.session().find_clip(ids[1]).is_none(), "{mode}");
        assert_eq!(e.session().find_clip(ids[0]).unwrap().1.length, 500);
        let inspected = e.execute("session.inspect", &json!({})).unwrap();
        assert_eq!(inspected["selection"], json!({"start": 500, "end": 500, "tracks": [track], "clips": [ids[0]]}), "{mode}");
        assert_eq!(clips(&e, track), [(0, 500), (next_start, 1000)]);
        assert_eq!(start(&e, ids[2]), next_start);
        assert_eq!((e.clipboard.length, e.clipboard.cut_from), (1500, Some(500)));
        let copied: Vec<_> = e.clipboard.tracks[0].iter().map(|c| (c.start, c.length, c.source_offset())).collect();
        assert_eq!(copied, [(0, 500, 500), (1000, 100, 2000)]);
        assert_eq!(e.undo_history().len(), undo_depth + 1);

        assert!(e.undo());
        assert_eq!(e.session().edit.selection, before);
        assert_eq!(e.session().edit.selected_clips, [ids[0], ids[1]]);
        assert_eq!(clips(&e, track), [(0, 1000), (1500, 100), (3000, 1000)]);
        assert!(e.redo());
        assert_eq!(e.session().edit.selection, soundcraft_time::Range::point(500));
        assert_eq!(e.session().edit.selected_clips, [ids[0]]);
        assert_eq!(e.session().edit.selected_tracks, [track]);
        assert_eq!(clips(&e, track), [(0, 500), (next_start, 1000)]);
    }
}

#[test]
fn shuffle_cut_lets_mute_find_the_next_clip_at_the_cursor() {
    let (mut e, track, ids) = long("shuffle", &[(0, 1000, 0), (1000, 1000, 1000)]);
    run(&mut e, "edit.select", json!({"clips": [ids[0].0]}));
    run(&mut e, "edit.cut", json!({}));
    assert_eq!(e.session().edit.selection, soundcraft_time::Range::point(0));
    assert_eq!(e.session().edit.selected_tracks, [track]);
    assert_eq!(start(&e, ids[1]), 0);

    run(&mut e, "edit.mute_clips", json!({}));
    assert!(e.session().find_clip(ids[1]).unwrap().1.muted);
}

/// Cut is a move: it puts on the clipboard only what it removes. A time- or edit-locked clip it leaves in place,
/// inside the range or across its end, stays off the clipboard, so a later paste doesn't duplicate it. Copy still
/// copies locked clips, and the copies stay locked (Pro Tools: copied Edit-locked clips paste "also Edit-locked").
#[test]
fn cut_leaves_a_locked_clip_off_the_clipboard() {
    for lock in [None, Some("clip.edit_lock"), Some("clip.time_lock")] {
        for cmd in ["edit.cut", "edit.copy"] {
            for mode in ["slip", "shuffle"] {
                let (mut e, t, ids) = long(mode, &[(10_000, 10_000, 0), (25_000, 3_000, 0), (29_000, 5_000, 0)]);
                if let Some(lock) = lock {
                    run(&mut e, lock, json!({"clips": [ids[0].0, ids[2].0]}));
                }
                let out = e.execute(cmd, &json!({"tracks": [t.0], "start": 0, "end": 30_000})).unwrap();
                let left = clips(&e, t);
                run(&mut e, "edit.paste", json!({"tracks": [t.0], "at": 200_000}));
                let pasted: Vec<_> = e.session().track(t).unwrap().clips().iter().filter(|c| c.start >= 200_000).cloned().collect();
                let got: Vec<_> = pasted.iter().map(|c| (c.start, c.length)).collect();
                let want = match (lock, cmd) {
                    (Some(_), "edit.cut") => vec![(225_000, 3_000)],
                    _ => vec![(210_000, 10_000), (225_000, 3_000), (229_000, 1_000)],
                };
                let ctx = format!("{lock:?} {cmd} {mode}");
                assert_eq!(got, want, "{ctx}");
                assert_eq!(out["clips"], want.len(), "{ctx}");
                if lock.is_some() {
                    let kept = if cmd == "edit.cut" {
                        vec![(10_000, 10_000), (29_000, 5_000)]
                    } else {
                        vec![(10_000, 10_000), (25_000, 3_000), (29_000, 5_000)]
                    };
                    assert_eq!(left, kept, "{ctx}: locked clips stay in place");
                    let locks: Vec<_> = pasted.iter().map(soundcraft_engine::edit::locked).collect();
                    assert_eq!(locks, want.iter().map(|&(s, _)| s != 225_000).collect::<Vec<_>>(), "{ctx}: copies stay locked");
                }
            }
        }
    }
}

/// A playlist's clips as (start, length), sorted by start.
fn playlist(e: &Engine, t: TrackId, idx: usize) -> Vec<(i64, i64)> {
    let mut v: Vec<_> = e.session().track(t).unwrap().playlists[idx].clips.iter().map(|c| (c.start, c.length)).collect();
    v.sort_unstable();
    v
}

/// Pro Tools' Move Selection To commands cut and paste the selection to another playlist. A time- or edit-locked
/// clip that the move leaves in the main playlist, inside the range or across its end, isn't copied to the
/// destination as well; unlocked clips move as before.
#[test]
fn moving_a_selection_to_a_playlist_leaves_a_locked_clip_only_in_the_main_playlist() {
    for lock in [None, Some("clip.edit_lock"), Some("clip.time_lock")] {
        for cmd in ["edit.move_to_new_playlist", "edit.move_to_target_playlist", "edit.move_to_duplicate_playlist"] {
            let (mut e, t, ids) = long("slip", &[(10_000, 10_000, 0), (25_000, 3_000, 0), (29_000, 5_000, 0)]);
            if let Some(lock) = lock {
                run(&mut e, lock, json!({"clips": [ids[0].0, ids[2].0]}));
            }
            if cmd == "edit.move_to_target_playlist" {
                run(&mut e, "track.playlist_new", json!({"tracks": [t.0]}));
                run(&mut e, "track.designate_target_playlist", json!({"tracks": [t.0], "index": 1}));
                run(&mut e, "track.playlist_select", json!({"tracks": [t.0], "index": 0}));
            }
            run(&mut e, cmd, json!({"tracks": [t.0], "start": 0, "end": 30_000}));
            let ctx = format!("{lock:?} {cmd}");
            let (main, moved) = if lock.is_some() {
                (vec![(10_000, 10_000), (29_000, 5_000)], vec![(25_000, 3_000)])
            } else {
                (vec![(30_000, 4_000)], vec![(10_000, 10_000), (25_000, 3_000), (29_000, 1_000)])
            };
            assert_eq!(playlist(&e, t, 0), main, "{ctx}: main playlist");
            let dest = if cmd == "edit.move_to_duplicate_playlist" {
                // The duplicate is a copy of the whole main playlist, locked clips included, with no cut at the selection's end.
                vec![(10_000, 10_000), (25_000, 3_000), (29_000, 5_000)]
            } else {
                moved
            };
            assert_eq!(playlist(&e, t, 1), dest, "{ctx}: destination playlist");
        }
    }
}

/// Shuffle holds clips per track, after a locked clip (Pro Tools: a locked clip "and all clips occurring after
/// the locked clip, are not displaced"). A Shuffle clear over two tracks closes the gap on the track without a
/// locked clip and holds it on the track whose locked clip the range covers part of.
#[test]
fn shuffle_clear_holds_only_the_track_with_a_locked_clip_in_the_range() {
    let (mut e, a, ids) = long("shuffle", &[(0, 20_000, 0), (50_000, 2_000, 0)]);
    let b = new_track(&mut e);
    let s = e.session_mut();
    let b_ids = [s.new_clip_id(), s.new_clip_id()];
    s.track_mut(b).and_then(|t| t.playlist_mut()).unwrap().clips =
        vec![Clip::audio(b_ids[0], "c", SourceId(8), 0, 0, 20_000), Clip::audio(b_ids[1], "c", SourceId(8), 0, 50_000, 2_000)];
    run(&mut e, "clip.time_lock", json!({"clips": [ids[0].0]}));
    run(&mut e, "edit.clear", json!({"tracks": [a.0, b.0], "start": 10_000, "end": 30_000}));
    assert_eq!(clips(&e, a), [(0, 20_000), (50_000, 2_000)]);
    assert_eq!(clips(&e, b), [(0, 10_000), (30_000, 2_000)]);
}

/// A session folder with a held take: an edit-locked clip on track `t`, one step on another track,
/// then a pass whose take was recorded into `<dir>/Audio Files/Take_01.wav` and held over the clip.
fn held_take_in_folder(name: &str) -> (Engine, TrackId, std::path::PathBuf, SourceId) {
    let dir = std::env::temp_dir().join(format!("soundcraft-held-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("Audio Files")).unwrap();
    let take = dir.join("Audio Files").join("Take_01.wav");
    std::fs::write(&take, wav_24k()).unwrap();
    let (mut e, t, ids) = long("slip", &[(0, 96_000, 0)]);
    soundcraft_engine::io::save_session(&mut e, dir.join("s.scraft").to_str().unwrap()).unwrap();
    run(&mut e, "clip.edit_lock", json!({"clips": [ids[0].0]}));
    new_track(&mut e);
    assert!(soundcraft_engine::io::add_recording(&mut e, 12_000, vec![(t, take)], None).is_empty(), "the take is held");
    let id = e.session().sources.iter().find(|s| s.name == "Take_01").map(|s| s.id).unwrap();
    (e, t, dir, id)
}

/// The source the clip placed at 12 000 on `t` plays, and the samples of that source's audio.
fn placed_take(e: &Engine, t: TrackId) -> (SourceId, Vec<f32>) {
    let id = e.session().track(t).unwrap().clips().iter().find(|c| c.start == 12_000).and_then(Clip::source).expect("the take is placed");
    let audio = e.session().pool.get(id).expect("with its audio");
    let buf = soundcraft_mix::whole(audio).unwrap();
    (id, buf.buffer.channels[0].clone())
}

/// Save rewrites a take's path to one inside the session folder (`Audio Files/…`). A held take still names
/// that same file: Place Held Takes places it with its own audio after a Save, and after Undo and Redo
/// made after the Save.
#[test]
fn a_held_take_is_placed_after_a_save() {
    for steps in [&[][..], &[true][..], &[true, false][..], &[true, true][..]] {
        let (mut e, t, dir, id) = held_take_in_folder(&format!("save-{}", steps.len()));
        let path = dir.join("s.scraft");
        soundcraft_engine::io::save_session(&mut e, path.to_str().unwrap()).unwrap();
        let saved = e.session().source(id).map(|s| s.path.clone());
        assert_eq!(saved.as_deref(), Some("Audio Files/Take_01.wav"), "Save keeps the file and names it inside the folder");
        for &undo in steps {
            assert!(if undo { e.undo() } else { e.redo() }, "{steps:?}");
            assert!(e.session().sources.iter().any(|s| s.name == "Take_01"), "{steps:?}: the file stays in the Clip List");
            assert_eq!(e.locked_takes.held.len(), 1, "{steps:?}: the take is still held");
        }
        let placed = e.execute("transport.place_held_takes", &json!({})).unwrap();
        assert_eq!((placed["placed"].as_u64(), placed["left_out"].as_u64()), (Some(1), Some(0)), "{steps:?}: {placed}");
        assert!(no_overlap(&e, t), "{steps:?}: {:?}", locks(&e, t));
        let (src, samples) = placed_take(&e, t);
        assert_eq!(e.session().source(src).map(|s| s.name.as_str()), Some("Take_01"), "{steps:?}: the take plays its own file");
        assert_eq!(samples.len(), 24_000, "{steps:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Save As to another folder copies the take's file there; the held take follows it and is placed from the
/// copy, with the same audio.
#[test]
fn a_held_take_is_placed_after_save_as_to_another_folder() {
    let (mut e, t, dir, id) = held_take_in_folder("save-as");
    let audio = soundcraft_mix::whole(e.session().pool.get(id).unwrap()).unwrap().buffer.channels[0].clone();
    let other = dir.with_file_name(format!("{}-copy", dir.file_name().unwrap().to_str().unwrap()));
    let _ = std::fs::remove_dir_all(&other);
    soundcraft_engine::io::save_session(&mut e, other.join("s.scraft").to_str().unwrap()).unwrap();
    let file = e.session().source(id).map(|s| other.join(&s.path)).unwrap();
    assert!(file.starts_with(other.join("Audio Files")) && file.is_file(), "Save As copies the take: {}", file.display());
    let placed = e.execute("transport.place_held_takes", &json!({})).unwrap();
    assert_eq!((placed["placed"].as_u64(), placed["left_out"].as_u64()), (Some(1), Some(0)), "{placed}");
    let (src, samples) = placed_take(&e, t);
    assert_eq!(src, id, "the take plays its own file");
    assert_eq!(samples, audio, "with the take's audio");
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&other);
}

/// Place Held Takes that places nothing (every take is left out) changes nothing and adds no undo step.
#[test]
fn placing_held_takes_that_places_nothing_adds_no_undo_step() {
    let (mut e, t, dir, _) = held_take_in_folder("nothing");
    e.session_mut().sources.retain(|s| s.name != "Take_01");
    let before = locks(&e, t);
    let steps = e.undo_history().len();
    let placed = e.execute("transport.place_held_takes", &json!({})).unwrap();
    assert_eq!((placed["placed"].as_u64(), placed["left_out"].as_u64()), (Some(0), Some(1)), "{placed}");
    assert_eq!(locks(&e, t), before);
    assert_eq!(e.undo_history().len(), steps, "no undo step: {:?}", e.undo_history());
    assert_eq!(e.locked_takes.held.len(), 1, "the take left out is still held");
    let _ = std::fs::remove_dir_all(&dir);
    // Its playlist deleted: a Place leaves the take out, and after Undo of the delete a Place puts it there.
    let (mut e, t, dir, _) = held_take_in_folder("nothing-deleted");
    run(&mut e, "track.playlist_new", json!({"track": t.0}));
    run(&mut e, "track.playlist_delete_unused", json!({"track": t.0}));
    let placed = e.execute("transport.place_held_takes", &json!({})).unwrap();
    assert_eq!((placed["placed"].as_u64(), placed["left_out"].as_u64()), (Some(0), Some(1)), "{placed}");
    assert!(e.undo(), "undo the delete");
    let placed = e.execute("transport.place_held_takes", &json!({})).unwrap();
    assert_eq!((placed["placed"].as_u64(), placed["left_out"].as_u64()), (Some(1), Some(0)), "{placed}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A held take stays placeable through the other ways a session is written and read: an autosave or a
/// Save Session Copy In leaves the open session's names as they were, and the first Save of a session made
/// after the pass still lets Undo back to steps from before any Save keep the take's file. Opening a session
/// replaces the one the take was held in, and the take is let go with it.
#[test]
fn a_held_take_stays_placeable_through_autosave_a_first_save_and_reopen() {
    let dir = std::env::temp_dir().join(format!("soundcraft-held-first-save-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("Audio Files")).unwrap();
    let take = dir.join("Audio Files").join("Take_01.wav");
    std::fs::write(&take, wav_24k()).unwrap();
    let (mut e, t, ids) = long("slip", &[(0, 96_000, 0)]);
    run(&mut e, "clip.edit_lock", json!({"clips": [ids[0].0]}));
    new_track(&mut e);
    assert!(soundcraft_engine::io::add_recording(&mut e, 12_000, vec![(t, take)], None).is_empty(), "the take is held");
    let id = e.session().sources.iter().find(|s| s.name == "Take_01").map(|s| s.id).unwrap();
    soundcraft_engine::io::save_copy(&e, dir.join("autosave").join("s.scraft").to_str().unwrap()).unwrap();
    soundcraft_engine::io::save_session_copy(&mut e, dir.join("copy").join("s.scraft").to_str().unwrap()).unwrap();
    let path = dir.join("s.scraft");
    soundcraft_engine::io::save_session(&mut e, path.to_str().unwrap()).unwrap();
    assert_eq!(e.session().source(id).map(|s| s.path.as_str()), Some("Audio Files/Take_01.wav"));
    for step in ["undo the step before the pass", "undo the lock"] {
        assert!(e.undo(), "{step}");
        assert!(e.session().source(id).is_some() && e.session().pool.get(id).is_some(), "{step}: the file stays, with its audio");
    }
    assert!(e.redo() && e.redo());
    let placed = e.execute("transport.place_held_takes", &json!({})).unwrap();
    assert_eq!((placed["placed"].as_u64(), placed["left_out"].as_u64()), (Some(1), Some(0)), "{placed}");
    assert_eq!(placed_take(&e, t).0, id, "the take plays its own file");
    // A pass held in another session, then a session opened from disk: nothing held is carried over.
    let (mut e2, _, dir2, _) = held_take_in_folder("reopen");
    soundcraft_engine::io::save_session(&mut e2, dir2.join("s.scraft").to_str().unwrap()).unwrap();
    soundcraft_engine::io::open_session(&mut e2, dir2.join("s.scraft")).unwrap();
    assert!(e2.locked_takes.held.is_empty(), "the reopened session holds no take");
    assert!(e2.execute("transport.place_held_takes", &json!({})).is_err(), "nothing to place");
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&dir2);
}

/// The ids of the Clip List entries named `name`.
fn entries(e: &Engine, name: &str) -> Vec<SourceId> {
    e.session().sources.iter().filter(|s| s.name == name).map(|s| s.id).collect()
}

/// A take held in an earlier pass keeps its file in the Clip List after the next pass, and so does one already
/// placed: neither pass made an undo step that knows the file, so Undo of an earlier edit would drop it. Once
/// Clip List › Clear has removed a file of a take no longer held, Redo of the Clear removes it again.
#[test]
fn a_take_held_before_keeps_its_file_in_the_clip_list_through_undo() {
    let dir = std::env::temp_dir().join(format!("soundcraft-held-earlier-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (first, second) = (dir.join("Take_01.wav"), dir.join("Take_02.wav"));
    std::fs::write(&first, wav_24k()).unwrap();
    std::fs::write(&second, wav_24k()).unwrap();
    for place_first in [false, true] {
        let (mut e, t, ids) = long("slip", &[(0, 96_000, 0)]);
        run(&mut e, "clip.edit_lock", json!({"clips": [ids[0].0]}));
        assert!(soundcraft_engine::io::add_recording(&mut e, 12_000, vec![(t, first.clone())], None).is_empty());
        if place_first {
            run(&mut e, "transport.place_held_takes", json!({}));
            assert!(e.undo(), "undo the Place");
        }
        // The next pass ends, as the window ends one.
        let s = e.session_arc();
        e.locked_takes.next_pass(&s);
        assert!(soundcraft_engine::io::add_recording(&mut e, 12_000, vec![(t, second.clone())], None).is_empty());
        assert!(e.undo(), "undo the lock");
        assert_eq!((entries(&e, "Take_01").len(), entries(&e, "Take_02").len()), (1, 1), "{place_first}");
        assert!(e.redo());
        let file = entries(&e, "Take_01")[0].0;
        run(&mut e, "clip.clear", json!({"sources": [file]}));
        assert!(e.undo() && e.redo());
        assert!(entries(&e, "Take_01").is_empty(), "{place_first}: the Clear is redone");
        // A held take's track deleted by a command: a later Undo, which does not take the track away itself,
        // does not let the take and its file go.
        run(&mut e, "track.delete", json!({"tracks": [t.0]}));
        new_track(&mut e);
        assert!(e.undo() && e.undo());
        assert_eq!(e.locked_takes.held.len(), 1, "{place_first}: the take on the track is still held");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Clip List › Clear of a take held by an earlier pass ends the care for its file, and Undo of the Clear
/// restores it: an Undo past the lock keeps the file, Redo of the Clear takes it out again, and so on round again.
#[test]
fn undo_of_a_clear_restores_the_care_for_an_earlier_takes_file() {
    let dir = std::env::temp_dir().join(format!("soundcraft-held-clear-undo-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (first, second) = (dir.join("Take_01.wav"), dir.join("Take_02.wav"));
    std::fs::write(&first, wav_24k()).unwrap();
    std::fs::write(&second, wav_24k()).unwrap();
    let (mut e, t, ids) = long("slip", &[(0, 96_000, 0)]);
    run(&mut e, "clip.edit_lock", json!({"clips": [ids[0].0]}));
    assert!(soundcraft_engine::io::add_recording(&mut e, 12_000, vec![(t, first)], None).is_empty());
    let s = e.session_arc();
    e.locked_takes.next_pass(&s);
    assert!(soundcraft_engine::io::add_recording(&mut e, 12_000, vec![(t, second)], None).is_empty());
    let file = entries(&e, "Take_01")[0].0;
    run(&mut e, "clip.clear", json!({"sources": [file]}));
    assert!(entries(&e, "Take_01").is_empty());
    for round in 0..2 {
        assert!(e.undo(), "undo the Clear");
        assert_eq!(entries(&e, "Take_01").len(), 1, "{round}: the Clear is undone");
        assert!(e.undo(), "undo the lock");
        assert_eq!((entries(&e, "Take_01").len(), entries(&e, "Take_02").len()), (1, 1), "{round}: both files stay past the lock");
        assert!(e.redo() && e.redo(), "redo the lock and the Clear");
        assert_eq!((entries(&e, "Take_01").len(), entries(&e, "Take_02").len()), (0, 1), "{round}: the Clear is redone");
    }
    // A new edit ends the Redo list: the file is still there after an Undo past the lock.
    assert!(e.undo(), "undo the Clear");
    run(&mut e, "clip.rename", json!({"clip": ids[0].0, "name": "Renamed"}));
    assert!(e.undo() && e.undo(), "undo the rename and the lock");
    assert_eq!(entries(&e, "Take_01").len(), 1, "the file stays once the Redo list is gone");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Undo takes away the playlist a take is held on (Duplicate, New Playlist), and Redo brings it back: the take
/// goes to it again. While it is away the take is left out, and it never goes to a playlist made instead of it.
#[test]
fn a_held_take_returns_to_its_playlist_when_redo_brings_it_back() {
    let dir = std::env::temp_dir().join(format!("soundcraft-held-redo-playlist-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let take = dir.join("Take_01.wav");
    std::fs::write(&take, wav_24k()).unwrap();
    for (add, redo) in [("track.playlist_duplicate", true), ("track.playlist_duplicate", false), ("track.playlist_new", true)] {
        let (mut e, t, ids) = long("slip", &[(0, 96_000, 0)]);
        run(&mut e, "clip.edit_lock", json!({"clips": [ids[0].0]}));
        run(&mut e, add, json!({"track": t.0}));
        // A new playlist is empty: put a locked clip on it for the take to be held over.
        if add == "track.playlist_new" {
            let clip = e.session().track(t).unwrap().playlists[0].clips[0].clone();
            e.session_mut().track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip { id: ClipId(9_000), ..clip });
        }
        assert!(soundcraft_engine::io::add_recording(&mut e, 12_000, vec![(t, take.clone())], None).is_empty(), "{add}");
        assert!(e.undo(), "{add}");
        let placed = e.execute("transport.place_held_takes", &json!({})).unwrap();
        assert_eq!((placed["placed"].as_u64(), placed["left_out"].as_u64()), (Some(0), Some(1)), "{add}: {placed}");
        if redo {
            assert!(e.redo(), "{add}");
        } else {
            run(&mut e, "track.playlist_duplicate", json!({"track": t.0}));
        }
        let placed = e.execute("transport.place_held_takes", &json!({})).unwrap();
        assert_eq!(placed["placed"].as_u64(), Some(u64::from(redo)), "{add} {redo}: {placed}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A take held in a session never saved, or one that plays from its file, gets no second Clip List entry when
/// Undo goes back to a step from before a Save that named its file anew.
#[test]
fn undo_after_a_save_keeps_one_clip_list_entry_for_a_held_take() {
    // Long enough to play from disk, and short.
    for (name, frames) in [("short", 24_000), ("streamed", 1 << 23)] {
        let dir = std::env::temp_dir().join(format!("soundcraft-held-one-entry-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let take = dir.join("Take_01.wav");
        std::fs::write(&take, wav_of(frames)).unwrap();
        let (mut e, t, ids) = long("slip", &[(0, 96_000, 0)]);
        run(&mut e, "clip.edit_lock", json!({"clips": [ids[0].0]}));
        assert!(soundcraft_engine::io::add_recording(&mut e, 12_000, vec![(t, take)], None).is_empty());
        new_track(&mut e);
        soundcraft_engine::io::save_session(&mut e, dir.join("song").join("s.scraft").to_str().unwrap()).unwrap();
        for undo in [true, false, true, true] {
            assert!(if undo { e.undo() } else { e.redo() }, "{name}");
            assert_eq!(entries(&e, "Take_01").len(), 1, "{name}: {:?}", e.session().sources);
        }
        let placed = e.execute("transport.place_held_takes", &json!({})).unwrap();
        assert_eq!((placed["placed"].as_u64(), placed["left_out"].as_u64()), (Some(1), Some(0)), "{name}: {placed}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// `transport.held_takes` names the edit-locked clips that placing would cut now, not those of the end of the pass.
#[test]
fn held_takes_names_the_clips_that_are_edit_locked_now() {
    let dir = std::env::temp_dir().join(format!("soundcraft-held-names-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let take = dir.join("Take_01.wav");
    std::fs::write(&take, wav_24k()).unwrap();
    let (mut e, t, ids) = long("slip", &[(0, 24_000, 0), (24_000, 24_000, 0)]);
    for (id, name) in ids.iter().zip(["Verse", "Chorus"]) {
        run(&mut e, "clip.rename", json!({"clip": id.0, "name": name}));
    }
    run(&mut e, "clip.edit_lock", json!({"clips": [ids[0].0]}));
    assert!(soundcraft_engine::io::add_recording(&mut e, 12_000, vec![(t, take)], None).is_empty());
    let named = |e: &mut Engine| e.execute("transport.held_takes", &json!({})).unwrap()["takes"][0]["edit_locked"].clone();
    assert_eq!(named(&mut e), json!(["Verse"]));
    run(&mut e, "clip.edit_lock", json!({"clips": [ids[1].0]}));
    assert_eq!(named(&mut e), json!(["Verse", "Chorus"]));
    assert!(e.undo() && e.undo());
    assert_eq!(named(&mut e), json!([]));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A muted clip does not play: a MIDI take over a muted edit-locked clip is a clip of its own, which sounds, and
/// the muted clip is left as it was.
#[test]
fn a_midi_take_over_a_muted_edit_locked_clip_leaves_it_whole() {
    use soundcraft_engine::io::{MidiTakeEvent, add_midi_recording};
    use soundcraft_time::Range;
    // Inside the muted clip, and going on past its end.
    for range in [Range::new(72_000, 90_000), Range::new(72_000, 120_000)] {
        let (mut e, _, id) = midi_clip(Range::new(48_000, 96_000));
        run(&mut e, "clip.edit_lock", json!({"clips": [id.0]}));
        run(&mut e, "edit.mute_clips", json!({"clips": [id.0]}));
        let muted = e.session().find_clip(id).unwrap().1.clone();
        assert!(muted.muted);
        let note = [
            MidiTakeEvent { at: 76_800, device: 0, status: 0x90, data1: 60, data2: 100, echo: false },
            MidiTakeEvent { at: 79_200, device: 0, status: 0x80, data1: 60, data2: 0, echo: false },
        ];
        let take = add_midi_recording(&mut e, range, &note, &[], false);
        assert_eq!(take.clips.len(), 1, "{range:?}");
        let new = e.session().find_clip(take.clips[0]).unwrap().1;
        assert!(new.id != id && !new.muted && (new.start, new.end()) == (range.start, range.end), "{range:?}: {new:?}");
        assert_eq!(e.session().find_clip(id).unwrap().1, &muted, "{range:?}");
    }
}

/// The clips a copy returned: their ids, which the copy also selects.
fn copied(e: &mut Engine, p: Value) -> Vec<ClipId> {
    let r = e.execute("edit.move_clips", &p).unwrap();
    assert_eq!(r["copy"], true);
    let ids: Vec<ClipId> = r["clips"].as_array().unwrap().iter().map(|v| ClipId(v.as_u64().unwrap())).collect();
    assert_eq!(e.session().edit.selected_clips, ids, "the copies are selected");
    ids
}

/// A clip with everything a copy must keep set away from its defaults.
fn dressed(e: &mut Engine, id: ClipId) -> Clip {
    let c = e.session_mut().find_clip_mut(id).unwrap();
    c.gain_db = -4.5;
    c.gain_env = vec![(100, -2.0), (800, -9.0)];
    c.fade_in = soundcraft_model::Fade { len: 120, shape: soundcraft_model::FadeShape::SCurve, curvature: 0.3 };
    c.fade_out = soundcraft_model::Fade { len: 200, shape: soundcraft_model::FadeShape::EqualPower, curvature: 0.0 };
    c.muted = true;
    c.color = Some([10, 200, 30]);
    c.sync_point = 250;
    c.clone()
}

/// `copy` with everything but its id and start.
fn same_but_place(copy: &Clip, of: &Clip) -> bool {
    Clip { id: of.id, start: of.start, ..copy.clone() } == *of
}

#[test]
fn copying_clips_leaves_them_and_lands_copies_where_a_move_would() {
    for mode in ["slip", "spot", "grid", "relative_grid"] {
        let (mut e, t, [a, b]) = engine(mode);
        let original = dressed(&mut e, a);
        let other = e.session().find_clip(b).unwrap().1.clone();
        let (mut moved, _, _) = engine(mode);
        dressed(&mut moved, a);
        run(&mut moved, "edit.move_clips", json!({"clips": [a.0], "to": 6100}));
        let copies = copied(&mut e, json!({"clips": [a.0], "to": 6100, "copy": true}));
        let [copy] = copies[..] else { panic!("{mode}: one copy, got {copies:?}") };
        assert_ne!(copy, a, "{mode}");
        assert_eq!(e.session().find_clip(a).unwrap(), (t, &original), "{mode}: the original stays");
        assert_eq!(e.session().find_clip(b).unwrap(), (t, &other), "{mode}: so does its neighbour");
        let (ct, c) = e.session().find_clip(copy).unwrap();
        assert_eq!((ct, c.start), (t, start(&moved, a)), "{mode}: the copy lands where the move put the clip");
        assert!(same_but_place(c, &original), "{mode}: same audio, gain, fades and settings: {c:?}");
    }
}

#[test]
fn copying_clips_to_another_track_keeps_their_time_and_distance() {
    let (mut e, t, [a, b]) = engine("slip");
    let before = clips(&e, t);
    let t2 = new_track(&mut e);
    let copies = copied(&mut e, json!({"clips": [a.0, b.0], "by": 0, "track": t2.0, "copy": true}));
    assert_eq!(copies.len(), 2);
    assert_eq!(clips(&e, t), before, "the originals stay on their track");
    assert_eq!(clips(&e, t2), before, "the copies keep their times on the other track");
    let aux = e.execute("track.new", &json!({"kind": "aux"})).unwrap()["tracks"][0].clone();
    assert!(e.execute("edit.move_clips", &json!({"clips": [a.0], "by": 0, "track": aux, "copy": true})).is_err(), "refused like a move");
}

#[test]
fn copying_clips_with_a_grid_snap_puts_the_copy_on_the_grid() {
    let (mut e, t, [_, b]) = engine("grid");
    let s = e.session();
    let step = s.edit.grid.step_samples(0, s.sample_rate, &s.tempo, s.frame_rate);
    let was = start(&e, b);
    let [copy] = copied(&mut e, json!({"clips": [b.0], "to": step + 1000, "copy": true}))[..] else { panic!("one copy") };
    assert_eq!(start(&e, b), was, "the original stays off the grid");
    assert_eq!(start(&e, copy), step, "the copy snaps to the grid line, as a move does");
    assert_eq!(clips(&e, t).len(), 3);
}

#[test]
fn copying_clips_in_shuffle_inserts_the_copies_and_keeps_the_originals() {
    let (mut e, t, ids) = long("shuffle", &[(0, 1000, 10_000), (1000, 1000, 20_000), (2000, 1000, 30_000)]);
    let before = material(&e, t);
    let [copy] = copied(&mut e, json!({"clips": [ids[0].0], "by": 1000, "copy": true}))[..] else { panic!("one copy") };
    assert_eq!(start(&e, copy), 1000, "the copy lands on the slot after its clip");
    assert_eq!([start(&e, ids[0]), start(&e, ids[1]), start(&e, ids[2])], [0, 2000, 3000], "later clips make room for it");
    let after = material(&e, t);
    assert!(before.iter().all(|m| after.contains(m)), "every original keeps its material");
    // Shuffle refuses a copy where it would refuse the move: no room before a locked clip.
    let (mut e, t, ids) = long("shuffle", &[(0, 1000, 0), (1000, 1000, 0)]);
    e.session_mut().find_clip_mut(ids[1]).unwrap().time_locked = true;
    let before = e.session().clone();
    assert!(e.execute("edit.move_clips", &json!({"clips": [ids[0].0], "by": 1000})).is_err());
    assert!(e.execute("edit.move_clips", &json!({"clips": [ids[0].0], "by": 1000, "copy": true})).is_err());
    assert_eq!(e.session(), &before, "{:?}", clips(&e, t));
}

#[test]
fn copying_clips_with_automation_following_copies_their_automation() {
    let (mut e, t, ids) = long("shuffle", &[(0, 1000, 0), (1000, 1000, 0)]);
    run(&mut e, "options.automation_follows_edit", json!({"value": true}));
    set_points(&mut e, t, &[500, 1500]);
    let [copy] = copied(&mut e, json!({"clips": [ids[0].0], "by": 2000, "copy": true}))[..] else { panic!("one copy") };
    assert_eq!(start(&e, copy), 2000);
    assert_eq!(points(&e, t), [500, 1500, 2500], "the copy brings its clip's point; the originals keep theirs");
}

#[test]
fn undoing_a_clip_copy_removes_only_the_copies() {
    for mode in ["slip", "shuffle", "grid"] {
        let (mut e, t, [a, b]) = engine(mode);
        let t2 = new_track(&mut e);
        run(&mut e, "edit.move_clips", json!({"clips": [b.0], "by": 3000}));
        let before = e.session().tracks.clone();
        let steps = e.undo_history().len();
        let copies = copied(&mut e, json!({"clips": [a.0, b.0], "by": 4000, "track": t2.0, "copy": true}));
        assert_eq!(copies.len(), 2, "{mode}");
        assert_eq!(e.undo_history().len(), steps + 1, "{mode}: one undo step");
        run(&mut e, "edit.undo", json!({}));
        assert_eq!(e.session().tracks, before, "{mode}: undo takes the copies away and nothing else");
        assert!(copies.iter().all(|c| e.session().find_clip(*c).is_none()), "{mode}");
        assert!(!clips(&e, t).is_empty(), "{mode}");
    }
}

#[test]
fn a_copy_that_would_land_on_its_clip_makes_nothing() {
    for mode in ["slip", "grid", "shuffle"] {
        let (mut e, t, [a, _]) = engine(mode);
        let (before, steps) = (clips(&e, t), e.undo_history().len());
        let r = e.execute("edit.move_clips", &json!({"clips": [a.0], "by": 0, "copy": true})).unwrap();
        assert_eq!(r["moved"], 0, "{mode}");
        assert_eq!((clips(&e, t), e.undo_history().len()), (before, steps), "{mode}: no copy and no undo step");
    }
}

#[test]
fn a_copy_of_only_locked_or_missing_clips_leaves_the_undo_and_redo_history_alone() {
    for mode in ["slip", "grid", "spot", "shuffle"] {
        let (mut e, t, [a, b]) = engine(mode);
        run(&mut e, "edit.move_clips", json!({"clips": [b.0], "by": 500}));
        e.undo();
        assert!(e.can_redo(), "{mode}: a step to redo");
        e.session_mut().find_clip_mut(a).unwrap().time_locked = true;
        let (before, steps) = (clips(&e, t), e.undo_history().len());
        for p in [json!({"clips": [a.0], "by": 1000, "copy": true}), json!({"clips": [987_654], "by": 1000, "copy": true})] {
            let r = e.execute("edit.move_clips", &p).unwrap();
            assert_eq!(r["moved"], 0, "{mode}: {p}");
            assert_eq!((clips(&e, t), e.undo_history().len()), (before.clone(), steps), "{mode}: {p}: no copy and no undo step");
            assert!(e.can_redo(), "{mode}: {p}: the redo is kept");
        }
    }
}

#[test]
fn a_cut_right_after_a_copy_takes_the_copy_and_leaves_the_original() {
    for mode in ["slip", "shuffle"] {
        let (mut e, t, ids) = long(mode, &[(1_000, 1_000, 0), (6_000, 1_000, 0)]);
        run(&mut e, "edit.select", json!({"clips": [ids[0].0]}));
        let original = e.session().find_clip(ids[0]).unwrap().1.clone();
        let copy = e.execute("edit.move_clips", &json!({"clips": [ids[0].0], "by": 7_000, "copy": true})).unwrap()["clips"][0]
            .as_u64()
            .map(ClipId)
            .expect("a copy");
        let landed = e.session().find_clip(copy).unwrap().1.range();
        let ed = &e.session().edit;
        assert_eq!((ed.selection, ed.selected_tracks.clone()), (landed, vec![t]), "{mode}: the copy's range and track are selected");
        run(&mut e, "edit.cut", json!({}));
        assert!(e.session().find_clip(copy).is_none(), "{mode}: Cut takes the copy");
        assert_eq!(e.session().find_clip(ids[0]).map(|(_, c)| c), Some(&original), "{mode}: and leaves the original");
    }
}

#[test]
fn a_copy_flag_that_is_not_true_or_false_is_refused_and_changes_nothing() {
    for mode in ["slip", "shuffle"] {
        let (mut e, t, ids) = long(mode, &[(0, 1000, 0), (6000, 1000, 0)]);
        run(&mut e, "options.automation_follows_edit", json!({"value": true}));
        set_points(&mut e, t, &[500, 6200]);
        let (before, at, steps) = (clips(&e, t), points(&e, t), e.undo_history().len());
        for flag in [json!("true"), json!("false"), json!(1), json!(0), Value::Null, json!([true])] {
            let p = json!({"clips": [ids[0].0], "by": 3000, "copy": flag});
            assert!(e.execute("edit.move_clips", &p).is_err(), "{mode}: {p} is refused");
            assert_eq!((clips(&e, t), points(&e, t), e.undo_history().len()), (before.clone(), at.clone(), steps), "{mode}: {p} changes nothing");
        }
        // The two the command takes still work: false (or left out) moves, true copies.
        run(&mut e, "edit.move_clips", json!({"clips": [ids[0].0], "by": 3000, "copy": false}));
        let moved = start(&e, ids[0]);
        assert_ne!(moved, 0, "{mode}: false moves");
        let n = clips(&e, t).len();
        copied(&mut e, json!({"clips": [ids[0].0], "by": 9000, "copy": true}));
        assert_eq!((start(&e, ids[0]), clips(&e, t).len()), (moved, n + 1), "{mode}: true copies");
    }
}

#[test]
fn a_slip_copy_with_automation_following_brings_its_points_like_a_paste() {
    for mode in ["slip", "grid", "spot"] {
        let (mut e, t, ids) = long(mode, &[(0, 1000, 0), (6000, 1000, 0)]);
        run(&mut e, "options.automation_follows_edit", json!({"value": true}));
        set_points(&mut e, t, &[500, 6200, 6800]);
        let [copy] = copied(&mut e, json!({"clips": [ids[0].0], "to": 6000, "copy": true}))[..] else { panic!("{mode}: one copy") };
        let at = start(&e, copy);
        // The points at both edges hold the level in and around the copy.
        let own = [at - 1, at, at + 500, at + 999, at + 1000];
        let mut want: Vec<i64> = [500, 6200, 6800].into_iter().filter(|p| !(at..at + 1000).contains(p)).chain(own).collect();
        want.sort_unstable();
        assert!([6200, 6800].iter().any(|p| (at..at + 1000).contains(p)), "{mode}: the copy lands over points ({at})");
        assert_eq!(points(&e, t), want, "{mode}: the clip's point is copied under the copy, replacing what was there");
        let (mut off, t2, ids2) = long(mode, &[(0, 1000, 0)]);
        run(&mut off, "options.automation_follows_edit", json!({"value": false}));
        set_points(&mut off, t2, &[500]);
        copied(&mut off, json!({"clips": [ids2[0].0], "by": 3000, "copy": true}));
        assert_eq!(points(&off, t2), [500], "{mode}: without the option the automation stays put");
    }
}

#[test]
fn a_clip_copy_is_undone_as_a_copy() {
    let (mut e, _, [a, _]) = engine("slip");
    copied(&mut e, json!({"clips": [a.0], "by": 5000, "copy": true}));
    assert_eq!(e.undo_label(), Some("Copy Clips"));
    run(&mut e, "edit.move_clips", json!({"clips": [a.0], "by": 100}));
    assert_eq!(e.undo_label(), Some("Move Clips"), "a move keeps its own name");
}

#[test]
fn a_grid_copy_can_snap_to_its_own_original() {
    let (mut e, _, [_, b]) = engine("grid");
    run(&mut e, "view.grid", json!({"format": "clips_markers", "follow_main": false}));
    let end = e.session().find_clip(b).unwrap().1.end();
    let [copy] = copied(&mut e, json!({"clips": [b.0], "to": end + 50, "copy": true}))[..] else { panic!("one copy") };
    assert_eq!(start(&e, copy), end, "the original stays, so its end is still a grid point");
}

/// Copied together from two tracks in Shuffle, the track whose copy would land back on its own
/// clip gets none and keeps its clips where they are; the other still gets its copy.
#[test]
fn a_shuffle_copy_across_tracks_leaves_a_track_whose_copy_lands_home_alone() {
    let (mut e, t, ids) = long("shuffle", &[(0, 1000, 0), (1000, 1000, 0)]);
    let t2 = new_track(&mut e);
    let s = e.session_mut();
    let other = [s.new_clip_id(), s.new_clip_id()];
    s.track_mut(t2).and_then(|t| t.playlist_mut()).unwrap().clips =
        vec![Clip::audio(other[0], "d", SourceId(8), 0, 0, 1000), Clip::audio(other[1], "e", SourceId(8), 0, 1000, 200)];
    let (home, away) = (clips(&e, t), clips(&e, t2));
    // 400 later: the first track's nearest slot is its clip's own start, the second's is 1200.
    let copies = copied(&mut e, json!({"clips": [ids[0].0, other[1].0], "by": 400, "copy": true}));
    assert_eq!(clips(&e, t), home, "the track whose copy lands home is left as it was");
    assert_eq!(copies.len(), 1, "only the other track gets a copy");
    assert_eq!(start(&e, copies[0]), 1200);
    assert_eq!(clips(&e, t2).len(), away.len() + 1);
}

#[test]
fn a_shuffle_copy_that_snaps_back_to_its_own_slot_makes_nothing() {
    let (mut e, t, ids) = long("shuffle", &[(0, 1000, 0), (1000, 1000, 0)]);
    let (before, steps) = (clips(&e, t), e.undo_history().len());
    let r = e.execute("edit.move_clips", &json!({"clips": [ids[1].0], "by": 1, "copy": true})).unwrap();
    assert_eq!(r["moved"], 0);
    assert_eq!((clips(&e, t), e.undo_history().len()), (before, steps), "no copy and no undo step");
}

#[test]
fn individual_clip_mute_inversion_restores_mixed_states_and_undoes_once() {
    let (mut e, track, [a, b]) = engine("slip");
    let other = {
        let s = e.session_mut();
        let id = s.new_clip_id();
        let mut clip = s.find_clip(a).unwrap().1.clone();
        clip.id = id;
        clip.start = 5000;
        s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(clip);
        s.find_clip_mut(b).unwrap().muted = true;
        id
    };
    run(&mut e, "edit.select", json!({"clips": [a.0, b.0]}));
    let selected = e.session().edit.selected_clips.clone();
    let span = e.session().edit.selection;
    let depth = e.undo_history().len();
    let muted = |e: &Engine| [a, b, other].map(|id| e.session().find_clip(id).unwrap().1.muted);
    assert_eq!(muted(&e), [false, true, false]);
    run(&mut e, "edit.invert_clip_mute", json!({}));
    assert_eq!(muted(&e), [true, false, false]);
    assert_eq!(e.session().edit.selected_clips, selected);
    assert_eq!(e.session().edit.selection, span);
    assert_eq!(e.undo_history().len(), depth + 1);
    run(&mut e, "edit.invert_clip_mute", json!({}));
    assert_eq!(muted(&e), [false, true, false]);
    assert_eq!(e.undo_history().len(), depth + 2);
    assert!(e.undo());
    assert_eq!(muted(&e), [true, false, false]);
    assert!(e.undo());
    assert_eq!(muted(&e), [false, true, false]);

    run(&mut e, "edit.invert_clip_mute", json!({"clips": [a.0, a.0, b.0]}));
    assert_eq!(muted(&e), [true, false, false]);
    run(&mut e, "edit.invert_clip_mute", json!({"clip": other.0}));
    assert_eq!(muted(&e), [true, false, true]);
    run(&mut e, "edit.mute_clips", json!({"clips": [a.0, b.0]}));
    assert_eq!(muted(&e), [true, true, true]); // Uniform menu action remains available.
}

/// #1623: the clips go one track down and back up without a change in time, in every Edit mode.
#[test]
fn moving_to_the_next_track_keeps_the_time_in_every_mode() {
    for mode in ["shuffle", "slip", "grid", "grid_relative", "spot"] {
        let (mut e, first, [a, b]) = engine(mode);
        let second = new_track(&mut e);
        run(&mut e, "edit.select", json!({"clips": [a.0, b.0]}));
        let before = e.session().clone();
        let undo_len = e.undo_history().len();
        run(&mut e, "edit.move_clips_down", json!({}));
        for id in [a, b] {
            let (track, clip) = e.session().find_clip(id).unwrap();
            assert_eq!((track, clip.start), (second, before.find_clip(id).unwrap().1.start), "{mode}");
        }
        assert_eq!(e.session().edit.selected_tracks, [second], "{mode}: the selection follows, so the command repeats");
        assert_eq!(e.undo_history().len(), undo_len + 1, "{mode}");
        assert!(e.execute("edit.move_clips_down", &json!({})).is_err(), "{mode}: nothing below the last track");
        run(&mut e, "edit.move_clips_up", json!({}));
        assert_eq!(e.session().track(first).unwrap().clips(), before.track(first).unwrap().clips(), "{mode}");
        assert!(e.undo() && e.undo());
        assert_eq!(e.session().track(first).unwrap().clips(), before.track(first).unwrap().clips(), "{mode}");
    }
}

/// #1623: a range inside a clip takes only that part; the rest stays, and one undo joins it again.
#[test]
fn moving_a_range_to_the_next_track_takes_only_the_range() {
    let (mut e, first, _) = engine("slip");
    let second = new_track(&mut e);
    run(&mut e, "edit.select", json!({"tracks": [first.0], "start": 200, "end": 700}));
    e.session_mut().edit.selected_clips.clear();
    let before = e.session().track(first).unwrap().clips().to_vec();
    let undo_len = e.undo_history().len();
    run(&mut e, "edit.move_clips_down", json!({}));
    let spans = |e: &Engine, t| e.session().track(t).unwrap().clips().iter().map(|c| (c.start, c.end())).collect::<Vec<_>>();
    assert_eq!(spans(&e, second), [(200, 700)]);
    assert_eq!(spans(&e, first), [(0, 200), (700, 1000), (2000, 3000)]);
    assert_eq!((e.session().edit.selection.start, e.session().edit.selection.end), (200, 700));
    assert_eq!(e.undo_history().len(), undo_len + 1);
    assert!(e.undo());
    assert_eq!(e.session().track(first).unwrap().clips(), before);
}

/// #1623: hidden tracks and tracks that can't hold the clips are passed over; locked clips stay.
#[test]
fn moving_to_the_next_track_skips_what_cannot_take_the_clips() {
    let (mut e, _, [a, b]) = engine("slip");
    let hidden = new_track(&mut e);
    run(&mut e, "track.new", json!({"count": 1, "kind": "aux"}));
    let last = new_track(&mut e);
    run(&mut e, "track.hide", json!({"tracks": [hidden.0], "hidden": true}));
    e.session_mut().find_clip_mut(b).unwrap().edit_locked = true;
    run(&mut e, "edit.move_clips_down", json!({"clips": [a.0, b.0]}));
    assert_eq!(e.session().find_clip(a).unwrap().0, last);
    assert_ne!(e.session().find_clip(b).unwrap().0, last, "a locked clip stays");
    let undo_len = e.undo_history().len();
    assert!(e.execute("edit.move_clips_down", &json!({"clips": [b.0]})).is_err());
    assert_eq!(e.undo_history().len(), undo_len, "a refusal is no edit");
}

/// #1623: a range over a locked clip leaves that clip whole, and the track selection names each track once.
#[test]
fn moving_a_range_leaves_locked_clips_whole() {
    let (mut e, first, [a, b]) = engine("slip");
    let second = new_track(&mut e);
    e.session_mut().find_clip_mut(b).unwrap().edit_locked = true;
    let locked = e.session().find_clip(b).unwrap().1.clone();
    run(&mut e, "edit.select", json!({"tracks": [first.0, second.0], "start": 200, "end": 2500}));
    e.session_mut().edit.selected_clips.clear();
    run(&mut e, "edit.move_clips_down", json!({}));
    assert_eq!(e.session().find_clip(b), Some((first, &locked)), "the locked clip is not cut");
    assert_eq!(e.session().find_clip(a).unwrap().0, first, "the part before the range stays");
    assert_eq!(e.session().track(second).unwrap().clips().len(), 1);
    assert_eq!(e.session().edit.selected_tracks, [second]);
}

/// #1623: a hidden track among the moved clips' tracks does not let another clip land on a hidden track.
#[test]
fn moving_to_the_next_track_never_lands_on_a_hidden_one() {
    let (mut e, first, [a, _]) = engine("slip");
    let second = new_track(&mut e);
    let hidden = new_track(&mut e);
    new_track(&mut e);
    let s = e.session_mut();
    let c = s.new_clip_id();
    s.track_mut(second).and_then(|t| t.playlist_mut()).unwrap().clips = vec![Clip::audio(c, "c", SourceId(7), 0, 0, 500)];
    run(&mut e, "track.hide", json!({"tracks": [first.0, hidden.0], "hidden": true}));
    let _ = e.execute("edit.move_clips_down", &json!({"clips": [a.0, c.0]}));
    assert_ne!(e.session().find_clip(c).unwrap().0, hidden);
    assert_ne!(e.session().find_clip(a).unwrap().0, hidden);
}

#[test]
fn moving_to_the_next_track_takes_the_automation_only_with_automation_follows_edit() {
    for follow in [false, true] {
        let (mut e, first, ids) = long("slip", &[(0, 1000, 0), (1000, 1000, 0)]);
        let second = new_track(&mut e);
        e.session_mut().edit.automation_follows_edit = follow;
        set_points(&mut e, first, &[300, 1500]);
        set_points(&mut e, second, &[600, 1700]);
        run(&mut e, "edit.move_clips_down", json!({"clips": [ids[0].0]}));
        // The moved curve and the place it left are pinned at the clip's edges.
        let expected = if follow { (vec![0, 1000, 1500], vec![0, 300, 999, 1000, 1700]) } else { (vec![300, 1500], vec![600, 1700]) };
        assert_eq!((points(&e, first), points(&e, second)), expected, "follow: {follow}");
    }
}

/// #1623: a locked clip on the destination stays there, and so does its automation.
#[test]
fn moving_to_the_next_track_keeps_the_automation_under_a_locked_clip() {
    let (mut e, first, ids) = long("slip", &[(0, 1000, 0)]);
    let second = new_track(&mut e);
    let s = e.session_mut();
    let lock = s.new_clip_id();
    let mut clip = Clip::audio(lock, "locked", SourceId(7), 0, 500, 1000);
    clip.edit_locked = true;
    s.track_mut(second).and_then(|t| t.playlist_mut()).unwrap().clips = vec![clip];
    s.edit.automation_follows_edit = true;
    set_points(&mut e, first, &[300, 700]);
    set_points(&mut e, second, &[200, 600, 1200]);
    run(&mut e, "edit.move_clips_down", json!({"clips": [ids[0].0]}));
    assert_eq!(e.session().find_clip(ids[0]).unwrap().0, second);
    // 500 and 499 pin the curve where the locked clip begins.
    assert_eq!(points(&e, second), [0, 300, 499, 500, 600, 1200]);
}

/// #3196: a locked clip plays at the levels it had in every Edit mode, on the track the clips leave and on the one they
/// land on, also when the points that shaped its curve lie outside it and go.
#[test]
fn moving_to_the_next_track_keeps_the_levels_at_a_locked_clip() {
    for mode in ["shuffle", "slip", "grid", "grid_relative", "spot"] {
        for locked_on_source in [false, true] {
            let (mut e, first, ids) = long(mode, &[(0, 1000, 0), (2000, 1000, 0)]);
            let second = new_track(&mut e);
            let s = e.session_mut();
            let lock = s.new_clip_id();
            let mut clip = Clip::audio(lock, "locked", SourceId(7), 0, 500, 2000);
            clip.edit_locked = true;
            let at = if locked_on_source { first } else { second };
            s.track_mut(at).and_then(|t| t.playlist_mut()).unwrap().clips.push(clip);
            s.edit.automation_follows_edit = true;
            for (t, points) in [(first, [(100, -3.0), (2900, -9.0)]), (second, [(200, 0.0), (2800, -12.0)])] {
                let lane = s.track_mut(t).unwrap().lane_mut(&AutoParam::Volume);
                points.into_iter().for_each(|(at, value)| lane.set_point(at, value));
            }
            let level = |e: &Engine, t, at| e.session().track(t).unwrap().lane(&AutoParam::Volume).unwrap().value_at(at, 0.0);
            let under_lock = |e: &Engine| [500, 1500, 2499].map(|t| level(e, at, t));
            let (held, moved) = (under_lock(&e), level(&e, first, 300));
            run(&mut e, "edit.move_clips_down", json!({"clips": [ids[0].0, ids[1].0]}));
            assert_eq!(e.session().find_clip(ids[0]).unwrap().0, second);
            for (now, was) in under_lock(&e).into_iter().zip(held) {
                assert!((now - was).abs() < 0.01, "{mode}, locked on source: {locked_on_source}: {now} dB was {was} dB");
            }
            assert!((level(&e, second, 300) - moved).abs() < 0.01, "{mode}: the moved clip keeps its own level");
        }
    }
}

/// #1623: only the track changes, also for a clip a paste put partly before the session's start.
#[test]
fn moving_to_the_next_track_keeps_a_start_before_zero() {
    let (mut e, _, ids) = long("slip", &[(-100, 1000, 100), (2000, 1000, 0)]);
    let second = new_track(&mut e);
    run(&mut e, "edit.move_clips_down", json!({"clips": [ids[0].0, ids[1].0]}));
    let at: Vec<_> = ids.iter().map(|id| e.session().find_clip(*id).map(|(t, c)| (t, c.start)).unwrap()).collect();
    assert_eq!(at, [(second, -100), (second, 2000)]);
}

/// A drag straight down, or a copy made by one, keeps the time of a clip that starts before 0 as well.
#[test]
fn dragging_straight_to_another_track_keeps_a_start_before_zero() {
    for copy in [false, true] {
        let (mut e, _, ids) = long("slip", &[(-100, 1000, 100), (2000, 1000, 0)]);
        let second = new_track(&mut e);
        run(&mut e, "edit.move_clips", json!({"clips": [ids[0].0, ids[1].0], "by": 0, "track": second.0, "copy": copy}));
        let starts: Vec<_> = e.session().track(second).unwrap().clips().iter().map(|c| c.start).collect();
        assert_eq!(starts, [-100, 2000], "copy: {copy}");
    }
}

/// #1623: a locked clip on the track the clips leave keeps its automation too.
#[test]
fn moving_to_the_next_track_leaves_the_automation_under_a_locked_clip_on_the_source() {
    let (mut e, first, ids) = long("slip", &[(0, 1000, 0)]);
    let second = new_track(&mut e);
    let s = e.session_mut();
    let lock = s.new_clip_id();
    let mut clip = Clip::audio(lock, "locked", SourceId(7), 0, 500, 1000);
    clip.edit_locked = true;
    s.track_mut(first).and_then(|t| t.playlist_mut()).unwrap().clips.push(clip);
    s.edit.automation_follows_edit = true;
    set_points(&mut e, first, &[300, 700]);
    run(&mut e, "edit.move_clips_down", json!({"clips": [ids[0].0]}));
    assert_eq!(e.session().find_clip(ids[0]).unwrap().0, second);
    assert_eq!((points(&e, first), points(&e, second)), (vec![0, 500, 700], vec![0, 300, 700, 999, 1000]));
}

/// #1623: with a locked clip left behind, a linked timeline selection follows the edit selection; a separate one stays.
#[test]
fn moving_to_the_next_track_keeps_a_linked_timeline_selection_in_step() {
    for linked in [true, false] {
        let (mut e, _, [a, b]) = engine("slip");
        new_track(&mut e);
        e.session_mut().edit.link_timeline_edit = linked;
        e.session_mut().find_clip_mut(a).unwrap().edit_locked = true;
        run(&mut e, "edit.select", json!({"clips": [a.0, b.0]}));
        let before = e.session().edit.timeline_selection;
        run(&mut e, "edit.move_clips_down", json!({}));
        let edit = &e.session().edit;
        assert_eq!(edit.selection, e.session().find_clip(b).unwrap().1.range());
        assert_eq!(edit.timeline_selection, if linked { edit.selection } else { before }, "linked: {linked}");
    }
}

/// Cut in Shuffle over an audio track and an aux: the aux doesn't close up, so after the range it plays as before.
#[test]
fn cut_in_shuffle_leaves_the_level_of_an_aux_after_the_range() {
    let (mut e, t, _) = long("shuffle", &[(0, 100_000, 0)]);
    let aux = TrackId(e.execute("track.new", &json!({"kind": "aux"})).unwrap()["tracks"][0].as_u64().unwrap());
    for (at, value) in [(0, 0.0), (49_999, 0.0), (50_000, -20.0)] {
        run(&mut e, "automation.set_point", json!({"track": aux.0, "param": "volume", "at": at, "value": value}));
    }
    run(&mut e, "edit.cut", json!({"tracks": [t.0, aux.0], "start": 40_000, "end": 60_000}));
    let level = |at| e.session().track(aux).unwrap().automation[0].value_at(at, 0.0);
    assert_eq!((level(39_999), level(60_000), level(90_000)), (0.0, -20.0, -20.0));
}

/// A take held on a later playlist follows it when Delete Unused Playlists deletes an earlier one only, through
/// Undo and Redo of that.
#[test]
fn a_held_take_follows_its_playlist_when_an_earlier_one_is_deleted() {
    let dir = std::env::temp_dir().join(format!("soundcraft-held-earlier-gone-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let take = dir.join("Take_01.wav");
    std::fs::write(&take, wav_24k()).unwrap();
    let cut = [(0, 12_000, true), (12_000, 24_000, false), (36_000, 60_000, true)];
    for steps in [&[][..], &[true][..], &[true, false][..]] {
        let (mut e, t, ids) = long("slip", &[(0, 96_000, 0)]);
        run(&mut e, "clip.edit_lock", json!({"clips": [ids[0].0]}));
        run(&mut e, "track.playlist_duplicate", json!({"track": t.0}));
        run(&mut e, "track.playlist_duplicate", json!({"track": t.0}));
        run(&mut e, "track.playlist_select", json!({"track": t.0, "index": 1}));
        assert!(soundcraft_engine::io::add_recording(&mut e, 12_000, vec![(t, take.clone())], None).is_empty());
        let name = e.session().track(t).unwrap().playlists[0].name.clone();
        run(&mut e, "track.playlist_delete_unused", json!({"playlists": [{"track": t.0, "index": 0, "name": name}]}));
        for &undo in steps {
            assert!(if undo { e.undo() } else { e.redo() }, "{steps:?}");
        }
        let placed = e.execute("transport.place_held_takes", &json!({})).unwrap();
        assert_eq!((placed["placed"].as_u64(), placed["left_out"].as_u64()), (Some(1), Some(0)), "{steps:?}: {placed}");
        let tr = e.session().track(t).unwrap();
        let at = if steps.len() == 1 { 1 } else { 0 };
        let got: Vec<_> = tr.playlists[at].clips.iter().map(|c| (c.start, c.length, c.edit_locked)).collect();
        assert_eq!(got, cut, "{steps:?}: on its own playlist");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A MIDI take recorded into an edit-locked clip whose performance is kept (Restore Performance) is kept in that
/// performance too: Restore Performance brings back the clip's other notes as played and keeps the take's.
#[test]
fn restore_performance_keeps_a_take_recorded_into_an_edit_locked_clip() {
    use soundcraft_engine::io::{MidiTakeEvent, add_midi_recording};
    use soundcraft_time::Range;
    let mut e = Engine::default();
    let t = TrackId(e.execute("track.new", &json!({"name": "Keys", "kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap());
    e.execute("mix.record_arm", &json!({"tracks": [t.0], "value": true})).unwrap();
    let note = |at, pitch| {
        [(at, 0x90, 100), (at + 2_400, 0x80, 0)].map(|(at, status, data2)| MidiTakeEvent { at, device: 0, status, data1: pitch, data2, echo: false })
    };
    add_midi_recording(&mut e, Range::new(0, 96_000), &note(12_000, 48), &[], false);
    let host = e.session().track(t).unwrap().clips()[0].id.0;
    e.execute("event.flatten_performance", &json!({"clips": [host]})).unwrap();
    e.execute("clip.edit_lock", &json!({"clips": [host]})).unwrap();
    add_midi_recording(&mut e, Range::new(24_000, 72_000), &note(48_000, 60), &[], false);
    e.execute("event.restore_performance", &json!({"clips": [host]})).unwrap();
    let pitches: Vec<u8> = match &e.session().find_clip(ClipId(host)).unwrap().1.content {
        soundcraft_model::ClipContent::Midi { sequence } => sequence.notes.iter().map(|n| n.pitch).collect(),
        _ => Vec::new(),
    };
    assert_eq!(pitches, [48, 60], "the clip's own note and the take's");
}

/// Return to Zero turns a Record queued before it into a Record into the selection it was asked with: the pass it
/// starts keeps the Record's choice over edit-locked clips.
#[test]
fn a_record_queued_before_return_to_zero_keeps_its_choice() {
    use soundcraft_engine::TransportRequest;
    use soundcraft_engine::io::OverEditLocked;
    let mut e = Engine::default();
    new_track(&mut e);
    e.execute("edit.select", &json!({"start": 48_000, "end": 96_000})).unwrap();
    e.execute("transport.record", &json!({"over_edit_locked": "place"})).unwrap();
    e.execute("transport.rtz", &json!({})).unwrap();
    assert!(
        matches!(e.transport_requests.first(), Some(TransportRequest::RecordInto(r, OverEditLocked::Place)) if r.start == 48_000),
        "{:?}",
        e.transport_requests
    );
}

/// A take held over an edit-locked clip while a gesture goes on (a fader dragged through the end of a pass) keeps its
/// file when the gesture is canceled: canceling takes the document back to before the gesture, as Undo does, and the
/// pass made no step of its own.
#[test]
fn a_held_take_keeps_its_file_when_a_gesture_around_its_pass_is_canceled() {
    let dir = std::env::temp_dir().join(format!("soundcraft-held-gesture-cancel-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let take = dir.join("Take_01.wav");
    std::fs::write(&take, wav_24k()).unwrap();
    let (mut e, t, ids) = long("slip", &[(0, 96_000, 0)]);
    run(&mut e, "clip.edit_lock", json!({"clips": [ids[0].0]}));
    e.execute_merged("mix.volume", &json!({"track": t.0, "db": -2.0}), "fader").unwrap();
    assert!(soundcraft_engine::io::add_recording(&mut e, 12_000, vec![(t, take)], None).is_empty(), "the take is held");
    assert!(e.cancel_merge("fader"));
    let s = e.session();
    assert!(s.sources.iter().any(|src| src.name == "Take_01" && s.pool.get(src.id).is_some()), "the file stays in the Clip List");
    assert!(e.has_unsaved_recording(), "closing without saving still warns about the take");
    let placed = e.execute("transport.place_held_takes", &json!({})).unwrap();
    assert_eq!((placed["placed"].as_u64(), placed["left_out"].as_u64()), (Some(1), Some(0)), "{placed}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The Sub counter can be put away and shown again in the format it had.
#[test]
fn the_sub_counter_is_shown_and_hidden() {
    let mut e = Engine::default();
    let mut run = |p| {
        let r = e.execute("view.sub_counter", &p).unwrap();
        (r["visible"] == true, r["format"].clone())
    };
    let (shown, timecode) = run(json!({"format": "timecode"}));
    assert!(shown && !timecode.is_null(), "choosing a format shows it");
    assert_eq!(run(json!({"visible": false})), (false, timecode.clone()));
    assert_eq!(run(json!({"visible": true})), (true, timecode));
}

/// A session saved before the Sub counter could be put away keeps the one that was chosen there.
#[test]
fn an_older_session_still_shows_the_sub_counter_chosen_in_it() {
    let mut e = Engine::default();
    let shown = |e: &Engine| soundcraft_engine::cmd::shows_sub_counter(&e.session().edit);
    assert!(!shown(&e), "nothing was chosen");
    e.session_mut().edit.sub_counter = Some(soundcraft_time::TimeFormat::FeetFrames);
    assert!(shown(&e));
    e.execute("view.sub_counter", &json!({"visible": false})).unwrap();
    assert!(!shown(&e));
}

/// Edit > Trim closes the gap in Shuffle as the Trim tool does: the later clips and their automation move up, on each
/// selected track. Slip leaves the gap.
#[test]
fn the_trim_commands_close_the_gap_in_shuffle() {
    let spans = [(0, 1000, 0), (1000, 1000, 10_000), (2000, 1000, 20_000)];
    // (command, its range, the clips after it in Shuffle and in Slip, the file offset of the trimmed clip, the points)
    let cases = [
        ("edit.trim_start_to_insertion", (1400, 1400), [(1000, 600), (1600, 1000)], [(1400, 600), (2000, 1000)], 10_400, [1100, 2100]),
        ("edit.trim_end_to_insertion", (1600, 1600), [(1000, 600), (1600, 1000)], [(1000, 600), (2000, 1000)], 10_000, [1500, 2100]),
        ("edit.trim_to_selection", (1400, 1600), [(1000, 200), (1200, 1000)], [(1400, 200), (2000, 1000)], 10_400, [1100, 1700]),
    ];
    for (command, (from, to), shuffled, slipped, offset, moved) in cases {
        for (mode, want) in [("shuffle", shuffled), ("slip", slipped)] {
            let (mut e, t, ids) = long(mode, &spans);
            let t2 = new_track(&mut e);
            let s = e.session_mut();
            let copies: Vec<Clip> = s
                .track(t)
                .unwrap()
                .clips()
                .to_vec()
                .into_iter()
                .map(|mut c| {
                    c.id = s.new_clip_id();
                    c
                })
                .collect();
            s.track_mut(t2).and_then(|t| t.playlist_mut()).unwrap().clips = copies;
            for t in [t, t2] {
                set_points(&mut e, t, &[1500, 2500]);
            }
            let before = e.session().clone();
            run(&mut e, "edit.select", json!({"tracks": [t.0, t2.0], "start": from, "end": to}));
            let undo_len = e.undo_history().len();
            assert_eq!(e.execute(command, &json!({})).unwrap()["trimmed"], 2, "{command} in {mode}");
            for t in [t, t2] {
                assert_eq!(clips(&e, t), [(0, 1000), want[0], want[1]], "{command} in {mode}");
                // The level is the same all along, so only the points that were there are there.
                assert_eq!(points(&e, t), if mode == "shuffle" { moved } else { [1500, 2500] }, "{command} in {mode}");
            }
            assert_eq!(e.session().find_clip(ids[1]).unwrap().1.source_offset(), offset, "{command} in {mode}");
            assert_eq!(e.undo_history().len(), undo_len + 1, "{command} in {mode}");
            assert!(e.undo());
            assert_eq!(e.session().tracks, before.tracks, "{command} in {mode}");
        }
    }
}

/// A locked clip, and what comes after it, stays put when a Trim command closes a gap in Shuffle.
#[test]
fn the_trim_commands_stop_at_a_locked_clip_in_shuffle() {
    let (mut e, t, ids) = long("shuffle", &[(0, 1000, 0), (1000, 1000, 0), (2000, 1000, 0), (3000, 1000, 0)]);
    e.session_mut().find_clip_mut(ids[2]).unwrap().time_locked = true;
    run(&mut e, "edit.trim_end_to_insertion", json!({"tracks": [t.0], "at": 600}));
    assert_eq!(clips(&e, t), [(0, 600), (600, 1000), (2000, 1000), (3000, 1000)]);
    // The locked clip itself isn't trimmed, and nothing moves.
    run(&mut e, "edit.trim_start_to_insertion", json!({"tracks": [t.0], "at": 2500}));
    assert_eq!(clips(&e, t), [(0, 600), (600, 1000), (2000, 1000), (3000, 1000)]);
}

/// Trimmed to one selection, a clip at each edge of it, and the clips between and after them close up.
#[test]
fn trim_to_selection_closes_the_gaps_of_both_edges_in_shuffle() {
    let (mut e, t, ids) = long("shuffle", &[(0, 1000, 0), (1000, 1000, 0), (2000, 1000, 0), (3000, 1000, 0)]);
    let out = e.execute("edit.trim_to_selection", &json!({"tracks": [t.0], "start": 300, "end": 2600})).unwrap();
    assert_eq!(out["trimmed"], 2);
    assert_eq!(clips(&e, t), [(0, 700), (700, 1000), (1700, 600), (2300, 1000)]);
    assert_eq!(e.session().find_clip(ids[0]).unwrap().1.source_offset(), 300);
}

/// A trim inside a crossfade takes both clips to the insertion point and closes the gap once.
#[test]
fn a_trim_command_inside_a_crossfade_closes_the_gap_once_in_shuffle() {
    let spans = [(0, 1100, 0), (900, 1100, 10_000), (2000, 1000, 20_000)];
    for (command, want) in
        [("edit.trim_start_to_insertion", [(0, 100), (0, 1000), (1000, 1000)]), ("edit.trim_end_to_insertion", [(0, 1000), (900, 100), (1000, 1000)])]
    {
        let (mut e, t, _) = long("shuffle", &spans);
        assert_eq!(e.execute(command, &json!({"tracks": [t.0], "at": 1000})).unwrap()["trimmed"], 2, "{command}");
        assert_eq!(clips(&e, t), want, "{command}");
    }
}

/// An empty range trims nothing, in Shuffle as in Slip.
#[test]
fn trim_to_an_empty_selection_changes_nothing_in_shuffle() {
    let (mut e, t, _) = long("shuffle", &[(0, 1000, 0), (1000, 1000, 0), (2000, 1000, 0)]);
    let out = e.execute("edit.trim_to_selection", &json!({"tracks": [t.0], "start": 1400, "end": 1400})).unwrap();
    assert_eq!(out["trimmed"], 0);
    assert_eq!(clips(&e, t), [(0, 1000), (1000, 1000), (2000, 1000)]);
}

/// A selection shorter than the crossfade behind it: trimming the end moves the next clip under the start of the
/// selection, but that clip was not in the selection and keeps all its audio.
#[test]
fn trim_to_selection_before_a_long_crossfade_keeps_the_next_clip_whole_in_shuffle() {
    let (mut e, t, ids) = long("shuffle", &[(0, 1250, 0), (750, 1250, 10_000), (2000, 1000, 20_000)]);
    let out = e.execute("edit.trim_to_selection", &json!({"tracks": [t.0], "start": 500, "end": 700})).unwrap();
    assert_eq!(out["trimmed"], 1);
    assert_eq!(clips(&e, t), [(0, 200), (0, 1250), (1250, 1000)]);
    assert_eq!(e.session().find_clip(ids[1]).unwrap().1.source_offset(), 10_000);
}
