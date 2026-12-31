//! Remove overlaps between notes of the same pitch and channel.

use super::{CommandSpec, always, bad, clip_id};
use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_midi::{Note, Sequence};
use soundcraft_model::{ClipContent, ClipId};
use std::collections::{BTreeMap, BTreeSet};

pub fn specs() -> Vec<CommandSpec> {
    vec![cmd!(
        "midi.notes_fix_overlaps",
        "Fix Overlapping Notes",
        [],
        None,
        "{clip, indices?: [n] (default: every note)} (an earlier note stops where the next begins)",
        always,
        fix_overlaps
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

fn fix_overlaps(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "midi.notes_fix_overlaps";
    let id = clip_id(p, CMD)?;
    // Only a missing `indices` means every note: a malformed one must not widen the edit.
    let wanted: Option<BTreeSet<usize>> = match p.get("indices") {
        None => None,
        Some(v) => Some(
            v.as_array()
                .and_then(|a| a.iter().map(|x| x.as_u64().and_then(|x| usize::try_from(x).ok())).collect())
                .ok_or_else(|| bad(CMD, "`indices` must be a list of note numbers"))?,
        ),
    };
    let mut sequence = sequence_of(e, id, CMD)?;
    let chosen = |i: &usize| wanted.as_ref().is_none_or(|w| w.contains(i));

    // Chosen notes by (channel, pitch), earliest first and, at one start, longest first.
    let mut order: Vec<usize> = (0..sequence.notes.len()).filter(chosen).collect();
    order.sort_by_key(|&i| {
        let n = &sequence.notes[i];
        (n.channel, n.pitch, n.start, std::cmp::Reverse(n.length))
    });
    let mut fixed: BTreeMap<usize, Note> = order.iter().map(|&i| (i, sequence.notes[i])).collect();
    let mut removed = BTreeSet::new();
    let mut trimmed = 0usize;
    let mut previous: Option<usize> = None;
    for &i in &order {
        let n = sequence.notes[i];
        if let Some(last) = previous.and_then(|j| fixed.get_mut(&j))
            && last.channel == n.channel
            && last.pitch == n.pitch
        {
            if last.start == n.start {
                // The longer of two notes struck together already stands for both.
                removed.insert(i);
                continue;
            }
            let room = n.start.saturating_sub(last.start);
            if last.length > room {
                last.length = room;
                trimmed += 1;
            }
        }
        previous = Some(i);
    }

    let mut notes = Vec::with_capacity(sequence.notes.len() - removed.len());
    let mut kept = Vec::new();
    let (mut was, mut now) = (Vec::new(), Vec::new());
    for (i, n) in sequence.notes.iter().enumerate() {
        if removed.contains(&i) {
            continue;
        }
        let note = fixed.get(&i).copied().unwrap_or(*n);
        if chosen(&i) {
            kept.push(notes.len());
        }
        notes.push(note);
        was.push(*n);
        now.push(note);
    }
    // Starts, pitches and channels are unchanged, so the order holds and `kept` stays right.
    sequence.notes = notes;
    if store(e, id, sequence) {
        crate::clip_effects::follow_swing(e.session_mut(), id, (&was, &now), (&[], &[]));
    }
    Ok(json!({"trimmed": trimmed, "removed": removed.len(), "indices": kept}))
}

#[cfg(test)]
mod tests {
    use super::*;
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

    fn spans(e: &mut Engine, clip: u64) -> Vec<(i64, i64, u64)> {
        let n = e.execute("midi.notes", &json!({"clip": clip})).unwrap();
        let field = |x: &Value, k: &str| x[k].as_i64().unwrap();
        n["notes"].as_array().unwrap().iter().map(|x| (field(x, "start"), field(x, "length"), x["pitch"].as_u64().unwrap())).collect()
    }

    #[test]
    fn same_pitch_notes_stop_overlapping_and_other_pitches_are_left() {
        // An overlap, a note nested inside another, a pair struck together, and a chord note.
        let (mut e, clip) = clip_with(&[(0, 300, 60), (100, 50, 60), (200, 100, 60), (400, 80, 62), (400, 40, 62), (0, 500, 64)]);
        let r = e.execute("midi.notes_fix_overlaps", &json!({"clip": clip})).unwrap();
        assert_eq!((r["trimmed"].as_u64(), r["removed"].as_u64()), (Some(1), Some(1)));
        assert_eq!(spans(&mut e, clip), [(0, 100, 60), (0, 500, 64), (100, 50, 60), (200, 100, 60), (400, 80, 62)]);
    }

    #[test]
    fn notes_that_only_touch_or_are_on_other_channels_are_left() {
        let (mut e, clip) = clip_with(&[(0, 100, 60), (100, 100, 60)]);
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 50, "length_ticks": 100, "channel": 1})).unwrap();
        let before = spans(&mut e, clip);
        let r = e.execute("midi.notes_fix_overlaps", &json!({"clip": clip})).unwrap();
        assert_eq!((r["trimmed"].as_u64(), r["removed"].as_u64()), (Some(0), Some(0)));
        assert_eq!(spans(&mut e, clip), before);
    }

    #[test]
    fn nothing_to_fix_keeps_the_redo_history() {
        let (mut e, clip) = clip_with(&[(0, 50, 60)]);
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 62, "start_ticks": 100})).unwrap();
        e.execute("edit.undo", &json!({})).unwrap();
        e.execute("midi.notes_fix_overlaps", &json!({"clip": clip})).unwrap();
        e.execute("edit.redo", &json!({})).unwrap();
        assert_eq!(spans(&mut e, clip).len(), 2);
    }

    #[test]
    fn only_the_named_notes_are_changed() {
        let (mut e, clip) = clip_with(&[(0, 300, 60), (100, 300, 60), (200, 300, 60)]);
        let r = e.execute("midi.notes_fix_overlaps", &json!({"clip": clip, "indices": [0, 2]})).unwrap();
        assert_eq!(spans(&mut e, clip), [(0, 200, 60), (100, 300, 60), (200, 300, 60)]);
        assert_eq!(r["indices"], json!([0, 2]));
        let none = e.execute("midi.notes_fix_overlaps", &json!({"clip": clip, "indices": []})).unwrap();
        assert_eq!(none["trimmed"], 0);
    }
    #[test]
    fn malformed_indices_do_not_widen_the_edit() {
        let (mut e, clip) = clip_with(&[(0, 100, 60), (50, 100, 60)]);
        for indices in [json!("0"), json!(null), json!([0, "1"])] {
            assert!(e.execute("midi.notes_fix_overlaps", &json!({"clip": clip, "indices": indices})).is_err(), "{indices}");
        }
        assert_eq!(spans(&mut e, clip)[0].1, 100);
    }
}
