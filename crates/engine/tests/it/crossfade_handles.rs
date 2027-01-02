//! A crossfade needs audio past the boundary on at least one side: what Create Fades does when the
//! clips have less than the selection asks for.

use serde_json::json;
use soundcraft_engine::Engine;
use soundcraft_midi::{CtrlEvent, CtrlKind, Note, Sequence};
use soundcraft_model::{Clip, ClipContent, ClipId, Source, SourceId, TrackId};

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

/// Clip A 0..1000 and clip B 1000..2000, butted, each reading its own 2000-frame file. `a_after` is
/// how much file A has after its end, `b_before` how much file B has before its start.
fn butted(a_after: i64, b_before: i64) -> (Engine, TrackId, [ClipId; 2]) {
    let mut e = Engine::default();
    let t = TrackId(e.execute("track.new", &json!({"count": 1})).unwrap()["tracks"][0].as_u64().unwrap());
    let s = e.session_mut();
    s.sources.push(source(1, 2000));
    s.sources.push(source(2, 2000));
    let (a, b) = (s.new_clip_id(), s.new_clip_id());
    let a_offset = 2000 - 1000 - a_after;
    s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips =
        vec![Clip::audio(a, "a", SourceId(1), a_offset, 0, 1000), Clip::audio(b, "b", SourceId(2), b_before, 1000, 1000)];
    (e, t, [a, b])
}

/// (start, end) of A's fade-out and of B's fade-in, absolute.
fn fade_spans(e: &Engine, [a, b]: [ClipId; 2]) -> ((i64, i64), (i64, i64)) {
    let a = e.session().find_clip(a).unwrap().1.clone();
    let b = e.session().find_clip(b).unwrap().1.clone();
    ((a.end() - a.fade_out.len, a.end()), (b.start, b.start + b.fade_in.len))
}

#[test]
fn a_crossfade_between_clips_with_no_audio_past_the_boundary_is_refused() {
    let (mut e, t, _) = butted(0, 0);
    let before = e.session().clone();
    let undo_len = e.undo_history().len();
    let err = e.execute("edit.fades_create", &json!({"tracks": [t.0], "start": 900, "end": 1100})).unwrap_err();
    assert!(err.to_string().contains("crossfade"), "{err}");
    assert_eq!(e.session(), &before);
    assert_eq!(e.undo_history().len(), undo_len);
}

#[test]
fn a_crossfade_with_audio_on_one_side_covers_one_span_on_both_clips() {
    // Only B has audio before its start, so the crossfade can't reach past the boundary into B.
    let (mut e, t, ids) = butted(0, 500);
    let r = e.execute("edit.fades_create", &json!({"tracks": [t.0], "start": 900, "end": 1100})).unwrap();
    let (a_out, b_in) = fade_spans(&e, ids);
    // A fades out over exactly the span B fades in over, so neither plays alone at a dip.
    assert_eq!(a_out, b_in);
    assert!(a_out.0 >= 900 && a_out.1 <= 1100 && a_out.1 > a_out.0, "{a_out:?}");
    assert!(r["shortened"].as_u64().unwrap_or(0) > 0, "{r}");
    // The mirror: only A has audio past its end.
    let (mut e, t, ids) = butted(500, 0);
    let r = e.execute("edit.fades_create", &json!({"tracks": [t.0], "start": 900, "end": 1100})).unwrap();
    let (a_out, b_in) = fade_spans(&e, ids);
    assert_eq!(a_out, b_in);
    assert!(a_out.0 >= 900 && a_out.1 <= 1100 && a_out.1 > a_out.0, "{a_out:?}");
    assert!(r["shortened"].as_u64().unwrap_or(0) > 0, "{r}");
}

#[test]
fn a_crossfade_with_enough_audio_on_both_sides_covers_the_selection() {
    let (mut e, t, ids) = butted(500, 500);
    let r = e.execute("edit.fades_create", &json!({"tracks": [t.0], "start": 900, "end": 1100})).unwrap();
    assert_eq!(fade_spans(&e, ids), ((900, 1100), (900, 1100)));
    assert_eq!(r["shortened"].as_u64().unwrap_or(0), 0, "{r}");
}

#[test]
fn a_range_that_also_makes_a_fade_skips_the_boundary_without_audio_and_says_so() {
    // On a second track the same range starts a clip, so it makes a fade-in there.
    let (mut e, t, [a, b]) = butted(0, 0);
    let t2 = TrackId(e.execute("track.new", &json!({"count": 1})).unwrap()["tracks"][0].as_u64().unwrap());
    let s = e.session_mut();
    let c = s.new_clip_id();
    s.track_mut(t2).and_then(|t| t.playlist_mut()).unwrap().clips = vec![Clip::audio(c, "c", SourceId(1), 0, 900, 1000)];
    let r = e.execute("edit.fades_create", &json!({"tracks": [t.0, t2.0], "start": 900, "end": 1100})).unwrap();
    assert!(r["skipped"].as_u64().unwrap_or(0) > 0, "{r}");
    assert!(e.session().find_clip(c).unwrap().1.fade_in.len > 0);
    let (a, b) = (e.session().find_clip(a).unwrap().1.clone(), e.session().find_clip(b).unwrap().1.clone());
    assert_eq!((a.end(), b.start), (1000, 1000), "the clips stay butted");
    assert_eq!((a.fade_out.len, b.fade_in.len), (0, 0));
}

#[test]
fn a_stretched_clip_counts_its_handles_in_timeline_samples() {
    // A plays its 1000-frame file at half speed, so its 1000 timeline samples use 500 file frames
    // and 1000 timeline samples of audio remain past its end.
    let mut e = Engine::default();
    let t = TrackId(e.execute("track.new", &json!({"count": 1})).unwrap()["tracks"][0].as_u64().unwrap());
    let s = e.session_mut();
    s.sources.push(source(1, 1000));
    s.sources.push(source(2, 2000));
    let (a, b) = (s.new_clip_id(), s.new_clip_id());
    let mut ca = Clip::audio(a, "a", SourceId(1), 0, 0, 1000);
    ca.stretch = 2.0;
    s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips = vec![ca, Clip::audio(b, "b", SourceId(2), 0, 1000, 1000)];
    let r = e.execute("edit.fades_create", &json!({"tracks": [t.0], "start": 900, "end": 1100})).unwrap();
    assert_eq!(r["skipped"].as_u64().unwrap_or(0), 0, "{r}");
    assert_eq!(fade_spans(&e, [a, b]), ((1000, 1100), (1000, 1100)));

    // B plays at half speed from file frame 100: 200 timeline samples of audio before its start.
    let mut e = Engine::default();
    let t = TrackId(e.execute("track.new", &json!({"count": 1})).unwrap()["tracks"][0].as_u64().unwrap());
    let s = e.session_mut();
    s.sources.push(source(1, 1000));
    s.sources.push(source(2, 2000));
    let (a, b) = (s.new_clip_id(), s.new_clip_id());
    let mut cb = Clip::audio(b, "b", SourceId(2), 100, 1000, 1000);
    cb.stretch = 2.0;
    s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips = vec![Clip::audio(a, "a", SourceId(1), 0, 0, 1000), cb];
    let r = e.execute("edit.fades_create", &json!({"tracks": [t.0], "start": 900, "end": 1100})).unwrap();
    assert_eq!(r["skipped"].as_u64().unwrap_or(0), 0, "{r}");
    assert_eq!(fade_spans(&e, [a, b]), ((900, 1000), (900, 1000)));
    let b = e.session().find_clip(b).unwrap().1.clone();
    assert_eq!(b.source_offset(), 50, "B starts 100 timeline samples earlier, 50 file frames");
}

#[test]
fn a_stretched_clip_crossfaded_at_both_ends_stays_inside_its_file() {
    // A 0..1000, B 1000..2000, C 2000..3000. Only B has audio past its edges: it plays its
    // 500-frame file at a third of the speed from frame 100, so 300 timeline samples before its
    // start and 200 after its end. Extending its start by 100 moves the offset by a rounded 33
    // frames, which leaves 199 timeline samples after its end, not 200.
    let mut e = Engine::default();
    let t = TrackId(e.execute("track.new", &json!({"count": 1})).unwrap()["tracks"][0].as_u64().unwrap());
    let s = e.session_mut();
    s.sources.push(source(1, 1000));
    s.sources.push(source(2, 500));
    let (a, b, c) = (s.new_clip_id(), s.new_clip_id(), s.new_clip_id());
    let mut cb = Clip::audio(b, "b", SourceId(2), 100, 1000, 1000);
    cb.stretch = 3.0;
    s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips =
        vec![Clip::audio(a, "a", SourceId(1), 0, 0, 1000), cb, Clip::audio(c, "c", SourceId(1), 0, 2000, 1000)];
    e.execute("edit.fades_create", &json!({"tracks": [t.0], "start": 900, "end": 2300})).unwrap();
    let b = e.session().find_clip(b).unwrap().1.clone();
    assert_eq!((b.start, b.source_offset()), (900, 67));
    // The last sample B plays has to come from inside its file: offset + rel / stretch < 500.
    assert!(b.source_offset() + (b.length - 1) / 3 < 500, "B reads past its file: {b:?}");
    assert_eq!(b.end(), 2199);
}

/// The last file frame a clip plays from (the mixer reads `offset + rel / stretch`).
fn last_frame(c: &Clip) -> i64 {
    (c.source_offset() as f64 + (c.length - 1) as f64 / c.stretch).floor() as i64
}

/// A 0..1000 with no audio past its end, butted against B at 1000 that plays `frames` frames
/// stretched by `stretch` from `offset`; Create Fades over 900..1100 gives back B.
fn extend_b(stretch: f64, offset: i64, length: i64, frames: u64) -> Clip {
    let mut e = Engine::default();
    let t = TrackId(e.execute("track.new", &json!({"count": 1})).unwrap()["tracks"][0].as_u64().unwrap());
    let s = e.session_mut();
    s.sources.push(source(1, 1000));
    s.sources.push(source(2, frames));
    let (a, b) = (s.new_clip_id(), s.new_clip_id());
    let mut cb = Clip::audio(b, "b", SourceId(2), offset, 1000, length);
    cb.stretch = stretch;
    s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips = vec![Clip::audio(a, "a", SourceId(1), 0, 0, 1000), cb];
    // Refused when B has no audio before its start either; B is then left as it was.
    let _ = e.execute("edit.fades_create", &json!({"tracks": [t.0], "start": 900, "end": 1100}));
    e.session().find_clip(b).unwrap().1.clone()
}

#[test]
fn extending_a_stretched_clip_start_keeps_its_end_inside_its_file() {
    // B plays its 433-frame file at a third of the speed from frame 99 and ends on frame 432.
    // Extending its start by the full 100 would move the offset by a rounded 33 frames, to 66,
    // and its last sample would come from frame 433, past the file.
    let b = extend_b(3.0, 99, 1002, 433);
    assert!(last_frame(&b) < 433, "B reads past its file: {b:?}");
    assert!(b.start < 1000 && b.fade_in.len == 1000 - b.start, "B still crossfades into A: {b:?}");
}

#[test]
fn extending_a_stretched_clip_start_never_leaves_its_file() {
    for stretch in [0.5, 0.75, 1.0, 1.5, 2.0, 2.5, 3.0, 7.0 / 3.0] {
        for offset in [0, 1, 2, 33, 34, 99, 100] {
            for length in [1000, 1001, 1002, 1003] {
                // Files that end on B's last frame, or one frame later.
                let tight = (offset as f64 + (length - 1) as f64 / stretch).floor() as u64 + 1;
                for frames in [tight, tight + 1] {
                    let b = extend_b(stretch, offset, length, frames);
                    assert!(
                        b.source_offset() >= 0 && last_frame(&b) < frames as i64,
                        "stretch {stretch}, offset {offset}, length {length}, {frames} frames: {b:?}"
                    );
                    assert_eq!(b.end(), 1000 + length, "B keeps its end");
                }
            }
        }
    }
}

#[test]
fn a_fast_clip_whose_file_ends_inside_a_sample_s_span_counts_that_sample_as_handle() {
    // A plays 500 timeline samples at double speed from a 1001-frame file: the sample at 500 reads
    // frame 1000, the file's last, so one sample of audio remains past A's end.
    let mut e = Engine::default();
    let t = TrackId(e.execute("track.new", &json!({"count": 1})).unwrap()["tracks"][0].as_u64().unwrap());
    let s = e.session_mut();
    s.sources.push(source(1, 1001));
    s.sources.push(source(2, 1000));
    let (a, b) = (s.new_clip_id(), s.new_clip_id());
    let mut ca = Clip::audio(a, "a", SourceId(1), 0, 0, 500);
    ca.stretch = 0.5;
    s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips = vec![ca, Clip::audio(b, "b", SourceId(2), 0, 500, 500)];
    let r = e.execute("edit.fades_create", &json!({"tracks": [t.0], "start": 400, "end": 600})).unwrap();
    assert_eq!(r["skipped"].as_u64().unwrap_or(0), 0, "{r}");
    assert_eq!(fade_spans(&e, [a, b]), ((500, 501), (500, 501)));
    let ca = e.session().find_clip(a).unwrap().1.clone();
    assert!(last_frame(&ca) < 1001, "A reads past its file: {ca:?}");
}

/// #3777: Create Fades once more, with another shape or another selection, keeps both clips fading over one span.
#[test]
fn creating_a_crossfade_again_keeps_both_fades_on_one_span() {
    for (a_after, b_before, first) in [(500, 0, (1000, 1100)), (0, 500, (900, 1000)), (500, 500, (900, 1100))] {
        let (mut e, t, ids) = butted(a_after, b_before);
        let mut create = |start: i64, end: i64, shape: &str| {
            let r = e.execute("edit.fades_create", &json!({"tracks": [t.0], "start": start, "end": end, "shape": shape})).unwrap();
            let clip = |id| e.session().find_clip(id).unwrap().1;
            assert_eq!(clip(ids[0]).fade_out.shape, clip(ids[1]).fade_in.shape);
            assert_eq!(r["fades"], 1, "one crossfade: {r}");
            (fade_spans(&e, ids), r["shortened"].as_u64().unwrap())
        };
        let short = u64::from(a_after == 0 || b_before == 0);
        assert_eq!(create(900, 1100, "linear"), ((first, first), short));
        assert_eq!(create(900, 1100, "s-curve"), ((first, first), short), "the same selection");
        assert_eq!(create(first.0, first.1, "linear"), ((first, first), 0), "just the crossfade");
        // A wider selection makes it longer where there is audio.
        let wide = (if b_before > 0 { 800 } else { 1000 }, if a_after > 0 { 1300 } else { 1000 });
        assert_eq!(create(800, 1300, "linear"), ((wide, wide), short), "a wider selection");
        for id in ids {
            let c = e.session().find_clip(id).unwrap().1;
            assert!(c.source_offset() >= 0 && last_frame(c) < 2000, "inside its file: {c:?}");
        }
        assert_eq!((span(&e, ids[0]).0, span(&e, ids[1]).1), (0, 2000), "the outer edges stay");
    }
}

/// Also where the crossfade takes up the whole of the second clip, so both end together.
#[test]
fn a_crossfade_over_the_whole_second_clip_can_be_made_again() {
    let (mut e, t, ids) = butted(1000, 0);
    for shape in ["linear", "s-curve"] {
        e.execute("edit.fades_create", &json!({"tracks": [t.0], "start": 900, "end": 2000, "shape": shape})).unwrap();
        assert_eq!(fade_spans(&e, ids), ((1000, 2000), (1000, 2000)), "{shape}");
    }
}

/// Whole clips selected in a row, to give their crossfades another shape: each keeps its length.
#[test]
fn a_selection_of_whole_clips_changes_only_the_shape_of_their_crossfades() {
    let (mut e, t, ids) = row(&[(0, 1000), (1000, 2000), (2000, 3000)]);
    let mut create = |start: i64, end: i64, shape: &str| {
        e.execute("edit.fades_create", &json!({"tracks": [t.0], "start": start, "end": end, "shape": shape})).unwrap();
        let clip = |id| e.session().find_clip(id).unwrap().1;
        assert_eq!(clip(ids[0]).fade_out.shape, clip(ids[1]).fade_in.shape);
        ([fade_spans(&e, [ids[0], ids[1]]), fade_spans(&e, [ids[1], ids[2]])], clip(ids[2]).fade_in.shape)
    };
    create(990, 1010, "linear");
    let (made, linear) = create(1990, 2010, "linear");
    let (again, curved) = create(0, 3000, "s-curve");
    assert_eq!(again, made);
    assert_ne!(curved, linear);
    // One that begins inside the first clip makes the first crossfade longer, and leaves the second.
    let (longer, _) = create(900, 3000, "linear");
    assert!(longer[0].0.0 < made[0].0.0 && longer[0].0.1 == made[0].0.1, "{longer:?}");
    assert_eq!(longer[1], made[1]);
}

/// Fade to Start is about one clip: the crossfade at its start isn't made longer.
#[test]
fn fade_to_start_does_not_extend_the_clip_before() {
    let (mut e, t, [a, b]) = butted(500, 0);
    e.execute("edit.fades_create", &json!({"tracks": [t.0], "start": 900, "end": 1100})).unwrap();
    let s = e.session_mut();
    s.edit.selected_tracks = vec![t];
    s.edit.selection = soundcraft_time::Range::new(1300, 1400);
    e.execute("edit.fade_to_start", &json!({})).unwrap();
    assert_eq!((span(&e, a), span(&e, b)), ((0, 1100), (1000, 2000)));
    assert_eq!(e.session().find_clip(b).unwrap().1.fade_in.len, 300);
}

/// A clip that lies on top of a longer one is no neighbour to crossfade with.
#[test]
fn a_clip_inside_another_gets_no_crossfade() {
    let (mut e, t, ids) = row(&[(0, 10_000), (4_000, 6_000)]);
    let before = ids.iter().map(|id| span(&e, *id)).collect::<Vec<_>>();
    let _ = e.execute("edit.fades_create", &json!({"tracks": [t.0], "start": 3_000, "end": 10_000}));
    assert_eq!(ids.iter().map(|id| span(&e, *id)).collect::<Vec<_>>(), before);
    // Both end together, each with a short fade of its own: no crossfade either.
    let (mut e, t, ids) = row(&[(0, 10_000), (4_000, 10_000)]);
    for (id, out) in [(ids[0], true), (ids[1], false)] {
        let c = e.session_mut().track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips.iter_mut().find(|c| c.id == id).unwrap();
        if out { c.fade_out.len = 500 } else { c.fade_in.len = 500 }
    }
    let _ = e.execute("edit.fades_create", &json!({"tracks": [t.0], "start": 0, "end": 10_000}));
    let clip = |id| e.session().find_clip(id).unwrap().1;
    assert_eq!((clip(ids[0]).fade_out.len, clip(ids[1]).fade_in.len), (500, 500));
}

/// The later clip has the lower id, as when a clip is pasted in front of one that was there.
fn pasted_in_front() -> (Engine, TrackId, [ClipId; 2]) {
    let (mut e, t, [low, high]) = butted(1000, 1000);
    for clip in &mut e.session_mut().track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips {
        clip.id = if clip.id == low { high } else { low };
    }
    (e, t, [high, low])
}

/// Deletes the fades between clips that cover 0..2000 and checks that they still do, each in its place.
fn assert_deleting_the_fades_leaves_no_hole(e: &mut Engine, t: TrackId, [a, b]: [ClipId; 2]) {
    e.execute("edit.fades_delete", &json!({"tracks": [t.0], "start": 0, "end": 1500})).unwrap();
    let clip = |id| e.session().find_clip(id).unwrap().1.range();
    let (a, b) = (clip(a), clip(b));
    assert_eq!((a.start, b.end), (0, 2000), "{a:?} {b:?}");
    assert_eq!(a.end, b.start, "{a:?} {b:?}");
}

#[test]
fn a_crossfade_over_a_whole_clip_can_be_deleted_again() {
    let (mut e, t, [a, b]) = pasted_in_front();
    e.execute("edit.fades_create", &json!({"tracks": [t.0], "start": 0, "end": 1500})).unwrap();
    let order: Vec<_> = e.session().track(t).unwrap().clips().iter().map(|c| c.id).collect();
    e.session_mut().track_mut(t).and_then(|t| t.playlist_mut()).unwrap().sort();
    let sorted: Vec<_> = e.session().track(t).unwrap().clips().iter().map(|c| c.id).collect();
    assert_eq!((&order, &sorted), (&vec![a, b], &vec![a, b]), "opening the saved song sorts the clips");
    assert_deleting_the_fades_leaves_no_hole(&mut e, t, [a, b]);
}

/// Songs from before have crossfades whose clips start together.
#[test]
fn a_crossfade_whose_clips_start_together_can_be_deleted() {
    let (mut e, t, [a, b]) = pasted_in_front();
    let s = e.session_mut();
    let first = s.find_clip_mut(a).unwrap();
    first.length = 1500;
    first.fade_out.len = 1500;
    let second = s.find_clip_mut(b).unwrap();
    *second = Clip::audio(b, "b", SourceId(2), 0, 0, 2000);
    second.fade_in.len = 1500;
    assert_deleting_the_fades_leaves_no_hole(&mut e, t, [a, b]);
}

/// A track with clips at the given (start, end), all from the middle of one long file.
fn row(spans: &[(i64, i64)]) -> (Engine, TrackId, Vec<ClipId>) {
    let mut e = Engine::default();
    let t = TrackId(e.execute("track.new", &json!({"count": 1})).unwrap()["tracks"][0].as_u64().unwrap());
    let s = e.session_mut();
    s.sources.push(source(1, 400_000));
    let ids: Vec<_> = spans.iter().map(|_| s.new_clip_id()).collect();
    s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips =
        ids.iter().zip(spans).map(|(id, (a, b))| Clip::audio(*id, "c", SourceId(1), 100_000 + a, *a, b - a)).collect();
    (e, t, ids)
}

fn span(e: &Engine, id: ClipId) -> (i64, i64) {
    let r = e.session().find_clip(id).unwrap().1.range();
    (r.start, r.end)
}

fn delete_all_fades(e: &mut Engine, t: TrackId) {
    e.execute("edit.fades_delete", &json!({"tracks": [t.0], "start": 0, "end": 400_000})).unwrap();
}

#[test]
fn deleting_fades_keeps_a_clip_dropped_onto_a_locked_one() {
    for lock in ["clip.time_lock", "clip.edit_lock"] {
        // In the middle, at the start and at the end of the locked clip.
        for to in [30_000, 0, 84_000] {
            let (mut e, t, ids) = row(&[(0, 96_000), (120_000, 132_000)]);
            e.execute(lock, &json!({"clips": [ids[0].0]})).unwrap();
            e.execute("edit.move_clips", &json!({"clips": [ids[1].0], "by": to - 120_000})).unwrap();
            assert_eq!(span(&e, ids[1]), (to, to + 12_000), "the clip lies on the locked one");
            delete_all_fades(&mut e, t);
            assert_eq!((span(&e, ids[0]), span(&e, ids[1])), ((0, 96_000), (to, to + 12_000)), "{lock}");
        }
    }
}

/// A short clip dropped right before a long locked crossfade: the first clip covers it and goes on into the next one.
#[test]
fn deleting_fades_keeps_a_clip_dropped_right_before_a_locked_crossfade() {
    let (mut e, t, ids) = row(&[(0, 78_000), (78_000, 120_000), (130_000, 142_000)]);
    e.execute("edit.fades_create", &json!({"tracks": [t.0], "start": 60_000, "end": 96_000})).unwrap();
    e.execute("clip.time_lock", &json!({"clips": [ids[0].0, ids[1].0]})).unwrap();
    e.execute("edit.move_clips", &json!({"clips": [ids[2].0], "by": -82_000})).unwrap();
    assert_eq!([span(&e, ids[0]), span(&e, ids[1]), span(&e, ids[2])], [(0, 96_000), (60_000, 120_000), (48_000, 60_000)]);
    delete_all_fades(&mut e, t);
    assert_eq!([span(&e, ids[0]), span(&e, ids[1]), span(&e, ids[2])], [(0, 78_000), (78_000, 120_000), (48_000, 60_000)]);
}

#[test]
fn deleting_fades_keeps_a_crossfaded_clip_trimmed_to_lie_inside_the_other() {
    let (mut e, t, ids) = row(&[(0, 10_000), (10_000, 20_000)]);
    e.execute("edit.fades_create", &json!({"tracks": [t.0], "start": 5_000, "end": 18_000})).unwrap();
    e.execute("edit.trim_clip", &json!({"clip": ids[1].0, "end": 14_000})).unwrap();
    assert_eq!((span(&e, ids[0]), span(&e, ids[1])), ((0, 18_000), (5_000, 14_000)));
    delete_all_fades(&mut e, t);
    assert_eq!((span(&e, ids[0]), span(&e, ids[1])), ((0, 18_000), (5_000, 14_000)));
}

/// A crossfade next to a clip that lies inside is trimmed back as always.
#[test]
fn deleting_a_crossfade_ignores_a_clip_inside_one_of_its_clips() {
    let (mut e, t, ids) = row(&[(0, 50_000), (50_000, 90_000), (120_000, 125_000)]);
    e.execute("edit.fades_create", &json!({"tracks": [t.0], "start": 48_000, "end": 52_000})).unwrap();
    e.execute("clip.time_lock", &json!({"clips": [ids[0].0]})).unwrap();
    e.execute("edit.move_clips", &json!({"clips": [ids[2].0], "by": -100_000})).unwrap();
    delete_all_fades(&mut e, t);
    assert_eq!([span(&e, ids[0]), span(&e, ids[1]), span(&e, ids[2])], [(0, 50_000), (50_000, 90_000), (20_000, 25_000)]);
}

/// Both clips have short fades of their own, as after fading every clip of a track.
#[test]
fn deleting_fades_keeps_clips_that_share_an_edge_and_have_fades_of_their_own() {
    // At the start and at the end of the locked clip, and all over it.
    for (length, to) in [(12_000, 0), (12_000, 84_000), (96_000, 0)] {
        let (mut e, t, ids) = row(&[(0, 96_000), (120_000, 120_000 + length)]);
        for id in &ids {
            for side in ["in", "out"] {
                e.execute("edit.fades_create", &json!({"clip": id.0, "side": side, "length": 500})).unwrap();
            }
        }
        e.execute("clip.time_lock", &json!({"clips": [ids[0].0]})).unwrap();
        e.execute("edit.move_clips", &json!({"clips": [ids[1].0], "by": to - 120_000})).unwrap();
        delete_all_fades(&mut e, t);
        assert_eq!((span(&e, ids[0]), span(&e, ids[1])), ((0, 96_000), (to, to + length)));
    }
}

/// A crossfade next to a clip dropped onto the start or the end of one of its clips.
#[test]
fn deleting_a_crossfade_ignores_a_clip_at_the_edge_of_one_of_its_clips() {
    for to in [48_000, 47_000] {
        let (mut e, t, ids) = row(&[(0, 50_000), (50_000, 90_000), (120_000, 125_000)]);
        e.execute("edit.fades_create", &json!({"tracks": [t.0], "start": 48_000, "end": 52_000})).unwrap();
        e.execute("clip.time_lock", &json!({"clips": [ids[0].0, ids[1].0]})).unwrap();
        e.execute("edit.move_clips", &json!({"clips": [ids[2].0], "by": to - 120_000})).unwrap();
        assert_eq!((span(&e, ids[0]), span(&e, ids[1])), ((0, 52_000), (48_000, 90_000)));
        delete_all_fades(&mut e, t);
        assert_eq!([span(&e, ids[0]), span(&e, ids[1]), span(&e, ids[2])], [(0, 50_000), (50_000, 90_000), (to, to + 5_000)]);
    }
}

/// The crossfade reaches the end of the second clip, so both end together.
#[test]
fn a_crossfade_whose_clips_end_together_can_be_deleted() {
    let (mut e, t, ids) = row(&[(0, 10_000), (10_000, 20_000)]);
    e.execute("edit.fades_create", &json!({"tracks": [t.0], "start": 8_000, "end": 20_000})).unwrap();
    assert_eq!((span(&e, ids[0]), span(&e, ids[1])), ((0, 20_000), (8_000, 20_000)));
    delete_all_fades(&mut e, t);
    assert_eq!((span(&e, ids[0]), span(&e, ids[1])), ((0, 14_000), (14_000, 20_000)));
}

/// Two MIDI clips that overlap: the later one gives up its first half of the overlap, and what it still plays stays put.
#[test]
fn deleting_fades_leaves_midi_notes_where_they_play() {
    let mut e = Engine::default();
    let t = TrackId(e.execute("track.new", &json!({"count": 1, "kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap());
    let note = |start| Note { pitch: 60, velocity: 90, release_velocity: 64, channel: 0, start, length: 100 };
    let pedal = |tick| CtrlEvent { tick, channel: 0, kind: CtrlKind::Cc(64), value: 127 };
    let s = e.session_mut();
    // A tick is 25 samples at 48 kHz and 120 BPM.
    let samples = |ticks: i64| ticks * 25;
    let (start, middle, end, last) = (samples(960), samples(1920), samples(2880), samples(7680));
    let sequence = Sequence { notes: vec![note(480), note(1440), note(3840)], ctrls: vec![pedal(1440)], ..Default::default() };
    let (a, b) = (s.new_clip_id(), s.new_clip_id());
    s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips =
        vec![Clip::midi(a, "a", 0, end, Sequence::default()), Clip::midi(b, "b", start, last - start, sequence)];
    // Where the later clip's notes and pedal play in the session.
    let plays = |e: &Engine| {
        let s = e.session();
        let clip = s.find_clip(b).unwrap().1;
        let from = s.tempo.samples_to_ticks(clip.start, s.sample_rate);
        let ClipContent::Midi { sequence } = &clip.content else { panic!("not MIDI") };
        (sequence.notes.iter().map(|n| from + n.start).collect::<Vec<_>>(), sequence.ctrls.iter().map(|c| from + c.tick).collect::<Vec<_>>())
    };
    let before = plays(&e);
    delete_all_fades(&mut e, t);
    assert_eq!((span(&e, a), span(&e, b)), ((0, middle), (middle, last)));
    assert_eq!(plays(&e), (before.0[1..].to_vec(), before.1.clone()));
    e.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(plays(&e), before);
}
