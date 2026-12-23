//! Copy, cut, paste and duplicate notes inside MIDI clips.
//!
//! The note clipboard is apart from the clip clipboard, so copying notes does not lose copied
//! clips. Only notes are carried: controllers and SysEx stay where they are.

use super::{CommandSpec, always, bad, clip_id};
use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_midi::{MAX_EVENTS, Note, Sequence};
use soundcraft_model::{ClipContent, ClipId};
use std::collections::BTreeSet;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(noundo "midi.notes_copy", "Copy Notes", [], None, "{clip, indices: [n]}", always, copy),
        cmd!("midi.notes_cut", "Cut Notes", [], None, "{clip, indices: [n]}", always, cut),
        cmd!(
            "midi.notes_paste",
            "Paste Notes",
            [],
            None,
            "{clip, at_ticks} (the first copied note lands there; past_end in the reply counts notes after the clip's end, which don't sound)",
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
    e.note_clipboard = notes.into_iter().map(|n| Note { start: n.start.saturating_sub(start), ..n }).collect();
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
    let notes = moved(&e.note_clipboard, at, CMD)?;
    if notes.is_empty() {
        return Err(bad(CMD, "no notes have been copied"));
    }
    let indices = add(seq_mut(e, p, CMD)?, &notes, CMD)?;
    Ok(json!({"pasted": notes.len(), "indices": indices, "past_end": past_end(e, clip_id(p, CMD)?, &notes)}))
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
    fn a_failed_cut_names_itself_and_the_missing_clip() {
        let (mut e, _) = clip_with(&[]);
        let error = e.execute("midi.notes_cut", &json!({"clip": 999_999, "indices": [0]})).unwrap_err().to_string();
        assert!(error.contains("midi.notes_cut") && error.contains("no such clip"), "{error}");
    }
}
