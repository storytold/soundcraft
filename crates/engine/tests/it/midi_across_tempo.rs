//! A MIDI clip moved, copied or pasted to where the song has another tempo still plays all of its notes: the notes
//! follow the tempo there, and so does the clip around them.

use serde_json::{Value, json};
use soundcraft_engine::Engine;
use soundcraft_model::{AutoParam, Clip, ClipContent, ClipId};

const SECOND: i64 = 48_000;
/// Where the slow part starts.
const SLOW: i64 = 8 * SECOND;

/// Two bars at 120 bpm, a clip of four quarter notes each, on track Keys. From [`SLOW`] on the tempo is 60.
fn two_bars(ticks: bool) -> (Engine, [Value; 2]) {
    let mut e = Engine::default();
    e.execute("track.new", &json!({"kind": "instrument", "name": "Keys", "format": "stereo"})).unwrap();
    e.execute("track.timebase", &json!({"tracks": ["Keys"], "ticks": ticks})).unwrap();
    e.execute("event.tempo", &json!({"bpm": 60, "at": SLOW})).unwrap();
    let clips = [0, 1].map(|bar| {
        e.execute("midi.new_clip", &json!({"track": "Keys", "start": bar * 2 * SECOND, "length": 2 * SECOND})).unwrap();
        let clip = json!(e.session().track_by_name("Keys").unwrap().clips().last().unwrap().id);
        for beat in 0..4 {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60 + beat, "start_ticks": beat * 960, "length_ticks": 900})).unwrap();
        }
        clip
    });
    (e, clips)
}

/// The clips on Keys that start at `from` or later.
fn clips(e: &Engine, from: i64) -> Vec<Clip> {
    e.session().track_by_name("Keys").unwrap().clips().iter().filter(|c| c.start >= from).cloned().collect()
}

/// The notes of `clips` that sound: those that start before their clip ends.
fn heard(e: &Engine, clips: &[Clip]) -> usize {
    let s = e.session();
    let notes = |c: &Clip| {
        let ClipContent::Midi { sequence } = &c.content else { return 0 };
        let base = s.tempo.samples_to_ticks(c.start, s.sample_rate);
        sequence.notes.iter().filter(|n| s.tempo.tick_to_samples(base + n.start, s.sample_rate) < c.end()).count()
    };
    clips.iter().map(notes).sum()
}

#[test]
fn a_moved_or_copied_midi_clip_keeps_its_notes_at_a_slower_tempo() {
    for copy in [false, true] {
        let (mut e, [first, _]) = two_bars(false);
        let before = e.session().find_clip(serde_json::from_value(first.clone()).unwrap()).unwrap().1.clone();
        e.execute("edit.move_clips", &json!({"clips": [first], "to": SLOW, "copy": copy})).unwrap();
        let moved = clips(&e, SLOW);
        assert_eq!(heard(&e, &moved), 4, "copy: {copy}");
        assert!(moved[0].length > before.length);
        if !copy {
            // And back: the clip is as it was.
            e.execute("edit.move_clips", &json!({"clips": [first], "to": 0})).unwrap();
            assert_eq!(clips(&e, 0)[0], before);
        }
    }
}

#[test]
fn a_pasted_midi_clip_keeps_its_notes_at_a_slower_tempo() {
    let (mut e, _) = two_bars(false);
    e.execute("edit.copy", &json!({"tracks": ["Keys"], "start": 0, "end": 2 * SECOND})).unwrap();
    e.execute("edit.paste", &json!({"tracks": ["Keys"], "at": SLOW})).unwrap();
    let pasted = clips(&e, SLOW);
    assert_eq!(heard(&e, &pasted), 4);
    // The selection covers what was pasted, so a second paste at its end comes after it.
    assert!(e.session().edit.selection.end >= pasted[0].end());
}

/// At a faster tempo the selection gets shorter with the clip, and keeps the rest that was copied behind it. A Cut right after
/// the paste leaves the clip behind it alone.
#[test]
fn the_selection_after_a_paste_at_a_faster_tempo_ends_with_the_copied_range() {
    for ticks in [false, true] {
        for rest in [0, SECOND] {
            let (mut e, _) = two_bars(ticks);
            e.execute("event.tempo", &json!({"bpm": 240, "at": SLOW})).unwrap();
            e.execute("edit.copy", &json!({"tracks": ["Keys"], "start": 2 * SECOND, "end": 4 * SECOND + rest})).unwrap();
            e.execute("edit.paste", &json!({"tracks": ["Keys"], "at": SLOW})).unwrap();
            let pasted = clips(&e, SLOW)[0].range();
            let selection = e.session().edit.selection;
            assert!(pasted.len() < 2 * SECOND && selection.start == pasted.start, "ticks: {ticks}");
            // In bars and beats the rest gets shorter too.
            let rest_there = if ticks { rest / 2 } else { rest };
            assert_eq!(selection.end, pasted.end + rest_there, "ticks: {ticks}, rest: {rest}");
        }
    }
}

/// On a track that counts in bars and beats the second bar comes a bar after the first, at any tempo.
#[test]
fn bars_moved_or_pasted_together_stay_one_after_the_other_on_a_ticks_track() {
    for paste in [false, true] {
        let (mut e, ids) = two_bars(true);
        if paste {
            e.execute("edit.copy", &json!({"tracks": ["Keys"], "start": 0, "end": 4 * SECOND})).unwrap();
            e.execute("edit.paste", &json!({"tracks": ["Keys"], "at": SLOW})).unwrap();
        } else {
            e.execute("edit.move_clips", &json!({"clips": ids, "to": SLOW})).unwrap();
        }
        let there = clips(&e, SLOW);
        assert_eq!((there.len(), heard(&e, &there)), (2, 8), "paste: {paste}");
        assert_eq!(there[1].start, there[0].end(), "paste: {paste}");
    }
}

/// Clips that touch still do at a tempo where their edges fall between two samples. A sample of overlap would make a
/// crossfade of them, and Shuffle puts nothing between two clips that crossfade.
#[test]
fn midi_clips_that_touch_still_touch_after_they_move_together_to_another_tempo() {
    for mode in ["slip", "shuffle"] {
        let (mut e, _) = two_bars(true);
        e.execute("event.tempo", &json!({"bpm": 97, "at": SLOW})).unwrap();
        // Thirteen clips, cut at odd places.
        for at in [10_007, 30_011, 50_021, 70_001, 81_013, 100_003, 111_119, 130_021, 141_233, 160_001, 171_717] {
            e.execute("edit.separate", &json!({"tracks": ["Keys"], "at": at})).unwrap();
        }
        let ids: Vec<_> = clips(&e, 0).iter().map(|c| c.id).collect();
        assert_eq!(ids.len(), 13);
        e.execute("midi.new_clip", &json!({"track": "Keys", "start": SLOW, "length": SECOND})).unwrap();
        e.execute("edit.mode", &json!({"mode": mode})).unwrap();
        e.execute("edit.move_clips", &json!({"clips": ids, "to": SLOW + SECOND})).unwrap();
        let moved: Vec<Clip> = clips(&e, 0).into_iter().filter(|c| ids.contains(&c.id)).collect();
        assert_eq!(moved.len(), ids.len(), "{mode}: no clip is lost");
        assert!(moved.windows(2).all(|pair| pair[0].end() == pair[1].start), "{mode}: {:?}", moved.iter().map(Clip::range).collect::<Vec<_>>());
    }
}

/// Nudging goes on from the selection, so that has to cover the clip at its new length: the next nudge would cut it in
/// two otherwise.
#[test]
fn a_midi_clip_nudged_over_a_tempo_change_and_back_stays_whole() {
    for by_clip in [false, true] {
        let (mut e, [_, second]) = two_bars(true);
        let before = clips(&e, 0);
        let select = if by_clip { json!({"clips": [second]}) } else { json!({"tracks": ["Keys"], "start": 2 * SECOND, "end": 4 * SECOND}) };
        e.execute("edit.select", &select).unwrap();
        for direction in [1, 1, -1, -1] {
            e.execute("edit.nudge", &json!({"count": 5, "direction": direction})).unwrap();
            let (all, selection) = (clips(&e, 0), e.session().edit.selection);
            assert_eq!((all.len(), heard(&e, &all)), (2, 8), "by clip: {by_clip}");
            assert_eq!(selection, all[1].range(), "by clip: {by_clip}");
        }
        assert_eq!(clips(&e, 0), before);
        // Stopped at 0, the selection is still on the clip.
        e.execute("edit.nudge", &json!({"count": 9, "direction": -1})).unwrap();
        assert_eq!(e.session().edit.selection, clips(&e, 0)[0].range(), "by clip: {by_clip}");
    }
    // In Shuffle the later clip comes along unasked: the selection still follows the nudged one alone.
    let (mut e, [first, _]) = two_bars(true);
    let before = clips(&e, 0);
    e.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
    e.execute("edit.select", &json!({"clips": [first]})).unwrap();
    for direction in [1, 1, -1, -1] {
        e.execute("edit.nudge", &json!({"count": 7, "direction": direction})).unwrap();
        let (all, selection) = (clips(&e, 0), e.session().edit.selection);
        assert_eq!((all.len(), heard(&e, &all)), (2, 8), "direction {direction}");
        assert_eq!(selection, all[0].range(), "direction {direction}");
    }
    assert_eq!(clips(&e, 0), before);
}

/// A clip that a Shuffle nudge carries over a tempo change gets longer, or goes further than the step: it still stops at the
/// locked clip, no clip covers another, and with Automation Follows Edit the volume stays with the notes.
#[test]
fn a_shuffle_nudge_to_a_slower_tempo_stops_the_carried_midi_clip_at_a_locked_one() {
    for ticks in [false, true] {
        let (mut e, [first, _]) = two_bars(ticks);
        let lock = SLOW + SECOND;
        e.execute("midi.new_clip", &json!({"track": "Keys", "start": lock, "length": SECOND})).unwrap();
        e.execute("clip.edit_lock", &json!({"clips": [clips(&e, lock)[0].id]})).unwrap();
        e.execute("options.automation_follows_edit", &json!({"value": true})).unwrap();
        // One volume for each note of the second bar.
        for beat in 0..4 {
            let at = 2 * SECOND + beat * SECOND / 2;
            for (at, db) in [(at, -3 * beat), (at + SECOND / 2 - 1, -3 * beat)] {
                e.execute("automation.set_point", &json!({"track": "Keys", "param": "volume", "at": at, "value": db})).unwrap();
            }
        }
        let volumes = |e: &Engine| {
            let s = e.session();
            let carried = &clips(e, 0)[1];
            let lane = s.track_by_name("Keys").unwrap().automation.iter().find(|l| l.param == AutoParam::Volume).unwrap();
            let base = s.tempo.samples_to_ticks(carried.start, s.sample_rate);
            let at = |beat: i64| s.tempo.tick_to_samples(base + beat * 960 + 480, s.sample_rate);
            (0..4).map(|beat| lane.value_at(at(beat), 0.0).round()).collect::<Vec<_>>()
        };
        let was = volumes(&e);
        e.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
        e.execute("view.nudge", &json!({"value": {"samples": 7 * SECOND}})).unwrap();
        e.execute("edit.nudge", &json!({"clips": [first]})).unwrap();
        let all = clips(&e, 0);
        assert_eq!((all.len(), heard(&e, &all[..2])), (3, 8), "ticks: {ticks}");
        assert!(all[1].end() > SLOW, "ticks: {ticks}: it reaches the slower tempo");
        assert!(all[0].end() <= all[1].start && all[1].end() <= lock, "ticks: {ticks}: {:?}", all.iter().map(Clip::range).collect::<Vec<_>>());
        assert!(lock - all[1].end() <= 2, "ticks: {ticks}: it goes as far as it can");
        assert_eq!(volumes(&e), was, "ticks: {ticks}");
    }
}

/// A nudge that has nowhere to go leaves the selection alone, also when it covers only part of a clip.
#[test]
fn a_nudge_at_the_start_of_the_song_keeps_the_selection() {
    for ticks in [false, true] {
        let (mut e, _) = two_bars(ticks);
        e.execute("edit.select", &json!({"tracks": ["Keys"], "start": 0, "end": SECOND})).unwrap();
        let before = clips(&e, 0);
        e.execute("edit.nudge", &json!({"direction": -1})).unwrap();
        assert_eq!((e.session().edit.selection, clips(&e, 0)), (soundcraft_time::Range::new(0, SECOND), before), "ticks: {ticks}");
    }
}

/// On a track that counts in samples the clips keep their places in time, and at a slower tempo each gets as long as its notes
/// need: all of them play, and back at the old place the clips are as they were.
#[test]
fn midi_clips_moved_together_to_a_slower_tempo_and_back_keep_all_notes_on_a_samples_track() {
    let (mut e, ids) = two_bars(false);
    let before = clips(&e, 0);
    e.execute("edit.move_clips", &json!({"clips": ids, "to": SLOW})).unwrap();
    let there = heard(&e, &clips(&e, SLOW));
    e.execute("edit.move_clips", &json!({"clips": ids, "to": 0})).unwrap();
    assert_eq!((there, heard(&e, &clips(&e, 0))), (8, 8));
    assert_eq!(clips(&e, 0), before);
}

/// Two clips on a track that counts in bars and beats: the one the move goes by lands exactly there, the other keeps its
/// distance in beats, and neither goes before the start of the session.
#[test]
fn clips_keep_their_beats_from_the_clip_the_move_goes_by() {
    for copy in [false, true] {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"kind": "instrument", "name": "Keys"})).unwrap();
        e.execute("track.timebase", &json!({"tracks": ["Keys"], "ticks": true})).unwrap();
        // 60 bpm from bar 1, 120 bpm from 8 s on.
        e.execute("event.tempo", &json!({"bpm": 60, "at": 0})).unwrap();
        e.execute("event.tempo", &json!({"bpm": 120, "at": 384_000})).unwrap();
        let ids = [480_000, 576_000]
            .map(|at| e.execute("midi.new_clip", &json!({"track": "Keys", "start": at, "length": 96_000})).unwrap()["clip"].clone());
        let ticks = |e: &Engine, at| e.session().tempo.samples_to_ticks(at, e.session().sample_rate);
        for (to, lands) in [(288_000, 288_000), (100_000, 192_000)] {
            let r = e.execute("edit.move_clips", &json!({"clips": ids, "to": to, "anchor": ids[1], "copy": copy})).unwrap();
            let now: Vec<_> = if copy { r["clips"].as_array().unwrap().clone() } else { ids.to_vec() };
            let starts: Vec<i64> = now.iter().map(|c| e.session().find_clip(ClipId(c.as_u64().unwrap())).unwrap().1.start).collect();
            assert_eq!(starts[1], lands, "copy {copy}, to {to}");
            assert_eq!(ticks(&e, starts[1]) - ticks(&e, starts[0]), ticks(&e, 576_000) - ticks(&e, 480_000), "copy {copy}, to {to}: {starts:?}");
            e.execute("edit.undo", &json!({})).unwrap();
        }
    }
}

/// The end of the clip meets the next one: it doesn't cover it with the length it gets at the slower tempo.
#[test]
fn a_midi_clip_snapped_to_the_next_one_at_a_slower_tempo_leaves_that_alone() {
    let (mut e, [_, second]) = two_bars(true);
    e.execute("midi.new_clip", &json!({"track": "Keys", "start": SLOW + 6 * SECOND, "length": SECOND})).unwrap();
    let next = clips(&e, SLOW);
    e.execute("edit.snap_next", &json!({"clips": [second]})).unwrap();
    let there = clips(&e, SLOW);
    assert_eq!(there.get(1), next.first());
    assert_eq!((heard(&e, &there), there[0].end()), (4, there[1].start));
}

/// With Automation Follows Edit on, a ride stays with the notes it was made for: each note of a clip that is moved, copied,
/// snapped or pasted to another tempo plays at the volume it had. The jump on the third beat stays a jump, and what the
/// clip lands next to keeps its curve.
#[test]
fn automation_under_a_midi_clip_stays_with_its_notes_at_another_tempo() {
    let volume = |e: &Engine, at: i64| {
        let track = e.session().track_by_name("Keys").unwrap();
        track.automation.iter().find(|l| l.param == AutoParam::Volume).unwrap().value_at(at, 0.0)
    };
    for how in ["move", "copy", "snap", "paste"] {
        for ticks in [false, true] {
            let (mut e, [first, second]) = two_bars(ticks);
            e.execute("options.automation_follows_edit", &json!({"value": true})).unwrap();
            let beat = SECOND / 2;
            let ride = [(0, 0.0), (beat, -6.0), (2 * beat - 1, -6.0), (2 * beat, -20.0), (3 * beat, -12.0), (4 * beat - 1, -3.0)];
            for (at, db) in ride {
                e.execute("automation.set_point", &json!({"track": "Keys", "param": "volume", "at": at, "value": db})).unwrap();
            }
            for (at, db) in [(SLOW - 1, -9.0), (SLOW + 8 * SECOND, -9.0)] {
                e.execute("automation.set_point", &json!({"track": "Keys", "param": "volume", "at": at, "value": db})).unwrap();
            }
            let was: Vec<f32> = (0..4).map(|n| volume(&e, n * beat)).collect();
            match how {
                "snap" => {
                    e.execute("edit.clear", &json!({"clips": [second]})).unwrap();
                    e.execute("midi.new_clip", &json!({"track": "Keys", "start": SLOW + 6 * SECOND, "length": SECOND})).unwrap();
                    e.execute("edit.snap_next", &json!({"clips": [first]})).unwrap();
                }
                "paste" => {
                    e.execute("edit.copy", &json!({"tracks": ["Keys"], "start": 0, "end": 2 * SECOND})).unwrap();
                    e.execute("edit.paste", &json!({"tracks": ["Keys"], "at": SLOW})).unwrap();
                }
                _ => {
                    e.execute("edit.move_clips", &json!({"clips": [first], "to": SLOW, "copy": how == "copy"})).unwrap();
                }
            }
            let there = clips(&e, SLOW)[0].clone();
            let heard = |e: &Engine, n: i64| volume(e, there.start + n * SECOND);
            for n in 0..4 {
                assert!((heard(&e, n) - was[n as usize]).abs() < 0.1, "{how}, ticks: {ticks}: note {n}: {} was {}", heard(&e, n), was[n as usize]);
            }
            assert!((volume(&e, there.start + 2 * SECOND - 3) - -6.0).abs() < 0.1, "{how}, ticks: {ticks}");
            assert!((volume(&e, SLOW + 8 * SECOND) - -9.0).abs() < 0.1, "{how}, ticks: {ticks}");
            if how == "move" {
                // Back at the faster tempo, too.
                e.execute("edit.move_clips", &json!({"clips": [first], "to": 0})).unwrap();
                let back: Vec<f32> = (0..4).map(|n| volume(&e, n * beat)).collect();
                assert!(back.iter().zip(&was).all(|(a, b)| (a - b).abs() < 0.1), "ticks: {ticks}: {back:?} was {was:?}");
            }
        }
    }
}

/// The last value of a ride comes along when its point, on the last sample of the clip, has no sample of its own at a faster
/// tempo.
#[test]
fn a_copied_ride_reaches_its_last_value_at_a_faster_tempo() {
    let (mut e, [first, _]) = two_bars(false);
    e.execute("event.tempo", &json!({"bpm": 360, "at": SLOW})).unwrap();
    e.execute("options.automation_follows_edit", &json!({"value": true})).unwrap();
    for (at, db) in [(0, -12.0), (2 * SECOND - 1, -3.0)] {
        e.execute("automation.set_point", &json!({"track": "Keys", "param": "volume", "at": at, "value": db})).unwrap();
    }
    e.execute("edit.move_clips", &json!({"clips": [first], "to": SLOW, "copy": true})).unwrap();
    let copy = clips(&e, SLOW)[0].range();
    let track = e.session().track_by_name("Keys").unwrap();
    let volume = track.automation.iter().find(|l| l.param == AutoParam::Volume).unwrap();
    assert!((volume.value_at(copy.end - 1, 0.0) - -3.0).abs() < 0.1);
}

/// At a faster tempo a pasted clip gets shorter. The curve behind it, past the end of the selection that the paste leaves,
/// stays as it was.
#[test]
fn a_paste_at_a_faster_tempo_leaves_the_curve_behind_it_alone() {
    let (mut e, _) = two_bars(false);
    e.execute("event.tempo", &json!({"bpm": 240, "at": SLOW})).unwrap();
    e.execute("options.automation_follows_edit", &json!({"value": true})).unwrap();
    let after = SLOW + 3 * SECOND / 2;
    for (at, db) in [(0, -12.0), (2 * SECOND - 1, -3.0), (after, -20.0), (after + 1_000, -9.0)] {
        e.execute("automation.set_point", &json!({"track": "Keys", "param": "volume", "at": at, "value": db})).unwrap();
    }
    e.execute("edit.copy", &json!({"tracks": ["Keys"], "start": 0, "end": 2 * SECOND})).unwrap();
    e.execute("edit.paste", &json!({"tracks": ["Keys"], "at": SLOW})).unwrap();
    assert!(e.session().edit.selection.end < after, "{:?}", e.session().edit.selection);
    let track = e.session().track_by_name("Keys").unwrap();
    let volume = track.automation.iter().find(|l| l.param == AutoParam::Volume).unwrap();
    assert!((volume.value_at(after, 0.0) - -20.0).abs() < 0.1, "{:?}", volume.points);
}

/// A clip copied to a slower tempo gets longer. A locked clip that it reaches there stays, and keeps its automation.
#[test]
fn a_copy_that_reaches_a_locked_clip_leaves_that_clips_automation() {
    let (mut e, [first, _]) = two_bars(false);
    e.execute("options.automation_follows_edit", &json!({"value": true})).unwrap();
    let held = SLOW + 3 * SECOND;
    e.execute("midi.new_clip", &json!({"track": "Keys", "start": held, "length": SECOND})).unwrap();
    let locked = json!(clips(&e, held)[0].id);
    for (at, db) in [(0, -12.0), (2 * SECOND - 1, -3.0), (held, -20.0), (held + SECOND - 1, -9.0)] {
        e.execute("automation.set_point", &json!({"track": "Keys", "param": "volume", "at": at, "value": db})).unwrap();
    }
    e.execute("clip.edit_lock", &json!({"clips": [locked]})).unwrap();
    e.execute("edit.move_clips", &json!({"clips": [first], "to": SLOW, "copy": true})).unwrap();
    let track = e.session().track_by_name("Keys").unwrap();
    let volume = track.automation.iter().find(|l| l.param == AutoParam::Volume).unwrap();
    assert!((volume.value_at(SLOW, 0.0) - -12.0).abs() < 0.1, "the copy brings its own: {:?}", volume.points);
    for (at, db) in [(held, -20.0), (held + SECOND - 1, -9.0)] {
        assert!((volume.value_at(at, 0.0) - db).abs() < 0.1, "{:?}", volume.points);
    }
}

/// What lies behind the pasted range keeps its volume, and the rest copied with the clip brings its own along.
#[test]
fn a_clip_behind_a_paste_at_another_tempo_keeps_its_volume() {
    for ticks in [false, true] {
        for bpm in [30, 60, 240] {
            for rest in [0, SECOND] {
                let (mut e, [_, second]) = two_bars(ticks);
                e.execute("edit.move_clips", &json!({"clips": [second], "to": 5 * SECOND})).unwrap();
                e.execute("event.tempo", &json!({"bpm": bpm, "at": SLOW})).unwrap();
                e.execute("options.automation_follows_edit", &json!({"value": true})).unwrap();
                let points = [(0, -5.0), (2 * SECOND - 1, -5.0), (2 * SECOND, -12.0), (3 * SECOND - 1, -12.0), (3 * SECOND, -20.0)];
                for (at, db) in points {
                    e.execute("automation.set_point", &json!({"track": "Keys", "param": "volume", "at": at, "value": db})).unwrap();
                }
                e.execute("edit.copy", &json!({"tracks": ["Keys"], "start": 0, "end": 2 * SECOND + rest})).unwrap();
                e.execute("edit.paste", &json!({"tracks": ["Keys"], "at": SLOW})).unwrap();
                let (clip, selection) = (clips(&e, SLOW)[0].range(), e.session().edit.selection);
                let track = e.session().track_by_name("Keys").unwrap();
                let volume = track.automation.iter().find(|l| l.param == AutoParam::Volume).unwrap();
                let at = |at: i64| volume.value_at(at, 0.0).round();
                let case = format!("ticks: {ticks}, {bpm} bpm, rest: {rest}");
                assert_eq!([at(clip.start), at(clip.end - 10)], [-5.0; 2], "{case}: the clip");
                if rest > 0 {
                    assert_eq!([at(clip.end + 10), at(selection.end - 1)], [-12.0; 2], "{case}: the rest");
                }
                assert_eq!([at(SLOW - 1), at(selection.end), at(selection.end + 2 * SECOND)], [-20.0; 3], "{case}: around it");
            }
        }
    }
}

/// A copy that reaches a locked clip plays its own ride up to it, and the locked clip plays as before, also without a point of its own.
#[test]
fn a_copy_beside_a_locked_clip_changes_only_its_own_volume() {
    for bpm in [60, 120] {
        let (mut e, [first, _]) = two_bars(false);
        e.execute("event.tempo", &json!({"bpm": bpm, "at": SLOW})).unwrap();
        e.execute("options.automation_follows_edit", &json!({"value": true})).unwrap();
        for (at, db) in [(0, -12.0), (2 * SECOND - 1, -3.0), (2 * SECOND, -20.0)] {
            e.execute("automation.set_point", &json!({"track": "Keys", "param": "volume", "at": at, "value": db})).unwrap();
        }
        let held = SLOW + SECOND;
        e.execute("midi.new_clip", &json!({"track": "Keys", "start": held, "length": SECOND})).unwrap();
        e.execute("clip.edit_lock", &json!({"clips": [clips(&e, held)[0].id]})).unwrap();
        e.execute("edit.move_clips", &json!({"clips": [first], "to": SLOW, "copy": true})).unwrap();
        let track = e.session().track_by_name("Keys").unwrap();
        let volume = track.automation.iter().find(|l| l.param == AutoParam::Volume).unwrap();
        let at = |at: i64| volume.value_at(at, 0.0).round();
        // A second into the copy the ride is halfway up at 120 bpm, a quarter at 60.
        let there = if bpm == 60 { -10.0 } else { -8.0 };
        assert_eq!([at(SLOW), at(held - 1)], [-12.0, there], "{bpm} bpm: the copy, up to the locked clip");
        assert_eq!([at(held), at(held + SECOND - 1)], [-20.0; 2], "{bpm} bpm: the locked clip");
    }
}

/// Nudge doesn't close gaps, in Shuffle either, so the clip fits the tempo there as in the other modes.
#[test]
fn a_midi_clip_nudged_in_shuffle_keeps_its_notes_at_a_slower_tempo() {
    let (mut e, [_, second]) = two_bars(false);
    e.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
    e.execute("edit.shift", &json!({"clips": [second], "by": 7 * SECOND})).unwrap();
    let there = clips(&e, SLOW);
    assert_eq!((there.len(), heard(&e, &there)), (1, 4));
}

/// Copies that reach a locked clip or end before it leave its volume alone, and bring along the ride that goes over both of them.
#[test]
fn two_copies_before_a_locked_clip_keep_their_ride_and_its_volume() {
    for held in [3, 4, 6].map(|second| SLOW + second * SECOND) {
        let (mut e, both) = two_bars(false);
        e.execute("event.tempo", &json!({"bpm": 120, "at": SLOW})).unwrap();
        e.execute("options.automation_follows_edit", &json!({"value": true})).unwrap();
        for (at, db) in [(0, -12.0), (4 * SECOND - 1, -4.0), (4 * SECOND, -20.0)] {
            e.execute("automation.set_point", &json!({"track": "Keys", "param": "volume", "at": at, "value": db})).unwrap();
        }
        e.execute("midi.new_clip", &json!({"track": "Keys", "start": held, "length": SECOND})).unwrap();
        e.execute("clip.edit_lock", &json!({"clips": [clips(&e, held)[0].id]})).unwrap();
        e.execute("edit.move_clips", &json!({"clips": both, "by": SLOW, "copy": true})).unwrap();
        let track = e.session().track_by_name("Keys").unwrap();
        let volume = track.automation.iter().find(|l| l.param == AutoParam::Volume).unwrap();
        let at = |second: i64| volume.value_at(SLOW + second * SECOND, 0.0).round();
        assert_eq!([at(0), at(1), at(2)], [-12.0, -10.0, -8.0], "locked at {held}: the copies");
        assert_eq!([held, held + SECOND - 1].map(|at| volume.value_at(at, 0.0).round()), [-20.0; 2], "locked at {held}: the locked clip");
    }
}

/// A ramp over a tempo change, before the clip moves or after, still gives each note the volume it had: the lane ramps in
/// samples, so the point where the tempo changes needs a value of its own.
#[test]
fn a_ramp_over_a_tempo_change_gives_the_notes_their_volumes_when_a_midi_clip_moves() {
    let volume = |e: &Engine, at: i64| {
        let track = e.session().track_by_name("Keys").unwrap();
        track.automation.iter().find(|l| l.param == AutoParam::Volume).unwrap().value_at(at, 0.0)
    };
    // The volume under each of the four quarter notes of a clip.
    let notes = |e: &Engine, c: &Clip| -> Vec<f32> {
        let s = e.session();
        let base = s.tempo.samples_to_ticks(c.start, s.sample_rate);
        (0..4).map(|n| volume(e, s.tempo.tick_to_samples(base + n * 960, s.sample_rate))).collect()
    };
    // From where the clip is to where it goes: one that ends before the tempo change goes over it, and one that is over it goes
    // away from it.
    for (from, length, to) in [(0, 2 * SECOND, SLOW - SECOND), (SLOW - SECOND, 3 * SECOND, 20 * SECOND)] {
        for how in ["move", "copy", "paste"] {
            for ticks in [false, true] {
                let (mut e, _) = two_bars(ticks);
                e.execute("edit.clear", &json!({"clips": clips(&e, 0).iter().map(|c| c.id).collect::<Vec<_>>()})).unwrap();
                e.execute("midi.new_clip", &json!({"track": "Keys", "start": from, "length": length})).unwrap();
                let id = clips(&e, 0)[0].id;
                for beat in 0..4 {
                    e.execute("midi.note_add", &json!({"clip": id, "pitch": 60 + beat, "start_ticks": beat * 960, "length_ticks": 900})).unwrap();
                }
                let clip = clips(&e, 0)[0].clone();
                e.execute("options.automation_follows_edit", &json!({"value": true})).unwrap();
                for (at, db) in [(clip.start, 0.0), (clip.end() - 1, -12.0)] {
                    e.execute("automation.set_point", &json!({"track": "Keys", "param": "volume", "at": at, "value": db})).unwrap();
                }
                let was = notes(&e, &clip);
                match how {
                    "paste" => {
                        e.execute("edit.copy", &json!({"tracks": ["Keys"], "start": clip.start, "end": clip.end()})).unwrap();
                        e.execute("edit.paste", &json!({"tracks": ["Keys"], "at": to})).unwrap();
                    }
                    _ => {
                        e.execute("edit.move_clips", &json!({"clips": [id], "to": to, "copy": how == "copy"})).unwrap();
                    }
                }
                let there = clips(&e, to - SECOND).into_iter().find(|c| c.start >= to - 1).unwrap();
                let now = notes(&e, &there);
                let case = format!("{how}, ticks: {ticks}, from {from} to {to}");
                assert!(now.iter().zip(&was).all(|(a, b)| (a - b).abs() < 0.1), "{case}: {now:?} was {was:?}");
            }
        }
    }
}

/// A clip moved to a faster tempo and back is as long as it was, and leaves the clip that touched it alone: its end was rounded
/// to a sample over there, which is more than a sample at the slower tempo.
#[test]
fn a_midi_clip_moved_to_a_faster_tempo_and_back_does_not_cut_the_clip_it_touched() {
    for bpm in 130..=300 {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"kind": "instrument", "name": "Keys"})).unwrap();
        e.execute("track.timebase", &json!({"tracks": ["Keys"], "ticks": false})).unwrap();
        e.execute("event.tempo", &json!({"bpm": 60, "at": 0})).unwrap();
        e.execute("event.tempo", &json!({"bpm": bpm, "at": 40 * SECOND})).unwrap();
        // One bar at 60 bpm, and a clip right behind it.
        e.execute("midi.new_clip", &json!({"track": "Keys", "start": 0, "length": 4 * SECOND})).unwrap();
        e.execute("midi.new_clip", &json!({"track": "Keys", "start": 4 * SECOND, "length": SECOND})).unwrap();
        let before = clips(&e, 0);
        e.execute("edit.move_clips", &json!({"clips": [before[0].id], "to": 40 * SECOND})).unwrap();
        e.execute("edit.move_clips", &json!({"clips": [before[0].id], "to": 0})).unwrap();
        assert_eq!(clips(&e, 0), before, "{bpm} bpm");
    }
}

/// The End typed into the Spot dialog is where a MIDI clip ends, whatever the tempo is where it lands.
#[test]
fn a_midi_clip_ends_where_it_was_asked_to_at_another_tempo() {
    for ticks in [false, true] {
        for end in [SLOW + 3 * SECOND, SLOW + 4 * SECOND + 7, 9 * SECOND] {
            let (mut e, [first, _]) = two_bars(ticks);
            let id = serde_json::from_value::<ClipId>(first.clone()).unwrap();
            let by = soundcraft_engine::edit::delta_for_end_at(e.session(), &[id], &[], None, end).unwrap();
            e.execute("edit.move_clips", &json!({"clips": [first], "by": by})).unwrap();
            let moved = e.session().find_clip(id).unwrap().1.clone();
            assert!(moved.end() <= end && end - moved.end() <= 1, "ticks: {ticks}: it ends at {} and not at {end}", moved.end());
            assert_eq!(heard(&e, &[moved]), 4, "ticks: {ticks}");
        }
    }
}

/// Clips on bars and beats that touch still do at another tempo, wherever their edges were rounded to samples, and the ride of
/// the first one still gets to its last value.
#[test]
fn touching_midi_clips_still_touch_at_a_slower_tempo_on_a_bars_and_beats_track() {
    for how in ["move", "copy", "paste"] {
        for bpm in 90..=200 {
            let mut e = Engine::default();
            e.execute("track.new", &json!({"kind": "instrument", "name": "Keys"})).unwrap();
            e.execute("track.timebase", &json!({"tracks": ["Keys"], "ticks": true})).unwrap();
            e.execute("options.automation_follows_edit", &json!({"value": true})).unwrap();
            e.execute("event.tempo", &json!({"bpm": bpm, "at": 0})).unwrap();
            let bar = |e: &Engine, n: i64| e.session().tempo.tick_to_samples(n * 3840, e.session().sample_rate);
            let slow = bar(&e, 8);
            e.execute("event.tempo", &json!({"bpm": 60, "at": slow})).unwrap();
            let edges = [1, 2, 3].map(|n| bar(&e, n));
            for (start, end) in [(edges[0], edges[1]), (edges[1], edges[2])] {
                e.execute("midi.new_clip", &json!({"track": "Keys", "start": start, "end": end})).unwrap();
            }
            for (at, db) in [(edges[0], 0.0), (edges[1] - 1, -12.0), (edges[1], -24.0)] {
                e.execute("automation.set_point", &json!({"track": "Keys", "param": "volume", "at": at, "value": db})).unwrap();
            }
            let to = bar(&e, 9);
            if how == "paste" {
                e.execute("edit.copy", &json!({"tracks": ["Keys"], "start": edges[0], "end": edges[2]})).unwrap();
                e.execute("edit.paste", &json!({"tracks": ["Keys"], "at": to})).unwrap();
            } else {
                let ids: Vec<ClipId> = clips(&e, 0).iter().map(|c| c.id).collect();
                e.execute("edit.move_clips", &json!({"clips": ids, "to": to, "copy": how == "copy"})).unwrap();
            }
            let there = clips(&e, slow);
            assert_eq!(there[0].end(), there[1].start, "{how}, {bpm} bpm");
            let track = e.session().track_by_name("Keys").unwrap();
            let volume = track.automation.iter().find(|l| l.param == AutoParam::Volume).unwrap();
            assert_eq!(volume.value_at(there[0].end() - 10, 0.0).round(), -12.0, "{how}, {bpm} bpm: the end of the ride");
        }
    }
}

/// Snap to Next leaves a MIDI clip touching the next one at a single tempo, also where the bar lines fall between samples,
/// doesn't move one that already touches it, and the End typed into the Spot dialog is where it ends.
#[test]
fn a_midi_clip_snapped_to_the_next_one_at_one_tempo_touches_it() {
    for ticks in [false, true] {
        for bpm in 90..=130 {
            let mut e = Engine::default();
            e.execute("track.new", &json!({"kind": "instrument", "name": "Keys"})).unwrap();
            e.execute("track.timebase", &json!({"tracks": ["Keys"], "ticks": ticks})).unwrap();
            e.execute("event.tempo", &json!({"bpm": bpm, "at": 0})).unwrap();
            let bar = |e: &Engine, n: i64| e.session().tempo.tick_to_samples(n * 3840, e.session().sample_rate);
            for (start, end) in [(bar(&e, 4), bar(&e, 5)), (bar(&e, 6), bar(&e, 7))] {
                e.execute("midi.new_clip", &json!({"track": "Keys", "start": start, "end": end})).unwrap();
            }
            let first = clips(&e, 0)[0].id;
            e.execute("edit.snap_next", &json!({"clips": [first]})).unwrap();
            let there = clips(&e, 0);
            assert_eq!(there[0].end(), there[1].start, "ticks: {ticks}, {bpm} bpm");
            let touching = there[0].range();
            e.execute("edit.snap_next", &json!({"clips": [first]})).unwrap();
            assert_eq!(clips(&e, 0)[0].range(), touching, "ticks: {ticks}, {bpm} bpm: it moved again");
            let end = bar(&e, 9);
            let by = soundcraft_engine::edit::delta_for_end_at(e.session(), &[first], &[], None, end).unwrap();
            e.execute("edit.move_clips", &json!({"clips": [first], "by": by})).unwrap();
            assert_eq!(e.session().find_clip(first).unwrap().1.end(), end, "ticks: {ticks}, {bpm} bpm: Spot End");
        }
    }
}

/// A bar looped or repeated into the slow part fills bar after bar there, each with all of its notes.
#[test]
fn a_midi_clip_looped_or_repeated_into_a_slower_part_keeps_its_notes_in_every_bar() {
    for (ticks, repeat) in [(false, false), (true, false), (false, true), (true, true)] {
        let (mut e, [_, second]) = two_bars(ticks);
        if repeat {
            // The bar and the empty beat after it: that rest gets longer too.
            e.execute("edit.copy", &json!({"tracks": ["Keys"], "start": 2 * SECOND, "end": 4 * SECOND + SECOND / 2})).unwrap();
            e.execute("edit.paste_repeat_to_fill", &json!({"tracks": ["Keys"], "start": SLOW, "end": SLOW + 10 * SECOND})).unwrap();
            let there = clips(&e, SLOW);
            assert_eq!((there.len(), heard(&e, &there)), (2, 8), "ticks: {ticks}");
            assert_eq!(there[1].start, there[0].end() + SECOND, "ticks: {ticks}");
        } else {
            e.execute("clip.loop", &json!({"clip": second, "count": 5})).unwrap();
            let all = clips(&e, 0);
            assert_eq!((all.len(), heard(&e, &all)), (6, 24), "ticks: {ticks}");
            assert!(all.windows(2).all(|pair| pair[0].end() == pair[1].start), "ticks: {ticks}");
        }
    }
}

/// In Shuffle mode the clips behind make room for the length a clip gets at the slower tempo.
#[test]
fn a_midi_clip_put_in_a_slower_part_in_shuffle_mode_keeps_its_notes_and_covers_nothing() {
    for how in ["move", "copy", "paste"] {
        let (mut e, [_, second]) = two_bars(true);
        for start in [SLOW, SLOW + 4 * SECOND] {
            e.execute("midi.new_clip", &json!({"track": "Keys", "start": start, "length": 4 * SECOND})).unwrap();
        }
        let behind = clips(&e, SLOW + 4 * SECOND)[0].clone();
        e.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
        if how == "paste" {
            e.execute("edit.copy", &json!({"tracks": ["Keys"], "start": 2 * SECOND, "end": 4 * SECOND})).unwrap();
            e.execute("edit.paste", &json!({"tracks": ["Keys"], "at": behind.start})).unwrap();
        } else {
            e.execute("edit.move_clips", &json!({"clips": [second], "to": behind.start, "copy": how == "copy"})).unwrap();
        }
        let all = clips(&e, 0);
        let at = all.iter().position(|c| c.id == behind.id).unwrap();
        assert_eq!(heard(&e, &all[at - 1..at]), 4, "{how}");
        assert_eq!((all[at].start, all[at].length), (all[at - 1].end(), behind.length), "{how}");
    }
}

/// In Shuffle mode the automation goes with the notes too, and the clip that gets pushed along keeps its own, also when the
/// clip in front of it got shorter.
#[test]
fn automation_stays_with_the_notes_and_off_the_next_clip_in_shuffle_mode() {
    let volume = |e: &Engine, at: i64| {
        let track = e.session().track_by_name("Keys").unwrap();
        track.automation.iter().find(|l| l.param == AutoParam::Volume).unwrap().value_at(at, 0.0)
    };
    for how in ["move", "copy", "paste"] {
        for (bpm, ticks) in [(60, false), (60, true), (240, false), (240, true)] {
            let (mut e, [_, second]) = two_bars(ticks);
            e.execute("event.tempo", &json!({"bpm": bpm, "at": SLOW})).unwrap();
            for start in [SLOW, SLOW + 4 * SECOND] {
                e.execute("midi.new_clip", &json!({"track": "Keys", "start": start, "length": 4 * SECOND})).unwrap();
            }
            e.execute("options.automation_follows_edit", &json!({"value": true})).unwrap();
            let next = clips(&e, SLOW + 4 * SECOND)[0].clone();
            let beat = SECOND / 2;
            for n in 0..4 {
                for at in [2 * SECOND + n * beat, 2 * SECOND + (n + 1) * beat - 1] {
                    e.execute("automation.set_point", &json!({"track": "Keys", "param": "volume", "at": at, "value": -3 * (n + 1)})).unwrap();
                }
            }
            for (at, db) in [(0, -20.0), (SECOND, -30.0), (4 * SECOND - 1, -24.0)] {
                e.execute("automation.set_point", &json!({"track": "Keys", "param": "volume", "at": next.start + at, "value": db})).unwrap();
            }
            e.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
            if how == "paste" {
                e.execute("edit.copy", &json!({"tracks": ["Keys"], "start": 2 * SECOND, "end": 4 * SECOND})).unwrap();
                e.execute("edit.paste", &json!({"tracks": ["Keys"], "at": next.start})).unwrap();
            } else {
                e.execute("edit.move_clips", &json!({"clips": [second], "to": next.start, "copy": how == "copy"})).unwrap();
            }
            let all = clips(&e, 0);
            let at = all.iter().position(|c| c.id == next.id).unwrap();
            let (put, pushed) = (&all[at - 1], &all[at]);
            for n in 0..4 {
                let middle = put.start + (2 * n + 1) * put.length / 8;
                assert!(
                    (volume(&e, middle) - -3.0 * (n + 1) as f32).abs() < 0.1,
                    "{how} to {bpm}, ticks: {ticks}: note {n} at {}",
                    volume(&e, middle)
                );
            }
            for (from, db) in [(0, -20.0), (SECOND, -30.0), (4 * SECOND - 1, -24.0)] {
                let now = volume(&e, pushed.start + from);
                assert!((now - db).abs() < 0.1, "{how} to {bpm}, ticks: {ticks}: {now} was {db}");
            }
        }
    }
}

/// The clips on both sides of it have no breakpoints of their own here: they keep the level they had where the new clip
/// touches them, at the length it has at the other tempo, while its own automation stays with its notes.
#[test]
fn a_midi_clip_that_changes_length_in_shuffle_mode_leaves_the_levels_of_the_clips_around_it() {
    let level = -20.0;
    let volume = |e: &Engine, at: i64| {
        let track = e.session().track_by_name("Keys").unwrap();
        track.automation.iter().find(|l| l.param == AutoParam::Volume).unwrap().value_at(at, 0.0)
    };
    for how in ["move", "copy", "paste"] {
        for (bpm, ticks) in [(60, false), (60, true), (240, false), (240, true)] {
            let (mut e, [_, second]) = two_bars(ticks);
            e.execute("event.tempo", &json!({"bpm": bpm, "at": SLOW})).unwrap();
            for start in [SLOW, SLOW + 4 * SECOND] {
                e.execute("midi.new_clip", &json!({"track": "Keys", "start": start, "length": 4 * SECOND})).unwrap();
            }
            e.execute("options.automation_follows_edit", &json!({"value": true})).unwrap();
            let (before, next) = (clips(&e, SLOW)[0].clone(), clips(&e, SLOW + 4 * SECOND)[0].clone());
            let beat = SECOND / 2;
            for n in 0..4 {
                for at in [2 * SECOND + n * beat, 2 * SECOND + (n + 1) * beat - 1] {
                    e.execute("automation.set_point", &json!({"track": "Keys", "param": "volume", "at": at, "value": -3 * (n + 1)})).unwrap();
                }
            }
            // One level for both clips, with nothing where they meet.
            for at in [before.start, next.end() - 1] {
                e.execute("automation.set_point", &json!({"track": "Keys", "param": "volume", "at": at, "value": level})).unwrap();
            }
            e.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
            if how == "paste" {
                e.execute("edit.copy", &json!({"tracks": ["Keys"], "start": 2 * SECOND, "end": 4 * SECOND})).unwrap();
                e.execute("edit.paste", &json!({"tracks": ["Keys"], "at": next.start})).unwrap();
            } else {
                e.execute("edit.move_clips", &json!({"clips": [second], "to": next.start, "copy": how == "copy"})).unwrap();
            }
            let all = clips(&e, 0);
            let at = all.iter().position(|c| c.id == next.id).unwrap();
            let (ahead, put, pushed) = (&all[at - 2], &all[at - 1], &all[at]);
            assert_eq!((ahead.id, ahead.end(), put.end()), (before.id, put.start, pushed.start), "{how} to {bpm}, ticks: {ticks}");
            for n in 0..4 {
                let now = volume(&e, put.start + (2 * n + 1) * put.length / 8);
                assert!((now - -3.0 * (n + 1) as f32).abs() < 0.1, "{how} to {bpm}, ticks: {ticks}: note {n} at {now}");
            }
            for (side, at) in [("before", ahead.end() - 1), ("after", pushed.start), ("the end", pushed.end() - 1)] {
                let now = volume(&e, at);
                assert!((now - level).abs() < 0.1, "{how} to {bpm}, ticks: {ticks}: {side} at {now}, was {level}");
            }
        }
    }
}

/// Its copies are a bar each, so at the slower tempo they are longer than the clip they came from. Unloop still takes all
/// of them away, and the last one that was cut short.
#[test]
fn a_loop_that_goes_on_in_a_slower_part_is_unlooped_whole() {
    let (mut e, [first, second]) = two_bars(true);
    // The bar in front plays something else, so it is no part of the loop.
    e.execute("midi.note_add", &json!({"clip": first, "pitch": 72, "start_ticks": 0, "length_ticks": 900})).unwrap();
    e.execute("clip.loop", &json!({"clip": second, "length": 17 * SECOND})).unwrap();
    let all = clips(&e, 0);
    assert!(all[4].length > all[1].length && all.last().unwrap().length < all[4].length);
    e.execute("clip.unloop", &json!({"clip": second})).unwrap();
    assert_eq!(json!(clips(&e, 0).iter().map(|c| c.id).collect::<Vec<_>>()), json!([first, second]));
}

/// Cut where its first piece is just as long in samples as the clip it was looped from, a copy at the slower tempo is no
/// copy any more: Unloop leaves both pieces.
#[test]
fn unloop_leaves_the_pieces_of_a_copy_that_was_split_in_a_slower_part() {
    let (mut e, [_, second]) = two_bars(true);
    e.execute("edit.move_clips", &json!({"clips": [second], "to": SLOW - 2 * SECOND})).unwrap();
    e.execute("clip.loop", &json!({"clip": second, "count": 2})).unwrap();
    let copy = clips(&e, SLOW)[0].clone();
    assert_eq!(copy.length, 4 * SECOND);
    e.execute("edit.separate", &json!({"tracks": ["Keys"], "at": SLOW + 2 * SECOND})).unwrap();
    let split = clips(&e, 0);
    let _ = e.execute("clip.unloop", &json!({"clip": second}));
    assert_eq!(clips(&e, 0), split);
}

/// The clip starts behind the end of the range as it was copied, and inside it at the faster tempo there.
#[test]
fn repeat_to_fill_puts_no_midi_clip_on_an_audio_track_at_a_faster_tempo() {
    let (mut e, _) = two_bars(true);
    e.execute("event.tempo", &json!({"bpm": 240, "at": SLOW})).unwrap();
    e.execute("track.new", &json!({"kind": "audio", "name": "Vox", "format": "mono"})).unwrap();
    e.execute("track.timebase", &json!({"tracks": ["Vox"], "ticks": true})).unwrap();
    // The copy starts with a rest of two seconds.
    e.execute("edit.clear", &json!({"tracks": ["Keys"], "start": 0, "end": 2 * SECOND})).unwrap();
    assert_eq!(clips(&e, 0).len(), 1);
    e.execute("edit.copy", &json!({"tracks": ["Keys"], "start": 0, "end": 4 * SECOND})).unwrap();
    let _ = e.execute("edit.paste_repeat_to_fill", &json!({"tracks": ["Vox"], "start": SLOW, "end": SLOW + 3 * SECOND / 2}));
    assert!(e.session().track_by_name("Vox").unwrap().clips().is_empty());
}

/// A breakpoint in the rest behind a clip stays behind it when the clip gets longer, and off its last notes.
#[test]
fn automation_behind_a_pasted_midi_clip_stays_behind_it_in_shuffle_mode() {
    for ticks in [false, true] {
        let (mut e, _) = two_bars(ticks);
        e.execute("midi.new_clip", &json!({"track": "Keys", "start": SLOW, "length": 4 * SECOND})).unwrap();
        e.execute("options.automation_follows_edit", &json!({"value": true})).unwrap();
        for (at, db) in [(2 * SECOND, -9.0), (4 * SECOND - 1, -9.0), (4 * SECOND + SECOND / 4, -30.0)] {
            e.execute("automation.set_point", &json!({"track": "Keys", "param": "volume", "at": at, "value": db})).unwrap();
        }
        e.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
        e.execute("edit.copy", &json!({"tracks": ["Keys"], "start": 2 * SECOND, "end": 4 * SECOND + SECOND / 2})).unwrap();
        e.execute("edit.paste", &json!({"tracks": ["Keys"], "at": SLOW})).unwrap();
        let pasted = clips(&e, SLOW)[0].clone();
        assert_eq!(pasted.length, 4 * SECOND);
        let track = e.session().track_by_name("Keys").unwrap();
        let volume = track.automation.iter().find(|l| l.param == AutoParam::Volume).unwrap();
        for note in 0..4 {
            let level = volume.value_at(pasted.start + note * SECOND + SECOND / 2, 0.0);
            assert!((level - -9.0).abs() < 0.1, "ticks: {ticks}: note {note} at {level}");
        }
        assert!(volume.points.iter().any(|p| p.at >= pasted.end() && (p.value - -30.0).abs() < 0.1), "ticks: {ticks}");
    }
}

/// Automation in a rest stays in what is left of that rest when the clip in front of it gets longer, and the rest behind
/// the last clip moves along with that clip's end.
#[test]
fn automation_in_a_rest_stays_out_of_the_longer_clip_in_shuffle_mode() {
    let (mut e, [_, second]) = two_bars(false);
    let slow = 2 * SLOW;
    e.execute("event.tempo", &json!({"bpm": 120, "at": SLOW})).unwrap();
    e.execute("event.tempo", &json!({"bpm": 60, "at": slow})).unwrap();
    e.execute("edit.move_clips", &json!({"clips": [second], "to": 6 * SECOND})).unwrap();
    e.execute("options.automation_follows_edit", &json!({"value": true})).unwrap();
    let quarter = SECOND / 4;
    // The first clip is steady at -9 and the second one at -12, with a rest of four seconds between them and one behind.
    for (at, db) in
        [(0, -9), (8 * quarter - 1, -9), (9 * quarter, -30), (20 * quarter, -20), (24 * quarter, -12), (32 * quarter - 1, -12), (33 * quarter, -40)]
    {
        e.execute("automation.set_point", &json!({"track": "Keys", "param": "volume", "at": at, "value": db})).unwrap();
    }
    let volume = |e: &Engine, at: i64| {
        let track = e.session().track_by_name("Keys").unwrap();
        track.automation.iter().find(|l| l.param == AutoParam::Volume).unwrap().value_at(at, 0.0)
    };
    let rest = volume(&e, 4 * SECOND);
    e.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
    e.execute("edit.copy", &json!({"tracks": ["Keys"], "start": 0, "end": 34 * quarter})).unwrap();
    e.execute("edit.paste", &json!({"tracks": ["Keys"], "at": slow})).unwrap();
    let pasted = clips(&e, slow);
    assert_eq!(pasted.iter().map(|c| (c.start - slow, c.length)).collect::<Vec<_>>(), [(0, 4 * SECOND), (6 * SECOND, 4 * SECOND)]);
    let mut wanted: Vec<(i64, f32)> = Vec::new();
    for eighth in 0..8 {
        wanted.push((pasted[0].start + eighth * SECOND / 2, -9.0));
        wanted.push((pasted[1].start + eighth * SECOND / 2, -12.0));
    }
    wanted.extend([(pasted[0].end(), rest), (slow + 5 * SECOND, -20.0), (pasted[1].end() - 1, -12.0), (pasted[1].end() + quarter, -40.0)]);
    for (at, db) in wanted {
        let now = volume(&e, at);
        assert!((now - db).abs() < 0.1, "{} s after the start: {now}, wanted {db}", (at - slow) as f64 / SECOND as f64);
    }
}

/// The copies in a session from before they fitted the tempo are all equally long in time. They are still one loop.
#[test]
fn unloop_still_takes_copies_that_never_fitted_the_tempo() {
    let (mut e, [first, second]) = two_bars(false);
    e.execute("midi.note_add", &json!({"clip": first, "pitch": 72, "start_ticks": 0, "length_ticks": 900})).unwrap();
    e.execute("clip.loop", &json!({"clip": second, "count": 3})).unwrap();
    e.execute("event.tempo", &json!({"bpm": 60, "at": 4 * SECOND})).unwrap();
    let all = clips(&e, 0);
    assert!(all.len() == 4 && all.iter().all(|c| c.length == 2 * SECOND));
    e.execute("clip.unloop", &json!({"clip": second})).unwrap();
    assert_eq!(clips(&e, 0), all[..2]);
}

/// The same, with a note added to the clip the loop started with, or to its first copy: they are still one loop, at a slower
/// tempo and at a faster one.
#[test]
fn unloop_still_takes_copies_that_never_fitted_the_tempo_when_one_clip_was_edited() {
    for (bpm, count, change) in [(60, 2, 1), (60, 4, 1), (60, 4, 2), (240, 2, 1), (240, 4, 1), (240, 4, 2)] {
        for edited in [0, 1] {
            let (mut e, [first, second]) = two_bars(false);
            e.execute("edit.clear", &json!({"clips": [second]})).unwrap();
            e.execute("clip.loop", &json!({"clip": first, "count": count})).unwrap();
            e.execute("event.tempo", &json!({"bpm": bpm, "at": 2 * SECOND * change})).unwrap();
            let clip = clips(&e, 0)[edited].id;
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": 72, "start_ticks": 480, "length_ticks": 240})).unwrap();
            let all = clips(&e, 0);
            assert!(all.len() == count && all.iter().all(|c| c.length == 2 * SECOND));
            let case = format!("{count} clips, {bpm} BPM from clip {change} on, clip {edited} edited");
            e.execute("clip.unloop", &json!({"clip": first})).unwrap_or_else(|why| panic!("{case}: {why}"));
            assert_eq!(clips(&e, 0), all[..1], "{case}");
        }
    }
}

/// Half of a slower copy stays, also without its other half, or when both halves have the same notes and the clip that was
/// looped has others since.
#[test]
fn unloop_keeps_half_a_slower_copy_without_the_rest_or_with_the_same_notes_twice() {
    for twice in [false, true] {
        let (mut e, [first, second]) = two_bars(true);
        e.execute("edit.clear", &json!({"clips": [first]})).unwrap();
        e.execute("event.tempo", &json!({"bpm": 60, "at": 4 * SECOND})).unwrap();
        if twice {
            e.execute("edit.clear", &json!({"clips": [second]})).unwrap();
            e.execute("midi.new_clip", &json!({"track": "Keys", "start": 2 * SECOND, "length": 2 * SECOND})).unwrap();
        }
        let origin = json!(clips(&e, 0)[0].id);
        if twice {
            for start in [0, 1920] {
                e.execute("midi.note_add", &json!({"clip": origin, "pitch": 60, "start_ticks": start, "length_ticks": 900})).unwrap();
            }
        }
        e.execute("clip.loop", &json!({"clip": origin, "count": 2})).unwrap();
        e.execute("edit.separate", &json!({"tracks": ["Keys"], "at": 6 * SECOND})).unwrap();
        let halves = clips(&e, 4 * SECOND);
        assert!(halves.len() == 2 && halves[0].length == halves[1].length);
        if twice {
            // Then the clip that was looped no longer shows what the halves are parts of.
            e.execute("midi.note_add", &json!({"clip": origin, "pitch": 72, "start_ticks": 480, "length_ticks": 240})).unwrap();
        } else {
            e.execute("edit.clear", &json!({"clips": [json!(halves[1].id)]})).unwrap();
        }
        let split = clips(&e, 0);
        let _ = e.execute("clip.unloop", &json!({"clip": origin}));
        assert_eq!(clips(&e, 0), split, "the same notes twice: {twice}");
    }
}

/// The same after one of them was edited: the notes past the end of a copy show that it is a whole one, not a piece.
#[test]
fn unloop_takes_an_edited_loop_whose_copies_never_fitted_the_tempo() {
    for (bpm, count) in [(60, 2), (60, 3), (90, 3), (240, 3)] {
        for edited in [0, 1] {
            let (mut e, [first, second]) = two_bars(false);
            // (not the same as the looped one)
            e.execute("midi.note_add", &json!({"clip": first, "pitch": 84, "start_ticks": 0, "length_ticks": 900})).unwrap();
            e.execute("clip.loop", &json!({"clip": second, "count": count})).unwrap();
            e.execute("event.tempo", &json!({"bpm": bpm, "at": 4 * SECOND})).unwrap();
            let all = clips(&e, 0);
            assert!(all.iter().all(|c| c.length == 2 * SECOND));
            let id = all[1 + edited].id;
            e.execute("midi.note_add", &json!({"clip": id, "pitch": 72, "start_ticks": 0, "length_ticks": 900})).unwrap();
            let kept = clips(&e, 0)[..2].to_vec();
            e.execute("clip.unloop", &json!({"clip": second})).unwrap();
            assert_eq!(clips(&e, 0), kept, "{count} at {bpm}, clip {edited} edited");
        }
    }
}

/// Unloop keeps both halves of a copy that was split before the tempo changed, whichever clip of the loop is selected.
#[test]
fn unloop_keeps_the_halves_of_a_copy_that_was_split_before_the_tempo_changed() {
    // With notes in both halves, and in the second one only.
    let tempos = [(60, 0), (60, 4), (60, 5), (90, 4), (240, 0), (240, 4), (240, 5)];
    for (notes, (bpm, at)) in [vec![0, 960, 1920, 2880], vec![1920]].iter().flat_map(|n| tempos.map(|t| (n, t))) {
        for selected in 0..4 {
            let (mut e, old) = two_bars(false);
            e.execute("edit.clear", &json!({"clips": old})).unwrap();
            e.execute("midi.new_clip", &json!({"track": "Keys", "start": 0, "length": 2 * SECOND})).unwrap();
            let first = clips(&e, 0)[0].id;
            for (i, at) in notes.iter().enumerate() {
                e.execute("midi.note_add", &json!({"clip": first, "pitch": 60 + i, "start_ticks": at, "length_ticks": 200})).unwrap();
            }
            e.execute("clip.loop", &json!({"clip": first, "count": 3})).unwrap();
            e.execute("edit.separate", &json!({"tracks": ["Keys"], "at": 5 * SECOND})).unwrap();
            e.execute("event.tempo", &json!({"bpm": bpm, "at": at * SECOND})).unwrap();
            let split = clips(&e, 0);
            assert!(split.len() == 4 && split[2].length == split[3].length);
            let _ = e.execute("clip.unloop", &json!({"clip": split[selected].id}));
            assert_eq!(clips(&e, 4 * SECOND), split[2..], "notes at {notes:?}, {bpm} BPM from {at} s on, clip {selected} selected");
        }
    }
}

/// When the tempo changes after a clip of a loop was split, the pieces can have notes past their ends, or be longer in beats than
/// each other. Unloop still leaves both, whatever is selected.
#[test]
fn unloop_leaves_the_pieces_of_a_split_clip_when_the_tempo_changes_after_the_split() {
    for (split, bpm, from) in [(5, 60, 0), (5, 60, 4), (5, 60, 5), (5, 240, 5), (1, 60, 2)] {
        for picked in [0..1, 1..2, 2..3, 3..4, 0..4] {
            let (mut e, [first, _]) = two_bars(false);
            e.execute("clip.loop", &json!({"clip": first, "count": 3})).unwrap();
            e.execute("edit.separate", &json!({"tracks": ["Keys"], "at": split * SECOND})).unwrap();
            e.execute("event.tempo", &json!({"bpm": bpm, "at": from * SECOND})).unwrap();
            let all = clips(&e, 0);
            let pieces: Vec<_> = all.iter().filter(|c| c.length == SECOND).cloned().collect();
            assert!(all.len() == 4 && pieces.len() == 2);
            let ids: Vec<_> = all[picked.clone()].iter().map(|c| c.id).collect();
            let _ = e.execute("clip.unloop", &json!({"clips": ids}));
            let left: Vec<_> = clips(&e, 0).into_iter().filter(|c| c.length == SECOND).collect();
            assert_eq!(left, pieces, "split at {split} s, {bpm} bpm from {from} s, clips {picked:?} selected");
        }
    }
}

/// A note played twice in one clip of a loop doesn't make its copies pieces of a split one: they are as long as that clip.
#[test]
fn unloop_takes_the_copies_of_a_clip_that_got_the_same_note_again() {
    for (count, edited) in [(3, 0), (4, 0), (4, 1), (5, 2)] {
        for selected in 0..count {
            let (mut e, old) = two_bars(false);
            e.execute("edit.clear", &json!({"clips": old})).unwrap();
            e.execute("midi.new_clip", &json!({"track": "Keys", "start": 0, "length": 2 * SECOND})).unwrap();
            let first = clips(&e, 0)[0].id;
            e.execute("midi.note_add", &json!({"clip": first, "pitch": 60, "start_ticks": 0, "length_ticks": 200})).unwrap();
            e.execute("clip.loop", &json!({"clip": first, "count": count})).unwrap();
            let clip = clips(&e, 0)[edited].id;
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 960, "length_ticks": 200})).unwrap();
            let all = clips(&e, 0);
            let case = format!("{count} clips, {edited} edited, {selected} selected");
            e.execute("clip.unloop", &json!({"clip": all[selected].id})).unwrap_or_else(|why| panic!("{case}: {why}"));
            assert_eq!(clips(&e, 0), all[..1], "{case}");
        }
    }
}

/// The halves of a clip that plays a phrase twice are the same, and at twice the tempo as long in beats as the whole clip was.
/// Unloop still leaves both.
#[test]
fn unloop_leaves_the_same_halves_of_a_split_clip_when_the_tempo_doubles() {
    for selected in 0..4 {
        let (mut e, old) = two_bars(false);
        e.execute("edit.clear", &json!({"clips": old})).unwrap();
        e.execute("midi.new_clip", &json!({"track": "Keys", "start": 0, "length": 2 * SECOND})).unwrap();
        let first = clips(&e, 0)[0].id;
        for start in [0, 1920] {
            e.execute("midi.note_add", &json!({"clip": first, "pitch": 60, "start_ticks": start, "length_ticks": 200})).unwrap();
        }
        e.execute("clip.loop", &json!({"clip": first, "count": 3})).unwrap();
        e.execute("edit.separate", &json!({"tracks": ["Keys"], "at": 5 * SECOND})).unwrap();
        e.execute("event.tempo", &json!({"bpm": 240, "at": 4 * SECOND})).unwrap();
        let split = clips(&e, 0);
        assert!(split.len() == 4 && split[2].length == SECOND && split[3].length == SECOND);
        let _ = e.execute("clip.unloop", &json!({"clip": split[selected].id}));
        assert_eq!(clips(&e, 4 * SECOND), split[2..], "clip {selected} selected");
    }
}

/// Clips of a drum loop at one tempo were edited: two copies in a row lost their last two hits, or one clip got a second hit. Two of
/// them then hold what another one has one behind the other, like the halves of a split copy. Nothing was split, so all copies go.
#[test]
fn unloop_takes_edited_copies_of_a_phrase_that_repeats() {
    for (hits, shorter, longer) in [(4, 1..3, None), (1, 0..0, Some(0)), (1, 0..0, Some(1))] {
        for selected in 0..4 {
            let (mut e, old) = two_bars(false);
            e.execute("edit.clear", &json!({"clips": old})).unwrap();
            e.execute("midi.new_clip", &json!({"track": "Keys", "start": 0, "length": 2 * SECOND})).unwrap();
            let hit = |beat: i64, clip: ClipId| json!({"clip": clip, "pitch": 42, "start_ticks": beat * 960, "length_ticks": 200});
            let first = clips(&e, 0)[0].id;
            for beat in 0..hits {
                e.execute("midi.note_add", &hit(beat, first)).unwrap();
            }
            e.execute("clip.loop", &json!({"clip": first, "count": 4})).unwrap();
            let all: Vec<ClipId> = clips(&e, 0).iter().map(|c| c.id).collect();
            for copy in &all[shorter.clone()] {
                e.execute("midi.note_delete", &json!({"clip": copy, "indices": [2, 3]})).unwrap();
            }
            if let Some(clip) = longer {
                e.execute("midi.note_add", &hit(1, all[clip])).unwrap();
            }
            e.execute("clip.unloop", &json!({"clip": all[selected]})).unwrap();
            let left: Vec<ClipId> = clips(&e, 0).iter().map(|c| c.id).collect();
            assert_eq!(left, [first], "{hits} hits, {longer:?} got one more, clip {selected} selected");
        }
    }
}

/// Two copies in a row were edited in different ways: one keeps the first hit of a drum loop and the next one the first two. Together
/// they have hits the whole clip has too, but both are as long as it, so all copies go.
#[test]
fn unloop_takes_copies_that_were_edited_in_different_ways() {
    for selected in 0..4 {
        let (mut e, old) = two_bars(false);
        e.execute("edit.clear", &json!({"clips": old})).unwrap();
        e.execute("midi.new_clip", &json!({"track": "Keys", "start": 0, "length": 2 * SECOND})).unwrap();
        let first = clips(&e, 0)[0].id;
        for beat in 0..4 {
            e.execute("midi.note_add", &json!({"clip": first, "pitch": 42, "start_ticks": beat * 960, "length_ticks": 200})).unwrap();
        }
        e.execute("clip.loop", &json!({"clip": first, "count": 4})).unwrap();
        let all = clips(&e, 0);
        e.execute("midi.note_delete", &json!({"clip": all[1].id, "indices": [1, 2, 3]})).unwrap();
        e.execute("midi.note_delete", &json!({"clip": all[2].id, "indices": [2, 3]})).unwrap();
        e.execute("clip.unloop", &json!({"clip": all[selected].id})).unwrap();
        assert_eq!(clips(&e, 0), all[..1], "clip {selected} selected");
    }
}

/// The halves of a split clip can end up as long as every other clip of the loop when the tempo gets faster there. The notes still
/// tell them apart from edited copies: the second half has them earlier than the whole clip does. Unloop leaves both.
#[test]
fn unloop_leaves_halves_that_became_as_long_as_the_whole_clips() {
    for selected in 0..3 {
        let (mut e, old) = two_bars(false);
        e.execute("edit.clear", &json!({"clips": old})).unwrap();
        e.execute("event.tempo", &json!({"bpm": 120, "at": SLOW})).unwrap();
        e.execute("midi.new_clip", &json!({"track": "Keys", "start": 0, "length": 2 * SECOND})).unwrap();
        let first = clips(&e, 0)[0].id;
        for beat in 0..4 {
            e.execute("midi.note_add", &json!({"clip": first, "pitch": 60 + beat, "start_ticks": beat * 960, "length_ticks": 200})).unwrap();
        }
        e.execute("event.tempo", &json!({"bpm": 240, "at": 2 * SECOND})).unwrap();
        e.execute("clip.loop", &json!({"clip": first, "count": 2})).unwrap();
        e.execute("edit.separate", &json!({"tracks": ["Keys"], "at": SECOND})).unwrap();
        e.execute("event.tempo", &json!({"bpm": 240, "at": 0})).unwrap();
        let all = clips(&e, 0);
        assert!(all.len() == 3 && all.iter().all(|c| c.length == SECOND));
        let _ = e.execute("clip.unloop", &json!({"clip": all[selected].id}));
        assert_eq!(clips(&e, 0)[..2], all[..2], "clip {selected} selected");
    }
}
