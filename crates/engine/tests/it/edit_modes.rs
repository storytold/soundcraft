use serde_json::{Value, json};
use soundcraft_engine::Engine;
use soundcraft_engine::edit::SHUFFLE_LOCK;
use soundcraft_model::{AutoParam, Clip, ClipId, EditMode, Session, Source, SourceId, TrackHeight, TrackId, ZoomToggle};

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
            MidiTakeEvent { at, device: 0, status: 0x90, data1: 60, data2: 100 },
            MidiTakeEvent { at: at + len, device: 0, status: 0x80, data1: 60, data2: 0 },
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
        MidiTakeEvent { at: range.start, device: 0, status: 0x90, data1: 48, data2: 100 },
        MidiTakeEvent { at: range.start + 2_400, device: 0, status: 0x80, data1: 48, data2: 0 },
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
            MidiTakeEvent { at, device: 0, status: 0x90, data1: 60, data2: 100 },
            MidiTakeEvent { at: end, device: 0, status: 0x80, data1: 60, data2: 0 },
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
                    MidiTakeEvent { at, device: 0, status: 0x90, data1: 60, data2: 100 },
                    MidiTakeEvent { at: at + 2_400, device: 0, status: 0x80, data1: 60, data2: 0 },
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
            MidiTakeEvent { at: 40_000, device: 0, status: 0x90, data1: 61, data2: 100 },
            MidiTakeEvent { at: 42_400, device: 0, status: 0x80, data1: 61, data2: 0 },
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
        MidiTakeEvent { at: 40_000, device: 0, status: 0x90, data1: 60, data2: 100 },
        MidiTakeEvent { at: 42_400, device: 0, status: 0x80, data1: 60, data2: 0 },
    ];
    add_midi_recording(&mut e, Range::new(36_000, 60_000), &take, &[], false);
    let clips = e.session().track(t).unwrap().clips().to_vec();
    assert_eq!(clips.len(), 1, "recorded into the clip, not cut: {clips:?}");
    assert_eq!((clips[0].id, clips[0].start, clips[0].end(), clips[0].edit_locked, clips[0].time_locked), (id, 0, 96_000, true, true));
    let ticks = |at: i64| e.session().tempo.samples_to_ticks(at, e.session().sample_rate);
    assert_eq!(midi_notes(&e, t)[0].2, [(ticks(40_000), ticks(42_400))]);
    assert!(e.locked_takes.held.is_empty());
}

/// A loop pass held over an edit-locked clip goes back to the playlist it was recorded on: the next pass made
/// a new playlist and was placed there, and placing the held pass leaves that one as it is.
#[test]
fn a_held_loop_pass_is_placed_on_the_playlist_it_was_recorded_on() {
    let dir = std::env::temp_dir().join(format!("soundcraft-held-playlist-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let take = dir.join("Take_01.wav");
    std::fs::write(&take, wav_of(48_000)).unwrap();
    let (mut e, t, ids) = long("slip", &[(0, 96_000, 0)]);
    run(&mut e, "clip.edit_lock", json!({"clips": [ids[0].0]}));
    let placed = soundcraft_engine::io::add_recording(&mut e, 12_000, vec![(t, take)], Some(24_000));
    assert_eq!(placed.len(), 1, "the second pass, on its new playlist");
    assert_eq!(e.locked_takes.held.len(), 1, "the first pass is held");
    let track = |e: &Engine| e.session().track(t).unwrap().clone();
    assert_eq!(track(&e).active_playlist, 1);
    let second: Vec<_> = track(&e).playlists[1].clips.iter().map(|c| (c.id, c.start, c.length)).collect();
    e.execute("transport.place_held_takes", &json!({})).unwrap();
    let after = track(&e);
    assert_eq!(after.active_playlist, 1, "the playlist shown stays");
    assert_eq!(after.playlists[1].clips.iter().map(|c| (c.id, c.start, c.length)).collect::<Vec<_>>(), second, "the second pass stays");
    let first: Vec<_> = after.playlists[0].clips.iter().map(|c| (c.start, c.length, c.edit_locked)).collect();
    assert_eq!(first, [(0, 12_000, true), (12_000, 24_000, false), (36_000, 60_000, true)], "the first pass cuts the locked clip");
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
                // The duplicate starts as a copy of the whole main playlist, locked clips included.
                if lock.is_some() {
                    vec![(10_000, 10_000), (25_000, 3_000), (29_000, 5_000)]
                } else {
                    vec![(10_000, 10_000), (25_000, 3_000), (29_000, 1_000), (30_000, 4_000)]
                }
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
    soundcraft_engine::io::save_session_copy(&e, dir.join("copy").join("s.scraft").to_str().unwrap()).unwrap();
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
            MidiTakeEvent { at: 76_800, device: 0, status: 0x90, data1: 60, data2: 100 },
            MidiTakeEvent { at: 79_200, device: 0, status: 0x80, data1: 60, data2: 0 },
        ];
        let take = add_midi_recording(&mut e, range, &note, &[], false);
        assert_eq!(take.clips.len(), 1, "{range:?}");
        let new = e.session().find_clip(take.clips[0]).unwrap().1;
        assert!(new.id != id && !new.muted && (new.start, new.end()) == (range.start, range.end), "{range:?}: {new:?}");
        assert_eq!(e.session().find_clip(id).unwrap().1, &muted, "{range:?}");
    }
}
