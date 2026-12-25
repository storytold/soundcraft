use super::clips::Key;
use super::live_midi::LiveNotes;
use super::strip::{PluginSlot, Strip};
use super::{Clip, ClipContent, CtrlKind, Range, SampleSource, Samples, Session, SourceAudio, Track};
use soundcraft_midi::Note;
use soundcraft_model::ClipId;
use std::cell::Cell;
use std::sync::Arc;

/// The track's MIDI Track Offset (`midi.offset.<id>` in the edit values), in samples. Looked up
/// without formatting the key, since this runs on the audio thread every block.
pub fn midi_offset(s: &Session, t: &Track) -> i64 {
    const PREFIX: &str = "midi.offset.";
    s.edit
        .values
        .range::<str, _>((std::ops::Bound::Included(PREFIX), std::ops::Bound::Unbounded))
        .take_while(|(k, _)| k.starts_with(PREFIX))
        .find(|(k, _)| k.get(PREFIX.len()..).and_then(|id| id.parse::<u64>().ok()) == Some(t.id.0))
        .map(|(_, v)| *v)
        .filter(|v| v.is_finite())
        .map_or(0, |v| v as i64)
}

/// The track's MIDI Real-Time Properties delay (`rtp.<id>.delay` in the edit values), in ticks.
pub fn rtp_delay(s: &Session, track: super::TrackId) -> i64 {
    if s.edit.values.is_empty() {
        return 0;
    }
    Key::new(format_args!("rtp.{}.delay", track.0)).map_or(0.0, |k| s.edit.value(k.as_str(), 0.0)).clamp(-1e7, 1e7) as i64
}

/// Where an event at `tick` of a MIDI clip plays after the track's `delay` ([`rtp_delay`]), in
/// ticks from the clip's start: never before the clip's own start.
pub fn delayed_tick(tick: i64, delay: i64) -> i64 {
    tick.saturating_add(delay).max(0)
}

/// The most notes a track's clips can hold at once: one per pitch.
const PITCHES: usize = 128;

/// When a note the clips hold ends.
#[derive(Clone, Copy)]
struct NoteEnd {
    clip: ClipId,
    /// Where the note began and where it ends, in ticks from the session start.
    start: i64,
    tick: i64,
    /// The note is longer than its clip, so it goes on over whatever follows the clip.
    past_clip: bool,
}

/// A note of a clip that starts (with a velocity) or ends in the block.
#[derive(Clone, Copy)]
struct NoteEvent {
    at: usize,
    /// Where the event is, in ticks from the session start.
    tick: i64,
    pitch: u8,
    on: Option<(u8, NoteEnd)>,
    /// The order it was found in, for events at one tick.
    seq: usize,
}

/// Where an event comes in the order they are played in: at one tick, ends come before starts.
type EventOrder = (i64, bool, usize);

impl NoteEvent {
    fn order(&self) -> EventOrder {
        (self.tick, self.on.is_some(), self.seq)
    }
}

/// A piece of the block: from `from` up to `to`.
#[derive(Clone, Copy)]
struct Piece {
    from: Samples,
    to: Samples,
    /// The whole block. Clips are chosen by it.
    block: Range,
    /// Strike the notes already sounding at its start.
    chase: bool,
    round: Round,
    /// The notes to look at, the first and the one after the last, counted through all the clips that play.
    notes: (usize, usize),
}

/// Which of the rounds a piece is played in, and with that which controllers go with it.
#[derive(Clone, Copy, PartialEq)]
enum Round {
    /// All at once: every controller.
    Only,
    /// The first of a crowded sample: the controllers, but for a pedal down that has to wait for a note-off
    /// in any of the rounds.
    First,
    Between,
    /// The last of a crowded sample: the pedals that waited.
    Last,
}

/// What [`collect_events`] found.
enum Collected {
    All,
    /// More than fit: play a shorter piece.
    TooMany,
    /// More than fit on a single sample. These come first, up to the last one here.
    UpTo(EventOrder),
}

/// A note that starts, or one that ends on the very sample it started on, waiting for the controllers.
#[derive(Clone, Copy)]
struct Strike {
    at: usize,
    pitch: u8,
    what: Struck,
}

#[derive(Clone, Copy)]
enum Struck {
    On {
        velocity: u8,
    },
    /// Where the note began and ended, in ticks from the session start.
    Off {
        start: i64,
        tick: i64,
    },
}

/// How many note events are put in order at once. A block with more is played in shorter pieces, one
/// after the other, so that everything still happens in order.
const EVENTS: usize = 512;
/// The most strikes a piece can leave for after its controllers: a note that starts can end one first,
/// and up to a note per pitch was chased before the piece or rings out in it.
const STRIKES: usize = 2 * (EVENTS + PITCHES);

/// The notes a track's clips hold on its instrument, by pitch (instruments end notes by pitch), and
/// when each one ends. A note can end long after its clip, when the clip itself is no longer looked
/// at. Never allocates after it is made.
pub(crate) struct ClipNotes {
    pitches: Vec<u8>,
    /// On the heap: a strip is moved in every block, and this is 4 KB.
    ends: Box<[Option<NoteEnd>; PITCHES]>,
    /// The note events of the piece being played, empty between blocks.
    events: Vec<NoteEvent>,
    /// What the piece still has to send once its controllers are out, empty between blocks.
    strikes: Vec<Strike>,
}

impl ClipNotes {
    pub(crate) fn new() -> Self {
        Self {
            pitches: Vec::with_capacity(PITCHES),
            ends: Box::new([None; PITCHES]),
            events: Vec::with_capacity(EVENTS),
            strikes: Vec::with_capacity(STRIKES),
        }
    }

    pub(crate) fn pitches(&self) -> &[u8] {
        &self.pitches
    }

    /// The [`super::strip::place`] of each list it keeps.
    #[cfg(test)]
    pub(crate) fn places(&self) -> [(usize, usize); 3] {
        use super::strip::place;
        [place(&self.pitches), place(&self.events), place(&self.strikes)]
    }

    pub(crate) fn clear(&mut self) {
        self.pitches.clear();
        self.ends.fill(None);
    }

    fn end(&self, pitch: u8) -> Option<NoteEnd> {
        self.ends.get(usize::from(pitch)).copied().flatten()
    }

    fn hold(&mut self, pitch: u8, end: NoteEnd) {
        if let Some(e) = self.ends.get_mut(usize::from(pitch)) {
            if e.is_none() {
                self.pitches.push(pitch);
            }
            *e = Some(end);
        }
    }

    /// Send `strike` with [`Self::strike_all`], after the controllers.
    fn strike(&mut self, strike: Strike) {
        debug_assert!(self.strikes.len() < STRIKES);
        self.strikes.push(strike);
    }

    fn strike_all(&self, inst: &mut PluginSlot) {
        for Strike { at, pitch, what } in self.strikes.iter().copied() {
            match what {
                Struck::On { velocity } => inst.plugin.note_on(at, pitch, velocity),
                Struck::Off { .. } => inst.plugin.note_off(at, pitch),
            }
        }
    }

    fn release(&mut self, pitch: u8) {
        if let Some(e) = self.ends.get_mut(usize::from(pitch))
            && e.take().is_some()
        {
            self.pitches.retain(|p| *p != pitch);
        }
    }
}

/// MIDI Real-Time Properties (non-destructive velocity, transpose, duration and delay).
#[derive(Clone, Copy)]
struct RealTime {
    velocity: i64,
    transpose: i64,
    duration: f64,
    delay: i64,
}

impl RealTime {
    fn of(s: &Session, t: &Track) -> Self {
        if s.edit.values.is_empty() {
            return Self { velocity: 0, transpose: 0, duration: 1.0, delay: 0 };
        }
        let rtp = |name: &str, d: f64| Key::new(format_args!("rtp.{}.{name}", t.id.0)).map_or(d, |k| s.edit.value(k.as_str(), d));
        Self {
            velocity: rtp("velocity", 0.0).clamp(-127.0, 127.0) as i64,
            transpose: rtp("transpose", 0.0).clamp(-127.0, 127.0) as i64,
            duration: rtp("duration", 100.0).clamp(1.0, 1000.0) / 100.0,
            delay: rtp_delay(s, t.id),
        }
    }

    /// Whether `n` can still sound `tick` ticks after its clip starts: quick, and never wrongly no.
    fn may_reach(&self, n: &Note, tick: i64) -> bool {
        let length = if self.duration > 1.0 { n.length.saturating_mul(10) } else { n.length };
        n.start.saturating_add(self.delay.max(0)).max(0).saturating_add(length.max(1)) >= tick
    }

    /// `n` as it plays.
    fn play(&self, n: &Note) -> Note {
        let mut n = *n;
        n.velocity = (i64::from(n.velocity) + self.velocity).clamp(1, 127) as u8;
        n.pitch = (i64::from(n.pitch) + self.transpose).clamp(0, 127) as u8;
        n.length = ((n.length as f64 * self.duration) as i64).max(1);
        n.start = delayed_tick(n.start, self.delay);
        n
    }
}

/// Whether the tick `start` plays before the sample `edge`, which is at about `edge_tick`. Only a tick
/// right at the edge is converted, so that going over a long sequence costs a comparison per note.
fn starts_before(s: &Session, start: i64, edge_tick: i64, edge: Samples) -> bool {
    let apart = start.saturating_sub(edge_tick);
    apart < -1 || (apart <= 1 && s.tempo.tick_to_samples(start, s.sample_rate) < edge)
}

/// Where the last note of the track's clips ends, which can be after the last clip. 0 without notes.
/// A note counts as ending no later than `most_ring` samples after its own clip.
pub fn notes_end(s: &Session, t: &Track, most_ring: Samples) -> Samples {
    let sr = s.sample_rate;
    let props = RealTime::of(s, t);
    // Pitch, start and end of each note, and whether it outlasts its clip.
    let mut notes: Vec<(u8, i64, i64, bool)> = Vec::new();
    // Pitch and tick of the note-off of each note that doesn't.
    let mut offs: Vec<(u8, i64)> = Vec::new();
    for clip in t.clips().iter().filter(|c| !c.muted) {
        let ClipContent::Midi { sequence } = &clip.content else { continue };
        let base = s.tempo.samples_to_ticks(clip.start, sr);
        let clip_end = s.tempo.samples_to_ticks(clip.end(), sr);
        let latest = s.tempo.samples_to_ticks(clip.end().saturating_add(most_ring), sr);
        for n in sequence.notes.iter().map(|n| props.play(n)) {
            let start = base.saturating_add(n.start);
            if starts_before(s, start, clip_end, clip.end()) {
                let end = start.saturating_add(n.length);
                let past_clip = !starts_before(s, end, clip_end, clip.end().saturating_add(1));
                if !past_clip {
                    offs.push((n.pitch, end));
                }
                notes.push((n.pitch, start, end.min(latest), past_clip));
            }
        }
    }
    notes.sort_by_key(|n| (n.0, n.1));
    offs.sort_unstable();
    let mut last = 0;
    for (i, &(pitch, start, end, past_clip)) in notes.iter().enumerate() {
        // The next note of its pitch ends a note that outlasts its clip, and lasts longer itself.
        let replaced = past_clip && notes.get(i + 1).is_some_and(|next| next.0 == pitch && next.1 < end);
        // So does the note-off of any other note of its pitch, which counts itself.
        let next_off = offs.get(offs.partition_point(|&off| off <= (pitch, start)));
        let released = past_clip && next_off.is_some_and(|off| off.0 == pitch && off.1 < end);
        if !replaced && !released {
            last = last.max(end);
        }
    }
    if last > 0 { s.tempo.tick_to_samples(last, sr).saturating_add(midi_offset(s, t)).max(0) } else { 0 }
}

/// Shorten `n`, a note of a clip on `t`, so that it plays no further than `tick` (both in ticks from
/// the clip's start), whatever the track's Real-Time Properties make of its length and place. A note is never deleted for
/// this, and can't be stored shorter than one tick: at 1000% duration one that starts right before `tick`
/// still plays up to 9 ticks past it.
pub fn end_note_at(s: &Session, t: &Track, n: &mut Note, tick: i64) {
    let props = RealTime::of(s, t);
    let played = props.play(n);
    if played.start < tick && played.start.saturating_add(played.length) > tick {
        n.length = (((tick - played.start) as f64 / props.duration) as i64).clamp(1, n.length.max(1));
    }
}

/// End `pitch` at `at` in the block, where the note's length or another note ends it at `tick`, unless a
/// live key holds it (its own release ends it then).
fn release_note(inst: &mut PluginSlot, notes: &mut ClipNotes, live: &mut LiveNotes, pitch: u8, at: usize, tick: i64) {
    if live.holds(pitch) {
        live.clip_off_held_back(pitch, at);
    } else if notes.strikes.iter().any(|n| n.pitch == pitch && n.at == at) {
        // Struck on this very sample: its note-off can't come first, or it would stay held.
        let start = notes.end(pitch).map_or(tick, |e| e.start);
        notes.strike(Strike { at, pitch, what: Struck::Off { start, tick } });
    } else {
        inst.plugin.note_off(at, pitch);
    }
    notes.release(pitch);
}

/// The last note of each pitch that starts before `pos` in the clips, over by then or not: its velocity,
/// its end, and where its clip ends. By where it starts: a clip that starts first can hold the
/// later note. Only the `wanted` pitches, and nothing from clips that are over by `since`.
fn last_started(
    s: &Session,
    t: &Track,
    pos: Samples,
    since: Samples,
    props: RealTime,
    wanted: impl Fn(u8) -> bool,
) -> [Option<(u8, NoteEnd, Samples)>; PITCHES] {
    let sr = s.sample_rate;
    let pos_tick = s.tempo.samples_to_ticks(pos, sr);
    let mut latest: [Option<(u8, NoteEnd, Samples)>; PITCHES] = [None; PITCHES];
    for clip in t.clips().iter().filter(|c| !c.muted && c.start < pos && c.end() > since) {
        let ClipContent::Midi { sequence } = &clip.content else { continue };
        let base = s.tempo.samples_to_ticks(clip.start, sr);
        let clip_end = s.tempo.samples_to_ticks(clip.end(), sr);
        for n in &sequence.notes {
            let n = props.play(n);
            let start = base.saturating_add(n.start);
            let Some(slot) = latest.get_mut(usize::from(n.pitch)).filter(|l| l.is_none_or(|(_, e, _)| e.start <= start)) else { continue };
            if !wanted(n.pitch) || !starts_before(s, start, pos_tick, pos) || !starts_before(s, start, clip_end, clip.end()) {
                continue;
            }
            let tick = start.saturating_add(n.length);
            let past_clip = tick > clip_end || s.tempo.tick_to_samples(tick, sr) > clip.end();
            *slot = Some((n.velocity, NoteEnd { clip: clip.id, start, tick, past_clip }, clip.end()));
        }
    }
    latest
}

/// The notes that still sound at `pos` although their clip ended there or before, by pitch, with their
/// velocity. Not one that a later note of the same pitch, starting before `until`, took over from.
fn ringing_past_clips(s: &Session, t: &Track, pos: Samples, until: Samples, props: RealTime) -> [Option<(u8, NoteEnd)>; PITCHES] {
    let sr = s.sample_rate;
    let mut ringing = [None; PITCHES];
    // Most songs have none, and a note that is over is quickly passed: so first which pitches may
    // ring, and since when, and then only those, from the clips since then.
    let pos_tick = s.tempo.samples_to_ticks(pos, sr);
    let mut pitches = [false; PITCHES];
    let mut since: Option<i64> = None;
    for clip in t.clips().iter().filter(|c| !c.muted && c.end() <= pos) {
        let ClipContent::Midi { sequence } = &clip.content else { continue };
        let left = pos_tick.saturating_sub(s.tempo.samples_to_ticks(clip.start, sr)).saturating_sub(1);
        for n in sequence.notes.iter().filter(|n| props.may_reach(n, left)) {
            let n = props.play(n);
            if let Some(p) = pitches.get_mut(usize::from(n.pitch)) {
                *p = true;
            }
            since = Some(since.map_or(clip.start, |x| x.min(clip.start)));
        }
    }
    let Some(since) = since else { return ringing };
    let latest = last_started(s, t, until, since, props, |p| pitches.get(usize::from(p)).is_some_and(|x| *x));
    for (r, note) in ringing.iter_mut().zip(latest) {
        *r = note
            .filter(|(_, e, clip_end)| *clip_end <= pos && s.tempo.tick_to_samples(e.start, sr) < pos && s.tempo.tick_to_samples(e.tick, sr) > pos)
            .map(|(velocity, e, _)| (velocity, NoteEnd { past_clip: true, ..e }));
    }
    end_released(s, t, pos, props, &mut ringing);
    ringing
}

/// Take out of `ringing` the notes that another note of their pitch, one that ends within its clip, has ended before
/// `pos`: instruments end notes by pitch, so its note-off did.
fn end_released(s: &Session, t: &Track, pos: Samples, props: RealTime, ringing: &mut [Option<(u8, NoteEnd)>; PITCHES]) {
    let sr = s.sample_rate;
    let Some(first) = ringing.iter().flatten().map(|(_, e)| e.start).min() else { return };
    let since = s.tempo.tick_to_samples(first, sr);
    let pos_tick = s.tempo.samples_to_ticks(pos, sr);
    for clip in t.clips().iter().filter(|c| !c.muted && c.start < pos && c.end() >= since) {
        let ClipContent::Midi { sequence } = &clip.content else { continue };
        let base = s.tempo.samples_to_ticks(clip.start, sr);
        let clip_end = s.tempo.samples_to_ticks(clip.end(), sr);
        for n in sequence.notes.iter().map(|n| props.play(n)) {
            let Some(slot) = ringing.get_mut(usize::from(n.pitch)) else { continue };
            let start = base.saturating_add(n.start);
            let end = start.saturating_add(n.length);
            if slot.is_some_and(|(_, e)| e.start < end)
                && starts_before(s, start, clip_end, clip.end())
                && starts_before(s, end, clip_end, clip.end().saturating_add(1))
                && starts_before(s, end, pos_tick, pos.saturating_add(1))
            {
                *slot = None;
            }
        }
    }
}

/// The notes that still sound at `pos` after their clip has ended: each one's clip, and its place in the
/// clip's sequence. A note of the same pitch that starts right at `pos` takes over from one.
pub fn notes_ringing_at(s: &Session, t: &Track, pos: Samples) -> Vec<(ClipId, usize)> {
    notes_ringing(s, t, pos, pos.saturating_add(1))
}

/// As [`notes_ringing_at`], for an edit at `pos`: also the notes that one starting right there takes over
/// from, which the edit may take away.
pub fn notes_ringing_up_to(s: &Session, t: &Track, pos: Samples) -> Vec<(ClipId, usize)> {
    notes_ringing(s, t, pos, pos)
}

fn notes_ringing(s: &Session, t: &Track, pos: Samples, until: Samples) -> Vec<(ClipId, usize)> {
    let props = RealTime::of(s, t);
    let find = |(pitch, r): (u8, Option<(u8, NoteEnd)>)| {
        let (_, end) = r?;
        let clip = t.clips().iter().find(|c| c.id == end.clip)?;
        let ClipContent::Midi { sequence } = &clip.content else { return None };
        let base = s.tempo.samples_to_ticks(clip.start, s.sample_rate);
        let same = |n: &Note| {
            let n = props.play(n);
            n.pitch == pitch && base.saturating_add(n.start) == end.start
        };
        let at = sequence.notes.iter().rposition(same)?;
        Some((clip.id, at))
    };
    (0u8..).zip(ringing_past_clips(s, t, pos, until, props)).filter_map(find).collect()
}

/// Strike the notes that still sound at `pos` although their clip ended there or before.
fn chase_past_clips(s: &Session, t: &Track, pos: Samples, props: RealTime, notes: &mut ClipNotes) {
    for (pitch, note) in (0u8..).zip(ringing_past_clips(s, t, pos, pos.saturating_add(1), props)) {
        if let Some((velocity, end)) = note {
            notes.strike(Strike { at: 0, pitch, what: Struck::On { velocity } });
            notes.hold(pitch, end);
        }
    }
}

/// Bring the held notes in line with the clips, which may have been edited since the notes began. A
/// note that is now longer or shorter gets its new end, also when it is in another clip now (a
/// consolidate) or was moved a little. One that was deleted or muted, or that is over by now, ends here.
fn follow_edits(s: &Session, t: &Track, pos: Samples, props: RealTime, inst: &mut PluginSlot, notes: &mut ClipNotes, live: &mut LiveNotes) {
    if notes.pitches().is_empty() {
        return;
    }
    let sr = s.sample_rate;
    let mut found: [Option<NoteEnd>; PITCHES] = [None; PITCHES];
    for clip in t.clips().iter().filter(|c| !c.muted && notes.pitches().iter().any(|p| notes.end(*p).is_some_and(|e| e.clip == c.id))) {
        let ClipContent::Midi { sequence } = &clip.content else { continue };
        let base = s.tempo.samples_to_ticks(clip.start, sr);
        let clip_end = s.tempo.samples_to_ticks(clip.end(), sr);
        for n in &sequence.notes {
            let n = props.play(n);
            let start = base.saturating_add(n.start);
            if !notes.end(n.pitch).is_some_and(|e| e.clip == clip.id && e.start == start) || !starts_before(s, start, clip_end, clip.end()) {
                continue;
            }
            let tick = start.saturating_add(n.length);
            if let Some(slot) = found.get_mut(usize::from(n.pitch)) {
                *slot = Some(NoteEnd { clip: clip.id, start, tick, past_clip: s.tempo.tick_to_samples(tick, sr) > clip.end() });
            }
        }
    }
    let lost = |found: &[Option<NoteEnd>; PITCHES], p: u8| found.get(usize::from(p)).is_some_and(Option::is_none);
    // Only after an edit: a held note that is no longer where it was.
    if notes.pitches().iter().any(|p| lost(&found, *p)) {
        let latest = last_started(s, t, pos, Samples::MIN, props, |p| notes.end(p).is_some() && lost(&found, p));
        for ((pitch, slot), note) in (0u8..).zip(&mut found).zip(latest) {
            // The same note is in the same clip, which may have moved, or in a new one at the same place, but for
            // the rounding of that clip's start. Another clip's note is not the one that sounds, also if it would
            // have rung on without it.
            let same = |e: &NoteEnd| notes.end(pitch).is_some_and(|held| held.clip == e.clip || held.start.abs_diff(e.start) <= 1);
            *slot = slot.or(note.map(|(_, e, _)| e).filter(same));
        }
    }
    for (pitch, found) in (0u8..).zip(found) {
        if notes.end(pitch).is_none() {
            continue;
        }
        match found.filter(|e| s.tempo.tick_to_samples(e.tick, sr) >= pos) {
            Some(end) => notes.hold(pitch, end),
            None => release_note(inst, notes, live, pitch, 0, i64::MIN),
        }
    }
}

/// Take the collected note events in the order they happen, whatever clips they come from: the last
/// note to start is the one that goes on. The ends are sent, the starts wait for the controllers.
fn play_events(s: &Session, piece: Piece, inst: &mut PluginSlot, notes: &mut ClipNotes, live: &mut LiveNotes) {
    let mut events = std::mem::take(&mut notes.events);
    // Sorted in place, so nothing allocates.
    events.sort_unstable_by_key(NoteEvent::order);
    for e in &events {
        let Some((velocity, end)) = e.on else {
            // In a later round of a crowded sample, what is over has had its note-off before the controllers.
            if matches!(piece.round, Round::Only | Round::First) || notes.end(e.pitch).is_some() {
                release_note(inst, notes, live, e.pitch, e.at, e.tick);
            }
            continue;
        };
        // A note still ringing past the end of another clip stops here, so that its own end can't
        // cut this one.
        if let Some(old) = notes.end(e.pitch).filter(|o| o.past_clip && o.clip != end.clip) {
            // Starting inside both, the later one already sounds.
            if piece.chase && old.start > end.start {
                continue;
            }
            let old_off = s.tempo.tick_to_samples(old.tick, s.sample_rate).saturating_sub(piece.block.start);
            release_note(inst, notes, live, e.pitch, e.at.min(usize::try_from(old_off).unwrap_or(0)), old.tick.min(e.tick));
        }
        notes.strike(Strike { at: e.at, pitch: e.pitch, what: Struck::On { velocity } });
        notes.hold(e.pitch, end);
    }
    events.clear();
    notes.events = events;
}

/// The sample where `clip` plays an event at `tick` (from the session start): never before the clip's
/// own start. A clip that starts between two ticks counts its ticks from the nearest one. When that is
/// the one before, a block that starts in between would miss what the clip begins with.
fn event_sample(s: &Session, clip: &Clip, tick: i64) -> Samples {
    s.tempo.tick_to_samples(tick, s.sample_rate).max(clip.start)
}

/// Send note on/offs and controllers for MIDI clips overlapping the block. With `chase` (the
/// first block after a start or seek), notes already sounding at `pos` are struck at the block
/// start too, so a chord that began before a seek is heard rather than skipped until the next one.
///
/// `live` holds the notes played live on the same instrument. Instruments end notes by pitch, so
/// a clip note-off is not sent while a live key holds that pitch: the key's own release ends it.
/// A note-off held back that way is told to `live`: when the key goes up earlier in the same
/// block, the note still lasts until the clip's note-off.
///
/// A note that starts in its clip sounds for its whole length, also when the clip ends first. The
/// next note of the same pitch from another clip ends it.
///
/// On one sample the instrument gets note-offs, then controllers and Program Change, then note-ons,
/// whatever clips they come from. It reads a controller when a note starts, so that must come first;
/// before a note-off it would be applied to the note about to be released (a pedal down would sustain
/// it). Instruments put what they are sent in order of time, so only events on one sample need this.
// The block, the instrument, its held and live notes, and whether this block chases: one call per
// block from `render_instrument`, so a struct would only repack these.
#[allow(clippy::too_many_arguments)]
pub(crate) fn schedule_notes(
    s: &Session,
    t: &Track,
    pos: Samples,
    frames: usize,
    inst: &mut PluginSlot,
    notes: &mut ClipNotes,
    live: &mut LiveNotes,
    chase: bool,
) {
    // MIDI Track Offsets: the track's notes sound `offset` samples later (earlier if negative), so
    // the block looks that far back into the clips.
    let offset = midi_offset(s, t);
    let pos = pos.saturating_sub(offset);
    let end = pos.saturating_add(frames as i64);
    let props = RealTime::of(s, t);
    if chase {
        chase_past_clips(s, t, pos, props, notes);
    } else {
        follow_edits(s, t, pos, props, inst, notes, live);
    }
    let (mut from, mut to) = (pos, end);
    let mut near = None;
    loop {
        let mut piece = Piece {
            from,
            to,
            block: Range { start: pos, end },
            chase: chase && from == pos,
            round: Round::Only,
            notes: near.unwrap_or((0, usize::MAX)),
        };
        let mut after = None;
        loop {
            match collect_events(s, t, piece, props, after, notes) {
                Collected::TooMany => {
                    // Going over a long song once more for each piece would take too long.
                    piece.notes = *near.get_or_insert_with(|| notes_near(s, t, piece.block, props));
                    piece.to = from + (piece.to - from) / 2;
                }
                Collected::UpTo(last) => {
                    piece.round = Round::Between;
                    if after.is_none() {
                        piece.round = Round::First;
                        end_earlier_notes(s, t, piece, props, inst, notes, live);
                    }
                    play_piece(s, t, piece, inst, notes, live);
                    after = Some(last);
                }
                Collected::All => {
                    if after.is_some() {
                        piece.round = Round::Last;
                    }
                    play_piece(s, t, piece, inst, notes, live);
                    break;
                }
            }
        }
        if piece.to >= end {
            break;
        }
        // What follows is likely as crowded, so don't try all of it first.
        to = end.min(piece.to.saturating_add((piece.to - from).saturating_mul(2)));
        from = piece.to;
    }
}

/// The clips that can have a note event in `block`, each with its notes and how many come before them in the others.
fn clips_near(t: &Track, block: Range) -> impl Iterator<Item = (&Clip, &[Note], usize)> {
    let mut before = 0;
    t.clips().iter().filter_map(move |clip| {
        let ClipContent::Midi { sequence } = &clip.content else { return None };
        // A note that ends with its clip has its note-off on the first sample after the clip, so a
        // block starting exactly there still looks at it.
        if clip.muted || (!clip.range().overlaps(&block) && clip.end() != block.start) {
            return None;
        }
        let first = before;
        before += sequence.notes.len();
        Some((clip, sequence.notes.as_slice(), first))
    })
}

/// The ticks from `from` to `to`, counted from the start of a clip, one tick wider on each side so
/// rounding never drops an event.
fn ticks_near(s: &Session, clip: &Clip, from: Samples, to: Samples) -> std::ops::RangeInclusive<i64> {
    let ticks = |at| s.tempo.samples_to_ticks(at, s.sample_rate).saturating_sub(s.tempo.samples_to_ticks(clip.start, s.sample_rate));
    ticks(from).saturating_sub(1)..=ticks(to).saturating_add(1)
}

/// Whether `n`, as it plays, is on at some time in `near`. Quick: its positions aren't converted.
fn touches(n: &Note, near: &std::ops::RangeInclusive<i64>) -> bool {
    n.start <= *near.end() && n.start.saturating_add(n.length) >= *near.start()
}

/// Which notes can have an event in `block`, for [`Piece::notes`].
fn notes_near(s: &Session, t: &Track, block: Range, props: RealTime) -> (usize, usize) {
    let mut found: Option<(usize, usize)> = None;
    for (clip, notes, before) in clips_near(t, block) {
        let near = ticks_near(s, clip, block.start, block.end);
        let mut at = notes.iter().enumerate().filter(|(_, n)| touches(&props.play(n), &near)).map(|(i, _)| before + i);
        if let Some(first) = at.next() {
            found = Some((found.map_or(first, |f| f.0), at.next_back().unwrap_or(first) + 1));
        }
    }
    found.unwrap_or_default()
}

/// Give `visit` each note event of `piece`, in the order of the clips and their notes, and whether its note
/// started before the piece. Stops when `visit` says so, and is then false. A note with no `wanted` event is
/// skipped early; one with only one can still give both.
fn each_event(
    s: &Session,
    t: &Track,
    piece: Piece,
    props: RealTime,
    wanted: impl Fn(EventOrder) -> bool,
    mut visit: impl FnMut(NoteEvent, bool) -> bool,
) -> bool {
    let sr = s.sample_rate;
    let Piece { from, to, block, chase, notes: (first, last), .. } = piece;
    let mut seq = 0;
    for (clip, notes, before) in clips_near(t, block) {
        let base = s.tempo.samples_to_ticks(clip.start, sr);
        let near = ticks_near(s, clip, from, to);
        for n in notes.iter().take(last.saturating_sub(before)).skip(first.saturating_sub(before)) {
            let n = props.play(n);
            // A note whose on and off both fall outside the piece sends nothing: skip it before
            // converting its positions, so a long sequence costs a comparison per note per piece.
            if !touches(&n, &near) {
                continue;
            }
            let start_tick = base.saturating_add(n.start);
            let tick = start_tick.saturating_add(n.length);
            let (on_seq, off_seq) = (seq, seq + 1);
            seq += 2;
            if !wanted((start_tick, true, on_seq)) && !wanted((tick, false, off_seq)) {
                continue;
            }
            let on = event_sample(s, clip, start_tick);
            let off = s.tempo.tick_to_samples(tick, sr);
            if on >= clip.end() {
                continue;
            }
            let ending = NoteEnd { clip: clip.id, start: start_tick, tick, past_clip: off > clip.end() };
            let starts = (on >= from && on < to) || (chase && on < from && off > from && clip.end() > from);
            let ends = !ending.past_clip && off >= from && off < to;
            let start = starts.then_some((on, start_tick, Some((n.velocity, ending)), on_seq));
            for (at, tick, start, seq) in start.into_iter().chain(ends.then_some((off, tick, None, off_seq))) {
                let event = NoteEvent { at: usize::try_from(at - block.start).unwrap_or(0), tick, pitch: n.pitch, on: start, seq };
                if !visit(event, on < from) {
                    return false;
                }
            }
        }
    }
    true
}

/// Collect the note events of `piece`, only those that come after `after` if given.
fn collect_events(s: &Session, t: &Track, piece: Piece, props: RealTime, after: Option<EventOrder>, notes: &mut ClipNotes) -> Collected {
    let single = piece.to.saturating_sub(piece.from) <= 1;
    let events = &mut notes.events;
    events.clear();
    // Keeps the ones that come first, the others are for the next time round. Gives the last one kept.
    let keep_first = |events: &mut Vec<NoteEvent>| {
        let last = events.select_nth_unstable_by_key(EVENTS / 2 - 1, NoteEvent::order).1.order();
        events.truncate(EVENTS / 2);
        last
    };
    let limit = Cell::new(None);
    let wanted = |order: EventOrder| after.is_none_or(|a| order > a) && limit.get().is_none_or(|l| order < l);
    let all = each_event(s, t, piece, props, wanted, |event, _| {
        if !wanted(event.order()) {
            return true;
        }
        if events.len() == EVENTS {
            if !single {
                return false;
            }
            limit.set(Some(keep_first(events)));
            if !wanted(event.order()) {
                return true;
            }
        }
        events.push(event);
        true
    });
    if !all {
        return Collected::TooMany;
    }
    if limit.get().is_some() { Collected::UpTo(keep_first(events)) } else { Collected::All }
}

/// End what sounds since before `piece`, a crowded sample, and ends or is taken over in it. Its events are played in
/// several rounds, and these note-offs have to be out before the controllers of the first.
fn end_earlier_notes(s: &Session, t: &Track, piece: Piece, props: RealTime, inst: &mut PluginSlot, notes: &mut ClipNotes, live: &mut LiveNotes) {
    each_event(
        s,
        t,
        piece,
        props,
        |_| true,
        |event, earlier| {
            // Its own end, or a note of another clip that takes over from it, as in `play_events`.
            let ends = |old: NoteEnd| event.on.map_or(earlier, |(_, new)| !earlier && old.past_clip && old.clip != new.clip);
            if notes.end(event.pitch).is_some_and(ends) {
                release_note(inst, notes, live, event.pitch, event.at, event.tick);
            }
            true
        },
    );
}

/// What the crowded sample `piece` holds of one pitch around the tick of a pedal down, for [`ends_in_crowd`].
#[derive(Clone, Copy, Default)]
struct Around {
    /// The last note to start before the pedal.
    started: Option<(EventOrder, NoteEnd)>,
    /// The last note-off before the pedal.
    ended: Option<EventOrder>,
    /// What comes first from the pedal on: a note-off, or a note of this clip.
    next: Option<(EventOrder, Option<ClipId>)>,
}

/// Whether a note that starts on the crowded sample `piece` before `at` ends there too, at `at` or later: a pedal
/// down at `at` waits for its note-off, whichever round that is in. As in `play_events`, any note-off of its pitch
/// ends it, also that of a note that started earlier.
fn ends_in_crowd(s: &Session, t: &Track, piece: Piece, props: RealTime, at: i64) -> bool {
    let mut around = [Around::default(); PITCHES];
    each_event(
        s,
        t,
        piece,
        props,
        |_| true,
        |event, _| {
            let Some(a) = around.get_mut(usize::from(event.pitch)) else { return true };
            let order = event.order();
            if event.tick >= at {
                if a.next.is_none_or(|(o, _)| order < o) {
                    a.next = Some((order, event.on.map(|(_, note)| note.clip)));
                }
            } else if let Some((_, note)) = event.on {
                if a.started.is_none_or(|(o, _)| order > o) {
                    a.started = Some((order, note));
                }
            } else {
                a.ended = a.ended.max(Some(order));
            }
            true
        },
    );
    around.iter().any(|a| {
        let Some((_, note)) = a.started.filter(|(order, _)| a.ended.is_none_or(|e| e < *order)) else { return false };
        // A note that rings on past its clip can also be over here, or be taken over by a note of another clip.
        let rings_until = note.past_clip && note.tick >= at;
        match a.next {
            Some((_, None)) => true,
            Some((_, Some(clip))) => rings_until && clip != note.clip,
            None => rings_until && s.tempo.tick_to_samples(note.tick, s.sample_rate) < piece.to,
        }
    })
}

/// Play the collected events of `piece`: the note-offs, the controllers, and then the
/// notes that start.
fn play_piece(s: &Session, t: &Track, piece: Piece, inst: &mut PluginSlot, notes: &mut ClipNotes, live: &mut LiveNotes) {
    let sr = s.sample_rate;
    let props = RealTime::of(s, t);
    let Piece { from, to, block, round, .. } = piece;
    let pos = block.start;
    play_events(s, piece, inst, notes, live);
    // The notes that outlast their clips. By tick first: only the ones ending about now are converted.
    let last = s.tempo.samples_to_ticks(to, sr).saturating_add(1);
    for pitch in 0..PITCHES as u8 {
        let Some(e) = notes.end(pitch).filter(|e| e.tick <= last) else { continue };
        let off = s.tempo.tick_to_samples(e.tick, sr);
        if off < to {
            release_note(inst, notes, live, pitch, usize::try_from(off - pos).unwrap_or(0), e.tick);
        }
    }
    // The controllers, then the notes that start. A pedal down on the tick where a note of this very
    // sample ends waits for that note's note-off, so that it doesn't sustain it.
    let crowded = round != Round::Only;
    // Few ticks fall on one sample, so going over the notes once for each is enough.
    let mut asked: [Option<(i64, bool)>; 4] = [None; 4];
    for late in [false, true] {
        if late {
            notes.strike_all(inst);
        }
        let now = match round {
            Round::Only => !late || notes.strikes.iter().any(|n| matches!(n.what, Struck::Off { .. })),
            Round::First => !late,
            Round::Between => false,
            Round::Last => late,
        };
        for clip in t.clips().iter().filter(|c| now && !c.muted && c.range().overlaps(&block)) {
            let ClipContent::Midi { sequence } = &clip.content else { continue };
            let base = s.tempo.samples_to_ticks(clip.start, sr);
            let near = s.tempo.samples_to_ticks(from, sr).saturating_sub(base).saturating_sub(1)
                ..=s.tempo.samples_to_ticks(to, sr).saturating_sub(base).saturating_add(1);
            // Events before tick 0 are what a start trim hid: they don't play.
            for c in sequence.ctrls.iter().filter(|c| c.tick >= 0) {
                let tick = delayed_tick(c.tick, props.delay);
                if !near.contains(&tick) {
                    continue;
                }
                let tick = base.saturating_add(tick);
                let at = event_sample(s, clip, tick);
                if at < from || at >= to || at >= clip.end() {
                    continue;
                }
                let at = usize::try_from(at - pos).unwrap_or(0);
                let ends_here = |n: &Strike| n.at == at && matches!(n.what, Struck::Off { start, tick: end } if start < tick && tick <= end);
                let mut waits = matches!(c.kind, CtrlKind::Cc(64)) && c.value >= 64;
                if waits && crowded {
                    waits = asked.iter().flatten().find(|a| a.0 == tick).map(|a| a.1).unwrap_or_else(|| {
                        let ends = ends_in_crowd(s, t, piece, props, tick);
                        asked.rotate_right(1);
                        asked[0] = Some((tick, ends));
                        ends
                    });
                } else if waits {
                    waits = notes.strikes.iter().any(ends_here);
                }
                if waits == late {
                    inst.plugin.midi(at, ctrl_message(c.kind, c.value, props.transpose));
                }
            }
        }
    }
    notes.strikes.clear();
}

/// A controller event as a MIDI 1.0 message on channel 1 (where the notes go), with `transpose`
/// applied to a poly-pressure key.
fn ctrl_message(kind: CtrlKind, value: i32, transpose: i64) -> [u8; 3] {
    let v7 = value.clamp(0, 127) as u8;
    match kind {
        CtrlKind::Cc(n) => [0xB0, n & 0x7F, v7],
        CtrlKind::PitchBend => {
            let v = value.saturating_add(8192).clamp(0, 16383);
            [0xE0, (v & 0x7F) as u8, (v >> 7) as u8]
        }
        CtrlKind::ChannelPressure => [0xD0, v7, 0],
        CtrlKind::PolyPressure(k) => [0xA0, (i64::from(k) + transpose).clamp(0, 127) as u8, v7],
        CtrlKind::Program => [0xC0, v7, 0],
    }
}

/// Before an instrument plays from `pos`: reset its controllers, then send each one the last value
/// it had on this track before `pos`. Returns the control changes that were given a value, bit
/// `n` for CC `n`.
pub(crate) fn chase_controllers(s: &Session, t: &Track, pos: Samples, inst: &mut PluginSlot) -> u128 {
    inst.plugin.midi(0, [0xB0, 121, 0]);
    let pos = pos.saturating_sub(midi_offset(s, t));
    const BEND: usize = 128;
    const PRESSURE: usize = 129;
    const PROGRAM: usize = 130;
    // MIDI Real-Time Properties: the delay moves the track's controllers as it does when they
    // are played (`schedule_notes`), so a value is in the past here when it was already sent.
    let delay = rtp_delay(s, t.id);
    let mut last = [(i64::MIN, 0i32); 131];
    let mut sent = 0u128;
    let sr = s.sample_rate;
    for clip in t.clips() {
        let ClipContent::Midi { sequence } = &clip.content else { continue };
        if clip.muted || clip.start >= pos {
            continue;
        }
        let base = s.tempo.samples_to_ticks(clip.start, sr);
        let until = pos.min(clip.end());
        for c in sequence.ctrls.iter().filter(|c| c.tick >= 0) {
            let slot = match c.kind {
                CtrlKind::Cc(n) => usize::from(n & 0x7F),
                CtrlKind::PitchBend => BEND,
                CtrlKind::ChannelPressure => PRESSURE,
                CtrlKind::Program => PROGRAM,
                CtrlKind::PolyPressure(_) => continue,
            };
            let at = event_sample(s, clip, base.saturating_add(delayed_tick(c.tick, delay)));
            if at < until
                && let Some(l) = last.get_mut(slot)
                && at >= l.0
            {
                *l = (at, c.value);
            }
        }
    }
    for (slot, &(at, value)) in last.iter().enumerate() {
        let kind = match slot {
            BEND => CtrlKind::PitchBend,
            PRESSURE => CtrlKind::ChannelPressure,
            PROGRAM => CtrlKind::Program,
            n => CtrlKind::Cc(u8::try_from(n).unwrap_or(0)),
        };
        if at != i64::MIN {
            inst.plugin.midi(0, ctrl_message(kind, value, 0));
            if slot < 128 {
                sent |= 1u128 << slot;
            }
        }
    }
    sent
}

/// Session audio shared with a sample-playing instrument.
pub(crate) struct PoolSample(pub(crate) Arc<SourceAudio>);

impl SampleSource for PoolSample {
    fn sample_rate(&self) -> f32 {
        self.0.buffer.sample_rate as f32
    }
    fn num_channels(&self) -> usize {
        self.0.buffer.channels.len()
    }
    fn channel(&self, ch: usize) -> Option<&[f32]> {
        self.0.channel(ch)
    }
}

/// Hands an insert that plays an impulse response (the IR Reverb) the audio of its
/// insert's source when it changed: a new response, a cleared one, or a new instance. The plugin
/// works the response out here, so this belongs to [`MixEngine::sync`](crate::MixEngine::sync),
/// which may allocate, and never to a render. Missing media plays no reverb.
pub(crate) fn sync_impulse(slot: &mut PluginSlot, want: &soundcraft_model::Insert, s: &Session, external: bool) {
    let audio = want.sample.and_then(|id| s.pool.get(id));
    let same = match (slot.impulse.as_ref(), audio) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    };
    if same {
        return;
    }
    // A realtime host makes the instance for each response, and for none, off the audio thread
    // (`create_spec_instance`), and `sync` adopts it: nothing is worked out or freed here. Until
    // that instance arrives the slot plays what it has.
    if external {
        slot.impulse = audio.cloned();
        return;
    }
    let taken = slot.plugin.load_impulse(audio.map(|a| PoolSample(Arc::clone(a))).as_ref().map(|p| p as &dyn SampleSource));
    // A plugin that plays no impulse response is not asked again for the same audio.
    let _ = taken;
    slot.impulse = audio.cloned();
}

/// Hands a strip's instrument the audio of its insert's sample source when it changed (a new
/// sample, a cleared one, or a new instance). Missing media plays nothing.
pub(crate) fn sync_sample(strip: &mut Strip, want: Option<&soundcraft_model::Insert>, s: &Session) {
    let audio = want.and_then(|i| i.sample).and_then(|id| s.pool.get(id));
    let same = match (strip.sample.as_ref(), audio) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b),
        (None, None) => true,
        _ => false,
    };
    if same {
        return;
    }
    if let Some(inst) = strip.instrument.as_mut() {
        let shared = audio.map(|a| Arc::new(PoolSample(Arc::clone(a))) as Arc<dyn SampleSource>);
        inst.plugin.set_sample(shared);
    }
    strip.sample = audio.cloned();
}
