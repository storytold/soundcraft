//! Copy, cut, paste and duplicate notes inside MIDI clips.
//!
//! The note clipboard is apart from the clip clipboard, so copying notes does not lose copied
//! clips. Copying notes carries notes only; copying a range also carries the controllers inside it.
//! SysEx stays where it is.

use super::{CommandSpec, always, bad, clip_id};
use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_midi::{CtrlEvent, CtrlKind, MAX_EVENTS, Note, Sequence};
use soundcraft_model::ClipContent;
use std::collections::BTreeSet;

/// What was last copied from a MIDI clip, starting at tick 0.
#[derive(Debug, Clone, Default)]
pub struct NoteClipboard {
    pub notes: Vec<Note>,
    pub ctrls: Vec<CtrlEvent>,
    /// Ticks the copy spans, including any silence at either end of a copied range.
    pub length: i64,
}

impl NoteClipboard {
    pub fn is_empty(&self) -> bool {
        self.notes.is_empty() && self.ctrls.is_empty()
    }
}

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(noundo "midi.notes_copy", "Copy Notes", [], None, "{clip, indices: [n]}", always, copy),
        cmd!("midi.notes_cut", "Cut Notes", [], None, "{clip, indices: [n]}", always, cut),
        cmd!(
            "midi.notes_paste",
            "Paste Notes",
            [],
            None,
            "{clip, at_ticks} (the first copied note, or the start of a copied range, lands there)",
            always,
            paste
        ),
        cmd!("midi.notes_duplicate", "Duplicate Notes", [], None, "{clip, indices: [n], ticks?: the notes' own span}", always, duplicate),
        cmd!(noundo "midi.range_copy", "Copy Note Range", [], None, "{clip, start_ticks, end_ticks}", always, range_copy),
        cmd!("midi.range_cut", "Cut Note Range", [], None, "{clip, start_ticks, end_ticks, shift?: false}", always, range_cut),
    ]
}

fn seq_mut<'a>(e: &'a mut Engine, p: &Value, cmd: &str) -> Result<&'a mut Sequence> {
    let id = clip_id(p, cmd)?;
    match e.session_mut().find_clip_mut(id).map(|c| &mut c.content) {
        Some(ClipContent::Midi { sequence }) => Ok(sequence),
        Some(_) => Err(bad(cmd, "not a MIDI clip")),
        None => Err(bad(cmd, "no such clip")),
    }
}

fn indices(p: &Value) -> BTreeSet<usize> {
    p.get("indices").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_u64).map(|x| x as usize).collect()).unwrap_or_default()
}

/// The notes at `p`'s indices, without changing the clip.
fn chosen(e: &Engine, p: &Value, cmd: &str) -> Result<Vec<Note>> {
    let id = clip_id(p, cmd)?;
    let Some(ClipContent::Midi { sequence }) = e.session().find_clip(id).map(|(_, c)| &c.content) else {
        return Err(bad(cmd, "not a MIDI clip"));
    };
    let notes: Vec<Note> = indices(p).iter().filter_map(|&i| sequence.notes.get(i).copied()).collect();
    if notes.is_empty() {
        return Err(bad(cmd, "`indices` names no note"));
    }
    Ok(notes)
}

/// From the first start to the last end.
fn span(notes: &[Note]) -> (i64, i64) {
    let start = notes.iter().map(|n| n.start).min().unwrap_or(0);
    let end = notes.iter().map(|n| n.start.saturating_add(n.length)).max().unwrap_or(start);
    (start, end.saturating_sub(start))
}

/// Add `notes` to the clip and say where they ended up after sorting.
fn add(seq: &mut Sequence, notes: &[Note], cmd: &str) -> Result<Vec<usize>> {
    if seq.notes.len().saturating_add(notes.len()) > MAX_EVENTS {
        return Err(bad(cmd, "the clip cannot hold that many notes"));
    }
    seq.notes.extend_from_slice(notes);
    seq.sort();
    let mut taken = vec![false; seq.notes.len()];
    let mut found = Vec::with_capacity(notes.len());
    for w in notes {
        // The sort order starts with `start`, so only the notes at that tick need comparing.
        let from = seq.notes.partition_point(|n| n.start < w.start);
        let hit = seq.notes.iter().enumerate().skip(from).take_while(|(_, n)| n.start == w.start).find(|(j, n)| !taken[*j] && *n == w);
        if let Some((j, _)) = hit {
            taken[j] = true;
            found.push(j);
        }
    }
    found.sort_unstable();
    Ok(found)
}

fn copy(e: &mut Engine, p: &Value) -> Result<Value> {
    let notes = chosen(e, p, "midi.notes_copy")?;
    let (start, length) = span(&notes);
    let count = notes.len();
    let notes = notes.into_iter().map(|n| Note { start: n.start.saturating_sub(start), ..n }).collect();
    e.note_clipboard = NoteClipboard { notes, ctrls: Vec::new(), length };
    Ok(json!({"copied": count, "length_ticks": length}))
}

fn cut(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "midi.notes_cut";
    let r = copy(e, p)?;
    let idx = indices(p);
    let seq = seq_mut(e, p, CMD)?;
    let mut i = 0;
    seq.notes.retain(|_| {
        let keep = !idx.contains(&i);
        i += 1;
        keep
    });
    Ok(r)
}

fn paste(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "midi.notes_paste";
    let at = p.get("at_ticks").and_then(Value::as_i64).filter(|t| *t >= 0).ok_or_else(|| bad(CMD, "`at_ticks` must be a tick of 0 or more"))?;
    let copied = e.note_clipboard.clone();
    if copied.is_empty() {
        return Err(bad(CMD, "no notes have been copied"));
    }
    let later = |t: i64| t.saturating_add(at);
    let notes: Vec<Note> = copied.notes.iter().map(|n| Note { start: later(n.start), ..*n }).collect();
    let seq = seq_mut(e, p, CMD)?;
    if seq.ctrls.len().saturating_add(copied.ctrls.len().saturating_mul(2)) > MAX_EVENTS {
        return Err(bad(CMD, "the clip cannot hold that many controller events"));
    }
    paste_ctrls(seq, &copied.ctrls, at, later(copied.length));
    let indices = add(seq, &notes, CMD)?;
    Ok(json!({"pasted": notes.len(), "indices": indices, "controllers": copied.ctrls.len()}))
}

/// Add the copied controllers, then at `end` give each one back the value the clip had there, so a
/// pasted pedal press or bend does not carry on into what follows.
fn paste_ctrls(seq: &mut Sequence, copied: &[CtrlEvent], at: i64, end: i64) {
    let mut restore: Vec<CtrlEvent> = Vec::new();
    seq.ctrls.sort_by_key(|c| c.tick);
    for c in copied {
        if restore.iter().any(|r| r.channel == c.channel && r.kind == c.kind) {
            continue;
        }
        let before = seq.ctrls.iter().rev().find(|x| x.tick <= end && x.channel == c.channel && x.kind == c.kind).map(|x| x.value);
        // With nothing to go back to, only pedals and the bend wheel have an obvious rest.
        let rest = matches!(c.kind, CtrlKind::Cc(64..=69) | CtrlKind::PitchBend).then_some(0);
        if let Some(value) = before.or(rest) {
            restore.push(CtrlEvent { tick: end, value, ..*c });
        }
    }
    seq.ctrls.extend(copied.iter().map(|c| CtrlEvent { tick: c.tick.saturating_add(at), ..*c }));
    // Ahead of events already at `end`, which still have the last word.
    restore.append(&mut seq.ctrls);
    restore.sort_by_key(|c| (c.tick, c.tick != end));
    seq.ctrls = restore;
}

fn range(p: &Value, cmd: &str) -> Result<(i64, i64)> {
    let tick = |key| p.get(key).and_then(Value::as_i64).filter(|t| *t >= 0);
    match (tick("start_ticks"), tick("end_ticks")) {
        (Some(a), Some(b)) if a < b => Ok((a, b)),
        _ => Err(bad(cmd, "`start_ticks` and `end_ticks` must be ticks of 0 or more, in that order")),
    }
}

/// Copy what sounds inside the range: notes are cut to it, and controllers in it come along.
fn range_copy(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "midi.range_copy";
    let (start, end) = range(p, CMD)?;
    let seq = seq_mut(e, p, CMD)?;
    let notes: Vec<Note> = seq
        .notes
        .iter()
        .filter(|n| n.start < end && n.start.saturating_add(n.length) > start)
        .map(|n| {
            let from = n.start.max(start);
            Note { start: from - start, length: n.start.saturating_add(n.length).min(end) - from, ..*n }
        })
        .collect();
    let ctrls: Vec<CtrlEvent> =
        seq.ctrls.iter().filter(|c| c.tick >= start && c.tick < end).map(|c| CtrlEvent { tick: c.tick - start, ..*c }).collect();
    let counts = json!({"copied": notes.len(), "controllers": ctrls.len(), "length_ticks": end - start});
    e.note_clipboard = NoteClipboard { notes, ctrls, length: end - start };
    Ok(counts)
}

fn range_cut(e: &mut Engine, p: &Value) -> Result<Value> {
    let copied = range_copy(e, p)?;
    super::midi_range::range_delete(e, p)?;
    Ok(copied)
}

fn duplicate(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "midi.notes_duplicate";
    let source = chosen(e, p, CMD)?;
    let (start, length) = span(&source);
    // A copy may go earlier, but not before the clip's first tick.
    let by = p.get("ticks").and_then(Value::as_i64).unwrap_or(length).max(start.saturating_neg());
    let notes: Vec<Note> = source.iter().map(|n| Note { start: n.start.saturating_add(by), ..*n }).collect();
    let indices = add(seq_mut(e, p, CMD)?, &notes, CMD)?;
    Ok(json!({"duplicated": notes.len(), "indices": indices}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use soundcraft_model::{ChannelFormat, TrackKind};

    /// A clip holding one note per `(start, pitch)`, each 100 ticks long.
    fn clip_with(notes: &[(i64, u8)]) -> (Engine, u64) {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let clip = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].as_u64().unwrap();
        for &(start, pitch) in notes {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": pitch, "start_ticks": start, "length_ticks": 100})).unwrap();
        }
        (e, clip)
    }

    fn starts(e: &mut Engine, clip: u64) -> Vec<(i64, u64)> {
        let n = e.execute("midi.notes", &json!({"clip": clip})).unwrap();
        n["notes"].as_array().unwrap().iter().map(|x| (x["start"].as_i64().unwrap(), x["pitch"].as_u64().unwrap())).collect()
    }

    #[test]
    fn duplicate_follows_the_selection_and_returns_the_copies() {
        let (mut e, clip) = clip_with(&[(0, 60), (200, 64)]);
        let r = e.execute("midi.notes_duplicate", &json!({"clip": clip, "indices": [0, 1]})).unwrap();
        // The copies start where the originals ended.
        assert_eq!(starts(&mut e, clip), [(0, 60), (200, 64), (300, 60), (500, 64)]);
        assert_eq!(r["indices"], json!([2, 3]));
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(starts(&mut e, clip).len(), 2);
    }

    #[test]
    fn cut_and_paste_keep_the_spacing_and_work_across_clips() {
        let (mut e, clip) = clip_with(&[(100, 60), (250, 64), (900, 67)]);
        e.execute("midi.notes_cut", &json!({"clip": clip, "indices": [0, 1]})).unwrap();
        assert_eq!(starts(&mut e, clip), [(900, 67)]);
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Lead"));
        let other = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].as_u64().unwrap();
        e.execute("midi.notes_paste", &json!({"clip": other, "at_ticks": 1000})).unwrap();
        assert_eq!(starts(&mut e, other), [(1000, 60), (1150, 64)]);
    }

    #[test]
    fn a_copied_range_keeps_its_silence_and_cuts_notes_to_it() {
        let (mut e, clip) = clip_with(&[(0, 60), (200, 64)]);
        // From the middle of the first note to just past the second one's start.
        e.execute("midi.range_cut", &json!({"clip": clip, "start_ticks": 50, "end_ticks": 250})).unwrap();
        assert_eq!(starts(&mut e, clip), [(0, 60), (250, 64)]);
        e.execute("midi.notes_paste", &json!({"clip": clip, "at_ticks": 1000})).unwrap();
        assert_eq!(starts(&mut e, clip), [(0, 60), (250, 64), (1000, 60), (1150, 64)]);
    }

    #[test]
    fn a_pasted_pedal_press_is_released_where_the_paste_ends() {
        let (mut e, clip) = clip_with(&[]);
        let pedal = CtrlEvent { tick: 20, channel: 0, kind: CtrlKind::Cc(64), value: 127 };
        seq_mut(&mut e, &json!({"clip": clip}), "test").unwrap().ctrls = vec![pedal];
        e.execute("midi.range_copy", &json!({"clip": clip, "start_ticks": 0, "end_ticks": 100})).unwrap();
        e.note_clipboard.notes.clear();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Lead"));
        let other = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].as_u64().unwrap();
        e.execute("midi.notes_paste", &json!({"clip": other, "at_ticks": 500})).unwrap();
        let ctrls: Vec<(i64, i32)> = seq_mut(&mut e, &json!({"clip": other}), "test").unwrap().ctrls.iter().map(|c| (c.tick, c.value)).collect();
        assert_eq!(ctrls, [(520, 127), (600, 0)]);
    }

    #[test]
    fn nothing_to_copy_or_paste_is_an_error() {
        let (mut e, clip) = clip_with(&[(0, 60)]);
        assert!(e.execute("midi.notes_paste", &json!({"clip": clip, "at_ticks": 0})).is_err());
        assert!(e.execute("midi.notes_copy", &json!({"clip": clip, "indices": [9]})).is_err());
        assert!(e.execute("midi.notes_duplicate", &json!({"clip": clip})).is_err());
        // A negative offset stops at the clip's first tick.
        e.execute("midi.notes_duplicate", &json!({"clip": clip, "indices": [0], "ticks": i64::MIN})).unwrap();
        assert_eq!(starts(&mut e, clip), [(0, 60), (0, 60)]);
    }
}
