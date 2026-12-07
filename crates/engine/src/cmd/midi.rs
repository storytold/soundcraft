//! MIDI note editing (MIDI Editor, pencil on MIDI tracks).
use super::{CommandSpec, always, bad, clip_id, has_tracks, i64_or, range_param, tracks_required};

use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_midi::{Note, Sequence};
use soundcraft_model::{Clip, ClipContent, ClipId};
use soundcraft_time::TICKS_PER_QUARTER;
use std::collections::BTreeSet;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(query "midi.notes", "List MIDI Notes", [], None, "{clip}", always, notes),
        cmd!(
            "midi.new_clip",
            "New MIDI Clip",
            ["Clip"],
            None,
            "{track, start?, end?|length?} (default: the edit selection, or 1 bar)",
            has_tracks,
            new_clip
        ),
        cmd!("midi.note_add", "Add Note", [], None, "{clip, pitch, start_ticks, length_ticks?: 480, velocity?: 100, channel?: 0}", always, note_add),
        cmd!("midi.note_edit", "Edit Note", [], None, "{clip, index, pitch?, start_ticks?, length_ticks?, velocity?}", always, note_edit),
        cmd!("midi.note_delete", "Delete Notes", [], None, "{clip, indices: [n]}", always, note_delete),
        cmd!("midi.notes_move", "Move Notes", [], None, "{clip, indices: [n], ticks?: 0, semitones?: 0}", always, notes_move),
        cmd!("midi.notes_split", "Split Notes at Ticks", [], None, "{clip, indices: [n], at_ticks? | grid_ticks?}", always, notes_split),
        cmd!("midi.notes_join", "Join Notes", [], None, "{clip, indices: [n]} (touching or overlapping, same pitch and channel)", always, notes_join),
    ]
}

fn seq_mut<'a>(e: &'a mut Engine, id: ClipId, cmd: &str) -> Result<&'a mut Sequence> {
    match e.session_mut().find_clip_mut(id).map(|c| &mut c.content) {
        Some(ClipContent::Midi { sequence }) => Ok(sequence),
        Some(_) => Err(bad(cmd, "not a MIDI clip")),
        None => Err(bad(cmd, "no such clip")),
    }
}

fn notes(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = clip_id(p, "midi.notes")?;
    match e.session().find_clip(id).map(|(_, c)| &c.content) {
        Some(ClipContent::Midi { sequence }) => Ok(json!({"notes": sequence.notes})),
        _ => Err(bad("midi.notes", "not a MIDI clip")),
    }
}

fn new_clip(e: &mut Engine, p: &Value) -> Result<Value> {
    let t = tracks_required(e, "midi.new_clip", p)?.first().copied().ok_or_else(|| bad("midi.new_clip", "no track"))?;
    if !e.session().track(t).is_some_and(|x| x.kind.is_midi()) {
        return Err(bad("midi.new_clip", "not a MIDI or instrument track"));
    }
    let mut r = range_param(e, "midi.new_clip", p)?;
    if r.is_empty() {
        let s = e.session();
        let bar = soundcraft_time::GridValue::Note { value: soundcraft_time::NoteValue::Bar, dotted: false, triplet: false };
        let start = bar.line_at_or_before(r.start, s.sample_rate, &s.tempo, s.frame_rate);
        r = soundcraft_time::Range::new(start, bar.next_line(start, s.sample_rate, &s.tempo, s.frame_rate));
    }
    let s = e.session_mut();
    let id = s.new_clip_id();
    let name = s.track(t).map(|x| x.name.clone()).unwrap_or_default();
    crate::edit::place_clip(s, t, Clip::midi(id, name, r.start, r.len(), Sequence::default()));
    Ok(json!({"clip": id, "start": r.start, "end": r.end}))
}

fn note_add(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = clip_id(p, "midi.note_add")?;
    let n = Note {
        pitch: i64_or(p, "pitch", 60).clamp(0, 127) as u8,
        velocity: i64_or(p, "velocity", 100).clamp(1, 127) as u8,
        release_velocity: 64,
        channel: i64_or(p, "channel", 0).clamp(0, 15) as u8,
        start: i64_or(p, "start_ticks", 0).max(0),
        length: i64_or(p, "length_ticks", TICKS_PER_QUARTER / 2).max(1),
    };
    let seq = seq_mut(e, id, "midi.note_add")?;
    seq.notes.push(n);
    seq.sort();
    let index = seq.notes.iter().position(|x| *x == n).unwrap_or(0);
    Ok(json!({"index": index, "notes": seq.notes.len()}))
}

fn note_edit(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = clip_id(p, "midi.note_edit")?;
    let idx = p.get("index").and_then(Value::as_u64).ok_or_else(|| bad("midi.note_edit", "`index` required"))? as usize;
    let seq = seq_mut(e, id, "midi.note_edit")?;
    let n = seq.notes.get_mut(idx).ok_or_else(|| bad("midi.note_edit", "index out of range"))?;
    if let Some(v) = p.get("pitch").and_then(Value::as_i64) {
        n.pitch = v.clamp(0, 127) as u8;
    }
    if let Some(v) = p.get("start_ticks").and_then(Value::as_i64) {
        n.start = v.max(0);
    }
    if let Some(v) = p.get("length_ticks").and_then(Value::as_i64) {
        n.length = v.max(1);
    }
    if let Some(v) = p.get("velocity").and_then(Value::as_i64) {
        n.velocity = v.clamp(1, 127) as u8;
    }
    let edited = *n;
    seq.sort();
    Ok(json!({"note": edited, "index": seq.notes.iter().position(|x| *x == edited)}))
}

fn indices(p: &Value) -> Vec<usize> {
    p.get("indices").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_u64).map(|x| x as usize).collect()).unwrap_or_default()
}

fn note_delete(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = clip_id(p, "midi.note_delete")?;
    let idx = indices(p);
    let seq = seq_mut(e, id, "midi.note_delete")?;
    let before = seq.notes.len();
    let mut i = 0;
    seq.notes.retain(|_| {
        let keep = !idx.contains(&i);
        i += 1;
        keep
    });
    Ok(json!({"deleted": before - seq.notes.len()}))
}

fn notes_move(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = clip_id(p, "midi.notes_move")?;
    let idx = indices(p);
    let dt = i64_or(p, "ticks", 0);
    let ds = i64_or(p, "semitones", 0);
    let seq = seq_mut(e, id, "midi.notes_move")?;
    // Clamp the shared delta so the earliest selected note stops at tick 0 and the selection keeps its spacing.
    let earliest = seq.notes.iter().enumerate().filter(|(i, _)| idx.contains(i)).map(|(_, n)| n.start).min();
    let dt = match earliest {
        Some(m) => dt.max(0i64.saturating_sub(m).min(0)),
        None => dt,
    };
    for (i, n) in seq.notes.iter_mut().enumerate() {
        if idx.contains(&i) {
            n.start = n.start.saturating_add(dt).max(0);
            n.pitch = i64::from(n.pitch).saturating_add(ds).clamp(0, 127) as u8;
        }
    }
    let moved: Vec<Note> = seq.notes.iter().enumerate().filter(|(i, _)| idx.contains(i)).map(|(_, n)| *n).collect();
    seq.sort();
    // Where the moved notes ended up after sorting, so the editor can keep them selected.
    let indices = positions(&seq.notes, &moved);
    Ok(json!({"moved": idx.len(), "indices": indices}))
}

fn seq_mut_copy(e: &Engine, id: ClipId, cmd: &str) -> Result<Sequence> {
    match e.session().find_clip(id).map(|(_, c)| &c.content) {
        Some(ClipContent::Midi { sequence }) => Ok(sequence.clone()),
        Some(_) => Err(bad(cmd, "not a MIDI clip")),
        None => Err(bad(cmd, "no such clip")),
    }
}

/// The index of each of `wanted` in `notes`, ascending. Equal notes get one index each.
fn positions(notes: &[Note], wanted: &[Note]) -> Vec<usize> {
    let mut taken = vec![false; notes.len()];
    let mut found = Vec::with_capacity(wanted.len());
    for w in wanted {
        if let Some(j) = notes.iter().enumerate().position(|(j, n)| !taken[j] && n == w) {
            taken[j] = true;
            found.push(j);
        }
    }
    found.sort_unstable();
    found
}

/// Make the clip `kept` plus `new`, sorted, and say where `new` ended up. Matching by value would
/// pick the wrong one of two equal notes.
fn replace_notes(seq: &mut Sequence, kept: Vec<Note>, new: Vec<Note>) -> Vec<usize> {
    let mut notes: Vec<(Note, bool)> = kept.into_iter().map(|n| (n, false)).chain(new.into_iter().map(|n| (n, true))).collect();
    notes.sort_by_key(|(n, _)| (n.start, n.pitch, n.channel, n.length, n.velocity));
    let indices = notes.iter().enumerate().filter(|(_, n)| n.1).map(|(i, _)| i).collect();
    seq.notes = notes.into_iter().map(|n| n.0).collect();
    seq.sort();
    indices
}

/// Most pieces one split may make, so a fine grid on a very long note cannot exhaust memory.
const MAX_SPLIT_PIECES: usize = 10_000;

fn notes_split(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "midi.notes_split";
    let id = clip_id(p, CMD)?;
    let idx: BTreeSet<usize> = indices(p).into_iter().collect();
    // A value that is there but not a number must not read as left out.
    let number = |key: &str| match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_i64().map(Some).ok_or_else(|| bad(CMD, format!("`{key}` must be a whole number"))),
    };
    let at = number("at_ticks")?;
    let grid = number("grid_ticks")?;
    if at.is_some() == grid.is_some() {
        return Err(bad(CMD, "give one of `at_ticks` or `grid_ticks`"));
    }
    if grid.is_some_and(|g| g <= 0) {
        return Err(bad(CMD, "`grid_ticks` must be positive"));
    }
    // A copy to work on: a call that changes nothing must not add an undo step or drop the redo history.
    let mut seq = seq_mut_copy(e, id, CMD)?;
    let mut kept = Vec::new();
    let mut pieces = Vec::new();
    let mut split = 0;
    for (i, n) in seq.notes.iter().enumerate() {
        if !idx.contains(&i) {
            kept.push(*n);
            continue;
        }
        let end = n.start.saturating_add(n.length);
        let mut from = n.start;
        // The next cut strictly after `from`: the given tick, or the next grid line.
        while let Some(cut) = match grid {
            Some(g) => from.div_euclid(g).checked_add(1).and_then(|line| line.checked_mul(g)),
            None => at.filter(|t| *t > from),
        }
        .filter(|cut| *cut < end)
        {
            if pieces.len() >= MAX_SPLIT_PIECES {
                return Err(bad(CMD, "too many pieces: use a coarser grid or fewer notes"));
            }
            pieces.push(Note { start: from, length: cut.saturating_sub(from), ..*n });
            from = cut;
        }
        if from != n.start {
            split += 1;
        }
        if pieces.len() >= MAX_SPLIT_PIECES {
            return Err(bad(CMD, "too many pieces: use a coarser grid or fewer notes"));
        }
        pieces.push(Note { start: from, length: end.saturating_sub(from), ..*n });
    }
    let indices = if split > 0 {
        let indices = replace_notes(&mut seq, kept, pieces);
        *seq_mut(e, id, CMD)? = seq;
        indices
    } else {
        idx.into_iter().filter(|i| *i < seq.notes.len()).collect()
    };
    Ok(json!({"split": split, "indices": indices}))
}

fn notes_join(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "midi.notes_join";
    let id = clip_id(p, CMD)?;
    let idx: BTreeSet<usize> = indices(p).into_iter().collect();
    // A copy to work on: a call that changes nothing must not add an undo step or drop the redo history.
    let mut seq = seq_mut_copy(e, id, CMD)?;
    let mut kept = Vec::new();
    let mut chosen = Vec::new();
    for (i, n) in seq.notes.iter().enumerate() {
        if idx.contains(&i) { chosen.push(*n) } else { kept.push(*n) }
    }
    let before = chosen.len();
    chosen.sort_by_key(|n| (n.channel, n.pitch, n.start));
    let mut joined: Vec<Note> = Vec::with_capacity(before);
    for n in chosen {
        let end = n.start.saturating_add(n.length);
        match joined.last_mut() {
            // The earliest note gives the velocity, the one that ends last the release velocity.
            Some(last) if last.channel == n.channel && last.pitch == n.pitch && n.start <= last.start.saturating_add(last.length) => {
                if end > last.start.saturating_add(last.length) {
                    last.length = end.saturating_sub(last.start);
                    last.release_velocity = n.release_velocity;
                }
            }
            _ => joined.push(n),
        }
    }
    let removed = before - joined.len();
    let indices = if removed > 0 {
        let indices = replace_notes(&mut seq, kept, joined);
        *seq_mut(e, id, CMD)? = seq;
        indices
    } else {
        idx.into_iter().filter(|i| *i < seq.notes.len()).collect()
    };
    Ok(json!({"joined": removed, "indices": indices}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use soundcraft_model::{ChannelFormat, TrackKind};

    #[test]
    fn create_clip_add_edit_move_delete() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let r = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap();
        let clip = r["clip"].as_u64().unwrap();
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 0})).unwrap();
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 64, "start_ticks": 480})).unwrap();
        e.execute("midi.note_edit", &json!({"clip": clip, "index": 0, "velocity": 30})).unwrap();
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [1], "semitones": 3})).unwrap();
        let n = e.execute("midi.notes", &json!({"clip": clip})).unwrap();
        assert_eq!(n["notes"][0]["velocity"], 30);
        assert_eq!(n["notes"][1]["pitch"], 67);
        e.execute("midi.note_delete", &json!({"clip": clip, "indices": [0]})).unwrap();
        assert_eq!(e.execute("midi.notes", &json!({"clip": clip})).unwrap()["notes"].as_array().map(Vec::len), Some(1));
        assert!(e.execute("midi.note_edit", &json!({"clip": clip, "index": 99})).is_err());
    }

    #[test]
    fn notes_move_left_past_zero_keeps_spacing() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let r = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap();
        let clip = r["clip"].as_u64().unwrap();
        for s in [100, 200, 300] {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": s})).unwrap();
        }
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0, 1], "ticks": -150})).unwrap();
        let n = e.execute("midi.notes", &json!({"clip": clip})).unwrap();
        let starts: Vec<i64> = n["notes"].as_array().unwrap().iter().map(|x| x["start"].as_i64().unwrap()).collect();
        assert_eq!(starts, [0, 100, 300]);
    }

    #[test]
    fn notes_move_without_left_overflow_does_not_shift_selection() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let clip = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].as_u64().unwrap();
        for s in [0, 100] {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": s})).unwrap();
        }
        seq_mut(&mut e, ClipId(clip), "test").unwrap().notes[0].start = -50;
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0, 1], "ticks": 0})).unwrap();
        let n = e.execute("midi.notes", &json!({"clip": clip})).unwrap();
        let starts: Vec<i64> = n["notes"].as_array().unwrap().iter().map(|x| x["start"].as_i64().unwrap()).collect();
        assert_eq!(starts, [0, 100]);
    }

    #[test]
    fn notes_move_huge_params_do_not_overflow() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let r = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap();
        let clip = r["clip"].as_u64().unwrap();
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 480})).unwrap();
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0], "ticks": i64::MAX})).unwrap();
        let n = e.execute("midi.notes", &json!({"clip": clip})).unwrap();
        assert_eq!(n["notes"][0]["start"], i64::MAX);
        e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0], "semitones": i64::MAX})).unwrap();
        let n = e.execute("midi.notes", &json!({"clip": clip})).unwrap();
        assert_eq!(n["notes"][0]["pitch"], 127);
    }

    #[test]
    fn notes_move_reports_where_the_moved_notes_went() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let clip = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].as_u64().unwrap();
        for start in [0, 480, 960] {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": start})).unwrap();
        }
        let r = e.execute("midi.notes_move", &json!({"clip": clip, "indices": [0], "ticks": 720})).unwrap();
        assert_eq!(r["indices"], json!([1]));
        let notes = e.execute("midi.notes", &json!({"clip": clip})).unwrap();
        assert_eq!(notes["notes"][1]["start"], 720);
    }

    fn clip_with(notes: &[(u8, i64, i64)]) -> (Engine, u64) {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let clip = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].as_u64().unwrap();
        for (pitch, start, length) in notes {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": pitch, "start_ticks": start, "length_ticks": length})).unwrap();
        }
        (e, clip)
    }

    fn spans(e: &mut Engine, clip: u64) -> Vec<(u8, i64, i64)> {
        seq_mut(e, ClipId(clip), "test").unwrap().notes.iter().map(|n| (n.pitch, n.start, n.start + n.length)).collect()
    }

    #[test]
    fn split_pieces_cover_the_note_and_join_puts_it_back() {
        let (mut e, clip) = clip_with(&[(60, 100, 900), (64, 0, 2000)]);
        let before = spans(&mut e, clip);
        // Index 0 is the note at tick 0 (64), index 1 the one at 100 (60).
        let r = e.execute("midi.notes_split", &json!({"clip": clip, "indices": [1], "grid_ticks": 480})).unwrap();
        let pieces: Vec<_> = spans(&mut e, clip).into_iter().filter(|n| n.0 == 60).collect();
        assert_eq!(pieces, [(60, 100, 480), (60, 480, 960), (60, 960, 1000)]);
        assert!(spans(&mut e, clip).contains(&before[0]), "an unlisted note is left alone");
        e.execute("midi.notes_join", &json!({"clip": clip, "indices": r["indices"]})).unwrap();
        assert_eq!(spans(&mut e, clip), before);
    }

    #[test]
    fn split_at_a_tick_cuts_only_notes_that_cross_it_in_one_undo_step() {
        let (mut e, clip) = clip_with(&[(60, 0, 480), (62, 480, 480), (64, 0, 960)]);
        let before = spans(&mut e, clip);
        let r = e.execute("midi.notes_split", &json!({"clip": clip, "indices": [0, 1, 2], "at_ticks": 480})).unwrap();
        assert_eq!(r["split"], 1, "notes that only touch the tick stay whole");
        assert_eq!(spans(&mut e, clip).len(), before.len() + 1);
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(spans(&mut e, clip), before);
    }

    #[test]
    fn join_leaves_gaps_and_other_pitches_alone() {
        let (mut e, clip) = clip_with(&[(60, 0, 480), (60, 240, 480), (60, 960, 480), (62, 720, 240)]);
        let r = e.execute("midi.notes_join", &json!({"clip": clip, "indices": [0, 1, 2, 3]})).unwrap();
        assert_eq!(r["joined"], 1);
        assert_eq!(spans(&mut e, clip), [(60, 0, 720), (62, 720, 960), (60, 960, 1440)]);
    }

    #[test]
    fn split_refuses_bad_or_runaway_requests_without_changing_notes() {
        let (mut e, clip) = clip_with(&[(60, 0, i64::MAX)]);
        let before = spans(&mut e, clip);
        for p in [json!({}), json!({"at_ticks": 1, "grid_ticks": 1}), json!({"grid_ticks": 0}), json!({"grid_ticks": 1})] {
            let mut p = p;
            p["clip"] = json!(clip);
            p["indices"] = json!([0]);
            assert!(e.execute("midi.notes_split", &p).is_err(), "{p}");
        }
        assert_eq!(spans(&mut e, clip), before);
    }

    #[test]
    fn rejects_audio_tracks() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        assert!(e.execute("midi.new_clip", &json!({"track": t.0})).is_err());
    }

    #[test]
    fn a_split_or_join_that_changes_nothing_keeps_the_redo_history() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let clip = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].as_u64().unwrap();
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 0})).unwrap();
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 64, "start_ticks": 960})).unwrap();
        e.execute("edit.undo", &json!({})).unwrap();
        e.execute("midi.notes_split", &json!({"clip": clip, "indices": [0], "at_ticks": 5000})).unwrap();
        e.execute("midi.notes_join", &json!({"clip": clip, "indices": [0]})).unwrap();
        e.execute("edit.redo", &json!({})).unwrap();
        assert_eq!(e.execute("midi.notes", &json!({"clip": clip})).unwrap()["notes"].as_array().map(Vec::len), Some(2));
    }

    #[test]
    fn the_piece_limit_counts_the_last_piece() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let clip = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].as_u64().unwrap();
        let length = MAX_SPLIT_PIECES + 1;
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 0, "length_ticks": length})).unwrap();
        assert!(e.execute("midi.notes_split", &json!({"clip": clip, "indices": [0], "grid_ticks": 1})).is_err());
    }
}
