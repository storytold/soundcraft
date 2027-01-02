//! Editing a tick range inside a MIDI clip: delete it, or insert room into it.
//!
//! Ticks are the clip's own note ticks, as `midi.notes` lists them. The clip's bounds on the
//! timeline do not change.

use super::{CommandSpec, always, bad, clip_id};
use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_midi::{CtrlEvent, CtrlKind, Note, Sequence};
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
        cmd!(
            "midi.range_insert",
            "Insert Note Range",
            [],
            None,
            "{clip, at_ticks, length_ticks} (the clip keeps its length: past_end in the reply counts the notes moved past its end, which don't sound)",
            always,
            range_insert
        ),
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

/// A required tick that is not negative.
fn tick(p: &Value, key: &str, cmd: &str) -> Result<i64> {
    p.get(key).and_then(Value::as_i64).filter(|t| *t >= 0).ok_or_else(|| bad(cmd, format!("`{key}` must be a tick of 0 or more")))
}

fn end_of(n: &Note) -> i64 {
    n.start.saturating_add(n.length)
}

/// What `events` leave in force, in their own order: the last of each controller, plus the bank
/// selects behind a retained program change, since they only take effect with it.
pub(super) fn in_force(events: &[CtrlEvent]) -> Vec<CtrlEvent> {
    let mut kept = Vec::new();
    let mut seen: Vec<(u8, CtrlKind)> = Vec::new();
    // Per channel: still looking for the bank MSB and LSB of the retained program.
    let mut wanted = [[false; 2]; 16];
    for c in events.iter().rev() {
        let channel = usize::from(c.channel & 15);
        let bank = match c.kind {
            CtrlKind::Cc(0) => Some(0),
            CtrlKind::Cc(32) => Some(1),
            _ => None,
        };
        let for_program = bank.is_some_and(|b| wanted.get_mut(channel).and_then(|w| w.get_mut(b)).is_some_and(std::mem::take));
        let last = !seen.contains(&(c.channel, c.kind));
        if last {
            seen.push((c.channel, c.kind));
            if c.kind == CtrlKind::Program
                && let Some(w) = wanted.get_mut(channel)
            {
                *w = [true; 2];
            }
        }
        if last || for_program {
            kept.push(*c);
        }
    }
    kept.reverse();
    kept
}

/// All Sound Off and All Notes Off (and the mode messages after them) are actions, not a value that stays in force:
/// moved onto the tick where the notes after a range begin, they would release those notes at once.
fn is_action(c: &CtrlEvent) -> bool {
    matches!(c.kind, CtrlKind::Cc(120 | 123..=127))
}

/// Pedals and pitch bend: left as they are, they go on sounding after the clip.
fn needs_release(c: &CtrlEvent) -> bool {
    matches!(c.kind, CtrlKind::Cc(64..=69) | CtrlKind::PitchBend)
}

/// The tick a controller of the clip must come before to be played. It asks what playback asks
/// (`crates/mix/src/midi.rs`): with the track's MIDI real-time delay added, does the event's sample come before the
/// clip's last one? The clip's length in ticks is rounded, so it alone can be a tick off.
pub(super) fn played_before(e: &Engine, id: ClipId) -> i64 {
    let s = e.session();
    let Some((track, clip)) = s.find_clip(id) else { return 0 };
    let delay = super::track_more::rtp_of(s, track).delay_ticks;
    let base = s.tempo.samples_to_ticks(clip.start, s.sample_rate);
    let played = |t: i64| s.tempo.tick_to_samples(base.saturating_add(t.saturating_add(delay).max(0)), s.sample_rate) < clip.end();
    let mut end = clip_ticks(e, id).saturating_sub(delay);
    while end > 0 && !played(end - 1) {
        end -= 1;
    }
    while played(end) && end < i64::MAX {
        end += 1;
    }
    end
}

/// The clip's length in its own ticks, rounded.
pub(super) fn clip_ticks(e: &Engine, id: ClipId) -> i64 {
    let s = e.session();
    s.find_clip(id).map_or(0, |(_, c)| s.tempo.samples_to_ticks(c.end(), s.sample_rate) - s.tempo.samples_to_ticks(c.start, s.sample_rate))
}

/// The same pedal release or bend can have been placed twice on purpose. Only the most recent
/// change to these matching events can tell us that. An older Insert Space might already have
/// been closed. With no proof (including after reopening), keep the usual one-copy cleanup.
fn placed_separately(e: &Engine, id: ClipId, current: &[CtrlEvent], last: CtrlEvent) -> bool {
    let tail = &current[current.partition_point(|c| c.tick < last.tick)..];
    if !tail.contains(&last) {
        return false;
    }
    let Some((_, host)) = e.session().find_clip(id) else { return false };
    let mut start = host.start;
    let mut shift = 0i64;
    let matching = |c: &&CtrlEvent| c.channel == last.channel && c.kind == last.kind && c.value == last.value;
    for step in e.undo.iter().rev() {
        let did = |command| crate::find_command(command).is_some_and(|spec| spec.label == step.label);
        let Some((_, clip)) = step.doc.find_clip(id) else {
            // Import brings in the file's own events. New MIDI Clip allocates an empty clip first.
            // Other new IDs can be pieces of an existing clip, including its temporary copies.
            return did("file.import_midi") || (step.doc.next_id == id.0 && did("midi.new_clip"));
        };
        let ClipContent::Midi { sequence } = &clip.content else { return false };
        // Merge MIDI can extend the clip to the left. Compare the old controllers in the
        // current clip's ticks so that even a notes-only paste cannot claim a moved release.
        if clip.start != start && did("edit.paste_merge_midi") {
            let tick = |at| step.doc.tempo.samples_to_ticks(at, step.doc.sample_rate);
            shift = shift.saturating_add(tick(clip.start).saturating_sub(tick(start)));
        }
        start = clip.start;
        let before = &sequence.ctrls;
        // Unrelated edits normally leave the entire end intact. Avoid walking all the earlier
        // controllers for each channel and each Undo step. Older lists need not be sorted.
        if before.len() == current.len() {
            let end = &before[before.len() - tail.len()..];
            let moved = |c: &CtrlEvent| CtrlEvent { tick: c.tick.saturating_add(shift), ..*c };
            let same = if shift == 0 { end == tail } else { end.iter().map(moved).eq(tail.iter().copied()) };
            if same {
                continue;
            }
        }
        let mut old = before.iter().filter(matching).map(|c| c.tick.saturating_add(shift)).filter(|&tick| tick >= last.tick);
        if old.clone().eq(tail.iter().filter(matching).map(|c| c.tick)) {
            continue;
        }
        // A paste only proves the pair is new if one side was missing. It could just have
        // added another event alongside a copy still needed by a different, open insert.
        return (did("edit.paste_merge_midi") || did("edit.paste") || did("midi.notes_paste"))
            && (!old.clone().any(|tick| tick == last.tick) || !old.any(|tick| tick > last.tick));
    }
    false
}

fn range_delete(e: &mut Engine, p: &Value) -> Result<Value> {
    delete(e, p, false)
}

/// `midi.range_delete`. With `keep_sysex`, packets in the range stay: a cut does not carry them.
pub(super) fn delete(e: &mut Engine, p: &Value, keep_sysex: bool) -> Result<Value> {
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
    // Each note cut short where it starts, with what is left of it there.
    let (mut was, mut now) = (Vec::new(), Vec::new());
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
                was.push(*n);
                now.push(Note { length: start - n.start, ..*n });
            }
            if after {
                notes.push(Note { start: resume, length: note_end - end, ..*n });
            }
            if before || after { cut += 1 } else { deleted += 1 }
        }
    }

    // What the range's controllers leave in force still holds after it, so it is kept at the far
    // edge: a pedal released in the range must not stay down. Actions such as All Notes Off are not kept: there they
    // would release the notes that begin at the edge. At the clip's end it would not be
    // played, so it goes on the last tick instead.
    let length = played_before(e, id);
    let hold = if resume >= length && start < length { length - 1 } else { resume };
    seq.ctrls.sort_by_key(|c| c.tick);
    // For a pedal or bend it pushes past the clip's end, `range_insert` puts a copy on the last tick. When the pushed one
    // comes back into the clip, the copy goes.
    let returning: Vec<CtrlEvent> =
        seq.ctrls.iter().filter(|c| c.tick >= end.max(length) && c.tick - back < length && needs_release(c)).copied().collect();
    let mut copies = in_force(&returning);
    // Check against the same unmodified controller list on every channel.
    copies.retain(|r| !placed_separately(e, id, &seq.ctrls, CtrlEvent { tick: length - 1, ..*r }));
    for r in copies {
        // One only, the last: an event of the clip's own can be on that tick with the same value, and the copy is after it.
        if let Some(copy) = seq.ctrls.iter().rposition(|c| *c == CtrlEvent { tick: length - 1, ..r }) {
            seq.ctrls.remove(copy);
        }
    }
    let mut ctrls: Vec<CtrlEvent> = seq.ctrls.iter().filter(|c| c.tick < start).copied().collect();
    // An event of the range past the clip's end (with the track's delay) never played, so what it sets is not kept.
    let inside: Vec<CtrlEvent> =
        seq.ctrls.iter().filter(|c| c.tick >= start && c.tick < end && (hold >= length || c.tick < length) && !is_action(c)).copied().collect();
    ctrls.extend(in_force(&inside).into_iter().map(|c| CtrlEvent { tick: hold, ..c }));
    // The later ones move with the notes, also from past the clip's end: a fade stays under its note.
    ctrls.extend(seq.ctrls.iter().filter(|c| c.tick >= end).map(|c| CtrlEvent { tick: c.tick - back, ..*c }));

    seq.notes = notes;
    seq.ctrls = ctrls;
    seq.sysex.retain_mut(|x| {
        if x.tick >= end {
            x.tick -= back;
            true
        } else if x.tick >= start && keep_sysex {
            if shift {
                x.tick = start;
            }
            true
        } else {
            x.tick < start
        }
    });
    super::midi::sort_tracked(&mut seq);
    if store(e, id, seq) {
        crate::clip_effects::follow_swing(e.session_mut(), id, (&was, &now), (&[], &[]));
    }
    Ok(json!({"deleted": deleted, "cut": cut}))
}

fn range_insert(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "midi.range_insert";
    let at = tick(p, "at_ticks", CMD)?;
    let length = tick(p, "length_ticks", CMD)?;
    let id = clip_id(p, CMD)?;
    let mut seq = sequence_of(e, id, CMD)?;
    if length == 0 {
        return Ok(json!({"cut": 0, "past_end": 0}));
    }
    let later = |t: i64| t.saturating_add(length);
    // Playback sends nothing from here on.
    let end = played_before(e, id);
    let sounding = |notes: &[Note]| notes.iter().filter(|n| n.start < end).count();
    let sounded = sounding(&seq.notes);
    let mut cut = 0usize;
    let mut notes = Vec::with_capacity(seq.notes.len());
    // Each note cut in two, with the part that keeps its start.
    let (mut was, mut now) = (Vec::new(), Vec::new());
    for n in &seq.notes {
        if n.start >= at {
            notes.push(Note { start: later(n.start), ..*n });
        } else if end_of(n) > at {
            notes.push(Note { length: at - n.start, ..*n });
            was.push(*n);
            now.push(Note { length: at - n.start, ..*n });
            notes.push(Note { start: later(at), length: end_of(n) - at, ..*n });
            cut += 1;
        } else {
            notes.push(*n);
        }
    }
    let past_end = (sounded + cut).saturating_sub(sounding(&notes));
    seq.notes = notes;
    // What the pedals and pitch bend pushed past the clip's end leave in force is also put on the last tick, so a pedal
    // released near the end is still released. The other controllers go with their notes only.
    seq.ctrls.sort_by_key(|c| c.tick);
    let pushed: Vec<CtrlEvent> =
        seq.ctrls.iter().filter(|c| c.tick >= at && c.tick < end && later(c.tick) >= end && needs_release(c)).copied().collect();
    for c in seq.ctrls.iter_mut().filter(|c| c.tick >= at) {
        c.tick = later(c.tick);
    }
    seq.ctrls.extend(in_force(&pushed).into_iter().map(|c| CtrlEvent { tick: end - 1, ..c }));
    for x in seq.sysex.iter_mut().filter(|x| x.tick >= at) {
        x.tick = later(x.tick);
    }
    super::midi::sort_tracked(&mut seq);
    if store(e, id, seq) {
        crate::clip_effects::follow_swing(e.session_mut(), id, (&was, &now), (&[], &[]));
    }
    Ok(json!({"cut": cut, "past_end": past_end}))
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
    #[test]
    fn retained_programs_keep_their_bank_and_order() {
        let c = |kind, value| CtrlEvent { tick: 0, channel: 0, kind, value };
        let (msb, program) = (CtrlKind::Cc(0), CtrlKind::Program);
        let events = [c(program, 5), c(msb, 1), c(program, 6), c(msb, 2)];
        assert_eq!(in_force(&events), events[1..]);
    }

    #[test]
    fn a_controller_past_the_clips_end_is_not_moved_into_it() {
        let (mut e, clip) = clip_with(&[]);
        let length = clip_ticks(&e, ClipId(clip));
        seq(&mut e, clip).ctrls.push(CtrlEvent { tick: length + 100, channel: 0, kind: CtrlKind::Cc(64), value: 127 });
        e.execute("midi.range_delete", &json!({"clip": clip, "start_ticks": length - 100, "end_ticks": length + 200})).unwrap();
        assert!(seq(&mut e, clip).ctrls.iter().all(|c| c.tick >= length));
    }

    #[test]
    fn a_shifted_delete_does_not_move_a_controller_past_the_clips_end_into_it() {
        let (mut e, clip) = clip_with(&[]);
        let length = clip_ticks(&e, ClipId(clip));
        seq(&mut e, clip).ctrls.push(CtrlEvent { tick: length - 200, channel: 0, kind: CtrlKind::Cc(7), value: 90 });
        seq(&mut e, clip).ctrls.push(CtrlEvent { tick: length + 100, channel: 0, kind: CtrlKind::Cc(7), value: 10 });
        e.execute("midi.range_delete", &json!({"clip": clip, "start_ticks": length - 100, "end_ticks": length + 200, "shift": true})).unwrap();
        // Nothing past the clip's end ever played, so the value in force inside the clip stays 90.
        let played: Vec<_> = seq(&mut e, clip).ctrls.iter().filter(|c| c.tick < length).map(|c| c.value).collect();
        assert_eq!(played, [90]);
    }

    #[test]
    fn a_release_the_tracks_negative_delay_plays_is_kept() {
        let (mut e, clip) = clip_with(&[]);
        let length = clip_ticks(&e, ClipId(clip));
        let track = e.session().find_clip(ClipId(clip)).unwrap().0;
        e.execute("event.midi_rtp", &json!({"tracks": [track.0], "delay": -200})).unwrap();
        seq(&mut e, clip).ctrls.push(CtrlEvent { tick: length - 500, channel: 0, kind: CtrlKind::Cc(64), value: 127 });
        // Past the clip's end, but played 200 ticks earlier: before it.
        seq(&mut e, clip).ctrls.push(CtrlEvent { tick: length + 100, channel: 0, kind: CtrlKind::Cc(64), value: 0 });
        e.execute("midi.range_delete", &json!({"clip": clip, "start_ticks": length - 200, "end_ticks": length + 200, "shift": true})).unwrap();
        let played: Vec<_> = seq(&mut e, clip).ctrls.iter().filter(|c| c.tick - 200 < length).map(|c| c.value).collect();
        assert_eq!(played.last(), Some(&0), "the pedal is still released: {played:?}");
    }

    fn cc(tick: i64, number: u8, value: i32) -> CtrlEvent {
        CtrlEvent { tick, channel: 0, kind: CtrlKind::Cc(number), value }
    }

    #[test]
    fn closing_the_gap_an_insert_made_puts_the_controllers_back_with_the_notes() {
        let (mut e, clip) = clip_with(&[]);
        let length = clip_ticks(&e, ClipId(clip));
        // A note in the last beat, with an expression fade under it.
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": length - 300, "length_ticks": 200})).unwrap();
        let fade = vec![
            cc(length - 300, 11, 90),
            cc(length - 200, 11, 45),
            cc(length - 100, 11, 0),
            cc(length - 80, 64, 0),
            CtrlEvent { kind: CtrlKind::PitchBend, channel: 1, tick: length - 50, value: 300 },
        ];
        seq(&mut e, clip).ctrls = fade.clone();
        let notes = spans(&mut e, clip);
        e.execute("midi.range_insert", &json!({"clip": clip, "at_ticks": 0, "length_ticks": 960})).unwrap();
        e.execute("midi.range_delete", &json!({"clip": clip, "start_ticks": 0, "end_ticks": 960, "shift": true})).unwrap();
        assert_eq!(spans(&mut e, clip), notes, "the note is back where it was");
        assert_eq!(seq(&mut e, clip).ctrls, fade, "the fade, pedal and bend are back too");
    }

    #[test]
    fn closing_nested_inserts_puts_the_controllers_back_each_time() {
        let (mut e, clip) = clip_with(&[]);
        let end = played_before(&e, ClipId(clip));
        let start = vec![cc(0, 64, 127), cc(end - 80, 64, 0)];
        seq(&mut e, clip).ctrls = start.clone();
        e.execute("midi.range_insert", &json!({"clip": clip, "at_ticks": 0, "length_ticks": 960})).unwrap();
        let first = seq(&mut e, clip).ctrls.clone();
        e.execute("midi.range_insert", &json!({"clip": clip, "at_ticks": 0, "length_ticks": 480})).unwrap();
        e.execute("midi.range_delete", &json!({"clip": clip, "start_ticks": 0, "end_ticks": 480, "shift": true})).unwrap();
        assert_eq!(seq(&mut e, clip).ctrls, first, "the second insert is taken back");
        e.execute("midi.range_delete", &json!({"clip": clip, "start_ticks": 0, "end_ticks": 960, "shift": true})).unwrap();
        assert_eq!(seq(&mut e, clip).ctrls, start, "and the first");
    }

    #[test]
    fn closing_a_gap_after_another_command_added_the_look_alike_keeps_it() {
        let (mut e, clip) = clip_with(&[]);
        let end = played_before(&e, ClipId(clip));
        seq(&mut e, clip).ctrls = vec![cc(0, 64, 127), cc(end - 1, 64, 0)];
        // Not an insert: some other command added the event that an insert at 100 would have copied there.
        let before = e.session_arc();
        seq(&mut e, clip).ctrls = vec![cc(0, 64, 127), cc(end - 1, 64, 0), cc(end + 99, 64, 0)];
        e.push_undo("Paste", before);
        e.execute("midi.range_delete", &json!({"clip": clip, "start_ticks": 100, "end_ticks": 200, "shift": true})).unwrap();
        assert_eq!(seq(&mut e, clip).ctrls, [cc(0, 64, 127), cc(end - 101, 64, 0), cc(end - 1, 64, 0)]);
    }

    // An insert on another clip leaves this clip's controllers in its Undo snapshot. It is no
    // proof of anything about this clip, before or after the paste that added the look-alike.
    #[test]
    fn an_insert_on_another_clip_does_not_hide_a_paste_from_the_close() {
        for other_first in [true, false] {
            let (mut e, clip) = clip_with(&[]);
            let track = e.session().find_clip(ClipId(clip)).unwrap().0;
            e.execute("event.midi_rtp", &json!({"tracks": [track.0], "delay": 200})).unwrap();
            let end = played_before(&e, ClipId(clip));
            seq(&mut e, clip).ctrls = vec![cc(0, 64, 127), cc(end - 1, 64, 0)];
            let other_track = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Other"));
            let other = e.execute("midi.new_clip", &json!({"track": other_track.0})).unwrap()["clip"].as_u64().unwrap();
            e.execute("midi.note_add", &json!({"clip": other, "pitch": 60, "start_ticks": 300, "length_ticks": 50})).unwrap();
            let insert_elsewhere = |e: &mut Engine| {
                e.execute("midi.range_insert", &json!({"clip": other, "at_ticks": 0, "length_ticks": 100})).unwrap();
            };
            if other_first {
                insert_elsewhere(&mut e);
            }
            let before = e.session_arc();
            seq(&mut e, clip).ctrls.push(cc(end + 99, 64, 0));
            e.push_undo("Paste", before);
            if !other_first {
                insert_elsewhere(&mut e);
            }
            e.execute("midi.range_delete", &json!({"clip": clip, "start_ticks": 100, "end_ticks": 200, "shift": true})).unwrap();
            assert_eq!(seq(&mut e, clip).ctrls, [cc(0, 64, 127), cc(end - 101, 64, 0), cc(end - 1, 64, 0)], "other clip first: {other_first}");
        }
    }

    // The events are set directly, so the only step in history is the clip's creation. Only
    // history that shows a paste or an import keeps both releases otherwise: the tests for those
    // commands cover that; this one covers a clip with nothing earlier to explain the events.
    #[test]
    fn closing_an_unrelated_gap_keeps_a_real_last_tick_pedal() {
        let (mut e, clip) = clip_with(&[]);
        let end = clip_ticks(&e, ClipId(clip));
        seq(&mut e, clip).ctrls = vec![cc(end - 1, 64, 0), cc(end + 20, 64, 0)];
        e.execute("midi.range_delete", &json!({"clip": clip, "start_ticks": 0, "end_ticks": 960, "shift": true})).unwrap();
        assert_eq!(seq(&mut e, clip).ctrls, [cc(end - 961, 64, 0), cc(end - 940, 64, 0)]);
    }

    #[test]
    fn closing_the_gap_an_insert_made_takes_its_copy_of_a_pedal_or_bend_away() {
        for kind in [CtrlKind::Cc(64), CtrlKind::PitchBend] {
            // A gap at the clip's start, and one that reaches to its last tick.
            for from_end in [None, Some(200)] {
                let (mut e, clip) = clip_with(&[]);
                let length = clip_ticks(&e, ClipId(clip));
                let at = from_end.map_or(0, |t| length - t);
                // The first gap puts the first two events on the last tick, before the copy of the last one.
                let before: Vec<_> = [(length - 961, 0), (length - 961, 100), (length - 150, 100), (length - 50, 0)]
                    .map(|(tick, value)| CtrlEvent { tick, channel: 0, kind, value })
                    .to_vec();
                seq(&mut e, clip).ctrls = before.clone();
                e.execute("midi.range_insert", &json!({"clip": clip, "at_ticks": at, "length_ticks": 960})).unwrap();
                assert_eq!(seq(&mut e, clip).ctrls.len(), 5, "the insert makes a copy");
                e.execute("midi.range_delete", &json!({"clip": clip, "start_ticks": at, "end_ticks": at + 960, "shift": true})).unwrap();
                assert_eq!(seq(&mut e, clip).ctrls, before, "{kind:?}, gap at {at}");
            }
        }
    }

    #[test]
    fn closing_a_gap_keeps_a_last_tick_that_is_no_copy() {
        let (mut e, clip) = clip_with(&[]);
        let length = clip_ticks(&e, ClipId(clip));
        // Another value than the event that comes back.
        seq(&mut e, clip).ctrls = vec![cc(length - 1, 64, 0), cc(length + 50, 64, 127)];
        e.execute("midi.range_delete", &json!({"clip": clip, "start_ticks": 0, "end_ticks": 100, "shift": true})).unwrap();
        assert_eq!(seq(&mut e, clip).ctrls, [cc(length - 101, 64, 0), cc(length - 50, 64, 127)]);
        // The same value, but the pushed event is deleted with the range and does not come back.
        seq(&mut e, clip).ctrls = vec![cc(length - 1, 64, 0), cc(length + 50, 64, 0)];
        e.execute("midi.range_delete", &json!({"clip": clip, "start_ticks": length, "end_ticks": length + 100, "shift": true})).unwrap();
        assert_eq!(seq(&mut e, clip).ctrls.first(), Some(&cc(length - 1, 64, 0)));
    }

    /// An All Notes Off in a deleted range is not moved to the tick where the notes after it begin.
    #[test]
    fn a_delete_does_not_move_an_all_notes_off_onto_the_notes_after_the_range() {
        for (shift, cut) in [(false, false), (true, false), (false, true)] {
            let (mut e, clip) = clip_with(&[(200, 100, 60)]);
            seq(&mut e, clip).ctrls = vec![cc(150, 123, 0), cc(160, 64, 127)];
            let p = json!({"clip": clip, "start_ticks": 100, "end_ticks": 200, "shift": shift});
            e.execute(if cut { "midi.range_cut" } else { "midi.range_delete" }, &p).unwrap();
            let left: Vec<_> = seq(&mut e, clip).ctrls.iter().map(|c| c.kind).collect();
            assert_eq!(left, [CtrlKind::Cc(64)], "shift {shift}, cut {cut}");
        }
    }

    #[test]
    fn an_insert_does_not_copy_an_all_notes_off_onto_the_last_tick() {
        let (mut e, clip) = clip_with(&[]);
        let length = clip_ticks(&e, ClipId(clip));
        seq(&mut e, clip).ctrls = vec![cc(length - 50, 123, 0)];
        e.execute("midi.range_insert", &json!({"clip": clip, "at_ticks": length - 100, "length_ticks": 100})).unwrap();
        assert_eq!(seq(&mut e, clip).ctrls.len(), 1);
    }

    #[test]
    fn a_release_pushed_past_the_clips_end_by_an_insert_is_still_played() {
        let (mut e, clip) = clip_with(&[]);
        let length = clip_ticks(&e, ClipId(clip));
        seq(&mut e, clip).ctrls = vec![cc(100, 64, 127), cc(length - 50, 64, 0)];
        e.execute("midi.range_insert", &json!({"clip": clip, "at_ticks": length - 100, "length_ticks": 100})).unwrap();
        let played: Vec<_> = seq(&mut e, clip).ctrls.iter().filter(|c| c.tick < length).map(|c| c.value).collect();
        assert_eq!(played, [127, 0]);
    }

    #[test]
    fn an_insert_reports_the_notes_it_moves_past_the_clips_end() {
        let (mut e, clip) = clip_with(&[]);
        let length = clip_ticks(&e, ClipId(clip));
        // One stays inside, one goes past the end, one crosses the insertion point near the end, one was past it.
        for start in [0, length - 60, length - 110, length + 10] {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": start, "length_ticks": 50})).unwrap();
        }
        let r = e.execute("midi.range_insert", &json!({"clip": clip, "at_ticks": length - 100, "length_ticks": 100})).unwrap();
        assert_eq!((r["cut"].as_u64(), r["past_end"].as_u64()), (Some(1), Some(2)));
    }

    #[test]
    fn an_insert_counts_the_notes_the_tracks_delay_moves_past_the_clips_end() {
        for (delay, past) in [(0, 0), (150, 1)] {
            let (mut e, clip) = clip_with(&[]);
            let track = e.session().find_clip(ClipId(clip)).unwrap().0;
            let length = clip_ticks(&e, ClipId(clip));
            e.execute("event.midi_rtp", &json!({"tracks": [track.0], "delay": delay})).unwrap();
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": length - 200, "length_ticks": 50})).unwrap();
            let r = e.execute("midi.range_insert", &json!({"clip": clip, "at_ticks": 0, "length_ticks": 100})).unwrap();
            assert_eq!(r["past_end"], past, "with a delay of {delay}");
        }
    }

    #[test]
    fn the_last_played_tick_is_the_one_playback_uses() {
        // The clip ends one sample after a tick, so its length in ticks rounds down to that tick.
        let (mut e, clip) = clip_with(&[]);
        let id = ClipId(clip);
        let sr = e.session().sample_rate;
        let start = e.session().find_clip(id).unwrap().1.start;
        let last = 1000;
        let end = e.session().tempo.tick_to_samples(e.session().tempo.samples_to_ticks(start, sr) + last, sr) + 1;
        e.session_mut().find_clip_mut(id).unwrap().length = end - start;
        assert_eq!(clip_ticks(&e, id), last, "rounded");
        seq(&mut e, clip).ctrls = vec![cc(100, 64, 127), cc(last, 64, 0)];
        e.execute("midi.range_delete", &json!({"clip": clip, "start_ticks": 900, "end_ticks": 1100, "shift": true})).unwrap();
        let left: Vec<_> = seq(&mut e, clip).ctrls.iter().map(|c| (c.tick, c.value)).collect();
        assert_eq!(left, [(100, 127), (900, 0)]);
    }

    // A Merge MIDI paste can recreate the pair left by an insert that was already closed.
    // The track delay puts the later event inside the clip but beyond its last played tick.
    #[test]
    fn closing_a_gap_keeps_a_paste_after_an_earlier_insert_was_closed() {
        for kind in [CtrlKind::Cc(64), CtrlKind::PitchBend] {
            let (mut e, clip) = clip_with(&[]);
            let id = ClipId(clip);
            let (track, host) = e.session().find_clip(id).unwrap();
            let length = host.length;
            e.execute("event.midi_rtp", &json!({"tracks": [track.0], "delay": 200})).unwrap();
            let end = played_before(&e, id);
            let release = |tick| CtrlEvent { tick, channel: 0, kind, value: 0 };
            let initial = vec![cc(0, 64, 127), release(end - 1)];
            seq(&mut e, clip).ctrls = initial.clone();
            let close = json!({"clip": clip, "start_ticks": 100, "end_ticks": 200, "shift": true});
            e.execute("midi.range_insert", &json!({"clip": clip, "at_ticks": 100, "length_ticks": 100})).unwrap();
            let after_insert = seq(&mut e, clip).ctrls.clone();
            e.execute("midi.range_delete", &close).unwrap();
            assert_eq!(seq(&mut e, clip).ctrls, initial, "first close");
            let source = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Source"));
            let create = json!({"track": source.0, "start": 0, "length": length});
            let from = e.execute("midi.new_clip", &create).unwrap()["clip"].as_u64().unwrap();
            seq(&mut e, from).ctrls.push(release(end + 99));
            e.execute("edit.copy", &json!({"tracks": [source.0], "start": 0, "end": length})).unwrap();
            let merged = e.execute("edit.paste_merge_midi", &json!({"tracks": [track.0], "at": 0})).unwrap();
            assert_eq!(merged["merged"], 1);
            assert_eq!(played_before(&e, id), end);
            assert_eq!(seq(&mut e, clip).ctrls, after_insert, "the two histories present the same events");
            e.execute("midi.range_delete", &close).unwrap();
            let expected = [initial[0], release(end - 101), release(end - 1)];
            assert_eq!(seq(&mut e, clip).ctrls, expected, "both real events move back");
            assert!(e.undo());
            assert_eq!(seq(&mut e, clip).ctrls, after_insert);
            assert!(e.redo());
            assert_eq!(seq(&mut e, clip).ctrls, expected);
        }
    }

    #[test]
    fn closing_a_gap_after_reopening_keeps_the_existing_copy_cleanup() {
        let (mut e, clip) = clip_with(&[]);
        let end = played_before(&e, ClipId(clip));
        let start = vec![cc(end - 961, 64, 0), cc(end - 80, 64, 0)];
        seq(&mut e, clip).ctrls = start.clone();
        e.execute("midi.range_insert", &json!({"clip": clip, "at_ticks": 0, "length_ticks": 960})).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("Inserted.scraft");
        e.execute("session.save_as", &json!({"path": path})).unwrap();
        let mut opened = Engine::default();
        opened.execute("session.open", &json!({"path": path})).unwrap();
        assert!(opened.undo.is_empty());
        opened.execute("midi.range_delete", &json!({"clip": clip, "start_ticks": 0, "end_ticks": 960, "shift": true})).unwrap();
        assert_eq!(seq(&mut opened, clip).ctrls, start, "drop just the inserted copy even without history");
    }

    #[test]
    fn the_same_pedal_in_another_channel_can_still_be_an_insert_copy() {
        let (mut e, clip) = clip_with(&[]);
        let end = played_before(&e, ClipId(clip));
        let release = |tick, channel| CtrlEvent { tick, channel, kind: CtrlKind::Cc(64), value: 0 };
        seq(&mut e, clip).ctrls.push(release(end - 1, 1));
        e.execute("midi.range_insert", &json!({"clip": clip, "at_ticks": 100, "length_ticks": 100})).unwrap();
        // The second channel has a temporary copy. Paste a real pair on the first.
        let before = e.session_arc();
        seq(&mut e, clip).ctrls.extend([release(end - 1, 0), release(end + 99, 0)]);
        seq(&mut e, clip).ctrls.sort_by_key(|c| c.tick);
        e.push_undo("Paste", before);
        e.execute("midi.range_cut", &json!({"clip": clip, "start_ticks": 100, "end_ticks": 200, "shift": true})).unwrap();
        assert_eq!(seq(&mut e, clip).ctrls, [release(end - 101, 0), release(end - 1, 1), release(end - 1, 0)]);
    }

    // Write our own controller-only MIDI file so the editor records a real File > Import step.
    fn import_ctrls(e: &mut Engine, at: i64, ctrls: Vec<CtrlEvent>) -> (u64, u64) {
        let sequence = Sequence { ctrls: ctrls.clone(), ..Default::default() };
        let smf = soundcraft_midi::Smf { tracks: vec![soundcraft_midi::SmfTrack { name: "Pedal".into(), sequence }], ..Default::default() };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Pedal.mid");
        std::fs::write(&path, soundcraft_midi::write_smf(&smf).unwrap()).unwrap();
        let r = e.execute("file.import_midi", &json!({"path": path, "at": at, "tempo_map": false})).unwrap();
        let track = soundcraft_model::TrackId(r["tracks"][0].as_u64().unwrap());
        let id = e.session().track(track).unwrap().clips()[0].id;
        assert_eq!(seq(e, id.0).ctrls, ctrls);
        (track.0, id.0)
    }

    #[test]
    fn closing_an_unrelated_gap_keeps_both_imported_releases_after_a_trim() {
        let mut e = Engine::default();
        let end = 3840;
        let original = vec![cc(end - 1, 64, 0), cc(end + 20, 64, 0)];
        let (_, clip) = import_ctrls(&mut e, 0, original.clone());
        let at = e.session().tempo.tick_to_samples(end, e.session().sample_rate);
        e.execute("edit.trim_clip", &json!({"clip": clip, "end": at})).unwrap();
        assert_eq!(played_before(&e, ClipId(clip)), end);
        assert_eq!(seq(&mut e, clip).ctrls, original);
        e.execute("midi.range_delete", &json!({"clip": clip, "start_ticks": 0, "end_ticks": 960, "shift": true})).unwrap();
        assert_eq!(seq(&mut e, clip).ctrls, [cc(end - 961, 64, 0), cc(end - 940, 64, 0)]);
        assert!(e.undo());
        assert_eq!(seq(&mut e, clip).ctrls, original);
        assert!(e.redo());
        assert_eq!(seq(&mut e, clip).ctrls, [cc(end - 961, 64, 0), cc(end - 940, 64, 0)]);
    }

    // An insert and a trimmed import make identical controller lists here. Merge only notes
    // 200 ticks before the clip. It moves both lists by 200 ticks without adding a controller.
    fn merged_earlier_notes(temporary: bool) {
        let mut e = Engine::default();
        let s = e.session();
        let [start, end, overlap] = [200, 3200, 400].map(|t| s.tempo.tick_to_samples(t, s.sample_rate));
        let ctrls = if temporary { vec![cc(2950, 64, 0), cc(2999, 11, 1)] } else { vec![cc(2999, 64, 0), cc(3050, 64, 0), cc(3099, 11, 1)] };
        let (track, clip) = import_ctrls(&mut e, start, ctrls);
        if temporary {
            e.execute("midi.range_insert", &json!({"clip": clip, "at_ticks": 100, "length_ticks": 100})).unwrap();
        } else {
            e.execute("edit.trim_clip", &json!({"clip": clip, "end": end})).unwrap();
        }
        assert_eq!(played_before(&e, ClipId(clip)), 3000);
        assert_eq!(seq(&mut e, clip).ctrls, [cc(2999, 64, 0), cc(3050, 64, 0), cc(3099, 11, 1)]);
        let from = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Notes"));
        let source = e.execute("midi.new_clip", &json!({"track": from.0, "start": 0, "end": overlap})).unwrap()["clip"].as_u64().unwrap();
        e.execute("midi.note_add", &json!({"clip": source, "pitch": 2, "start_ticks": 50, "length_ticks": 5})).unwrap();
        assert!(seq(&mut e, source).ctrls.is_empty());
        e.execute("edit.copy", &json!({"tracks": [from.0], "start": 0, "end": overlap})).unwrap();
        let merged = e.execute("edit.paste_merge_midi", &json!({"tracks": [track], "at": 0})).unwrap();
        assert_eq!(merged["merged"], 1);
        assert_eq!(e.session().find_clip(ClipId(clip)).unwrap().1.start, 0);
        assert_eq!(played_before(&e, ClipId(clip)), 3200);
        let rebased = [cc(3199, 64, 0), cc(3250, 64, 0), cc(3299, 11, 1)];
        assert_eq!(seq(&mut e, clip).ctrls, rebased);
        e.execute("midi.range_delete", &json!({"clip": clip, "start_ticks": 300, "end_ticks": 400, "shift": true})).unwrap();
        let mut expected = vec![cc(3150, 64, 0), cc(3199, 11, 1)];
        if !temporary {
            expected.insert(0, cc(3099, 64, 0));
        }
        assert_eq!(seq(&mut e, clip).ctrls, expected);
        assert_eq!(spans(&mut e, clip), [(50, 5, 2)]);
        assert!(e.undo());
        assert_eq!(seq(&mut e, clip).ctrls, rebased);
        assert!(e.redo());
        assert_eq!(seq(&mut e, clip).ctrls, expected);
    }

    #[test]
    fn merging_earlier_notes_leaves_the_insert_copy_temporary() {
        merged_earlier_notes(true);
    }

    #[test]
    fn merging_earlier_notes_keeps_both_imported_releases() {
        merged_earlier_notes(false);
    }
}
