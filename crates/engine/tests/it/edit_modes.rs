use serde_json::{Value, json};
use soundcraft_engine::Engine;
use soundcraft_engine::edit::SHUFFLE_LOCK;
use soundcraft_model::{AutoParam, Clip, ClipId, EditMode, Session, Source, SourceAudio, SourceId, TrackHeight, TrackId, ZoomToggle};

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

/// Every path that places one clip (an import, a recorded take, Place Audio File, a paste) overlaps a locked
/// clip it covers completely and leaves it whole, while an unlocked clip there is still overwritten. Undo takes
/// the new clip away again.
#[test]
fn placing_over_a_locked_clip_overlaps_it() {
    let dir = std::env::temp_dir().join(format!("soundcraft-locked-place-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let take = dir.join("Take_01.wav");
    std::fs::write(&take, wav_24k()).unwrap();
    for lock in [None, Some("clip.edit_lock"), Some("clip.time_lock")] {
        for path in ["import", "record", "place_source", "paste"] {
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
        let mut want: Vec<i64> = [500, 6200, 6800].into_iter().filter(|p| !(at..at + 1000).contains(p)).chain([at + 500]).collect();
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
