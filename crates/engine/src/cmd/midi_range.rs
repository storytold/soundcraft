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

    // What the range's controllers leave in force still holds after it, so it is kept at the far
    // edge: a pedal released in the range must not stay down. Actions such as All Notes Off are not kept: there they
    // would release the notes that begin at the edge. At the clip's end it would not be
    // played, so it goes on the last tick instead.
    let length = played_before(e, id);
    let hold = if resume >= length && start < length { length - 1 } else { resume };
    seq.ctrls.sort_by_key(|c| c.tick);
    let mut ctrls: Vec<CtrlEvent> = seq.ctrls.iter().filter(|c| c.tick < start).copied().collect();
    // An event of the range past the clip's end (with the track's delay) never played, so what it sets is not kept.
    let inside: Vec<CtrlEvent> =
        seq.ctrls.iter().filter(|c| c.tick >= start && c.tick < end && (hold >= length || c.tick < length) && !is_action(c)).copied().collect();
    ctrls.extend(in_force(&inside).into_iter().map(|c| CtrlEvent { tick: hold, ..c }));
    // The later ones move with the notes, also from past the clip's end: a fade stays under its note.
    ctrls.extend(seq.ctrls.iter().filter(|c| c.tick >= end).map(|c| CtrlEvent { tick: c.tick - back, ..*c }));

    seq.notes = notes;
    seq.ctrls = before_insert(e, id, &seq.ctrls, start, back, length).unwrap_or(ctrls);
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
    store(e, id, seq);
    Ok(json!({"deleted": deleted, "cut": cut}))
}

fn insert_controllers(ctrls: &mut Vec<CtrlEvent>, at: i64, length: i64, end: i64) {
    let later = |t: i64| t.saturating_add(length);
    // What the pedals and pitch bend pushed past the clip's end leave in force is also put on the last tick, so a pedal
    // released near the end is still released. The other controllers go with their notes only.
    ctrls.sort_by_key(|c| c.tick);
    let pushed: Vec<CtrlEvent> = ctrls.iter().filter(|c| c.tick >= at && c.tick < end && later(c.tick) >= end && needs_release(c)).copied().collect();
    for c in ctrls.iter_mut().filter(|c| c.tick >= at) {
        c.tick = later(c.tick);
    }
    ctrls.extend(in_force(&pushed).into_iter().map(|c| CtrlEvent { tick: end - 1, ..c }));
}

/// A last-tick release and a deliberate event can look identical. Only undo the copies if an Undo step made by
/// `midi.range_insert` went from a controller list to the current one, and replaying the insertion on that list
/// accounts for the entire current list. Steps of other commands (a merge-paste, say) never count, and steps that
/// don't fit (a Close Gap of a later insert, an edit in between) are passed over, so nested pairs still match.
///
/// The insertion is replayed against the clip's playable end now. If the track's delay changed since the insert,
/// the replay doesn't match and the ordinary deletion result stands.
fn before_insert(e: &Engine, id: ClipId, current: &[CtrlEvent], at: i64, length: i64, end: i64) -> Option<Vec<CtrlEvent>> {
    if length == 0 || at >= end || !current.iter().any(|c| c.tick == end - 1 && needs_release(c)) {
        return None;
    }
    let label = specs().into_iter().find(|s| s.id == "midi.range_insert")?.label;
    e.undo
        .iter()
        .rev()
        .map_while(|step| match &step.doc.find_clip(id)?.1.content {
            ClipContent::Midi { sequence } => Some((step, sequence)),
            _ => None,
        })
        .filter(|(step, seq)| step.label == label && seq.ctrls.len() < current.len() && seq.ctrls != current)
        .find_map(|(_, seq)| {
            let mut replay = seq.ctrls.clone();
            insert_controllers(&mut replay, at, length, end);
            replay.sort_by_key(|c| c.tick);
            (replay == current).then(|| seq.ctrls.clone())
        })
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
    let past_end = (sounded + cut).saturating_sub(sounding(&notes));
    seq.notes = notes;
    insert_controllers(&mut seq.ctrls, at, length, end);
    for x in seq.sysex.iter_mut().filter(|x| x.tick >= at) {
        x.tick = later(x.tick);
    }
    super::midi::sort_tracked(&mut seq);
    store(e, id, seq);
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

    #[test]
    fn closing_an_unrelated_gap_keeps_a_real_last_tick_pedal() {
        let (mut e, clip) = clip_with(&[]);
        let end = clip_ticks(&e, ClipId(clip));
        seq(&mut e, clip).ctrls = vec![cc(end - 1, 64, 0), cc(end + 20, 64, 0)];
        e.execute("midi.range_delete", &json!({"clip": clip, "start_ticks": 0, "end_ticks": 960, "shift": true})).unwrap();
        assert_eq!(seq(&mut e, clip).ctrls, [cc(end - 961, 64, 0), cc(end - 940, 64, 0)]);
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
}
