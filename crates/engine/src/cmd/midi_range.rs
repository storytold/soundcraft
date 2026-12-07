//! Editing a tick range inside a MIDI clip: delete it, or insert room into it.
//!
//! Ticks are the clip's own note ticks, as `midi.notes` lists them. The clip's bounds on the
//! timeline do not change.

use super::{CommandSpec, always, bad, clip_id};
use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_midi::{CtrlEvent, Note, Sequence};
use soundcraft_model::{ClipContent, ClipId};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "midi.range_delete",
            "Delete Note Range",
            [],
            None,
            "{clip, start_ticks, end_ticks, shift?: false} (notes crossing an edge are cut there; shift closes the gap)",
            always,
            range_delete
        ),
        cmd!("midi.range_insert", "Insert Note Range", [], None, "{clip, at_ticks, length_ticks}", always, range_insert),
    ]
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
/// step or drop the redo history.
fn store(e: &mut Engine, id: ClipId, sequence: Sequence) {
    let same = matches!(e.session().find_clip(id).map(|(_, c)| &c.content), Some(ClipContent::Midi { sequence: old }) if *old == sequence);
    if !same && let Some(ClipContent::Midi { sequence: old }) = e.session_mut().find_clip_mut(id).map(|c| &mut c.content) {
        *old = sequence;
    }
}

/// A required tick that is not negative.
fn tick(p: &Value, key: &str, cmd: &str) -> Result<i64> {
    p.get(key).and_then(Value::as_i64).filter(|t| *t >= 0).ok_or_else(|| bad(cmd, format!("`{key}` must be a tick of 0 or more")))
}

fn end_of(n: &Note) -> i64 {
    n.start.saturating_add(n.length)
}

pub(super) fn range_delete(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "midi.range_delete";
    let start = tick(p, "start_ticks", CMD)?;
    let end = tick(p, "end_ticks", CMD)?;
    if end <= start {
        return Err(bad(CMD, "`end_ticks` must be after `start_ticks`"));
    }
    let shift = p.get("shift").and_then(Value::as_bool).unwrap_or(false);
    let id = clip_id(p, CMD)?;
    let mut seq = sequence_of(e, id, CMD)?;
    // Where whatever followed the range now begins, and how far it moved.
    let back = if shift { end - start } else { 0 };
    let resume = end - back;

    let (mut deleted, mut cut) = (0usize, 0usize);
    let mut notes = Vec::with_capacity(seq.notes.len());
    for n in &seq.notes {
        let note_end = end_of(n);
        if note_end <= start {
            notes.push(*n);
        } else if n.start >= end {
            notes.push(Note { start: n.start - back, ..*n });
        } else {
            let before = n.start < start;
            let after = note_end > end;
            if before {
                notes.push(Note { length: start - n.start, ..*n });
            }
            if after {
                notes.push(Note { start: resume, length: note_end - end, ..*n });
            }
            if before || after { cut += 1 } else { deleted += 1 }
        }
    }

    // The last value each controller reached inside the range still holds after it, so it is kept
    // at the far edge: a pedal released in the range must not stay down.
    let mut carried: Vec<CtrlEvent> = Vec::new();
    let mut ctrls = Vec::with_capacity(seq.ctrls.len());
    let mut after = Vec::new();
    seq.ctrls.sort_by_key(|c| c.tick);
    for c in &seq.ctrls {
        if c.tick < start {
            ctrls.push(*c);
        } else if c.tick >= end {
            after.push(CtrlEvent { tick: c.tick - back, ..*c });
        } else {
            let held = CtrlEvent { tick: resume, ..*c };
            match carried.iter_mut().find(|k| k.channel == c.channel && k.kind == c.kind) {
                Some(k) => *k = held,
                None => carried.push(held),
            }
        }
    }
    ctrls.append(&mut carried);
    ctrls.append(&mut after);

    seq.notes = notes;
    seq.ctrls = ctrls;
    seq.sysex.retain_mut(|x| {
        if x.tick >= end {
            x.tick -= back;
            true
        } else {
            x.tick < start
        }
    });
    seq.sort();
    store(e, id, seq);
    Ok(json!({"deleted": deleted, "cut": cut}))
}

fn range_insert(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "midi.range_insert";
    let at = tick(p, "at_ticks", CMD)?;
    let length = tick(p, "length_ticks", CMD)?;
    let id = clip_id(p, CMD)?;
    let mut seq = sequence_of(e, id, CMD)?;
    if length == 0 {
        return Ok(json!({"cut": 0}));
    }
    let later = |t: i64| t.saturating_add(length);
    let mut cut = 0usize;
    let mut notes = Vec::with_capacity(seq.notes.len());
    for n in &seq.notes {
        if n.start >= at {
            notes.push(Note { start: later(n.start), ..*n });
        } else if end_of(n) > at {
            notes.push(Note { length: at - n.start, ..*n });
            notes.push(Note { start: later(at), length: end_of(n) - at, ..*n });
            cut += 1;
        } else {
            notes.push(*n);
        }
    }
    seq.notes = notes;
    for c in seq.ctrls.iter_mut().filter(|c| c.tick >= at) {
        c.tick = later(c.tick);
    }
    for x in seq.sysex.iter_mut().filter(|x| x.tick >= at) {
        x.tick = later(x.tick);
    }
    seq.sort();
    store(e, id, seq);
    Ok(json!({"cut": cut}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use soundcraft_midi::CtrlKind;
    use soundcraft_model::{ChannelFormat, TrackKind};

    /// A clip holding one note per `(start, length, pitch)`.
    fn clip_with(notes: &[(i64, i64, u8)]) -> (Engine, u64) {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let clip = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].as_u64().unwrap();
        for &(start, length, pitch) in notes {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": pitch, "start_ticks": start, "length_ticks": length})).unwrap();
        }
        (e, clip)
    }

    fn seq(e: &mut Engine, clip: u64) -> &mut Sequence {
        match &mut e.session_mut().find_clip_mut(ClipId(clip)).unwrap().content {
            ClipContent::Midi { sequence } => sequence,
            _ => panic!("not MIDI"),
        }
    }

    fn spans(e: &mut Engine, clip: u64) -> Vec<(i64, i64, u8)> {
        seq(e, clip).notes.iter().map(|n| (n.start, n.length, n.pitch)).collect()
    }

    #[test]
    fn deleting_a_range_cuts_the_notes_that_cross_it() {
        // One note ends inside, one lies inside, one starts inside, one spans the whole range.
        let (mut e, clip) = clip_with(&[(0, 150, 60), (120, 50, 61), (150, 150, 62), (0, 400, 63)]);
        let r = e.execute("midi.range_delete", &json!({"clip": clip, "start_ticks": 100, "end_ticks": 200})).unwrap();
        assert_eq!((r["deleted"].as_u64(), r["cut"].as_u64()), (Some(1), Some(3)));
        assert_eq!(spans(&mut e, clip), [(0, 100, 60), (0, 100, 63), (200, 100, 62), (200, 200, 63)]);
    }

    #[test]
    fn deleting_with_shift_closes_the_gap_and_insert_reopens_it() {
        let (mut e, clip) = clip_with(&[(0, 50, 60), (300, 50, 62)]);
        let before = spans(&mut e, clip);
        e.execute("midi.range_delete", &json!({"clip": clip, "start_ticks": 100, "end_ticks": 200, "shift": true})).unwrap();
        assert_eq!(spans(&mut e, clip), [(0, 50, 60), (200, 50, 62)]);
        e.execute("midi.range_insert", &json!({"clip": clip, "at_ticks": 100, "length_ticks": 100})).unwrap();
        assert_eq!(spans(&mut e, clip), before);
    }

    #[test]
    fn inserting_inside_a_note_cuts_it_there() {
        let (mut e, clip) = clip_with(&[(0, 200, 60)]);
        e.execute("midi.range_insert", &json!({"clip": clip, "at_ticks": 50, "length_ticks": 1000})).unwrap();
        assert_eq!(spans(&mut e, clip), [(0, 50, 60), (1050, 150, 60)]);
    }

    #[test]
    fn a_controller_released_in_the_deleted_range_is_still_released_after_it() {
        let (mut e, clip) = clip_with(&[]);
        let pedal = |tick, value| CtrlEvent { tick, channel: 0, kind: CtrlKind::Cc(64), value };
        seq(&mut e, clip).ctrls = vec![pedal(50, 127), pedal(120, 100), pedal(150, 0), pedal(300, 127)];
        e.execute("midi.range_delete", &json!({"clip": clip, "start_ticks": 100, "end_ticks": 200, "shift": true})).unwrap();
        let left: Vec<(i64, i32)> = seq(&mut e, clip).ctrls.iter().map(|c| (c.tick, c.value)).collect();
        assert_eq!(left, [(50, 127), (100, 0), (200, 127)]);
    }

    #[test]
    fn a_range_that_changes_nothing_keeps_the_redo_history() {
        let (mut e, clip) = clip_with(&[(0, 50, 60)]);
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 62, "start_ticks": 100})).unwrap();
        e.execute("edit.undo", &json!({})).unwrap();
        e.execute("midi.range_delete", &json!({"clip": clip, "start_ticks": 500, "end_ticks": 600})).unwrap();
        e.execute("midi.range_insert", &json!({"clip": clip, "at_ticks": 500, "length_ticks": 100})).unwrap();
        e.execute("edit.redo", &json!({})).unwrap();
        assert_eq!(spans(&mut e, clip).len(), 2);
    }

    #[test]
    fn a_bad_range_changes_nothing() {
        let (mut e, clip) = clip_with(&[(0, 100, 60)]);
        for p in [
            json!({"clip": clip}),
            json!({"clip": clip, "start_ticks": 100, "end_ticks": 100}),
            json!({"clip": clip, "start_ticks": -1, "end_ticks": 100}),
        ] {
            assert!(e.execute("midi.range_delete", &p).is_err(), "{p}");
        }
        assert!(e.execute("midi.range_insert", &json!({"clip": clip, "at_ticks": 0, "length_ticks": -5})).is_err());
        // Extreme ticks saturate instead of overflowing.
        e.execute("midi.range_insert", &json!({"clip": clip, "at_ticks": 0, "length_ticks": i64::MAX})).unwrap();
        e.execute("midi.range_delete", &json!({"clip": clip, "start_ticks": 0, "end_ticks": i64::MAX, "shift": true})).unwrap();
    }
}
