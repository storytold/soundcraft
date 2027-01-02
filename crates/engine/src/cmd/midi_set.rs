//! Set exact properties on several notes at once.

use super::{CommandSpec, always, bad, clip_id};
use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_midi::{Note, Sequence};
use soundcraft_model::{ClipContent, ClipId};
use std::collections::BTreeSet;

pub fn specs() -> Vec<CommandSpec> {
    vec![cmd!(
        "midi.notes_set",
        "Set Note Properties",
        [],
        None,
        "{clip, indices: [n], pitch?, length_ticks? | length_add? | start_add? (moves the start, the end stays; neither relative change runs into a neighbour of the same pitch), velocity? | velocity_add? | velocity_percent? | velocity_ramp?: [from, to], release_velocity?, channel?: 0..15}",
        always,
        notes_set
    )]
}

/// A copy of the clip's sequence to work on; `store` writes it back.
fn sequence_of(e: &Engine, id: ClipId, cmd: &str) -> Result<Sequence> {
    match e.session().find_clip(id).map(|(_, c)| &c.content) {
        Some(ClipContent::Midi { sequence }) => Ok(sequence.clone()),
        Some(_) => Err(bad(cmd, "not a MIDI clip")),
        None => Err(bad(cmd, "no such clip")),
    }
}

/// Write the sequence back only if it changed: a command that changes nothing must not add an undo
/// step or drop the redo history. A loaded session may hold its notes unsorted, so sorting alone
/// is not a change. Returns whether it wrote.
fn store(e: &mut Engine, id: ClipId, sequence: Sequence) -> bool {
    let Some(ClipContent::Midi { sequence: old }) = e.session().find_clip(id).map(|(_, c)| &c.content) else {
        return false;
    };
    let mut sorted = old.clone();
    super::midi::sort_tracked(&mut sorted);
    if *old == sequence || sorted == sequence {
        return false;
    }
    if let Some(ClipContent::Midi { sequence: old }) = e.session_mut().find_clip_mut(id).map(|c| &mut c.content) {
        *old = sequence;
    }
    true
}

/// Sort as [`super::midi::sort_tracked`] does and say where the marked notes end up. Matching by value would
/// pick the wrong one of two equal notes.
fn sort_marked(sequence: &mut Sequence, marked: Vec<bool>) -> Vec<usize> {
    let new_of = super::midi::sort_tracked(sequence);
    let mut indices: Vec<usize> = new_of.into_iter().zip(marked).filter(|n| n.1).map(|n| n.0).collect();
    indices.sort_unstable();
    indices
}

/// For each note, how far a relative change may grow it: back to the end of an earlier note of its
/// pitch and channel, on to the start of the next. Notes that already overlap may keep doing so.
fn room(notes: &[Note]) -> Vec<(i64, i64)> {
    let mut order: Vec<(u8, u8, i64, i64, usize)> =
        notes.iter().enumerate().map(|(i, n)| (n.channel, n.pitch, n.start, n.start.saturating_add(n.length), i)).collect();
    order.sort_unstable();
    let mut room = vec![(0, i64::MAX); notes.len()];
    for same in order.chunk_by(|a, b| (a.0, a.1) == (b.0, b.1)) {
        // The furthest end among the notes that start earlier.
        let mut earlier = 0;
        for together in same.chunk_by(|a, b| a.2 == b.2) {
            let next = same.get(same.partition_point(|n| n.2 <= together.first().map_or(0, |t| t.2))).map_or(i64::MAX, |n| n.2);
            for &(_, _, start, end, i) in together {
                // Another note struck at the same time, or one that already covers this one,
                // leaves no room to grow the end.
                let after = if together.len() > 1 {
                    start
                } else if earlier > end {
                    end
                } else {
                    next
                };
                if let Some(r) = room.get_mut(i) {
                    *r = (earlier, after);
                }
            }
            earlier = together.iter().map(|n| n.3).fold(earlier, i64::max);
        }
    }
    room
}

/// An optional whole number that must lie in `min..=max`.
fn within(p: &Value, key: &str, min: i64, max: i64, cmd: &str) -> Result<Option<i64>> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_i64().filter(|x| (min..=max).contains(x)).map(Some).ok_or_else(|| bad(cmd, format!("`{key}` must be {min} to {max}"))),
    }
}

fn notes_set(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "midi.notes_set";
    let id = clip_id(p, CMD)?;
    let idx: BTreeSet<usize> = p
        .get("indices")
        .and_then(Value::as_array)
        .and_then(|a| a.iter().map(|x| x.as_u64().and_then(|x| usize::try_from(x).ok())).collect())
        .ok_or_else(|| bad(CMD, "`indices` must be a list of note numbers"))?;
    let pitch = within(p, "pitch", 0, 127, CMD)?;
    let length = within(p, "length_ticks", 1, i64::MAX, CMD)?;
    let length_add = within(p, "length_add", i64::MIN, i64::MAX, CMD)?;
    let start_add = within(p, "start_add", i64::MIN, i64::MAX, CMD)?;
    let velocity = within(p, "velocity", 1, 127, CMD)?;
    let add = within(p, "velocity_add", -127, 127, CMD)?;
    let percent = within(p, "velocity_percent", 0, 12_700, CMD)?;
    let release = within(p, "release_velocity", 0, 127, CMD)?;
    let channel = within(p, "channel", 0, 15, CMD)?;
    let ramp = match p.get("velocity_ramp") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let ends: Vec<i64> =
                v.as_array().map(|a| a.iter().filter_map(Value::as_i64).filter(|x| (1..=127).contains(x)).collect()).unwrap_or_default();
            match (v.as_array().map(Vec::len), ends.as_slice()) {
                (Some(2), &[from, to]) => Some((from, to)),
                _ => return Err(bad(CMD, "`velocity_ramp` must be [from, to], each 1 to 127")),
            }
        }
    };
    if [velocity.is_some(), add.is_some(), percent.is_some(), ramp.is_some()].iter().filter(|x| **x).count() > 1 {
        return Err(bad(CMD, "give only one of `velocity`, `velocity_add`, `velocity_percent` or `velocity_ramp`"));
    }
    if [length, length_add, start_add].iter().flatten().count() > 1 {
        return Err(bad(CMD, "give only one of `length_ticks`, `length_add` or `start_add`"));
    }
    if ramp.is_none() && [pitch, length, length_add, start_add, velocity, add, percent, release, channel].iter().all(Option::is_none) {
        return Err(bad(CMD, "name at least one property to set"));
    }
    let mut sequence = sequence_of(e, id, CMD)?;
    // A ramp follows time: from the earliest named note's start to the latest one's.
    let starts = || idx.iter().filter_map(|&i| sequence.notes.get(i)).map(|n| n.start);
    let (first, last) = (starts().min().unwrap_or(0), starts().max().unwrap_or(0));
    let ramped = |at: i64| {
        ramp.map(|(from, to)| {
            let span = i128::from(last.saturating_sub(first)).max(1);
            from + (i128::from(to - from) * i128::from(at.saturating_sub(first)) / span) as i64
        })
    };
    let marked_len = sequence.notes.len();
    let marked: Vec<bool> = (0..marked_len).map(|i| idx.contains(&i)).collect();
    // Room is measured where the notes will be: a new pitch or channel brings new neighbours.
    let placed: Vec<Note> = sequence
        .notes
        .iter()
        .enumerate()
        .map(|(i, n)| match idx.contains(&i) {
            true => Note { pitch: pitch.map_or(n.pitch, |x| x as u8), channel: channel.map_or(n.channel, |x| x as u8), ..*n },
            false => *n,
        })
        .collect();
    let room = room(&placed);
    // Named notes struck together would all move back at once, and their overlap would grow.
    let mut struck: Vec<(u8, u8, i64)> = idx.iter().filter_map(|&i| placed.get(i)).map(|n| (n.channel, n.pitch, n.start)).collect();
    struck.sort_unstable();
    let together: BTreeSet<(u8, u8, i64)> = struck
        .windows(2)
        .filter_map(|w| match w {
            [a, b] if a == b => Some(*a),
            _ => None,
        })
        .collect();
    let mut changed = 0usize;
    let before = sequence.notes.clone();
    for (i, n) in sequence.notes.iter_mut().enumerate().filter(|(i, _)| idx.contains(i)) {
        let (back, on) = room.get(i).copied().unwrap_or((0, i64::MAX));
        let key = (channel.map_or(n.channel, |x| x as u8), pitch.map_or(n.pitch, |x| x as u8), n.start);
        let back = if together.contains(&key) { n.start } else { back };
        // Velocity 0 would be a note-off, so a relative change stops at 1.
        let v = i64::from(n.velocity);
        let new_velocity = velocity.or(add.map(|a| v + a)).or(percent.map(|pc| (v * pc + 50) / 100)).or(ramped(n.start));
        // Moving the start keeps the end, and stops a tick short of it and at the clip's start.
        let end = n.start.saturating_add(n.length);
        let start = start_add.map_or(n.start, |d| n.start.saturating_add(d).min(end.saturating_sub(1)).max(back.min(n.start)));
        let new = Note {
            start,
            pitch: pitch.map_or(n.pitch, |x| x as u8),
            // A relative change never shrinks a note away.
            length: length
                .or(length_add.map(|d| n.length.saturating_add(d).min(on.max(end).saturating_sub(n.start)).max(1)))
                .or(start_add.map(|_| end.saturating_sub(start)))
                .unwrap_or(n.length),
            velocity: new_velocity.map_or(n.velocity, |x| x.clamp(1, 127) as u8),
            release_velocity: release.map_or(n.release_velocity, |x| x as u8),
            channel: channel.map_or(n.channel, |x| x as u8),
        };
        changed += usize::from(new != *n);
        *n = new;
    }
    // Only a start trim keeps the ends, and then the aftertouch keeps its time.
    let ctrls_before = sequence.ctrls.clone();
    super::midi::pressure_follows(&mut sequence.ctrls, &before, &sequence.notes, start_add.is_some());
    let (after, ctrls_after) = (sequence.notes.clone(), sequence.ctrls.clone());
    let mut indices = sort_marked(&mut sequence, marked);
    if store(e, id, sequence) {
        // The notes Step Swing moved are known by what they are now: a new pitch or length changes that.
        crate::clip_effects::follow_swing(e.session_mut(), id, (&before, &after), (&ctrls_before, &ctrls_after));
    } else {
        // Nothing was written, so the notes are where they were.
        indices = idx.into_iter().take_while(|i| *i < marked_len).collect();
    }
    Ok(json!({"changed": changed, "indices": indices}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use soundcraft_model::{ChannelFormat, TrackKind};

    fn clip_with(velocities: &[u8]) -> (Engine, u64) {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let clip = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].as_u64().unwrap();
        for (i, v) in velocities.iter().enumerate() {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60 + i, "start_ticks": 0, "velocity": v})).unwrap();
        }
        (e, clip)
    }

    fn notes(e: &mut Engine, clip: u64) -> Vec<Value> {
        e.execute("midi.notes", &json!({"clip": clip})).unwrap()["notes"].as_array().unwrap().clone()
    }

    fn velocities(e: &mut Engine, clip: u64) -> Vec<u64> {
        notes(e, clip).iter().map(|n| n["velocity"].as_u64().unwrap()).collect()
    }

    #[test]
    fn velocity_is_set_scaled_or_offset_on_the_named_notes_only() {
        let (mut e, clip) = clip_with(&[40, 80, 100]);
        e.execute("midi.notes_set", &json!({"clip": clip, "indices": [0, 1], "velocity_percent": 150})).unwrap();
        assert_eq!(velocities(&mut e, clip), [60, 120, 100]);
        e.execute("midi.notes_set", &json!({"clip": clip, "indices": [0, 1], "velocity_add": -100})).unwrap();
        assert_eq!(velocities(&mut e, clip), [1, 20, 100]);
        e.execute("midi.notes_set", &json!({"clip": clip, "indices": [2], "velocity": 7})).unwrap();
        assert_eq!(velocities(&mut e, clip), [1, 20, 7]);
    }

    #[test]
    fn a_pitch_change_returns_where_the_note_went() {
        let (mut e, clip) = clip_with(&[40, 80]);
        let r = e.execute("midi.notes_set", &json!({"clip": clip, "indices": [0], "pitch": 72, "length_ticks": 10})).unwrap();
        assert_eq!(r["indices"], json!([1]));
        assert_eq!((notes(&mut e, clip)[1]["pitch"].as_u64(), notes(&mut e, clip)[1]["length"].as_i64()), (Some(72), Some(10)));
    }

    #[test]
    fn length_add_keeps_each_notes_own_length_and_never_reaches_zero() {
        let (mut e, clip) = clip_with(&[40, 40]);
        e.execute("midi.notes_set", &json!({"clip": clip, "indices": [1], "length_ticks": 100})).unwrap();
        e.execute("midi.notes_set", &json!({"clip": clip, "indices": [0, 1], "length_add": -200})).unwrap();
        let lengths: Vec<i64> = notes(&mut e, clip).iter().map(|n| n["length"].as_i64().unwrap()).collect();
        assert_eq!(lengths, [280, 1]);
    }

    #[test]
    fn a_velocity_ramp_follows_the_notes_in_time() {
        let (mut e, clip) = clip_with(&[90, 90, 90]);
        // Latest first, so that the re-sort after each edit leaves the other index in place.
        for (index, start) in [(2, 400), (1, 100)] {
            e.execute("midi.note_edit", &json!({"clip": clip, "index": index, "start_ticks": start})).unwrap();
        }
        let all = json!({"clip": clip, "indices": [0, 1, 2], "velocity_ramp": [20, 100]});
        e.execute("midi.notes_set", &all).unwrap();
        // Listed by start now: 0, 100 and 400.
        assert_eq!(velocities(&mut e, clip), [20, 40, 100]);
        assert!(e.execute("midi.notes_set", &json!({"clip": clip, "indices": [0], "velocity_ramp": [20]})).is_err());
    }

    #[test]
    fn setting_what_is_already_set_keeps_the_redo_history() {
        let (mut e, clip) = clip_with(&[40]);
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 72, "start_ticks": 100})).unwrap();
        e.execute("edit.undo", &json!({})).unwrap();
        e.execute("midi.notes_set", &json!({"clip": clip, "indices": [0], "velocity": 40})).unwrap();
        e.execute("edit.redo", &json!({})).unwrap();
        assert_eq!(notes(&mut e, clip).len(), 2);
    }

    #[test]
    fn start_add_moves_the_start_and_keeps_the_end() {
        let (mut e, clip) = clip_with(&[90]);
        e.execute("midi.note_edit", &json!({"clip": clip, "index": 0, "start_ticks": 100, "length_ticks": 50})).unwrap();
        let span = |e: &mut Engine| {
            let n = notes(e, clip);
            (n[0]["start"].as_i64().unwrap(), n[0]["length"].as_i64().unwrap())
        };
        for (by, start) in [(-30, 70), (-500, 0), (500, 149)] {
            e.execute("midi.notes_set", &json!({"clip": clip, "indices": [0], "start_add": by})).unwrap();
            assert_eq!(span(&mut e), (start, 150 - start), "start_add {by}");
        }
        assert!(e.execute("midi.notes_set", &json!({"clip": clip, "indices": [0], "start_add": 1, "length_add": 1})).is_err());
    }

    #[test]
    fn relative_changes_stop_at_the_neighbouring_notes_of_the_same_pitch() {
        let (mut e, clip) = clip_with(&[90]);
        let pitch = notes(&mut e, clip)[0]["pitch"].clone();
        e.execute("midi.note_edit", &json!({"clip": clip, "index": 0, "start_ticks": 100, "length_ticks": 50})).unwrap();
        for start in [0, 200] {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": pitch, "start_ticks": start, "length_ticks": 50})).unwrap();
        }
        let spans = |e: &mut Engine| -> Vec<(i64, i64)> {
            notes(e, clip).iter().map(|n| (n["start"].as_i64().unwrap(), n["length"].as_i64().unwrap())).collect()
        };
        e.execute("midi.notes_set", &json!({"clip": clip, "indices": [1], "length_add": 500})).unwrap();
        assert_eq!(spans(&mut e), [(0, 50), (100, 100), (200, 50)]);
        e.execute("midi.notes_set", &json!({"clip": clip, "indices": [1], "start_add": -500})).unwrap();
        assert_eq!(spans(&mut e), [(0, 50), (50, 150), (200, 50)]);
    }

    #[test]
    fn channel_and_release_velocity_are_set_on_the_named_notes_only() {
        let (mut e, clip) = clip_with(&[40, 80]);
        let r = e.execute("midi.notes_set", &json!({"clip": clip, "indices": [1], "channel": 5, "release_velocity": 9})).unwrap();
        assert_eq!(r["changed"], 1);
        let Some(ClipContent::Midi { sequence }) = e.session().find_clip(ClipId(clip)).map(|(_, c)| &c.content) else { panic!("not MIDI") };
        let set: Vec<_> = sequence.notes.iter().map(|n| (n.velocity, n.channel == 5, n.release_velocity == 9)).collect();
        assert_eq!(set, [(40, false, false), (80, true, true)]);
    }

    #[test]
    fn changed_counts_only_the_notes_that_changed() {
        let (mut e, clip) = clip_with(&[40, 80]);
        let r = e.execute("midi.notes_set", &json!({"clip": clip, "indices": [0, 1], "velocity": 80})).unwrap();
        assert_eq!(r["changed"], 1);
    }

    #[test]
    fn values_out_of_range_change_nothing() {
        let (mut e, clip) = clip_with(&[40]);
        for p in [
            json!({"clip": clip, "indices": [0]}),
            json!({"clip": clip, "velocity": 5}),
            json!({"clip": clip, "indices": [0, "1"], "velocity": 5}),
            json!({"clip": clip, "indices": [0], "velocity": 0}),
            json!({"clip": clip, "indices": [0], "channel": 16}),
            json!({"clip": clip, "indices": [0], "length_ticks": 0}),
            json!({"clip": clip, "indices": [0], "velocity": 5, "velocity_add": 1}),
        ] {
            assert!(e.execute("midi.notes_set", &p).is_err(), "{p}");
        }
        assert_eq!(velocities(&mut e, clip), [40]);
    }

    /// A clip with one 50-tick note per `(start, pitch)`.
    fn clip_at(at: &[(i64, u8)]) -> (Engine, u64) {
        let (mut e, clip) = clip_with(&[]);
        for &(start, pitch) in at {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": pitch, "start_ticks": start, "length_ticks": 50})).unwrap();
        }
        (e, clip)
    }

    fn starts_and_ends(e: &mut Engine, clip: u64) -> Vec<(i64, i64)> {
        let tick = |n: &Value, key| n[key].as_i64().unwrap();
        notes(e, clip).iter().map(|n| (tick(n, "start"), tick(n, "start") + tick(n, "length"))).collect()
    }

    #[test]
    fn a_change_of_pitch_stops_before_the_new_neighbour() {
        let (mut e, clip) = clip_at(&[(100, 60), (200, 62)]);
        e.execute("midi.notes_set", &json!({"clip": clip, "indices": [0], "pitch": 62, "length_add": 500})).unwrap();
        assert_eq!(starts_and_ends(&mut e, clip).first(), Some(&(100, 200)));
    }

    #[test]
    fn notes_struck_together_do_not_both_move_back() {
        let (mut e, clip) = clip_at(&[(100, 60), (100, 60)]);
        e.execute("midi.notes_set", &json!({"clip": clip, "indices": [0, 1], "start_add": -50})).unwrap();
        assert!(starts_and_ends(&mut e, clip).iter().all(|n| n.0 == 100));
    }
}
