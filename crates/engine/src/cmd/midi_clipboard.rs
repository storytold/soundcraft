//! Copy, cut, paste and duplicate notes inside MIDI clips.
//!
//! The note clipboard is apart from the clip clipboard, so copying notes does not lose copied
//! clips. Copying notes carries notes only; copying a range also carries the controllers inside it.
//! SysEx stays where it is.

use super::midi_range::{in_force, played_before};
use super::{CommandSpec, always, bad, clip_id};
use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_midi::{CtrlEvent, CtrlKind, MAX_EVENTS, Note, Sequence};
use soundcraft_model::{ClipContent, ClipId};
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
            "{clip, at_ticks} (the first copied note, or the start of a copied range, lands there; past_end in the reply counts notes after the clip's end, which don't sound)",
            always,
            paste
        ),
        cmd!(
            "midi.notes_duplicate",
            "Duplicate Notes",
            [],
            None,
            "{clip, indices: [n], ticks?: the notes' own span} (past_end in the reply counts notes after the clip's end, which don't sound)",
            always,
            duplicate
        ),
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

/// The note numbers in `indices`. A missing list or an entry that is not one is refused, never read as "none".
fn indices(p: &Value, cmd: &str) -> Result<BTreeSet<usize>> {
    p.get("indices")
        .and_then(Value::as_array)
        .and_then(|a| a.iter().map(|x| x.as_u64().and_then(|x| usize::try_from(x).ok())).collect())
        .ok_or_else(|| bad(cmd, "`indices` must be a list of note numbers"))
}

/// The notes at `p`'s indices, without changing the clip.
fn chosen(e: &Engine, p: &Value, cmd: &str) -> Result<Vec<Note>> {
    let id = clip_id(p, cmd)?;
    let sequence = match e.session().find_clip(id).map(|(_, c)| &c.content) {
        Some(ClipContent::Midi { sequence }) => sequence,
        Some(_) => return Err(bad(cmd, "not a MIDI clip")),
        None => return Err(bad(cmd, "no such clip")),
    };
    // One number with no note refuses the call, as `midi.notes_velocity` does: the list may be out of date.
    let notes: Option<Vec<Note>> = indices(p, cmd)?.iter().map(|&i| sequence.notes.get(i).copied()).collect();
    let notes = notes.filter(|n| !n.is_empty()).ok_or_else(|| bad(cmd, "`indices` must name notes of the clip"))?;
    Ok(notes)
}

/// From the first start to the last end.
fn span(notes: &[Note]) -> (i64, i64) {
    let start = notes.iter().map(|n| n.start).min().unwrap_or(0);
    let end = notes.iter().map(|n| n.start.saturating_add(n.length)).max().unwrap_or(start);
    (start, end.saturating_sub(start))
}

/// Sort as `Sequence::sort` does and say where the marked notes end up. Matching by value would
/// pick the wrong one of two equal notes.
fn sort_marked(sequence: &mut Sequence, marked: Vec<bool>) -> Vec<usize> {
    let mut notes: Vec<(Note, bool)> = sequence.notes.drain(..).zip(marked).collect();
    notes.sort_by_key(|(n, _)| (n.start, n.pitch, n.channel, n.length, n.velocity));
    let indices = notes.iter().enumerate().filter(|(_, n)| n.1).map(|(i, _)| i).collect();
    sequence.notes = notes.into_iter().map(|n| n.0).collect();
    sequence.sort();
    indices
}

/// Add `notes` to the clip and say where they ended up after sorting.
fn add(seq: &mut Sequence, notes: &[Note], cmd: &str) -> Result<Vec<usize>> {
    if seq.notes.len().saturating_add(notes.len()) > MAX_EVENTS {
        return Err(bad(cmd, "the clip cannot hold that many notes"));
    }
    let mut marked = vec![false; seq.notes.len()];
    marked.resize(seq.notes.len() + notes.len(), true);
    seq.notes.extend_from_slice(notes);
    Ok(sort_marked(seq, marked))
}

/// `notes` moved `by` ticks, or an error: clamping would change their spacing.
fn moved(notes: &[Note], by: i64, cmd: &str) -> Result<Vec<Note>> {
    notes
        .iter()
        .map(|n| match n.start.checked_add(by) {
            Some(start) if start.checked_add(n.length).is_some() => Ok(Note { start, ..*n }),
            _ => Err(bad(cmd, "that is too far along the timeline")),
        })
        .collect()
}

/// How many of `notes` start at or after the clip's end, with the track's MIDI real-time delay added. They are stored, but don't sound until the clip is extended.
fn past_end(e: &Engine, id: ClipId, notes: &[Note]) -> usize {
    let s = e.session();
    let Some((track, clip)) = s.find_clip(id) else { return 0 };
    let delay = super::track_more::rtp_of(s, track).delay_ticks;
    let base = s.tempo.samples_to_ticks(clip.start, s.sample_rate);
    // Playback compares samples too (`crates/mix/src/midi.rs`).
    let at = |n: &Note| base.saturating_add(n.start.saturating_add(delay).max(0));
    notes.iter().filter(|n| s.tempo.tick_to_samples(at(n), s.sample_rate) >= clip.end()).count()
}

fn copy(e: &mut Engine, p: &Value) -> Result<Value> {
    copy_as(e, p, "midi.notes_copy")
}

/// `copy`, with errors naming the command that asked.
fn copy_as(e: &mut Engine, p: &Value, cmd: &str) -> Result<Value> {
    let notes = chosen(e, p, cmd)?;
    let (start, length) = span(&notes);
    let count = notes.len();
    let notes = notes.into_iter().map(|n| Note { start: n.start.saturating_sub(start), ..n }).collect();
    e.note_clipboard = NoteClipboard { notes, ctrls: Vec::new(), length };
    Ok(json!({"copied": count, "length_ticks": length}))
}

fn cut(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "midi.notes_cut";
    let r = copy_as(e, p, CMD)?;
    let idx = indices(p, CMD)?;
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
    let notes = moved(&copied.notes, at, CMD)?;
    let end = at.checked_add(copied.length).ok_or_else(|| bad(CMD, "that is too far along the timeline"))?;
    let clip = played_before(e, clip_id(p, CMD)?);
    let target = seq_mut(e, p, CMD)?;
    // A copy to work on: how many values go back at the end is only known once they are worked out.
    let mut seq = target.clone();
    paste_ctrls(&mut seq, &copied.ctrls, at, end, clip);
    if seq.ctrls.len() > MAX_EVENTS {
        return Err(bad(CMD, "the clip cannot hold that many controller events"));
    }
    let indices = add(&mut seq, &notes, CMD)?;
    *target = seq;
    Ok(json!({"pasted": notes.len(), "indices": indices, "controllers": copied.ctrls.len(), "past_end": past_end(e, clip_id(p, CMD)?, &notes)}))
}

/// Add the copied controllers, then at `end` give each one back the value the clip had there, so a
/// pasted pedal press or bend does not carry on into what follows. Playback sends nothing at the
/// clip's end (`clip`, the first tick that is not played), so there the values go back on the last tick.
fn paste_ctrls(seq: &mut Sequence, copied: &[CtrlEvent], at: i64, end: i64, clip: i64) {
    let at_clip_end = end >= clip && at < clip;
    let back = if at_clip_end { clip - 1 } else { end };
    let mut restore: Vec<CtrlEvent> = Vec::new();
    seq.ctrls.sort_by_key(|c| c.tick);
    // The clip's own events at `end` still follow, so only what came before them goes back. At the clip's end, only
    // what was played counts.
    let held = |x: &&CtrlEvent| x.tick < end && (!at_clip_end || x.tick < clip);
    // A program only means something with its banks, so those three go back together.
    let bank_or_program = |kind| matches!(kind, CtrlKind::Cc(0 | 32) | CtrlKind::Program);
    let programs: BTreeSet<u8> = copied.iter().filter(|c| c.kind == CtrlKind::Program).map(|c| c.channel).collect();
    for &channel in &programs {
        let events: Vec<CtrlEvent> = seq.ctrls.iter().filter(held).filter(|x| x.channel == channel && bank_or_program(x.kind)).copied().collect();
        restore.extend(in_force(&events).into_iter().map(|c| CtrlEvent { tick: back, ..c }));
    }
    for c in copied {
        // All Sound Off and All Notes Off are actions, not a value to go back to: sent again, they cut other notes.
        if matches!(c.kind, CtrlKind::Cc(120 | 123..=127)) {
            continue;
        }
        if (bank_or_program(c.kind) && programs.contains(&c.channel)) || restore.iter().any(|r| r.channel == c.channel && r.kind == c.kind) {
            continue;
        }
        let before = seq.ctrls.iter().rev().filter(held).find(|x| x.channel == c.channel && x.kind == c.kind).map(|x| x.value);
        // With nothing to go back to, only pedals and the bend wheel have an obvious rest.
        let rest = matches!(c.kind, CtrlKind::Cc(64..=69) | CtrlKind::PitchBend).then_some(0);
        if let Some(value) = before.or(rest) {
            restore.push(CtrlEvent { tick: back, value, ..*c });
        }
    }
    seq.ctrls.extend(copied.iter().map(|c| CtrlEvent { tick: c.tick.saturating_add(at), ..*c }));
    if at_clip_end {
        // After the pasted events on that tick, which would otherwise stay in force.
        seq.ctrls.append(&mut restore);
    } else {
        // Ahead of events already at `end`, which still have the last word.
        restore.append(&mut seq.ctrls);
        seq.ctrls = restore;
    }
    seq.ctrls.sort_by_key(|c| c.tick);
}

fn range(p: &Value, cmd: &str) -> Result<(i64, i64)> {
    let tick = |key| p.get(key).and_then(Value::as_i64).filter(|t| *t >= 0);
    match (tick("start_ticks"), tick("end_ticks")) {
        (Some(a), Some(b)) if a < b => Ok((a, b)),
        _ => Err(bad(cmd, "`start_ticks` and `end_ticks` must be ticks of 0 or more, in that order")),
    }
}

/// Copy what sounds inside the range: notes are cut to it, and controllers in it come along, with
/// those already in force where it starts.
fn range_copy(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "midi.range_copy";
    let (start, end) = range(p, CMD)?;
    // Read only: borrowing the clip for writing would add an undo step to a cut that removes nothing.
    let id = clip_id(p, CMD)?;
    let Some(ClipContent::Midi { sequence: seq }) = e.session().find_clip(id).map(|(_, c)| &c.content) else {
        return Err(bad(CMD, "not a MIDI clip"));
    };
    let notes: Vec<Note> = seq
        .notes
        .iter()
        .filter(|n| n.start < end && n.start.saturating_add(n.length) > start)
        .map(|n| {
            let from = n.start.max(start);
            Note { start: from - start, length: n.start.saturating_add(n.length).min(end) - from, ..*n }
        })
        .collect();
    let mut sorted = seq.ctrls.clone();
    sorted.sort_by_key(|c| c.tick);
    let earlier: Vec<CtrlEvent> = sorted.iter().filter(|c| c.tick < start).copied().collect();
    let held = in_force(&earlier);
    let mut ctrls: Vec<CtrlEvent> = held
        .iter()
        .enumerate()
        // All Sound Off and All Notes Off are actions, not state: replayed, they cut the pasted notes.
        .filter(|(_, c)| !matches!(c.kind, CtrlKind::Cc(120 | 123..=127)))
        .filter(|&(i, c)| {
            // Where the range's own first tick sets this kind again, and where it changes program.
            let first = |kind| sorted.iter().filter(|x| x.tick == start && x.channel == c.channel).position(|x| x.kind == kind);
            let (again, program) = (first(c.kind), first(CtrlKind::Program));
            if !matches!(c.kind, CtrlKind::Cc(0 | 32)) {
                return again.is_none();
            }
            // A bank select stays with the program change that takes it: a held one, or one on the first tick
            // that comes before the bank is set again.
            let later = |kind| held.iter().skip(i + 1).any(|x| x.channel == c.channel && x.kind == kind);
            let for_held = later(CtrlKind::Program) && program.is_none();
            let pending = !later(c.kind) && again.is_none_or(|again| program.is_some_and(|program| program < again));
            for_held || pending
        })
        .map(|(_, c)| CtrlEvent { tick: 0, ..*c })
        .collect();
    ctrls.extend(sorted.iter().filter(|c| c.tick >= start && c.tick < end).map(|c| CtrlEvent { tick: c.tick - start, ..*c }));
    let counts = json!({"copied": notes.len(), "controllers": ctrls.len(), "length_ticks": end - start});
    e.note_clipboard = NoteClipboard { notes, ctrls, length: end - start };
    Ok(counts)
}

fn range_cut(e: &mut Engine, p: &Value) -> Result<Value> {
    let copied = range_copy(e, p)?;
    super::midi_range::delete(e, p, true)?;
    Ok(copied)
}

fn duplicate(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "midi.notes_duplicate";
    let source = chosen(e, p, CMD)?;
    let (start, length) = span(&source);
    // A copy may go earlier, but not before the clip's first tick.
    let by = match p.get("ticks") {
        None | Some(Value::Null) => length,
        Some(v) => v.as_i64().ok_or_else(|| bad(CMD, "`ticks` must be a whole number"))?,
    }
    .max(start.saturating_neg());
    let notes = moved(&source, by, CMD)?;
    let indices = add(seq_mut(e, p, CMD)?, &notes, CMD)?;
    Ok(json!({"duplicated": notes.len(), "indices": indices, "past_end": past_end(e, clip_id(p, CMD)?, &notes)}))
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

    fn ctrls(e: &Engine, clip: u64) -> Vec<CtrlEvent> {
        match &e.session().find_clip(ClipId(clip)).unwrap().1.content {
            ClipContent::Midi { sequence } => sequence.ctrls.clone(),
            _ => panic!("not MIDI"),
        }
    }

    fn add_ctrl(e: &mut Engine, clip: u64, tick: i64, kind: CtrlKind, value: i32) {
        let track = e.session().find_clip(ClipId(clip)).unwrap().0;
        let clips = &mut e.session_mut().track_mut(track).unwrap().playlist_mut().unwrap().clips;
        let c = clips.iter_mut().find(|c| c.id.0 == clip).unwrap();
        let ClipContent::Midi { sequence } = &mut c.content else { panic!("not MIDI") };
        sequence.ctrls.push(CtrlEvent { tick, channel: 0, kind, value });
    }

    /// With a MIDI real-time delay the clip's last ticks are not played: a pasted pedal press is released before them.
    #[test]
    fn a_pasted_pedal_is_released_where_the_tracks_delay_still_plays_it() {
        let (mut e, clip) = clip_with(&[(0, 60)]);
        add_ctrl(&mut e, clip, 10, CtrlKind::Cc(64), 127);
        e.execute("midi.range_copy", &json!({"clip": clip, "start_ticks": 0, "end_ticks": 200})).unwrap();
        let track = e.session().find_clip(ClipId(clip)).unwrap().0;
        let other = e.execute("midi.new_clip", &json!({"track": track.0})).unwrap()["clip"].as_u64().unwrap();
        e.execute("event.midi_rtp", &json!({"tracks": [track.0], "delay": 100})).unwrap();
        let last = played_before(&e, ClipId(other));
        e.execute("midi.notes_paste", &json!({"clip": other, "at_ticks": last - 150})).unwrap();
        let pedal = ctrls(&e, other);
        let release = pedal.iter().rfind(|c| c.kind == CtrlKind::Cc(64)).unwrap();
        assert_eq!(release.value, 0, "{pedal:?}");
        assert!(release.tick < last, "released at {}, after the last tick played, {last}", release.tick);
    }

    /// An All Notes Off earlier in the clip is not sent again after a pasted one.
    #[test]
    fn a_paste_does_not_replay_an_earlier_all_notes_off() {
        let (mut e, clip) = clip_with(&[(0, 60)]);
        add_ctrl(&mut e, clip, 10, CtrlKind::Cc(123), 0);
        e.execute("midi.range_copy", &json!({"clip": clip, "start_ticks": 0, "end_ticks": 200})).unwrap();
        e.execute("midi.notes_paste", &json!({"clip": clip, "at_ticks": 400})).unwrap();
        let ticks: Vec<i64> = ctrls(&e, clip).iter().map(|c| c.tick).collect();
        assert_eq!(ticks, [10, 410], "the original and the pasted one only");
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
    fn cut_and_paste_are_one_undo_step_each() {
        let (mut e, clip) = clip_with(&[(100, 60), (250, 64)]);
        let before = starts(&mut e, clip);
        e.execute("midi.notes_cut", &json!({"clip": clip, "indices": [0]})).unwrap();
        let cut = starts(&mut e, clip);
        e.execute("midi.notes_paste", &json!({"clip": clip, "at_ticks": 1000})).unwrap();
        assert_eq!(starts(&mut e, clip).len(), 2);
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(starts(&mut e, clip), cut);
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(starts(&mut e, clip), before);
    }

    #[test]
    fn notes_put_past_the_clips_end_are_reported() {
        let (mut e, clip) = clip_with(&[(0, 60), (200, 64)]);
        let end = {
            let s = e.session();
            let (_, c) = s.find_clip(ClipId(clip)).unwrap();
            s.tempo.samples_to_ticks(c.end(), s.sample_rate) - s.tempo.samples_to_ticks(c.start, s.sample_rate)
        };
        let all = json!([0, 1]);
        e.execute("midi.notes_copy", &json!({"clip": clip, "indices": all})).unwrap();
        for (at, past) in [(end - 300, 0), (end - 100, 1), (end + 10, 2)] {
            let r = e.execute("midi.notes_paste", &json!({"clip": clip, "at_ticks": at})).unwrap();
            assert_eq!(r["past_end"], past, "pasted at {at}, clip end {end}");
        }
        let r = e.execute("midi.notes_duplicate", &json!({"clip": clip, "indices": all, "ticks": end})).unwrap();
        assert_eq!(r["past_end"], 2);
        // The track's MIDI delay moves where a note plays, so which side of the clip's end it is on.
        let track = e.session().find_clip(ClipId(clip)).unwrap().0;
        for (delay, past) in [(150, 2), (-150, 0)] {
            e.execute("event.midi_rtp", &json!({"tracks": [track.0], "delay": delay})).unwrap();
            let r = e.execute("midi.notes_paste", &json!({"clip": clip, "at_ticks": end - 100})).unwrap();
            assert_eq!(r["past_end"], past, "with a delay of {delay}");
        }
    }

    #[test]
    fn malformed_requests_are_refused() {
        let (mut e, clip) = clip_with(&[(0, 60), (200, 64)]);
        for (cmd, p) in [
            ("midi.notes_copy", json!({"clip": clip, "indices": [0, "1"]})),
            ("midi.notes_cut", json!({"clip": clip, "indices": [0, -1]})),
            ("midi.notes_cut", json!({"clip": clip, "indices": [0, 999]})),
            ("midi.notes_duplicate", json!({"clip": clip, "indices": [0], "ticks": "480"})),
        ] {
            assert!(e.execute(cmd, &p).is_err(), "{cmd} {p}");
        }
        assert_eq!(starts(&mut e, clip).len(), 2);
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
    #[test]
    fn a_paste_too_far_along_is_refused() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(soundcraft_model::TrackKind::Instrument, soundcraft_model::ChannelFormat::Stereo, Some("Keys"));
        let clip = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].as_u64().unwrap();
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 0})).unwrap();
        e.execute("midi.notes_copy", &json!({"clip": clip, "indices": [0]})).unwrap();
        assert!(e.execute("midi.notes_paste", &json!({"clip": clip, "at_ticks": i64::MAX})).is_err());
    }

    #[test]
    fn a_range_copy_takes_the_pedal_already_down_and_a_cut_leaves_sysex() {
        let (mut e, clip) = clip_with(&[(60, 60)]);
        let params = json!({"clip": clip});
        let ctrl = |tick, value| CtrlEvent { tick, channel: 0, kind: CtrlKind::Cc(64), value };
        let seq = seq_mut(&mut e, &params, "test").unwrap();
        seq.ctrls = vec![ctrl(20, 127), ctrl(80, 0)];
        seq.sysex = vec![soundcraft_midi::SysExEvent { tick: 60, status: 0xF0, data: vec![0xF7] }];
        e.execute("midi.range_cut", &json!({"clip": clip, "start_ticks": 50, "end_ticks": 100})).unwrap();
        assert_eq!(e.note_clipboard.ctrls.iter().map(|c| (c.tick, c.value)).collect::<Vec<_>>(), [(0, 127), (30, 0)]);
        assert_eq!(seq_mut(&mut e, &params, "test").unwrap().sysex.len(), 1);
    }

    #[test]
    fn a_failed_cut_names_itself_and_the_missing_clip() {
        let (mut e, _) = clip_with(&[]);
        let error = e.execute("midi.notes_cut", &json!({"clip": 999_999, "indices": [0]})).unwrap_err().to_string();
        assert!(error.contains("midi.notes_cut") && error.contains("no such clip"), "{error}");
    }

    #[test]
    fn a_range_copy_keeps_a_programs_bank_and_drops_all_notes_off() {
        let (mut e, clip) = clip_with(&[]);
        let params = json!({"clip": clip});
        let ctrl = |tick, kind, value| CtrlEvent { tick, channel: 0, kind, value };
        seq_mut(&mut e, &params, "test").unwrap().ctrls =
            vec![ctrl(10, CtrlKind::Cc(0), 1), ctrl(20, CtrlKind::Program, 6), ctrl(30, CtrlKind::Cc(123), 0), ctrl(50, CtrlKind::Cc(0), 2)];
        e.execute("midi.range_copy", &json!({"clip": clip, "start_ticks": 50, "end_ticks": 100})).unwrap();
        let copied: Vec<(CtrlKind, i32)> = e.note_clipboard.ctrls.iter().map(|c| (c.kind, c.value)).collect();
        assert_eq!(copied, [(CtrlKind::Cc(0), 1), (CtrlKind::Program, 6), (CtrlKind::Cc(0), 2)]);
    }

    #[test]
    fn a_pasted_program_gives_back_the_old_one_in_its_own_bank() {
        let ctrl = |tick, kind, value| CtrlEvent { tick, channel: 0, kind, value };
        let mut seq =
            Sequence { ctrls: vec![ctrl(0, CtrlKind::Cc(0), 1), ctrl(1, CtrlKind::Program, 5), ctrl(2, CtrlKind::Cc(0), 2)], ..Default::default() };
        paste_ctrls(&mut seq, &[ctrl(0, CtrlKind::Program, 6)], 100, 200, 1000);
        let back: Vec<(CtrlKind, i32)> = seq.ctrls.iter().filter(|c| c.tick == 200).map(|c| (c.kind, c.value)).collect();
        assert_eq!(back, [(CtrlKind::Cc(0), 1), (CtrlKind::Program, 5), (CtrlKind::Cc(0), 2)]);
    }

    #[test]
    fn a_press_past_the_clips_end_is_not_restored_inside_it() {
        let pedal = |tick, value| CtrlEvent { tick, channel: 0, kind: CtrlKind::Cc(64), value };
        let mut seq = Sequence { ctrls: vec![pedal(1000, 127)], ..Default::default() };
        paste_ctrls(&mut seq, &[pedal(0, 127)], 900, 1000, 1000);
        assert_eq!(seq.ctrls.iter().rfind(|c| c.tick < 1000).map(|c| c.value), Some(0));
    }

    fn on_channel_0(tick: i64, kind: CtrlKind, value: i32) -> CtrlEvent {
        CtrlEvent { tick, channel: 0, kind, value }
    }

    #[test]
    fn a_copied_range_that_starts_with_a_program_takes_the_bank_waiting_for_it() {
        let (mut e, clip) = clip_with(&[]);
        let (bank, program) = (CtrlKind::Cc(0), CtrlKind::Program);
        let c = on_channel_0;
        seq_mut(&mut e, &json!({"clip": clip}), "test").unwrap().ctrls =
            vec![c(10, bank, 1), c(20, program, 6), c(30, bank, 2), c(50, program, 7), c(50, bank, 3)];
        e.execute("midi.range_copy", &json!({"clip": clip, "start_ticks": 50, "end_ticks": 100})).unwrap();
        assert_eq!(e.note_clipboard.ctrls, [c(0, bank, 2), c(0, program, 7), c(0, bank, 3)]);
    }

    #[test]
    fn a_program_where_the_paste_ends_keeps_its_own_bank() {
        let (mut e, clip) = clip_with(&[]);
        let (bank, program) = (CtrlKind::Cc(0), CtrlKind::Program);
        let c = on_channel_0;
        e.note_clipboard = NoteClipboard { notes: Vec::new(), ctrls: vec![c(0, program, 9)], length: 100 };
        seq_mut(&mut e, &json!({"clip": clip}), "test").unwrap().ctrls = vec![c(10, bank, 2), c(300, program, 4), c(300, bank, 3)];
        e.execute("midi.notes_paste", &json!({"clip": clip, "at_ticks": 200})).unwrap();
        let ctrls = &seq_mut(&mut e, &json!({"clip": clip}), "test").unwrap().ctrls;
        let end: Vec<_> = ctrls.iter().filter(|x| x.tick == 300).map(|x| (x.kind, x.value)).collect();
        assert_eq!(end, [(bank, 2), (program, 4), (bank, 3)]);
    }

    #[test]
    fn a_paste_counts_the_values_it_puts_back_against_the_limit() {
        let (mut e, clip) = clip_with(&[]);
        let (bank, program) = (CtrlKind::Cc(0), CtrlKind::Program);
        let c = on_channel_0;
        e.note_clipboard = NoteClipboard { notes: Vec::new(), ctrls: vec![c(0, program, 9)], length: 100 };
        // Room for the copied program and one value, but a bank, a program and a waiting bank go back.
        let mut full = vec![c(1, bank, 1), c(2, program, 1), c(3, bank, 2)];
        full.resize(MAX_EVENTS - 2, c(4, CtrlKind::Cc(7), 100));
        seq_mut(&mut e, &json!({"clip": clip}), "test").unwrap().ctrls = full;
        assert!(e.execute("midi.notes_paste", &json!({"clip": clip, "at_ticks": 200})).is_err());
        assert_eq!(seq_mut(&mut e, &json!({"clip": clip}), "test").unwrap().ctrls.len(), MAX_EVENTS - 2);
    }
}
