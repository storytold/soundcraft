//! Automation Follows Edit outside Shuffle: a clip's automation goes where the clip goes, and the
//! place it leaves keeps a straight line between the values at its edges.

use serde_json::{Value, json};
use soundcraft_engine::Engine;
use soundcraft_model::{AutoParam, Clip, ClipContent, ClipId, Source, SourceId, TrackId};

const CLIP: (i64, i64) = (48_000, 96_000);
/// Volume breakpoints: a dip inside the clip, back up after it.
const POINTS: [(i64, f64); 4] = [(0, 0.0), (60_000, -20.0), (84_000, -20.0), (120_000, 0.0)];
/// Where the clip's samples are checked, from its start.
const OFFSETS: [i64; 4] = [0, 12_000, 24_000, 47_999];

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

fn run(e: &mut Engine, id: &str, p: Value) {
    e.execute(id, &p).unwrap();
}

/// One clip over `CLIP` on a long file, the `POINTS` curve, Slip mode, with Automation Follows Edit `follow`.
fn setup(follow: bool) -> (Engine, TrackId, ClipId) {
    let mut e = Engine::default();
    let t = TrackId(e.execute("track.new", &json!({"count": 1})).unwrap()["tracks"][0].as_u64().unwrap());
    let s = e.session_mut();
    s.sources.push(source(8, 10_000_000));
    let id = s.new_clip_id();
    s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips = vec![Clip::audio(id, "c", SourceId(8), 0, CLIP.0, CLIP.1 - CLIP.0)];
    s.edit.automation_follows_edit = follow;
    run(&mut e, "edit.mode", json!({"mode": "slip"}));
    for (at, v) in POINTS {
        run(&mut e, "automation.set_point", json!({"track": t.0, "param": "volume", "at": at, "value": v}));
    }
    (e, t, id)
}

fn value(e: &Engine, t: TrackId, at: i64) -> f32 {
    e.session().track(t).unwrap().lane(&AutoParam::Volume).unwrap().value_at(at, 0.0)
}

fn points(e: &Engine, t: TrackId) -> Vec<(i64, f32)> {
    e.session().track(t).unwrap().lane(&AutoParam::Volume).map(|l| l.points.iter().map(|p| (p.at, p.value)).collect()).unwrap_or_default()
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-3
}

/// The span lost its points and is a straight line between the curve's values at its edges.
fn assert_flat(e: &Engine, t: TrackId, (start, end): (i64, i64), edges: (f32, f32), what: &str) {
    assert!(points(e, t).iter().all(|(at, _)| *at <= start || *at >= end), "{what}: points left inside {:?}", points(e, t));
    assert!(close(value(e, t, start), edges.0) && close(value(e, t, end), edges.1), "{what}: edge values changed");
    let mid = value(e, t, start + (end - start) / 2);
    assert!(close(mid, (edges.0 + edges.1) / 2.0), "{what}: {mid} is not halfway between the edge values {edges:?}");
}

#[test]
fn a_slip_move_takes_the_clips_automation_and_leaves_a_line_behind() {
    let (mut e, t, id) = setup(true);
    let heard: Vec<f32> = OFFSETS.iter().map(|o| value(&e, t, CLIP.0 + o)).collect();
    let edges = (value(&e, t, CLIP.0), value(&e, t, CLIP.1));
    let outside: Vec<(i64, f32)> = [10_000, 47_999, 100_000, 150_000, 191_999, 240_000, 300_000].iter().map(|&at| (at, value(&e, t, at))).collect();
    let before = points(&e, t);
    let to = 192_000;
    run(&mut e, "edit.move_clips", json!({"clips": [id.0], "by": to - CLIP.0}));
    for (o, h) in OFFSETS.iter().zip(&heard) {
        assert!(close(value(&e, t, to + o), *h), "the moved clip hears {} at offset {o}, it heard {h}", value(&e, t, to + o));
    }
    assert_flat(&e, t, CLIP, edges, "old span");
    for (at, v) in &outside {
        assert!(close(value(&e, t, *at), *v), "the curve at {at} changed from {v} to {}", value(&e, t, *at));
    }
    assert!(e.undo());
    assert_eq!(points(&e, t), before, "one undo step puts the curve back");
}

/// The volume of track `t` at `at`: of its fader while the lane has no points.
fn heard(e: &Engine, t: TrackId, at: i64) -> f32 {
    let fader = e.session().track(t).unwrap().mixer.volume_db;
    if points(e, t).is_empty() { fader } else { value(e, t, at) }
}

/// A copy made by dragging plays at its clip's level and everything around it at the level it had, as after Copy and
/// Paste to the same place: also on a track without automation, where the copy's first point set the level of it all.
#[test]
fn a_dragged_copy_brings_its_curve_and_keeps_the_level_around_it() {
    const AT: i64 = 192_000;
    let ends = CLIP.1 - CLIP.0;
    // A ride inside the clip, a level set before it, and a ramp that goes over it.
    for curve in [&POINTS[..], &[(0, -12.0)], &[(0, -10.0), (480_000, -30.0)]] {
        for (mode, to_other, ride) in
            [("slip", false, false), ("slip", true, false), ("slip", true, true), ("grid", true, false), ("spot", true, false)]
        {
            let what = format!("{mode}, {curve:?}, other track: {to_other}, with a ride of its own: {ride}");
            let after = |paste: bool| {
                let (mut e, from, id) = setup(true);
                let other = TrackId(e.execute("track.new", &json!({"count": 1})).unwrap()["tracks"][0].as_u64().unwrap());
                let s = e.session_mut();
                s.track_mut(from).unwrap().lane_mut(&AutoParam::Volume).points.clear();
                s.track_mut(other).unwrap().mixer.volume_db = -3.0;
                for (at, v) in curve {
                    run(&mut e, "automation.set_point", json!({"track": from.0, "param": "volume", "at": at, "value": v}));
                }
                for (at, v) in [(0, -6.0), (400_000, 0.0)].into_iter().filter(|_| ride) {
                    run(&mut e, "automation.set_point", json!({"track": other.0, "param": "volume", "at": at, "value": v}));
                }
                run(&mut e, "edit.mode", json!({"mode": mode}));
                let to = if to_other { other } else { from };
                let was = e.session().tracks.clone();
                let own = [0, 12_000, 24_000, ends - 1].map(|o| (AT + o, heard(&e, from, CLIP.0 + o)));
                let around = [0, 60_000, AT - 1, AT + ends, AT + ends + 1, 500_000].map(|at| (at, heard(&e, to, at)));
                if paste {
                    run(&mut e, "edit.copy", json!({"tracks": [from.0], "start": CLIP.0, "end": CLIP.1}));
                    run(&mut e, "edit.paste", json!({"tracks": [to.0], "at": AT}));
                } else {
                    run(&mut e, "edit.move_clips", json!({"clips": [id.0], "by": AT - CLIP.0, "track": to.0, "copy": true}));
                    for (at, v) in own.into_iter().chain(around) {
                        assert!(close(heard(&e, to, at), v), "{what}: {} dB at {at}, not {v}", heard(&e, to, at));
                    }
                }
                let now = points(&e, to);
                assert!(e.undo() && e.session().tracks == was, "{what}: one undo takes it all back");
                now
            };
            assert_eq!(after(false), after(true), "{what}: as a paste");
        }
    }
}

#[test]
fn a_slip_clear_leaves_a_line_between_the_clip_edges() {
    for by_id in [true, false] {
        let (mut e, t, id) = setup(true);
        let edges = (value(&e, t, CLIP.0), value(&e, t, CLIP.1));
        let outside: Vec<(i64, f32)> = [10_000, 47_999, 100_000, 150_000].iter().map(|&at| (at, value(&e, t, at))).collect();
        if by_id {
            run(&mut e, "edit.clear", json!({"clips": [id.0], "tracks": [t.0], "start": 0}));
        } else {
            run(&mut e, "edit.clear", json!({"tracks": [t.0], "start": CLIP.0, "end": CLIP.1}));
        }
        assert_flat(&e, t, CLIP, edges, if by_id { "clear by clip" } else { "clear range" });
        for (at, v) in &outside {
            assert!(close(value(&e, t, *at), *v), "the curve at {at} changed");
        }
    }
}

#[test]
fn a_slip_insert_silence_keeps_the_curve_around_the_range() {
    let (mut e, t, _) = setup(true);
    let silence = (72_000, 96_000);
    let edges = (value(&e, t, silence.0), value(&e, t, silence.1));
    let outside = [54_000, 66_000, 71_999, 100_000, 150_000].map(|at| (at, value(&e, t, at)));
    run(&mut e, "edit.insert_silence", json!({"tracks": [t.0], "start": silence.0, "end": silence.1}));
    assert_flat(&e, t, silence, edges, "insert silence");
    for (at, v) in outside {
        assert!(close(value(&e, t, at), v), "the curve at {at} changed from {v} to {}", value(&e, t, at));
    }
}

/// The locked clip stays whole, so the curve it hears does too.
#[test]
fn a_slip_insert_silence_over_a_locked_clip_leaves_the_curve_under_it_alone() {
    let (mut e, t, id) = setup(true);
    run(&mut e, "clip.edit_lock", json!({"clips": [id.0]}));
    let heard = OFFSETS.map(|o| value(&e, t, CLIP.0 + o));
    run(&mut e, "edit.insert_silence", json!({"tracks": [t.0], "start": 72_000, "end": 130_000}));
    for (o, h) in OFFSETS.iter().zip(heard) {
        assert!(close(value(&e, t, CLIP.0 + o), h), "the locked clip hears {} at offset {o}, it heard {h}", value(&e, t, CLIP.0 + o));
    }
}

/// Cut of a clip by its id carries the curve under it as a cut of its range does.
#[test]
fn a_slip_cut_of_a_clip_by_id_carries_its_curve() {
    let (mut e, t, id) = setup(true);
    let heard = OFFSETS.map(|o| value(&e, t, CLIP.0 + o));
    let edges = (value(&e, t, CLIP.0), value(&e, t, CLIP.1));
    run(&mut e, "edit.cut", json!({"clips": [id.0]}));
    assert_flat(&e, t, CLIP, edges, "cut clip");
    let outside = [199_999, 248_000].map(|at| (at, value(&e, t, at)));
    run(&mut e, "edit.paste", json!({"tracks": [t.0], "at": 200_000}));
    for (o, h) in OFFSETS.iter().zip(heard) {
        assert!(close(value(&e, t, 200_000 + o), h), "the pasted clip hears {} at offset {o}, it heard {h}", value(&e, t, 200_000 + o));
    }
    for (at, v) in outside {
        assert!(close(value(&e, t, at), v), "the curve at {at} changed");
    }
}

#[test]
fn a_slip_cut_and_paste_carries_the_curve_and_keeps_the_rest() {
    let (mut e, t, _) = setup(true);
    let cut = (72_000, 96_000);
    let heard: Vec<f32> = [0, 12_000, 23_999].iter().map(|o| value(&e, t, cut.0 + o)).collect();
    let edges = (value(&e, t, cut.0), value(&e, t, cut.1));
    run(&mut e, "edit.cut", json!({"tracks": [t.0], "start": cut.0, "end": cut.1}));
    assert_flat(&e, t, cut, edges, "cut range");
    let at = 200_000;
    let outside = [(at - 1, value(&e, t, at - 1)), (at + 24_000, value(&e, t, at + 24_000)), (100_000, value(&e, t, 100_000))];
    run(&mut e, "edit.paste", json!({"tracks": [t.0], "at": at}));
    for (o, h) in [0, 12_000, 23_999].iter().zip(&heard) {
        assert!(close(value(&e, t, at + o), *h), "the pasted curve at offset {o} is {}, the cut range had {h}", value(&e, t, at + o));
    }
    for (p, v) in outside {
        assert!(close(value(&e, t, p), v), "the curve at {p} changed from {v} to {}", value(&e, t, p));
    }
}

#[test]
fn a_slip_paste_over_a_locked_clip_leaves_the_curve_under_it_alone() {
    // A locked clip over [300k, 348k) with points under it; the paste lands over its tail, so the
    // pasted curve is written only past the clip's end.
    for time in [true, false] {
        let what = format!("{} lock", if time { "time" } else { "edit" });
        let (mut e, t, _) = setup(true);
        let s = e.session_mut();
        let other = s.new_clip_id();
        s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips.push(Clip::audio(other, "d", SourceId(8), 300_000, 300_000, 48_000));
        for (at, v) in [(310_000, -5.0), (330_000, -15.0)] {
            run(&mut e, "automation.set_point", json!({"track": t.0, "param": "volume", "at": at, "value": v}));
        }
        lock(&mut e, other, time);
        run(&mut e, "edit.copy", json!({"tracks": [t.0], "start": CLIP.0, "end": CLIP.1}));
        let at = 320_000;
        let under: Vec<(i64, f32)> = (300_000..348_000).step_by(4_000).chain([347_999]).map(|p| (p, value(&e, t, p))).collect();
        let kept: Vec<(i64, f32)> = points(&e, t).into_iter().filter(|(p, _)| (300_000..348_000).contains(p)).collect();
        let heard: Vec<(i64, f32)> = (28_000..CLIP.1 - CLIP.0).step_by(1_000).map(|o| (o, value(&e, t, CLIP.0 + o))).collect();
        let before = points(&e, t);
        run(&mut e, "edit.paste", json!({"tracks": [t.0], "at": at}));
        assert!(e.session().find_clip(other).is_some_and(|(_, c)| (c.start, c.end()) == (300_000, 348_000)), "{what}: the locked clip stays whole");
        for (p, v) in &under {
            assert!(close(value(&e, t, *p), *v), "{what}: under the locked clip, {p} reads {} instead of {v}", value(&e, t, *p));
        }
        for p in &kept {
            assert!(points(&e, t).contains(p), "{what}: the point {p:?} under the locked clip went: {:?}", points(&e, t));
        }
        for (o, h) in &heard {
            assert!(close(value(&e, t, at + o), *h), "{what}: past the locked clip, {} reads {} instead of {h}", at + o, value(&e, t, at + o));
        }
        run(&mut e, "edit.undo", json!({}));
        assert_eq!(points(&e, t), before, "{what}: one undo puts the curve back");
    }
}

#[test]
fn a_slip_paste_of_a_locked_clip_still_writes_its_curve() {
    // The locked copy that a paste lands is its own clip: it holds nothing back.
    for time in [true, false] {
        let (mut e, t, id) = setup(true);
        lock(&mut e, id, time);
        run(&mut e, "edit.copy", json!({"tracks": [t.0], "start": CLIP.0, "end": CLIP.1}));
        let at = 200_000;
        let heard: Vec<(i64, f32)> = OFFSETS.iter().map(|&o| (o, value(&e, t, CLIP.0 + o))).collect();
        run(&mut e, "edit.paste", json!({"tracks": [t.0], "at": at}));
        for (o, h) in &heard {
            assert!(close(value(&e, t, at + o), *h), "the pasted copy hears {} at offset {o}, it heard {h}", value(&e, t, at + o));
        }
    }
}

#[test]
fn without_automation_follows_edit_slip_edits_leave_the_curve() {
    let (mut e, t, id) = setup(false);
    let before = points(&e, t);
    run(&mut e, "edit.move_clips", json!({"clips": [id.0], "by": 144_000}));
    run(&mut e, "edit.cut", json!({"tracks": [t.0], "start": 190_000, "end": 200_000}));
    run(&mut e, "edit.paste", json!({"tracks": [t.0], "at": 400_000}));
    run(&mut e, "edit.clear", json!({"clips": [id.0], "tracks": [t.0], "start": 0}));
    assert_eq!(points(&e, t), before);
}

#[test]
fn shuffle_shift_nudge_and_paste_leave_the_curve_as_before() {
    let (mut e, t, id) = setup(true);
    run(&mut e, "edit.mode", json!({"mode": "shuffle"}));
    let before = points(&e, t);
    run(&mut e, "edit.shift", json!({"clips": [id.0], "by": 144_000}));
    assert_eq!(points(&e, t), before, "Shift in Shuffle");
    run(&mut e, "edit.nudge", json!({"clips": [id.0], "direction": 1}));
    assert_eq!(points(&e, t), before, "Nudge in Shuffle");
    // No breakpoint inside the copied range, so a Shuffle paste past the curve writes none.
    run(&mut e, "edit.copy", json!({"tracks": [t.0], "start": 100_000, "end": 110_000}));
    run(&mut e, "edit.paste", json!({"tracks": [t.0], "at": 400_000}));
    assert_eq!(points(&e, t), before, "Paste in Shuffle");
    // Copied in Slip, pasted in Shuffle: still only the breakpoints inside the range.
    run(&mut e, "edit.mode", json!({"mode": "slip"}));
    run(&mut e, "edit.copy", json!({"tracks": [t.0], "start": 100_000, "end": 110_000}));
    run(&mut e, "edit.mode", json!({"mode": "shuffle"}));
    run(&mut e, "edit.paste", json!({"tracks": [t.0], "at": 500_000}));
    assert_eq!(points(&e, t), before, "Paste in Shuffle of a Slip copy");
}

/// Copied automation is pasted for its own sake, so it also lands with Automation Follows Edit off, and what plays around
/// it stays as it was: on a curve, and on a track without any automation.
#[test]
fn a_paste_of_copied_automation_changes_only_the_span_it_lands_on() {
    for follow in [true, false] {
        for paste in ["edit.paste", "edit.paste_to_current_automation"] {
            let (mut e, t, _) = setup(follow);
            let other = TrackId(e.execute("track.new", &json!({"count": 1})).unwrap()["tracks"][0].as_u64().unwrap());
            run(&mut e, "edit.copy_all_automation", json!({"tracks": [t.0], "start": 60_000, "end": 84_000}));
            let copied: Vec<f32> = [0, 12_000, 23_999].iter().map(|o| value(&e, t, 60_000 + o)).collect();
            for (track, at) in [(t, 200_000), (t, 30_000), (other, 200_000)] {
                let what = format!("{paste} at {at}, follow {follow}, on the track it came from: {}", track == t);
                let level = |e: &Engine, at| e.session().track(track).unwrap().lane(&AutoParam::Volume).map_or(0.0, |l| l.value_at(at, 0.0));
                let around = [0, at / 2, at - 1, at + 24_000, at + 40_000, at + 500_000];
                let before = around.map(|x| level(&e, x));
                run(&mut e, paste, json!({"tracks": [track.0], "at": at}));
                let after = around.map(|x| level(&e, x));
                assert!(before.iter().zip(&after).all(|(b, a)| close(*b, *a)), "{what}: around it {before:?} became {after:?}");
                let landed: Vec<f32> = [0, 12_000, 23_999].iter().map(|o| level(&e, at + o)).collect();
                assert!(copied.iter().zip(&landed).all(|(c, l)| close(*c, *l)), "{what}: {copied:?} landed as {landed:?}");
                run(&mut e, "edit.undo", json!({}));
            }
        }
    }
}

/// Cut Special leaves the curve around the cut as it was, so a paste back in place gives the whole curve back.
#[test]
fn automation_cut_and_pasted_back_in_place_plays_as_before() {
    let (mut e, t, _) = setup(true);
    let track = |e: &Engine| (0..=240).map(|i| value(e, t, i * 1_000)).collect::<Vec<_>>();
    let before = track(&e);
    run(&mut e, "edit.cut_all_automation", json!({"tracks": [t.0], "start": 54_000, "end": 90_000}));
    let cut = track(&e);
    assert!((0..=240usize).filter(|i| !(54..90).contains(i)).all(|i| close(before[i], cut[i])), "the cut changed the level around it");
    run(&mut e, "edit.paste", json!({"tracks": [t.0], "at": 54_000}));
    assert!(before.iter().zip(track(&e)).all(|(b, a)| close(*b, a)), "{before:?} came back as {:?}", track(&e));
}

/// Two overlapping clips, as a crossfaded pair, over a curve with breakpoints in each and in the overlap.
const PAIR: [(i64, i64); 2] = [(48_000, 120_000), (96_000, 144_000)];
const PAIR_POINTS: [(i64, f64); 5] = [(0, 0.0), (72_000, -20.0), (108_000, 0.0), (132_000, -20.0), (192_000, 0.0)];

/// The pair on one track, in playlist order `order`, with the `PAIR_POINTS` curve.
fn setup_pair(order: [usize; 2]) -> (Engine, TrackId, [ClipId; 2]) {
    let (mut e, t, _) = setup(true);
    let s = e.session_mut();
    let ids = [s.new_clip_id(), s.new_clip_id()];
    let clips = order.map(|i| Clip::audio(ids[i], "c", SourceId(8), 0, PAIR[i].0, PAIR[i].1 - PAIR[i].0));
    let tr = s.track_mut(t).unwrap();
    tr.playlist_mut().unwrap().clips = clips.to_vec();
    tr.lane_mut(&AutoParam::Volume).points.clear();
    for (at, v) in PAIR_POINTS {
        run(&mut e, "automation.set_point", json!({"track": t.0, "param": "volume", "at": at, "value": v}));
    }
    (e, t, order.map(|i| ids[i]))
}

#[test]
fn overlapping_clips_moved_together_leave_one_line_over_both() {
    let span = (PAIR[0].0, PAIR[1].1);
    for order in [[0, 1], [1, 0]] {
        let (mut e, t, ids) = setup_pair(order);
        let edges = (value(&e, t, span.0), value(&e, t, span.1));
        let heard: Vec<(i64, f32)> = [48_000, 72_000, 100_000, 108_000, 132_000, 143_999].iter().map(|&at| (at, value(&e, t, at))).collect();
        let by = 480_000;
        run(&mut e, "edit.move_clips", json!({"clips": [ids[0].0, ids[1].0], "by": by}));
        assert_flat(&e, t, span, edges, &format!("moved pair, order {order:?}"));
        for (at, h) in &heard {
            assert!(close(value(&e, t, at + by), *h), "order {order:?}: the moved pair hears {} at {}, it heard {h}", value(&e, t, at + by), at + by);
        }
    }
}

#[test]
fn overlapping_clips_cleared_together_leave_one_line_over_both() {
    let span = (PAIR[0].0, PAIR[1].1);
    for order in [[0, 1], [1, 0]] {
        let (mut e, t, ids) = setup_pair(order);
        let edges = (value(&e, t, span.0), value(&e, t, span.1));
        let outside: Vec<(i64, f32)> = [10_000, 47_999, 160_000, 192_000].iter().map(|&at| (at, value(&e, t, at))).collect();
        run(&mut e, "edit.clear", json!({"clips": [ids[0].0, ids[1].0], "tracks": [t.0], "start": 0}));
        assert_flat(&e, t, span, edges, &format!("cleared pair, order {order:?}"));
        for (at, v) in &outside {
            assert!(close(value(&e, t, *at), *v), "order {order:?}: the curve at {at} changed");
        }
    }
}

/// Lock the clip from `setup` (time lock, or edit lock).
fn lock(e: &mut Engine, id: ClipId, time: bool) {
    let c = e.session_mut().find_clip_mut(id).unwrap();
    if time {
        c.time_locked = true;
    } else {
        c.edit_locked = true;
    }
}

#[test]
fn clear_and_cut_keep_the_rides_under_a_locked_clip_they_leave_in_place() {
    for time in [true, false] {
        for (cmd, mode) in [("edit.clear", "slip"), ("edit.cut", "slip"), ("edit.cut", "shuffle")] {
            let what = format!("{cmd} in {mode}, {} lock", if time { "time" } else { "edit" });
            let (mut e, t, id) = setup(true);
            run(&mut e, "automation.set_point", json!({"track": t.0, "param": "pan", "at": 72_000, "value": 0.5}));
            lock(&mut e, id, time);
            run(&mut e, "edit.mode", json!({"mode": mode}));
            let before = points(&e, t);
            let pan = e.session().track(t).unwrap().lane(&AutoParam::Pan(0)).map(|l| l.points.clone());
            let out = e.execute(cmd, &json!({"tracks": [t.0], "start": CLIP.0, "end": CLIP.1})).unwrap();
            if cmd == "edit.clear" {
                assert_eq!(out["removed"], 0, "{what}: the locked clip is not removed");
            }
            assert!(e.session().find_clip(id).is_some_and(|(_, c)| (c.start, c.end()) == CLIP), "{what}: the locked clip stays whole");
            assert_eq!(points(&e, t), before, "{what}: the volume points under the locked clip stay");
            assert_eq!(e.session().track(t).unwrap().lane(&AutoParam::Pan(0)).map(|l| l.points.clone()), pan, "{what}: so do the pan points");
        }
    }
}

#[test]
fn a_clear_past_a_locked_clip_flattens_only_the_parts_it_removes() {
    let (mut e, t, id) = setup(true);
    run(&mut e, "automation.set_point", json!({"track": t.0, "param": "volume", "at": 30_000, "value": -6.0}));
    run(&mut e, "automation.set_point", json!({"track": t.0, "param": "volume", "at": 108_000, "value": -6.0}));
    lock(&mut e, id, true);
    let range = (24_000, 114_000);
    let under: Vec<(i64, f32)> = (CLIP.0..=CLIP.1).step_by(6_000).map(|at| (at, value(&e, t, at))).collect();
    let left = (value(&e, t, range.0), value(&e, t, CLIP.0));
    let right = (value(&e, t, CLIP.1), value(&e, t, range.1));
    run(&mut e, "edit.clear", json!({"tracks": [t.0], "start": range.0, "end": range.1}));
    for (at, v) in &under {
        assert!(close(value(&e, t, *at), *v), "under the locked clip, {at} reads {} instead of {v}", value(&e, t, *at));
    }
    assert!(points(&e, t).iter().any(|p| p.0 == 60_000) && points(&e, t).iter().any(|p| p.0 == 84_000), "the locked clip's points stay");
    assert_flat(&e, t, (range.0, CLIP.0), left, "the part before the locked clip");
    assert_flat(&e, t, (CLIP.1, range.1), right, "the part after the locked clip");
}

#[test]
fn locked_clips_over_both_edges_keep_their_rides_and_undo_brings_the_gap_back() {
    for (cmd, mode) in [("edit.clear", "slip"), ("edit.cut", "slip"), ("edit.cut", "shuffle")] {
        let (mut e, t, id) = setup(true);
        let late = (144_000, 192_000);
        let s = e.session_mut();
        let other = s.new_clip_id();
        let mut c = Clip::audio(other, "d", SourceId(8), 200_000, late.0, late.1 - late.0);
        c.edit_locked = true;
        s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips.push(c);
        run(&mut e, "automation.set_point", json!({"track": t.0, "param": "volume", "at": 156_000, "value": -9.0}));
        lock(&mut e, id, true);
        run(&mut e, "edit.mode", json!({"mode": mode}));
        let before = points(&e, t);
        let range = (72_000, 168_000);
        let kept: Vec<(i64, f32)> = before.iter().copied().filter(|(at, _)| (CLIP.0..CLIP.1).contains(at) || (late.0..late.1).contains(at)).collect();
        let under: Vec<(i64, f32)> = (CLIP.0..CLIP.1).chain(late.0..late.1).step_by(4_000).map(|at| (at, value(&e, t, at))).collect();
        run(&mut e, cmd, json!({"tracks": [t.0], "start": range.0, "end": range.1}));
        let what = format!("{cmd} in {mode}");
        for p in &kept {
            assert!(points(&e, t).contains(p), "{what}: the point {p:?} under a locked clip went: {:?}", points(&e, t));
        }
        // In Shuffle a locked clip in the range keeps everything after it in place, so the curve
        // under both locked clips plays as before in every mode.
        for (at, v) in &under {
            assert!(close(value(&e, t, *at), *v), "{what}: under a locked clip, {at} reads {} instead of {v}", value(&e, t, *at));
        }
        assert!(!points(&e, t).iter().any(|p| p.0 > CLIP.1 && p.0 < late.0), "{what}: the gap between the locked clips keeps no inner points");
        run(&mut e, "edit.undo", json!({}));
        assert_eq!(points(&e, t), before, "{what}: one undo puts the curve back");
    }
}

#[test]
fn a_cut_that_ends_past_a_locked_clip_keeps_the_line_into_its_tail() {
    // A locked clip over [50k, 150k), a point under it and two past it, and a Cut over [100k, 200k):
    // the point at 160k goes, but the line from 120k to the clip's end still heads for it.
    for time in [true, false] {
        for mode in ["slip", "shuffle", "grid"] {
            let what = format!("cut in {mode}, {} lock", if time { "time" } else { "edit" });
            let (mut e, t, id) = setup(true);
            let s = e.session_mut();
            let c = s.find_clip_mut(id).unwrap();
            c.start = 50_000;
            c.length = 100_000;
            let lane = s.track_mut(t).unwrap().automation.iter_mut().find(|l| l.param == AutoParam::Volume).unwrap();
            lane.points.clear();
            for (at, v) in [(120_000, -6.0), (160_000, -20.0), (300_000, 0.0)] {
                lane.set_point(at, v);
            }
            lock(&mut e, id, time);
            run(&mut e, "edit.mode", json!({"mode": mode}));
            let before = points(&e, t);
            let under: Vec<(i64, f32)> = (50_000..150_000).step_by(5_000).chain([149_999]).map(|at| (at, value(&e, t, at))).collect();
            let after: Vec<(i64, f32)> = [200_000, 250_000, 300_000].iter().map(|&at| (at, value(&e, t, at))).collect();
            run(&mut e, "edit.cut", json!({"tracks": [t.0], "start": 100_000, "end": 200_000}));
            assert!(e.session().find_clip(id).is_some_and(|(_, c)| (c.start, c.end()) == (50_000, 150_000)), "{what}: the locked clip stays");
            for (at, v) in &under {
                assert!(close(value(&e, t, *at), *v), "{what}: under the locked clip, {at} reads {} instead of {v}", value(&e, t, *at));
            }
            for (at, v) in &after {
                assert!(close(value(&e, t, *at), *v), "{what}: past the range, {at} reads {} instead of {v}", value(&e, t, *at));
            }
            assert_flat(&e, t, (150_000, 200_000), (value(&e, t, 150_000), value(&e, t, 200_000)), &what);
            run(&mut e, "edit.undo", json!({}));
            assert_eq!(points(&e, t), before, "{what}: one undo puts the curve back");
        }
    }
}

#[test]
fn a_shuffle_paste_over_a_range_with_a_locked_clip_keeps_the_curve_under_it() {
    // A Shuffle paste over a selection replaces it by cutting it first; a locked clip in the
    // selection stays, and so does the curve it hears.
    for time in [true, false] {
        let what = format!("{} lock", if time { "time" } else { "edit" });
        let (mut e, t, id) = setup(true);
        let s = e.session_mut();
        let c = s.find_clip_mut(id).unwrap();
        c.start = 300_000;
        c.length = 100_000;
        let lane = s.track_mut(t).unwrap().automation.iter_mut().find(|l| l.param == AutoParam::Volume).unwrap();
        lane.points.clear();
        for (at, v) in [(0, 0.0), (200_000, -20.0), (350_000, -10.0), (600_000, 0.0)] {
            lane.set_point(at, v);
        }
        lock(&mut e, id, time);
        run(&mut e, "edit.mode", json!({"mode": "shuffle"}));
        run(&mut e, "edit.copy", json!({"tracks": [t.0], "start": 700_000, "end": 750_000}));
        let before = points(&e, t);
        let under: Vec<(i64, f32)> = (300_000..400_000).step_by(5_000).chain([399_999]).map(|at| (at, value(&e, t, at))).collect();
        run(&mut e, "edit.select", json!({"tracks": [t.0], "start": 100_000, "end": 500_000}));
        run(&mut e, "edit.paste", json!({"tracks": [t.0]}));
        assert!(e.session().find_clip(id).is_some_and(|(_, c)| (c.start, c.end()) == (300_000, 400_000)), "{what}: the locked clip stays");
        for (at, v) in &under {
            assert!(close(value(&e, t, *at), *v), "{what}: under the locked clip, {at} reads {} instead of {v}", value(&e, t, *at));
        }
        // The cut pins the span at 100,000; the paste opens 50,000 there, moving that pin to 150,000.
        assert!(
            !points(&e, t).iter().any(|p| p.0 > 100_000 && p.0 < 300_000 && p.0 != 150_000),
            "{what}: the replaced span keeps no inner points: {:?}",
            points(&e, t)
        );
        run(&mut e, "edit.undo", json!({}));
        assert_eq!(points(&e, t), before, "{what}: one undo puts the curve back");
    }
}

#[test]
fn a_move_away_from_a_locked_clip_leaves_the_curve_under_it_alone() {
    // A locked clip over [48k, 120k) and a clip over [96k, 144k) that overlaps its tail: the moved
    // clip leaves only [120k, 144k) as a line, and the locked clip keeps what it hears.
    for time in [true, false] {
        let what = format!("{} lock", if time { "time" } else { "edit" });
        let (mut e, t, ids) = setup_pair([0, 1]);
        lock(&mut e, ids[0], time);
        let under: Vec<(i64, f32)> = (PAIR[0].0..PAIR[0].1).step_by(4_000).chain([PAIR[0].1 - 1]).map(|at| (at, value(&e, t, at))).collect();
        let kept: Vec<(i64, f32)> = points(&e, t).into_iter().filter(|(at, _)| (PAIR[0].0..PAIR[0].1).contains(at)).collect();
        let edges = (value(&e, t, PAIR[0].1), value(&e, t, PAIR[1].1));
        let heard = heard_by(&e, t, &ids[1..]);
        let by = 480_000;
        run(&mut e, "edit.move_clips", json!({"clips": [ids[1].0], "by": by}));
        for (at, v) in &under {
            assert!(close(value(&e, t, *at), *v), "{what}: under the locked clip, {at} reads {} instead of {v}", value(&e, t, *at));
        }
        for p in &kept {
            assert!(points(&e, t).contains(p), "{what}: the point {p:?} under the locked clip went: {:?}", points(&e, t));
        }
        assert_flat(&e, t, (PAIR[0].1, PAIR[1].1), edges, &what);
        assert!(same(&heard_by(&e, t, &ids[1..]), &heard), "{what}: the moved clip hears {:?}, it heard {heard:?}", heard_by(&e, t, &ids[1..]));
    }
}

#[test]
fn clearing_a_clip_by_id_leaves_the_curve_under_a_locked_clip_it_overlaps() {
    for time in [true, false] {
        let what = format!("{} lock", if time { "time" } else { "edit" });
        let (mut e, t, ids) = setup_pair([0, 1]);
        lock(&mut e, ids[0], time);
        let under: Vec<(i64, f32)> = (PAIR[0].0..PAIR[0].1).step_by(4_000).chain([PAIR[0].1 - 1]).map(|at| (at, value(&e, t, at))).collect();
        let edges = (value(&e, t, PAIR[0].1), value(&e, t, PAIR[1].1));
        let out = e.execute("edit.clear", &json!({"clips": [ids[1].0], "tracks": [t.0], "start": 0})).unwrap();
        assert_eq!(out["removed"], 1, "{what}");
        for (at, v) in &under {
            assert!(close(value(&e, t, *at), *v), "{what}: under the locked clip, {at} reads {} instead of {v}", value(&e, t, *at));
        }
        assert_flat(&e, t, (PAIR[0].1, PAIR[1].1), edges, &what);
        // A locked clip that goes with the selection keeps nothing: its place becomes one line.
        let (mut e, t, ids) = setup_pair([0, 1]);
        lock(&mut e, ids[1], time);
        let edges = (value(&e, t, PAIR[0].0), value(&e, t, PAIR[1].1));
        run(&mut e, "edit.clear", json!({"clips": [ids[0].0, ids[1].0], "tracks": [t.0], "start": 0}));
        assert_flat(&e, t, (PAIR[0].0, PAIR[1].1), edges, &format!("{what}, both removed"));
    }
}

/// A cut of one clip of an overlapping pair takes only the breakpoints it removes: the one under the clip that stays
/// stays with that clip, and the clipboard doesn't carry it to a paste.
#[test]
fn a_named_cut_carries_no_breakpoint_from_under_a_clip_that_stays() {
    for mode in ["slip", "shuffle"] {
        let (mut e, t, ids) = setup_pair([0, 1]);
        run(&mut e, "edit.mode", json!({"mode": mode}));
        let under = (PAIR[1].0, PAIR[0].1);
        assert!(points(&e, t).iter().any(|p| (under.0..under.1).contains(&p.0)), "{mode}: a breakpoint lies under both clips");
        run(&mut e, "edit.cut", json!({"clips": [ids[1].0]}));
        assert!(points(&e, t).iter().any(|p| (under.0..under.1).contains(&p.0)), "{mode}: the breakpoint under the clip that stays stays");
        let carried: Vec<i64> = e.clipboard.automation.iter().flatten().flat_map(|l| l.points.iter().map(|p| p.at + PAIR[1].0)).collect();
        assert!(carried.iter().all(|at| !(under.0..under.1).contains(at)), "{mode}: the clipboard carries {carried:?}");
        assert!(carried.iter().any(|at| *at >= under.1), "{mode}: the breakpoint past the clip that stays is carried: {carried:?}");
    }
}

/// A locked clip named in the cut stays like one that isn't: what is under it stays, and isn't carried either.
#[test]
fn a_named_cut_carries_no_breakpoint_from_under_a_named_locked_clip() {
    for time in [true, false] {
        for mode in ["slip", "shuffle"] {
            let what = format!("{mode}, {} lock", if time { "time" } else { "edit" });
            let (mut e, t, ids) = setup_pair([0, 1]);
            lock(&mut e, ids[0], time);
            run(&mut e, "edit.mode", json!({"mode": mode}));
            let under = (PAIR[1].0, PAIR[0].1);
            run(&mut e, "edit.cut", json!({"clips": [ids[0].0, ids[1].0]}));
            assert!(e.session().find_clip(ids[0]).is_some(), "{what}: the locked clip stays");
            assert!(points(&e, t).iter().any(|p| (under.0..under.1).contains(&p.0)), "{what}: the breakpoint under the locked clip stays");
            let carried: Vec<i64> = e.clipboard.automation.iter().flatten().flat_map(|l| l.points.iter().map(|p| p.at + PAIR[1].0)).collect();
            assert!(carried.iter().all(|at| !(under.0..under.1).contains(at)), "{what}: the clipboard carries {carried:?}");
            assert!(carried.iter().any(|at| *at >= under.1), "{what}: the breakpoint past the locked clip is carried: {carried:?}");
            assert!(e.clipboard.automation_curves.is_empty(), "{what}: no curve over the locked clip is carried");
        }
    }
}

#[test]
fn a_move_over_a_locked_clip_leaves_the_curve_under_it_alone() {
    // A clip moved so that its tail lands on the start of a locked clip writes its curve only
    // past the locked clip's end.
    for time in [true, false] {
        let what = format!("{} lock", if time { "time" } else { "edit" });
        let (mut e, t, id) = setup(true);
        let s = e.session_mut();
        let other = s.new_clip_id();
        s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap().clips.push(Clip::audio(other, "d", SourceId(8), 300_000, 200_000, 60_000));
        for (at, v) in [(210_000, -5.0), (240_000, -15.0)] {
            run(&mut e, "automation.set_point", json!({"track": t.0, "param": "volume", "at": at, "value": v}));
        }
        lock(&mut e, other, time);
        let under: Vec<(i64, f32)> = (200_000..260_000).step_by(4_000).chain([259_999]).map(|at| (at, value(&e, t, at))).collect();
        let kept: Vec<(i64, f32)> = points(&e, t).into_iter().filter(|(at, _)| (200_000..260_000).contains(at)).collect();
        let edges = (value(&e, t, CLIP.0), value(&e, t, CLIP.1));
        let heard: Vec<(i64, f32)> = (43_000..CLIP.1 - CLIP.0).step_by(1_000).map(|o| (o, value(&e, t, CLIP.0 + o))).collect();
        let by = 170_000;
        run(&mut e, "edit.move_clips", json!({"clips": [id.0], "by": by}));
        assert!(e.session().find_clip(other).is_some_and(|(_, c)| (c.start, c.end()) == (200_000, 260_000)), "{what}: the locked clip stays whole");
        for (at, v) in &under {
            assert!(close(value(&e, t, *at), *v), "{what}: under the locked clip, {at} reads {} instead of {v}", value(&e, t, *at));
        }
        for p in &kept {
            assert!(points(&e, t).contains(p), "{what}: the point {p:?} under the locked clip went: {:?}", points(&e, t));
        }
        for (o, h) in &heard {
            let at = CLIP.0 + by + o;
            assert!(close(value(&e, t, at), *h), "{what}: past the locked clip, {at} reads {} instead of {h}", value(&e, t, at));
        }
        assert_flat(&e, t, CLIP, edges, &what);
        run(&mut e, "edit.undo", json!({}));
        assert!(!points(&e, t).iter().any(|p| p.0 == 259_999), "{what}: one undo puts the curve back");
    }
}

/// What each of `ids` hears at a few offsets from its start.
fn heard_by(e: &Engine, t: TrackId, ids: &[ClipId]) -> Vec<Vec<f32>> {
    ids.iter()
        .map(|id| {
            let c = e.session().find_clip(*id).unwrap().1;
            [0, 12_000, 24_000, 36_000, 60_000, c.length - 1].iter().filter(|o| **o < c.length).map(|o| value(e, t, c.start + o)).collect()
        })
        .collect()
}

fn same(a: &[Vec<f32>], b: &[Vec<f32>]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.len() == y.len() && x.iter().zip(y).all(|(p, q)| close(*p, *q)))
}

#[test]
fn snap_to_next_and_previous_carry_each_clip_its_own_curve() {
    for next in [true, false] {
        let (mut e, t, ids) = setup_pair([0, 1]);
        // A clip to snap to on the far side.
        let s = e.session_mut();
        let far = s.new_clip_id();
        let at = if next { 240_000 } else { 0 };
        let pl = s.track_mut(t).and_then(|t| t.playlist_mut()).unwrap();
        if !next {
            for c in pl.clips.iter_mut() {
                c.start += 96_000;
            }
        }
        pl.clips.push(Clip::audio(far, "far", SourceId(8), 500_000, at, 24_000));
        let heard = heard_by(&e, t, &ids);
        let cmd = if next { "edit.snap_next" } else { "edit.snap_previous" };
        run(&mut e, cmd, json!({"clips": [ids[0].0, ids[1].0]}));
        let starts: Vec<i64> = ids.iter().map(|id| e.session().find_clip(*id).unwrap().1.start).collect();
        assert!(same(&heard_by(&e, t, &ids), &heard), "{cmd}: each clip hears {:?}, it heard {heard:?} (now at {starts:?})", heard_by(&e, t, &ids));
    }
}

#[test]
fn quantize_to_grid_carries_each_clip_its_own_curve() {
    // Two clips that overlap by 1,900 samples, each a little off the grid. Each snaps onto its line
    // without touching the other, but the first one's old place covers part of the second's.
    let (mut e, t, ids) = setup_pair([0, 1]);
    for (id, start) in [(ids[0], 56_900), (ids[1], 103_000)] {
        let c = e.session_mut().find_clip_mut(id).unwrap();
        c.start = start;
        c.length = 48_000;
    }
    let heard = heard_by(&e, t, &ids);
    run(&mut e, "clip.quantize_to_grid", json!({"clips": [ids[0].0, ids[1].0]}));
    let all: Vec<_> = e.session().track(t).unwrap().clips().iter().map(|c| (c.id.0, c.start, c.end())).collect();
    let starts: Vec<i64> = ids.iter().map(|id| e.session().find_clip(*id).map(|c| c.1.start).unwrap_or(-1)).collect();
    assert_eq!(starts, [54_000, 102_000], "both clips snap onto the grid: {all:?}");
    assert!(same(&heard_by(&e, t, &ids), &heard), "each clip hears {:?}, it heard {heard:?}", heard_by(&e, t, &ids));
}

/// The later clip of an overlapping pair comes first in the selection: it lands on the earlier one's
/// tail and cuts it short, so the earlier clip's curve goes only where that clip still is and the later
/// clip keeps the curve it had.
#[test]
fn quantize_to_grid_with_the_later_clip_first_keeps_its_curve_off_the_cut_clip() {
    let (mut e, t, ids) = setup_pair([0, 1]);
    for (id, start, end) in [(ids[0], 48_500, 120_500), (ids[1], 98_900, 146_900)] {
        let c = e.session_mut().find_clip_mut(id).unwrap();
        c.start = start;
        c.length = end - start;
    }
    let b_heard = heard_by(&e, t, &ids[1..]);
    run(&mut e, "clip.quantize_to_grid", json!({"clips": [ids[1].0, ids[0].0]}));
    let all: Vec<_> = e.session().track(t).unwrap().clips().iter().map(|c| (c.id.0, c.start, c.end())).collect();
    let starts: Vec<i64> = ids.iter().map(|id| e.session().find_clip(*id).map(|c| c.1.start).unwrap_or(-1)).collect();
    assert_eq!(starts, [48_000, 96_000], "both clips snap onto the grid: {all:?}");
    assert!(same(&heard_by(&e, t, &ids[1..]), &b_heard), "the later clip hears {:?}, it heard {b_heard:?}", heard_by(&e, t, &ids[1..]));
}

/// One clip lands inside the other and splits it, whichever moves first. The part after it is a new clip, and it hears
/// what it heard before, as the part in front and the clip that landed do.
#[test]
fn quantize_to_grid_keeps_the_curve_of_both_parts_of_a_clip_another_one_lands_inside() {
    for order in [[0, 1], [1, 0]] {
        let (mut e, t, ids) = setup_pair([0, 1]);
        for (id, start, end) in [(ids[0], 48_100, 139_000), (ids[1], 139_100, 139_600)] {
            let c = e.session_mut().find_clip_mut(id).unwrap();
            (c.start, c.length, c.name) = (start, end - start, format!("{start}"));
        }
        // Each moment of a clip's material, with the volume it is heard at.
        let offset = |c: &Clip| if let ClipContent::Audio { offset, .. } = &c.content { *offset } else { 0 };
        let heard = |e: &Engine, name: &str| -> std::collections::BTreeMap<i64, f32> {
            let clips = e.session().track(t).unwrap().clips().iter().filter(|c| c.name.starts_with(name));
            clips.flat_map(|c| (0..c.length).step_by(100).map(|o| (offset(c) + o, value(e, t, c.start + o)))).collect()
        };
        let was = [heard(&e, "48100"), heard(&e, "139100")];
        run(&mut e, "clip.quantize_to_grid", json!({"clips": order.map(|i| ids[i].0)}));
        let all: Vec<_> = e.session().track(t).unwrap().clips().iter().map(|c| (c.name.clone(), c.start, c.end())).collect();
        assert_eq!(all.len(), 3, "{order:?}: the long clip is in two parts: {all:?}");
        for (name, was) in ["48100", "139100"].iter().zip(&was) {
            for (at, v) in heard(&e, name) {
                assert!(close(v, was[&at]), "{order:?}: clip {name} hears {v} at {at} of its material, it heard {}: {all:?}", was[&at]);
            }
        }
    }
}

/// Move to Track Below keeps the clip's time, so it takes the same curve as a move by the mouse: read before any of
/// it leaves the old track, and pinned on the new one. A locked clip on the new track hears what it did.
#[test]
fn moving_to_the_next_track_carries_the_curve_the_clip_hears() {
    let (mut e, t, id) = setup(true);
    let below = TrackId(e.execute("track.new", &json!({"count": 1})).unwrap()["tracks"][0].as_u64().unwrap());
    let s = e.session_mut();
    let lock = s.new_clip_id();
    let mut locked = Clip::audio(lock, "locked", SourceId(8), 0, 90_000, 60_000);
    locked.edit_locked = true;
    s.track_mut(below).and_then(|t| t.playlist_mut()).unwrap().clips = vec![locked];
    for (at, v) in [(70_000, -3.0), (140_000, -9.0)] {
        run(&mut e, "automation.set_point", json!({"track": below.0, "param": "volume", "at": at, "value": v}));
    }
    let heard = |e: &Engine, t: TrackId, at: &[i64]| -> Vec<f32> { at.iter().map(|at| value(e, t, *at)).collect() };
    let same = |a: &[f32], b: &[f32]| a.iter().zip(b).all(|(a, b)| close(*a, *b));
    let (under_clip, under_lock, around) = ([48_000, 54_000, 72_000, 89_999], [90_000, 95_999, 120_000, 149_999], [10_000, 47_999, 96_000, 110_000]);
    let (clip, lock, rest) = (heard(&e, t, &under_clip), heard(&e, below, &under_lock), heard(&e, t, &around));
    let edges = (value(&e, t, CLIP.0), value(&e, t, CLIP.1));
    run(&mut e, "edit.move_clips_down", json!({"clips": [id.0]}));
    assert_eq!(e.session().find_clip(id).unwrap().0, below);
    let now = heard(&e, below, &under_clip);
    assert!(same(&now, &clip), "the moved clip hears {now:?}, not {clip:?}");
    let now = heard(&e, below, &under_lock);
    assert!(same(&now, &lock), "the locked clip hears {now:?}, not {lock:?}");
    assert!(same(&heard(&e, t, &around), &rest), "the curve around the old place changed");
    assert_flat(&e, t, CLIP, edges, "the old place");
}
