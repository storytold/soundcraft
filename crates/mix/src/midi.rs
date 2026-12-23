use super::clips::Key;
use super::live_midi::LiveNotes;
use super::strip::{PluginSlot, Strip};
use super::{ClipContent, CtrlKind, Range, SampleSource, Samples, Session, SourceAudio, Track};
use soundcraft_midi::Note;
use soundcraft_model::ClipId;
use std::sync::Arc;

/// The track's MIDI Track Offset (`midi.offset.<id>` in the edit values), in samples. Looked up
/// without formatting the key, since this runs on the audio thread every block.
fn midi_offset(s: &Session, t: &Track) -> i64 {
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

/// How many note events of a block are put in order at once. More than that in one block still
/// play, in this many at a time.
const EVENTS: usize = 512;

/// The notes a track's clips hold on its instrument, by pitch (instruments end notes by pitch), and
/// when each one ends. A note can end long after its clip, when the clip itself is no longer looked
/// at. Never allocates after it is made.
pub(crate) struct ClipNotes {
    pitches: Vec<u8>,
    /// On the heap: a strip is moved in every block, and this is 4 KB.
    ends: Box<[Option<NoteEnd>; PITCHES]>,
    /// The note events of the block being played, empty between blocks.
    events: Vec<NoteEvent>,
    /// What the block still has to send once its controllers are out, empty between blocks.
    strikes: Vec<Strike>,
}

impl ClipNotes {
    pub(crate) fn new() -> Self {
        Self {
            pitches: Vec::with_capacity(PITCHES),
            ends: Box::new([None; PITCHES]),
            events: Vec::with_capacity(EVENTS),
            strikes: Vec::with_capacity(EVENTS),
        }
    }

    pub(crate) fn pitches(&self) -> &[u8] {
        &self.pitches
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

    /// Send `strike` with [`Self::strike_all`], after the controllers. With no room left it all goes at once.
    fn strike(&mut self, inst: &mut PluginSlot, strike: Strike) {
        if self.strikes.len() == self.strikes.capacity() {
            self.strike_all(inst);
            self.strikes.clear();
        }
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
    for clip in t.clips().iter().filter(|c| !c.muted) {
        let ClipContent::Midi { sequence } = &clip.content else { continue };
        let base = s.tempo.samples_to_ticks(clip.start, sr);
        let clip_end = s.tempo.samples_to_ticks(clip.end(), sr);
        let latest = s.tempo.samples_to_ticks(clip.end().saturating_add(most_ring), sr);
        for n in sequence.notes.iter().map(|n| props.play(n)) {
            let start = base.saturating_add(n.start);
            if starts_before(s, start, clip_end, clip.end()) {
                let end = start.saturating_add(n.length).min(latest);
                notes.push((n.pitch, start, end, end > clip_end));
            }
        }
    }
    notes.sort_by_key(|n| (n.0, n.1));
    let mut last = 0;
    for (i, &(pitch, _, end, past_clip)) in notes.iter().enumerate() {
        // The next note of its pitch ends a note that outlasts its clip, and lasts longer itself.
        let replaced = past_clip && notes.get(i + 1).is_some_and(|next| next.0 == pitch && next.1 < end);
        if !replaced {
            last = last.max(end);
        }
    }
    if last > 0 { s.tempo.tick_to_samples(last, sr).saturating_add(midi_offset(s, t)).max(0) } else { 0 }
}

/// Shorten `n`, a note of a clip on `t`, so that it plays no further than `tick` (both in ticks from
/// the clip's start), whatever the track's Real-Time Properties make of its length and place.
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
        notes.strike(inst, Strike { at, pitch, what: Struck::Off { start, tick } });
    } else {
        inst.plugin.note_off(at, pitch);
    }
    notes.release(pitch);
}

/// The last note of each pitch that starts before `pos` in the clips, over by then or not: its velocity,
/// its end, and if its clip is over at `pos`. By where it starts: a clip that starts first can hold the
/// later note. Only the `wanted` pitches, and nothing from clips that are over by `since`.
fn last_started(
    s: &Session,
    t: &Track,
    pos: Samples,
    since: Samples,
    props: RealTime,
    wanted: impl Fn(u8) -> bool,
) -> [Option<(u8, NoteEnd, bool)>; PITCHES] {
    let sr = s.sample_rate;
    let pos_tick = s.tempo.samples_to_ticks(pos, sr);
    let mut latest: [Option<(u8, NoteEnd, bool)>; PITCHES] = [None; PITCHES];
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
            *slot = Some((n.velocity, NoteEnd { clip: clip.id, start, tick, past_clip }, clip.end() < pos));
        }
    }
    latest
}

/// The notes that still sound at `pos` although their clip ended there or before, by pitch, with their
/// velocity. Not one that a later note of the same pitch took over from.
fn ringing_past_clips(s: &Session, t: &Track, pos: Samples, props: RealTime) -> [Option<(u8, NoteEnd)>; PITCHES] {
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
    // A note that starts right at `pos` takes over too.
    let latest = last_started(s, t, pos.saturating_add(1), since, props, |p| pitches.get(usize::from(p)).is_some_and(|x| *x));
    for (r, note) in ringing.iter_mut().zip(latest) {
        *r = note
            .filter(|(_, e, clip_over)| *clip_over && s.tempo.tick_to_samples(e.start, sr) < pos && s.tempo.tick_to_samples(e.tick, sr) > pos)
            .map(|(velocity, e, _)| (velocity, NoteEnd { past_clip: true, ..e }));
    }
    ringing
}

/// The notes that still sound at `pos` after their clip has ended: each one's clip, and its place in the
/// clip's sequence.
pub fn notes_ringing_at(s: &Session, t: &Track, pos: Samples) -> Vec<(ClipId, usize)> {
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
    (0u8..).zip(ringing_past_clips(s, t, pos, props)).filter_map(find).collect()
}

/// Strike the notes that still sound at `pos` although their clip ended there or before.
fn chase_past_clips(s: &Session, t: &Track, pos: Samples, props: RealTime, inst: &mut PluginSlot, notes: &mut ClipNotes) {
    for (pitch, note) in (0u8..).zip(ringing_past_clips(s, t, pos, props)) {
        if let Some((velocity, end)) = note {
            notes.strike(inst, Strike { at: 0, pitch, what: Struck::On { velocity } });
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
fn play_events(s: &Session, pos: Samples, chase: bool, inst: &mut PluginSlot, notes: &mut ClipNotes, live: &mut LiveNotes) {
    let mut events = std::mem::take(&mut notes.events);
    // At one tick, ends come before starts. Sorted in place, so nothing allocates.
    events.sort_unstable_by_key(|e| (e.tick, e.on.is_some(), e.seq));
    for e in &events {
        let Some((velocity, end)) = e.on else {
            release_note(inst, notes, live, e.pitch, e.at, e.tick);
            continue;
        };
        // A note still ringing past the end of another clip stops here, so that its own end can't
        // cut this one.
        if let Some(old) = notes.end(e.pitch).filter(|o| o.past_clip && o.clip != end.clip) {
            // Starting inside both, the later one already sounds.
            if chase && old.start > end.start {
                continue;
            }
            let old_off = s.tempo.tick_to_samples(old.tick, s.sample_rate).saturating_sub(pos);
            release_note(inst, notes, live, e.pitch, e.at.min(usize::try_from(old_off).unwrap_or(0)), old.tick.min(e.tick));
        }
        notes.strike(inst, Strike { at: e.at, pitch: e.pitch, what: Struck::On { velocity } });
        notes.hold(e.pitch, end);
    }
    events.clear();
    notes.events = events;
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
    let sr = s.sample_rate;
    // MIDI Track Offsets: the track's notes sound `offset` samples later (earlier if negative), so
    // the block looks that far back into the clips.
    let offset = midi_offset(s, t);
    let pos = pos.saturating_sub(offset);
    let end = pos.saturating_add(frames as i64);
    let props = RealTime::of(s, t);
    if chase {
        chase_past_clips(s, t, pos, props, inst, notes);
    } else {
        follow_edits(s, t, pos, props, inst, notes, live);
    }
    for clip in t.clips() {
        if clip.muted {
            continue;
        }
        let ClipContent::Midi { sequence } = &clip.content else { continue };
        // A note that ends with its clip has its note-off on the first sample after the clip, so a
        // block starting exactly there still looks at it.
        if !clip.range().overlaps(&Range { start: pos, end }) && clip.end() != pos {
            continue;
        }
        let base = s.tempo.samples_to_ticks(clip.start, sr);
        // The block in clip ticks, one tick wider on each side so rounding never drops an event.
        let near = s.tempo.samples_to_ticks(pos, sr).saturating_sub(base).saturating_sub(1)
            ..=s.tempo.samples_to_ticks(end, sr).saturating_sub(base).saturating_add(1);
        for n in &sequence.notes {
            let n = props.play(n);
            // A note whose on and off both fall outside the block sends nothing: skip it before
            // converting its positions, so a long sequence costs a comparison per note per block.
            if n.start > *near.end() || n.start.saturating_add(n.length) < *near.start() {
                continue;
            }
            let on = s.tempo.tick_to_samples(base.saturating_add(n.start), sr);
            let tick = base.saturating_add(n.start).saturating_add(n.length);
            let off = s.tempo.tick_to_samples(tick, sr);
            if on >= clip.end() {
                continue;
            }
            let ending = NoteEnd { clip: clip.id, start: base.saturating_add(n.start), tick, past_clip: off > clip.end() };
            if notes.events.len() + 2 > EVENTS {
                play_events(s, pos, chase, inst, notes, live);
            }
            if (on >= pos && on < end) || (chase && on < pos && off > pos && clip.end() > pos) {
                let at = usize::try_from(on - pos).unwrap_or(0);
                notes.events.push(NoteEvent { at, tick: ending.start, pitch: n.pitch, on: Some((n.velocity, ending)), seq: notes.events.len() });
            }
            if !ending.past_clip && off >= pos && off < end {
                notes.events.push(NoteEvent { at: usize::try_from(off - pos).unwrap_or(0), tick, pitch: n.pitch, on: None, seq: notes.events.len() });
            }
        }
    }
    play_events(s, pos, chase, inst, notes, live);
    // The notes that outlast their clips. By tick first: only the ones ending about now are converted.
    let last = s.tempo.samples_to_ticks(end, sr).saturating_add(1);
    for pitch in 0..PITCHES as u8 {
        let Some(e) = notes.end(pitch).filter(|e| e.tick <= last) else { continue };
        let off = s.tempo.tick_to_samples(e.tick, sr);
        if off < end {
            release_note(inst, notes, live, pitch, usize::try_from(off - pos).unwrap_or(0), e.tick);
        }
    }
    // The controllers, then the notes that start. A pedal down on the tick where a note of this very
    // sample ends waits for that note's note-off, so that it doesn't sustain it.
    for late in [false, true] {
        if late {
            notes.strike_all(inst);
            if !notes.strikes.iter().any(|n| matches!(n.what, Struck::Off { .. })) {
                break;
            }
        }
        for clip in t.clips().iter().filter(|c| !c.muted && c.range().overlaps(&Range { start: pos, end })) {
            let ClipContent::Midi { sequence } = &clip.content else { continue };
            let base = s.tempo.samples_to_ticks(clip.start, sr);
            let near = s.tempo.samples_to_ticks(pos, sr).saturating_sub(base).saturating_sub(1)
                ..=s.tempo.samples_to_ticks(end, sr).saturating_sub(base).saturating_add(1);
            // Events before tick 0 are what a start trim hid: they don't play.
            for c in sequence.ctrls.iter().filter(|c| c.tick >= 0) {
                let tick = delayed_tick(c.tick, props.delay);
                if !near.contains(&tick) {
                    continue;
                }
                let tick = base.saturating_add(tick);
                let at = s.tempo.tick_to_samples(tick, sr);
                if at < pos || at >= end || at >= clip.end() {
                    continue;
                }
                let at = usize::try_from(at - pos).unwrap_or(0);
                let ends_here = |n: &Strike| n.at == at && matches!(n.what, Struck::Off { start, tick: end } if start < tick && tick <= end);
                let waits = matches!(c.kind, CtrlKind::Cc(64)) && c.value >= 64 && notes.strikes.iter().any(ends_here);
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
            let at = s.tempo.tick_to_samples(base.saturating_add(delayed_tick(c.tick, delay)), sr);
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
