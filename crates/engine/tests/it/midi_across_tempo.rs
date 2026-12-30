//! A MIDI clip moved, copied or pasted to where the song has another tempo still plays all of its notes: the notes
//! follow the tempo there, and so does the clip around them.

use serde_json::{Value, json};
use soundcraft_engine::Engine;
use soundcraft_model::{Clip, ClipContent};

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
