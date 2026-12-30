//! MIDI Merge: what a record pass played, written into the MIDI already on a track.
//!
//! With MIDI Merge on, recorded MIDI is added to what the track already holds: no MIDI clip is
//! overwritten and the existing clip boundaries stay, while new clips are made only for the gaps
//! between them. MIDI Merge Release mode decides how recorded controllers are written.

use super::{MergeRelease, Range, Samples, Session, TrackId, place_recorded_midi, quantize_notes, sequence_empty};
use soundcraft_midi::ops::QuantizeOptions;
use soundcraft_midi::{CtrlEvent, CtrlKind, Note, Sequence};
use soundcraft_model::{ClipContent, ClipId};
use std::collections::HashMap;

/// A controller of one channel: what MIDI Merge Release mode applies to. `None` for the kinds it
/// does not: program changes and polyphonic aftertouch, which are merged as they are. The
/// continuous controllers are volume, pan, pitch bend, mono aftertouch and controllers 0–127.
fn controller(c: &CtrlEvent) -> Option<(u8, u8, u8)> {
    match c.kind {
        CtrlKind::Cc(n) => Some((c.channel, 0, n)),
        CtrlKind::PitchBend => Some((c.channel, 1, 0)),
        CtrlKind::ChannelPressure => Some((c.channel, 2, 0)),
        CtrlKind::PolyPressure(_) | CtrlKind::Program => None,
    }
}

/// The release mode of a pass and, for Latch, the value each controller was left at by the
/// rounds merged so far: Latch goes on writing it over the later rounds of a loop until the pass
/// stops.
pub(super) struct Latch {
    release: MergeRelease,
    last: HashMap<(u8, u8, u8), CtrlEvent>,
}

impl Latch {
    pub(super) fn new(release: MergeRelease) -> Self {
        Self { release, last: HashMap::new() }
    }

    /// Add values carried from earlier rounds and find the ticks the new values write over.
    fn covered_ticks(&mut self, ctrls: &mut Vec<CtrlEvent>, base: i64, stop: i64) -> HashMap<(u8, u8, u8), (i64, i64)> {
        // Latch: a controller latched in an earlier round goes on with its last value from the start
        // of this one, up to its first new value.
        if self.release == MergeRelease::Latch {
            for (key, last) in &self.last {
                let first = ctrls.iter().filter(|c| controller(c) == Some(*key)).map(|c| c.tick).min();
                if first != Some(base) {
                    ctrls.push(CtrlEvent { tick: base, ..*last });
                }
            }
            ctrls.sort_by_key(|c| c.tick);
        }
        // The span of each controller that the existing events give way to.
        let mut spans: HashMap<(u8, u8, u8), (i64, i64)> = HashMap::new();
        for c in ctrls.iter() {
            if let Some(key) = controller(c) {
                let e = spans.entry(key).or_insert((c.tick, c.tick));
                e.0 = e.0.min(c.tick);
                e.1 = e.1.max(c.tick);
            }
        }
        for (key, span) in &mut spans {
            if self.release == MergeRelease::Latch {
                // To the stop: the end tick itself is outside the pass.
                span.1 = stop.max(span.1.saturating_add(1)).saturating_sub(1);
                if let Some(last) = ctrls.iter().rev().find(|c| controller(c) == Some(*key)) {
                    self.last.insert(*key, *last);
                }
            }
        }
        spans
    }
}

/// A clip on the track that the pass merges into.
struct Host {
    id: ClipId,
    /// Its start and end in ticks of the timeline.
    from: i64,
    to: i64,
    span: Range,
    /// Shorter than a tick (`to` was made a tick past `from`): a note in it would end at its
    /// start on playback.
    short: bool,
}

/// Merge `seq` (in ticks from the start of `range`) into the MIDI clips of `track`'s playlist that
/// the range covers, and fill the parts of the range that no such clip covers with new clips
/// (named `name`) that hold what was played there. `until` ends the round for Latch and Input
/// Quantize. `punched_in` sets the earliest quantized start in the first round of a punch-in.
/// Returns the clips made and the clips merged into.
///
/// - Each note goes into the clip its start is in (the later-starting clip where they overlap: the
///   one on top); each controller into the clip its tick is in. Clip boundaries do not change. A
///   clip shorter than a tick, which would end such a note at its start, takes a note only when no
///   gap does (a controller there stays in it). A
///   note is stored whole even when it runs past the end of its clip (into a clip after it):
///   a note may run past its clip's end, but playback and MIDI
///   export end every note at its clip's end today, so its tail is not heard.
/// - An edit-locked clip is not merged into, as an edit-locked clip cannot be edited. What was
///   played over it goes into a new clip laid over it, as a replacing take
///   does.
/// - A note played over a note of the same key and channel on the track: the earlier of the two
///   ends where the later starts (a key cannot sound twice); two that start together are one
///   note, as long as the longer of them.
/// - Controllers as the release mode says ([`MergeRelease`]).
pub(super) fn merge_take(
    s: &mut Session,
    track: TrackId,
    name: &str,
    range: Range,
    (until, punched_in): (Samples, Option<Samples>),
    (seq, quantize): (&Sequence, Option<&QuantizeOptions>),
    latch: &mut Latch,
) -> (Vec<ClipId>, Vec<ClipId>) {
    let sr = s.sample_rate;
    let tempo = s.tempo.clone();
    let ticks = |at: Samples| tempo.samples_to_ticks(at, sr);
    let base = ticks(range.start);
    // The end of the range as the take was made: at least a tick past its start, so that what a
    // pass shorter than a tick took in at its start is kept.
    let range_to = ticks(range.end).max(base.saturating_add(1));
    let stop = ticks(until.clamp(range.start, range.end));
    // What was played, on the timeline's ticks.

    let mut ctrls: Vec<CtrlEvent> = seq.ctrls.iter().map(|c| CtrlEvent { tick: c.tick.saturating_add(base), ..*c }).collect();
    let spans = latch.covered_ticks(&mut ctrls, base, stop);
    let hosts: Vec<Host> = s
        .track(track)
        .map(|t| {
            t.clips()
                .iter()
                .filter(|c| matches!(c.content, ClipContent::Midi { .. }) && !c.edit_locked && c.start < range.end && c.end() > range.start)
                .map(|c| {
                    // At least a tick long, as the range is: a clip shorter than a tick still
                    // takes what is played at its start.
                    let (from, to) = (ticks(c.start), ticks(c.end()));
                    Host { id: c.id, from, to: to.max(from.saturating_add(1)), span: c.range(), short: to <= from }
                })
                .collect()
        })
        .unwrap_or_default();
    // The parts of the range no clip merged into covers, and their ticks: what is not merged
    // goes into new clips there.
    let gap_ticks: Vec<(Range, i64, i64)> = gaps(range, hosts.iter().map(|h| h.span))
        .into_iter()
        .map(|gap| (gap, ticks(gap.start), if gap.end == range.end { range_to } else { ticks(gap.end) }))
        .collect();
    let in_gap = |tick: i64| gap_ticks.iter().any(|&(_, from, to)| tick >= from && tick < to);
    // Which clip each event goes into: the latest-starting one that holds its tick. Playback ends
    // a note at its clip's end, so a clip shorter than a tick takes a note only when no gap can.
    let host_of = |tick: i64, note: bool| {
        hosts
            .iter()
            .filter(|h| h.from <= tick && tick < h.to && !(note && h.short && in_gap(tick)))
            .max_by_key(|h| (h.from, h.span.start))
            .map(|h| h.id)
    };
    let destination = |tick| match host_of(tick, true) {
        Some(id) => Ok(id),
        None => Err(gap_ticks.iter().position(|&(_, from, to)| tick >= from && tick < to)),
    };
    let mut notes = seq.notes.clone();
    if let Some(opts) = quantize {
        // A note stays in its destination so Restore Performance can put it back in the same clip.
        quantize_notes(s, Range::new(range.start, until), opts, &seq.notes, &mut notes, |played, shown| {
            let shown = shown.saturating_add(base);
            punched_in.is_none_or(|at| tempo.tick_to_samples(shown, sr) >= at) && destination(played.saturating_add(base)) == destination(shown)
        });
    }
    let moved = notes != seq.notes;
    notes.iter_mut().for_each(|n| n.start = n.start.saturating_add(base));
    let mut played: Vec<Note> = if moved || hosts.iter().any(|h| s.midi_originals.contains_key(&h.id.0)) {
        seq.notes.iter().map(|n| Note { start: n.start.saturating_add(base), ..*n }).collect()
    } else {
        Vec::new()
    };
    // Existing performances get the same recording edit at the positions the notes were played.
    let mut performances = HashMap::new();
    let mut merged = Vec::new();
    for h in &hosts {
        let saved = s.midi_originals.get(&h.id.0).cloned();
        let Some(hs) = host_sequence(s, h.id) else { continue };
        if let Some(mut original) = saved.or_else(|| moved.then(|| hs.clone())) {
            give_way(&mut original, h.from, &mut played, &spans);
            performances.insert(h.id, original);
        }
        if give_way(hs, h.from, &mut notes, &spans) {
            note_merged(&mut merged, h.id);
        }
    }
    let host_at = |tick, note| host_of(tick, note).and_then(|id| hosts.iter().find(|h| h.id == id));
    let mut loose = Sequence::default();
    let mut loose_played = Vec::new();
    for (i, n) in notes.into_iter().enumerate() {
        let original = played.get(i).copied().unwrap_or(n);
        if let Some(h) = host_at(n.start, true) {
            if let Some(hs) = host_sequence(s, h.id) {
                hs.notes.push(Note { start: n.start - h.from, ..n });
                if let Some(seq) = performances.get_mut(&h.id) {
                    seq.notes.push(Note { start: original.start - h.from, ..original });
                }
                note_merged(&mut merged, h.id);
            }
        } else {
            loose.notes.push(n);
            if !played.is_empty() {
                loose_played.push(original);
            }
        }
    }
    for c in ctrls {
        if let Some(h) = host_at(c.tick, false) {
            if let Some(hs) = host_sequence(s, h.id) {
                let c = CtrlEvent { tick: c.tick - h.from, ..c };
                hs.ctrls.push(c);
                if let Some(seq) = performances.get_mut(&h.id) {
                    seq.ctrls.push(c);
                }
                note_merged(&mut merged, h.id);
            }
        } else {
            loose.ctrls.push(c);
        }
    }
    for packet in &seq.sysex {
        let mut packet = packet.clone();
        packet.tick = packet.tick.saturating_add(base);
        if let Some(h) = host_at(packet.tick, false) {
            if let Some(hs) = host_sequence(s, h.id) {
                packet.tick -= h.from;
                if let Some(seq) = performances.get_mut(&h.id) {
                    seq.sysex.push(packet.clone());
                }
                hs.sysex.push(packet);
                note_merged(&mut merged, h.id);
            }
        } else {
            loose.sysex.push(packet);
        }
    }
    for &id in &merged {
        if let Some(hs) = host_sequence(s, id) {
            hs.sort();
            if let Some(mut original) = performances.remove(&id) {
                original.sort();
                if original != *hs || s.midi_originals.contains_key(&id.0) {
                    s.midi_originals.insert(id.0, original);
                }
            }
        }
    }
    (place_gaps(s, track, name, &gap_ticks, &loose, &loose_played), merged)
}

/// The recorded events outside the existing MIDI clips go into new clips over the gaps.
fn place_gaps(s: &mut Session, track: TrackId, name: &str, gaps: &[(Range, i64, i64)], loose: &Sequence, played: &[Note]) -> Vec<ClipId> {
    let mut made = Vec::new();
    for &(gap, from, to) in gaps {
        let inside = |t: i64| t >= from && t < to;
        let notes_in =
            |notes: &[Note]| -> Vec<Note> { notes.iter().filter(|n| inside(n.start)).map(|n| Note { start: n.start - from, ..*n }).collect() };
        let mut piece = Sequence { notes: notes_in(&loose.notes), ..Sequence::default() };
        piece.ctrls.extend(loose.ctrls.iter().filter(|c| inside(c.tick)).map(|c| CtrlEvent { tick: c.tick - from, ..*c }));
        piece.sysex.extend(loose.sysex.iter().filter(|p| inside(p.tick)).cloned().map(|mut p| {
            p.tick -= from;
            p
        }));
        if sequence_empty(&piece) {
            continue;
        }
        let notes = notes_in(played);
        let original = (!played.is_empty() && notes != piece.notes).then(|| {
            let mut original = piece.clone();
            original.notes = notes;
            original.sort();
            original
        });
        piece.sort();
        made.push(place_recorded_midi(s, track, name, gap, piece, original));
    }
    made
}

/// Existing notes and continuous controllers give way to the new events in this pass.
fn give_way(hs: &mut Sequence, from: i64, notes: &mut [Note], spans: &HashMap<(u8, u8, u8), (i64, i64)>) -> bool {
    let mut gave_way = false;
    hs.notes.retain_mut(|x| {
        x.start = x.start.saturating_add(from);
        let mut keep = true;
        for n in &mut *notes {
            if n.channel != x.channel || n.pitch != x.pitch || n.start >= x.end() || n.end() <= x.start {
                continue;
            }
            if x.start == n.start {
                // Two that start together are one: the longer stays.
                n.length = n.length.max(x.length);
                keep = false;
                gave_way = true;
            } else if x.start < n.start {
                x.length = n.start - x.start;
                gave_way = true;
            } else {
                n.length = x.start - n.start;
            }
        }
        x.start = x.start.saturating_sub(from);
        keep
    });
    let ctrls_before = hs.ctrls.len();
    hs.ctrls.retain(|c| {
        let at = c.tick.saturating_add(from);
        !controller(c).and_then(|key| spans.get(&key)).is_some_and(|&(a, b)| at >= a && at <= b)
    });
    gave_way || hs.ctrls.len() != ctrls_before
}

fn note_merged(merged: &mut Vec<ClipId>, id: ClipId) {
    if !merged.contains(&id) {
        merged.push(id);
    }
}

/// The sequence of the MIDI clip `id`.
fn host_sequence(s: &mut Session, id: ClipId) -> Option<&mut Sequence> {
    match &mut s.find_clip_mut(id)?.content {
        ClipContent::Midi { sequence } => Some(sequence),
        _ => None,
    }
}

/// The parts of `range` that none of `covered` covers, in order.
fn gaps(range: Range, covered: impl Iterator<Item = Range>) -> Vec<Range> {
    let mut covered: Vec<Range> = covered.filter_map(|c| c.intersect(&range)).collect();
    covered.sort_by_key(|c| c.start);
    let mut out = Vec::new();
    let mut at = range.start;
    for c in covered {
        if c.start > at {
            out.push(Range::new(at, c.start));
        }
        at = at.max(c.end);
    }
    if at < range.end {
        out.push(Range::new(at, range.end));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::gaps;
    use crate::io::Range;

    #[test]
    fn the_gaps_are_what_no_clip_covers() {
        let r = Range::new(0, 100);
        assert_eq!(gaps(r, [Range::new(10, 20), Range::new(15, 30), Range::new(90, 200)].into_iter()), [Range::new(0, 10), Range::new(30, 90)]);
        assert_eq!(gaps(r, std::iter::empty()), [r]);
        assert!(gaps(r, [Range::new(-5, 105)].into_iter()).is_empty());
    }
}
