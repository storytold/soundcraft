use super::clips::Key;
use super::instances::is_third_party;
use super::live_midi::{LiveNotes, ctrl_kind};
use super::parts::Offered;
use super::strip::{PluginSlot, Strip};
use super::{Clip, ClipContent, CtrlKind, Range, SampleSource, Samples, Session, SourceAudio, Track, TrackId};
use soundcraft_midi::Note;
use soundcraft_model::ClipId;
use std::cell::Cell;
use std::sync::Arc;

/// The edit value that holds the global MIDI playback offset, in samples: added to every MIDI and
/// instrument track's own MIDI Track Offset.
pub const GLOBAL_MIDI_OFFSET: &str = "midi.offset.global";

/// The global MIDI playback offset is kept within this many samples either way.
pub const GLOBAL_MIDI_OFFSET_LIMIT: i64 = 10_000;

/// How late the track's MIDI plays, in samples: its MIDI Track Offset (`midi.offset.<id>` in the
/// edit values) plus the global MIDI playback offset ([`GLOBAL_MIDI_OFFSET`]). Looked up without
/// formatting the key, since this runs on the audio thread every block. The plug-in path and the
/// external MIDI output both shift the track's clip events by it.
pub fn midi_offset(s: &Session, t: &Track) -> i64 {
    const PREFIX: &str = "midi.offset.";
    let track = s
        .edit
        .values
        .range::<str, _>((std::ops::Bound::Included(PREFIX), std::ops::Bound::Unbounded))
        .take_while(|(k, _)| k.starts_with(PREFIX))
        .find(|(k, _)| k.get(PREFIX.len()..).and_then(|id| id.parse::<u64>().ok()) == Some(t.id.0))
        .map(|(_, v)| *v)
        .filter(|v| v.is_finite())
        .map_or(0, |v| v as i64);
    track.saturating_add(s.edit.value(GLOBAL_MIDI_OFFSET, 0.0) as i64)
}

/// One event a track's MIDI clips play, at clip-time samples: before the track's MIDI Track
/// Offset ([`midi_offset`]) moves it. Real-Time Properties are already applied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClipEvent {
    /// A note that starts at `on` and ends at `off` (cut at its clip's end).
    Note { on: Samples, off: Samples, pitch: u8, velocity: u8 },
    /// A controller, pitch bend, pressure or program change at `at` (`tick` ticks from the
    /// session start), as a MIDI 1.0 message on channel 1. Program change and channel pressure use
    /// only the first two bytes.
    Ctrl { at: Samples, tick: i64, message: [u8; 3] },
}

/// Walk the events of `t`'s unmuted MIDI clips that touch the clip-time window `[from, to)`:
/// every note whose start or end falls inside it or that is sounding at `from` (one
/// [`ClipEvent::Note`] each, carrying both positions) and every controller inside it. The
/// external MIDI output reads clips through this. It ends a note with its clip; an instrument
/// lets one that is longer ring on ([`schedule_notes`]). Does not allocate.
pub fn clip_events(s: &Session, t: &Track, from: Samples, to: Samples, mut f: impl FnMut(ClipEvent)) {
    let sr = s.sample_rate;
    // MIDI Real-Time Properties (non-destructive velocity/transpose/duration/delay).
    let props = RealTime::of(s, t);
    for clip in t.clips() {
        if clip.muted {
            continue;
        }
        let ClipContent::Midi { sequence } = &clip.content else { continue };
        // A note-off clamped to the clip end falls on the first sample after the
        // clip, so a window starting exactly there still releases its notes.
        if !clip.range().overlaps(&Range { start: from, end: to }) && clip.end() != from {
            continue;
        }
        let base = s.tempo.samples_to_ticks(clip.start, sr);
        let near = ticks_near(s, clip, from, to);
        for n in &sequence.notes {
            let n = props.play(n);
            // A note whose on and off both fall outside the window sends nothing: skip it before
            // converting its positions, so a long sequence costs a comparison per note per block.
            if !touches(&n, &near) {
                continue;
            }
            let on = event_sample(s, clip, base.saturating_add(n.start));
            let off = s.tempo.tick_to_samples(base.saturating_add(n.start).saturating_add(n.length), sr).min(clip.end());
            if on >= clip.end() {
                continue;
            }
            // A note sounding at `from` is reported too, so a player that starts there can
            // strike it (the instrument's chase after a start or seek).
            if (on >= from && on < to) || (off >= from && off < to) || (on < from && off > from) {
                f(ClipEvent::Note { on, off, pitch: n.pitch, velocity: n.velocity });
            }
        }
        // Events before tick 0 are what a start trim hid: they don't play.
        for c in sequence.ctrls.iter().filter(|c| c.tick >= 0) {
            let tick = delayed_tick(c.tick, props.delay);
            if !near.contains(&tick) {
                continue;
            }
            let tick = base.saturating_add(tick);
            let at = event_sample(s, clip, tick);
            if at >= from && at < to && at < clip.end() {
                f(ClipEvent::Ctrl { at, tick, message: ctrl_message(c.kind, c.value, props.transpose) });
            }
        }
    }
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

const PITCHES: usize = 128;
/// The MIDI channels an instrument can keep apart.
const CHANNELS: usize = 16;

/// What an instrument ends notes by: the pitch, and for a hosted instrument, which keeps its channels
/// apart, the channel. Any other has every note on the first channel.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Voice {
    channel: u8,
    pitch: u8,
}

/// The pitches in `bits`, a bit each.
fn pitches_in(bits: u128) -> impl Iterator<Item = u8> {
    (0..PITCHES as u8).filter(move |p| bits & (1u128 << p) != 0)
}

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
    voice: Voice,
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
    voice: Voice,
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
/// and up to a note per voice was chased before the piece or rings out in it.
const STRIKES: usize = 2 * (EVENTS + CHANNELS * PITCHES);

/// The notes a track's clips hold on its instrument, one per [`Voice`] at the most, and when each
/// one ends. A note can end long after its clip, when the clip itself is no longer looked at. Never
/// allocates after it is made.
pub(crate) struct ClipNotes {
    /// The pitches held on each channel, a bit each.
    held: [u128; CHANNELS],
    ends: Vec<(Voice, NoteEnd)>,
    /// The note events of the piece being played, empty between blocks.
    events: Vec<NoteEvent>,
    /// What the piece still has to send once its controllers are out, empty between blocks.
    strikes: Vec<Strike>,
}

impl ClipNotes {
    pub(crate) fn new() -> Self {
        Self {
            held: [0; CHANNELS],
            ends: Vec::with_capacity(CHANNELS * PITCHES),
            events: Vec::with_capacity(EVENTS),
            strikes: Vec::with_capacity(STRIKES),
        }
    }

    /// The pitches held on each channel, a bit each.
    pub(crate) fn held(&self) -> &[u128; CHANNELS] {
        &self.held
    }

    /// The [`super::strip::place`] of each list it keeps.
    #[cfg(test)]
    pub(crate) fn places(&self) -> [(usize, usize); 3] {
        use super::strip::place;
        [place(&self.ends), place(&self.events), place(&self.strikes)]
    }

    pub(crate) fn clear(&mut self) {
        self.held.fill(0);
        self.ends.clear();
    }

    fn voices(&self) -> impl Iterator<Item = Voice> + use<> {
        (0u8..).zip(self.held).flat_map(|(channel, bits)| pitches_in(bits).map(move |pitch| Voice { channel, pitch }))
    }

    fn holds(&self, voice: Voice) -> bool {
        self.held.get(usize::from(voice.channel)).is_some_and(|bits| bits & (1u128 << (voice.pitch & 127)) != 0)
    }

    fn end(&self, voice: Voice) -> Option<NoteEnd> {
        // Asked for every note of a long clip: mostly the bit alone says no.
        if self.holds(voice) { self.ends.iter().find(|(v, _)| *v == voice).map(|(_, end)| *end) } else { None }
    }

    fn hold(&mut self, voice: Voice, end: NoteEnd) {
        if let Some((_, e)) = self.ends.iter_mut().find(|(v, _)| *v == voice) {
            *e = end;
        } else if let Some(bits) = self.held.get_mut(usize::from(voice.channel)) {
            *bits |= 1u128 << (voice.pitch & 127);
            self.ends.push((voice, end));
        }
    }

    /// Send `strike` with [`Self::strike_all`], after the controllers.
    fn strike(&mut self, strike: Strike) {
        debug_assert!(self.strikes.len() < STRIKES);
        self.strikes.push(strike);
    }

    /// Send the strikes, and tell `live` about those on the channel it plays.
    fn strike_all(&self, inst: &mut PluginSlot, live: &mut LiveNotes) {
        for Strike { at, voice: Voice { channel, pitch }, what } in self.strikes.iter().copied() {
            match what {
                Struck::On { velocity } => inst.plugin.note_on_channel(at, channel, pitch, velocity),
                Struck::Off { .. } => inst.plugin.note_off_channel(at, channel, pitch),
            }
            if channel == 0 {
                live.clip_note(pitch, at, matches!(what, Struck::On { .. }));
            }
        }
    }

    fn release(&mut self, voice: Voice) {
        if let Some(bits) = self.held.get_mut(usize::from(voice.channel)) {
            *bits &= !(1u128 << (voice.pitch & 127));
        }
        if let Some(i) = self.ends.iter().position(|(v, _)| *v == voice) {
            self.ends.swap_remove(i);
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
    /// The track's instrument keeps its channels apart ([`Voice`]).
    apart: bool,
}

impl RealTime {
    fn of(s: &Session, t: &Track) -> Self {
        let apart = t.instrument.as_ref().is_some_and(|i| is_third_party(&i.plugin));
        if s.edit.values.is_empty() {
            return Self { velocity: 0, transpose: 0, duration: 1.0, delay: 0, apart };
        }
        let rtp = |name: &str, d: f64| Key::new(format_args!("rtp.{}.{name}", t.id.0)).map_or(d, |k| s.edit.value(k.as_str(), d));
        Self {
            velocity: rtp("velocity", 0.0).clamp(-127.0, 127.0) as i64,
            transpose: rtp("transpose", 0.0).clamp(-127.0, 127.0) as i64,
            duration: rtp("duration", 100.0).clamp(1.0, 1000.0) / 100.0,
            delay: rtp_delay(s, t.id),
            apart,
        }
    }

    /// The channel of the [`Voice`] of an event on `channel`.
    fn channel(&self, channel: u8) -> u8 {
        if self.apart { channel } else { 0 }
    }

    /// The voice `n`, as it plays, sounds in.
    fn voice(&self, n: &Note) -> Voice {
        Voice { channel: self.channel(n.channel), pitch: n.pitch }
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

/// How long after its clip a render, a score or an exported file lets a note go on, in seconds. A
/// note whose end got lost (a file without its note-off) must not make them endless.
pub const MOST_RING_SECS: f64 = 600.0;

/// Where the last note of the track's clips ends, which can be after the last clip. 0 without notes.
/// A note counts as ending no later than `most_ring` samples after its own clip.
pub fn notes_end(s: &Session, t: &Track, most_ring: Samples) -> Samples {
    let sr = s.sample_rate;
    let props = RealTime::of(s, t);
    // Channel and pitch, start and end of each note, and whether it outlasts its clip.
    let mut notes: Vec<((u8, u8), i64, i64, bool)> = Vec::new();
    // Channel, pitch and tick of the note-off of each note that doesn't.
    let mut offs: Vec<((u8, u8), i64)> = Vec::new();
    for clip in t.clips().iter().filter(|c| !c.muted) {
        let ClipContent::Midi { sequence } = &clip.content else { continue };
        let base = s.tempo.samples_to_ticks(clip.start, sr);
        let clip_end = s.tempo.samples_to_ticks(clip.end(), sr);
        let latest = s.tempo.samples_to_ticks(clip.end().saturating_add(most_ring), sr);
        for n in sequence.notes.iter().map(|n| props.play(n)) {
            let start = base.saturating_add(n.start);
            let key = (props.channel(n.channel), n.pitch);
            if starts_before(s, start, clip_end, clip.end()) {
                let end = start.saturating_add(n.length);
                let past_clip = !starts_before(s, end, clip_end, clip.end().saturating_add(1));
                if !past_clip {
                    offs.push((key, end));
                }
                notes.push((key, start, end.min(latest), past_clip));
            }
        }
    }
    notes.sort_by_key(|n| (n.0, n.1));
    offs.sort_unstable();
    let mut last = 0;
    for (i, &(key, start, end, past_clip)) in notes.iter().enumerate() {
        // The next note of its pitch ends a note that outlasts its clip, and lasts longer itself.
        let replaced = past_clip && notes.get(i + 1).is_some_and(|next| next.0 == key && next.1 < end);
        // So does the note-off of any other note of its pitch, which counts itself.
        let next_off = offs.get(offs.partition_point(|&off| off <= (key, start)));
        let released = past_clip && next_off.is_some_and(|off| off.0 == key && off.1 < end);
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

/// End `voice` at `at` in the block, where the note's length or another note ends it at `tick`, unless a
/// live key holds it (its own release ends it then).
fn release_note(inst: &mut PluginSlot, notes: &mut ClipNotes, live: &mut LiveNotes, voice: Voice, at: usize, tick: i64) {
    // Live input plays on the first channel.
    if voice.channel == 0 && live.holds(voice.pitch) {
        live.clip_off_held_back(voice.pitch, at);
    } else if notes.strikes.iter().any(|n| n.voice == voice && n.at == at) {
        // Struck on this very sample: its note-off can't come first, or it would stay held.
        let start = notes.end(voice).map_or(tick, |e| e.start);
        notes.strike(Strike { at, voice, what: Struck::Off { start, tick } });
    } else {
        inst.plugin.note_off_channel(at, voice.channel, voice.pitch);
        if voice.channel == 0 {
            live.clip_note(voice.pitch, at, false);
        }
    }
    notes.release(voice);
}

/// The last note of each pitch that starts before `pos` in the clips, over by then or not: its velocity,
/// its end, and where its clip ends. By where it starts: a clip that starts first can hold the
/// later note. Only the `wanted` pitches on `channel`, and nothing from clips that are over by `since`.
fn last_started(
    s: &Session,
    t: &Track,
    pos: Samples,
    since: Samples,
    props: RealTime,
    channel: u8,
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
            if props.channel(n.channel) != channel
                || !wanted(n.pitch)
                || !starts_before(s, start, pos_tick, pos)
                || !starts_before(s, start, clip_end, clip.end())
            {
                continue;
            }
            let tick = start.saturating_add(n.length);
            let past_clip = tick > clip_end || s.tempo.tick_to_samples(tick, sr) > clip.end();
            *slot = Some((n.velocity, NoteEnd { clip: clip.id, start, tick, past_clip }, clip.end()));
        }
    }
    latest
}

/// Give `visit` the notes that still sound at `pos` although their clip ended there or before, with their
/// velocity. Not one that a later note of the same voice, starting before `until`, took over from.
fn ringing_past_clips(s: &Session, t: &Track, pos: Samples, until: Samples, props: RealTime, mut visit: impl FnMut(Voice, u8, NoteEnd)) {
    let sr = s.sample_rate;
    // Most songs have none, and a note that is over is quickly passed: so first which voices may
    // ring, and since when, and then only those, from the clips since then.
    let pos_tick = s.tempo.samples_to_ticks(pos, sr);
    let mut may = [0u128; CHANNELS];
    let mut since: Option<i64> = None;
    for clip in t.clips().iter().filter(|c| !c.muted && c.end() <= pos) {
        let ClipContent::Midi { sequence } = &clip.content else { continue };
        let left = pos_tick.saturating_sub(s.tempo.samples_to_ticks(clip.start, sr)).saturating_sub(1);
        for n in sequence.notes.iter().filter(|n| props.may_reach(n, left)) {
            let voice = props.voice(&props.play(n));
            if let Some(bits) = may.get_mut(usize::from(voice.channel)) {
                *bits |= 1u128 << (voice.pitch & 127);
            }
            since = Some(since.map_or(clip.start, |x| x.min(clip.start)));
        }
    }
    let Some(since) = since else { return };
    for (channel, pitches) in (0u8..).zip(may).filter(|(_, pitches)| *pitches != 0) {
        let latest = last_started(s, t, until, since, props, channel, |p| pitches & (1u128 << (p & 127)) != 0);
        let mut ringing = latest.map(|note| {
            note.filter(|(_, e, clip_end)| {
                *clip_end <= pos && s.tempo.tick_to_samples(e.start, sr) < pos && s.tempo.tick_to_samples(e.tick, sr) > pos
            })
            .map(|(velocity, e, _)| (velocity, NoteEnd { past_clip: true, ..e }))
        });
        end_released(s, t, pos, props, channel, &mut ringing);
        for (pitch, note) in (0u8..).zip(ringing) {
            if let Some((velocity, end)) = note {
                visit(Voice { channel, pitch }, velocity, end);
            }
        }
    }
}

/// Take out of `ringing`, by pitch on `channel`, the notes that another note of their pitch, one that ends within its clip, has ended before
/// `pos`: instruments end notes by pitch, so its note-off did.
fn end_released(s: &Session, t: &Track, pos: Samples, props: RealTime, channel: u8, ringing: &mut [Option<(u8, NoteEnd)>; PITCHES]) {
    let sr = s.sample_rate;
    let Some(first) = ringing.iter().flatten().map(|(_, e)| e.start).min() else { return };
    let since = s.tempo.tick_to_samples(first, sr);
    let pos_tick = s.tempo.samples_to_ticks(pos, sr);
    for clip in t.clips().iter().filter(|c| !c.muted && c.start < pos && c.end() >= since) {
        let ClipContent::Midi { sequence } = &clip.content else { continue };
        let base = s.tempo.samples_to_ticks(clip.start, sr);
        let clip_end = s.tempo.samples_to_ticks(clip.end(), sr);
        for n in sequence.notes.iter().map(|n| props.play(n)).filter(|n| props.channel(n.channel) == channel) {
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
    let mut found = Vec::new();
    ringing_past_clips(s, t, pos, until, props, |voice, _, end| {
        let Some(clip) = t.clips().iter().find(|c| c.id == end.clip) else { return };
        let ClipContent::Midi { sequence } = &clip.content else { return };
        let base = s.tempo.samples_to_ticks(clip.start, s.sample_rate);
        let same = |n: &Note| {
            let n = props.play(n);
            props.voice(&n) == voice && base.saturating_add(n.start) == end.start
        };
        found.extend(sequence.notes.iter().rposition(same).map(|at| (clip.id, at)));
    });
    found
}

/// Strike the notes that still sound at `pos` although their clip ended there or before.
fn chase_past_clips(s: &Session, t: &Track, pos: Samples, props: RealTime, notes: &mut ClipNotes) {
    ringing_past_clips(s, t, pos, pos.saturating_add(1), props, |voice, velocity, end| {
        notes.strike(Strike { at: 0, voice, what: Struck::On { velocity } });
        notes.hold(voice, end);
    });
}

/// Bring the held notes in line with the clips, which may have been edited since the notes began. A
/// note that is now longer or shorter gets its new end, also when it is in another clip now (a
/// consolidate) or was moved a little. One that was deleted or muted, or that is over by now, ends here.
fn follow_edits(s: &Session, t: &Track, pos: Samples, props: RealTime, inst: &mut PluginSlot, notes: &mut ClipNotes, live: &mut LiveNotes) {
    for (channel, held) in (0u8..).zip(*notes.held()).filter(|(_, held)| *held != 0) {
        follow_edits_on(s, t, pos, props, (channel, held), inst, notes, live);
    }
}

/// [`follow_edits`] of the pitches `held` on one channel.
// One call per channel in use from `follow_edits`, so a struct would only repack these.
#[allow(clippy::too_many_arguments)]
fn follow_edits_on(
    s: &Session,
    t: &Track,
    pos: Samples,
    props: RealTime,
    (channel, held): (u8, u128),
    inst: &mut PluginSlot,
    notes: &mut ClipNotes,
    live: &mut LiveNotes,
) {
    let sr = s.sample_rate;
    let held_end = |notes: &ClipNotes, pitch: u8| notes.end(Voice { channel, pitch });
    let mut found: [Option<NoteEnd>; PITCHES] = [None; PITCHES];
    for clip in t.clips().iter().filter(|c| !c.muted && notes.ends.iter().any(|(v, e)| v.channel == channel && e.clip == c.id)) {
        let ClipContent::Midi { sequence } = &clip.content else { continue };
        let base = s.tempo.samples_to_ticks(clip.start, sr);
        let clip_end = s.tempo.samples_to_ticks(clip.end(), sr);
        for n in &sequence.notes {
            let n = props.play(n);
            let start = base.saturating_add(n.start);
            if props.channel(n.channel) != channel
                || !held_end(notes, n.pitch).is_some_and(|e| e.clip == clip.id && e.start == start)
                || !starts_before(s, start, clip_end, clip.end())
                // A note that starts after `pos` does not sound there yet (the track's offset moved the clips).
                || event_sample(s, clip, start) >= pos
            {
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
    if pitches_in(held).any(|p| lost(&found, p)) {
        let latest = last_started(s, t, pos, Samples::MIN, props, channel, |p| held_end(notes, p).is_some() && lost(&found, p));
        for ((pitch, slot), note) in (0u8..).zip(&mut found).zip(latest) {
            // The same note is in the same clip, which may have moved, or in a new one at the same place, but for
            // the rounding of that clip's start. Another clip's note is not the one that sounds, also if it would
            // have rung on without it.
            let same = |e: &NoteEnd| held_end(notes, pitch).is_some_and(|held| held.clip == e.clip || held.start.abs_diff(e.start) <= 1);
            *slot = slot.or(note.map(|(_, e, _)| e).filter(same));
        }
    }
    for pitch in pitches_in(held) {
        let voice = Voice { channel, pitch };
        match found.get(usize::from(pitch)).copied().flatten().filter(|e| s.tempo.tick_to_samples(e.tick, sr) >= pos) {
            Some(end) => notes.hold(voice, end),
            None => release_note(inst, notes, live, voice, 0, i64::MIN),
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
            if matches!(piece.round, Round::Only | Round::First) || notes.holds(e.voice) {
                release_note(inst, notes, live, e.voice, e.at, e.tick);
            }
            continue;
        };
        // A note still ringing past the end of another clip stops here, so that its own end can't
        // cut this one.
        if let Some(old) = notes.end(e.voice).filter(|o| o.past_clip && o.clip != end.clip) {
            // Starting inside both, the later one already sounds.
            if piece.chase && old.start > end.start {
                continue;
            }
            let old_off = s.tempo.tick_to_samples(old.tick, s.sample_rate).saturating_sub(piece.block.start);
            release_note(inst, notes, live, e.voice, e.at.min(usize::try_from(old_off).unwrap_or(0)), old.tick.min(e.tick));
        }
        notes.strike(Strike { at: e.at, voice: e.voice, what: Struck::On { velocity } });
        notes.hold(e.voice, end);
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

/// Send note on/offs and controllers for MIDI clips overlapping the block, each on the MIDI channel
/// of the clip's note or controller. With `chase` (the first block after a start or seek), notes
/// already sounding at `pos` are struck at the block start too, so a chord that began before a
/// seek is heard rather than skipped until the next one.
///
/// `live` holds the notes played live on the same instrument, on its first channel. Instruments end
/// notes by pitch, so a clip note-off there is not sent while a live key holds that pitch: the key's
/// own release ends it. A note-off held back that way is told to `live`: when the key goes up earlier
/// in the same block, the note still lasts until the clip's note-off. `live` is also told where in
/// the block the clips strike and end pitches on that channel, so a key that goes up before a clip
/// strikes its pitch still ends its own note.
///
/// A note that starts in its clip sounds for its whole length, also when the clip ends first. The
/// next note of the same [`Voice`] from another clip ends it.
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
    // The pitches the clips hold on the channel live input plays, where this block starts.
    live.set_clip_start(pitches_in(notes.held().first().copied().unwrap_or(0)));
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
            if !touches(&n, &near) || usize::from(n.channel) >= CHANNELS {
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
                let event = NoteEvent { at: usize::try_from(at - block.start).unwrap_or(0), tick, voice: props.voice(&n), on: start, seq };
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
            if notes.end(event.voice).is_some_and(ends) {
                release_note(inst, notes, live, event.voice, event.at, event.tick);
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

/// Whether a note on `channel` that starts on the crowded sample `piece` before `at` ends there too, at `at` or later: a
/// pedal down at `at` waits for its note-off, whichever round that is in. As in `play_events`, any note-off of its pitch
/// ends it, also that of a note that started earlier.
fn ends_in_crowd(s: &Session, t: &Track, piece: Piece, props: RealTime, at: i64, channel: u8) -> bool {
    let mut around = [Around::default(); PITCHES];
    each_event(
        s,
        t,
        piece,
        props,
        |_| true,
        |event, _| {
            let Some(a) = around.get_mut(usize::from(event.voice.pitch)).filter(|_| event.voice.channel == channel) else { return true };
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
    for voice in notes.voices() {
        let Some(e) = notes.end(voice).filter(|e| e.tick <= last) else { continue };
        let off = s.tempo.tick_to_samples(e.tick, sr);
        if off < to {
            release_note(inst, notes, live, voice, usize::try_from(off - pos).unwrap_or(0), e.tick);
        }
    }
    // Before the controllers on its sample: a SysEx message can reset them.
    schedule_sysex(s, t, piece, props.delay, inst);
    // The controllers, then the notes that start. A pedal down on the tick where a note of this very
    // sample ends waits for that note's note-off, so that it doesn't sustain it.
    let crowded = round != Round::Only;
    // Few ticks fall on one sample, so going over the notes once for each is enough.
    let mut asked: [Option<((i64, u8), bool)>; 4] = [None; 4];
    for late in [false, true] {
        if late {
            notes.strike_all(inst, live);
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
            for c in sequence.ctrls.iter().filter(|c| c.tick >= 0 && usize::from(c.channel) < CHANNELS) {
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
                let channel = props.channel(c.channel);
                let ends_here = |n: &Strike| {
                    n.at == at && n.voice.channel == channel && matches!(n.what, Struck::Off { start, tick: end } if start < tick && tick <= end)
                };
                let mut waits = matches!(c.kind, CtrlKind::Cc(64)) && c.value >= 64;
                if waits && crowded {
                    waits = asked.iter().flatten().find(|a| a.0 == (tick, channel)).map(|a| a.1).unwrap_or_else(|| {
                        let ends = ends_in_crowd(s, t, piece, props, tick, channel);
                        asked.rotate_right(1);
                        asked[0] = Some(((tick, channel), ends));
                        ends
                    });
                } else if waits {
                    waits = notes.strikes.iter().any(ends_here);
                }
                if waits == late {
                    let message = ctrl_message(c.kind, c.value, props.transpose);
                    inst.plugin.midi(at, on_channel(message, c.channel));
                    if channel == 0 {
                        live.clip_controller(message, at);
                    }
                }
            }
        }
    }
    notes.strikes.clear();
}

/// Send the SysEx messages of the clips in the clip-time window of `piece`, by the rules of the controllers. A message
/// that its file split into packets is sent as one, where the last packet is. Only a hosted instrument takes any. One
/// from before the place playback starts at is not sent again.
fn schedule_sysex(s: &Session, t: &Track, piece: Piece, delay: i64, inst: &mut PluginSlot) {
    if !matches!(piece.round, Round::Only | Round::First) || !is_third_party(&inst.id) {
        return;
    }
    let Piece { from, to, block, .. } = piece;
    let pos = block.start;
    for clip in t.clips().iter().filter(|c| !c.muted && c.range().overlaps(&Range { start: from, end: to })) {
        let ClipContent::Midi { sequence } = &clip.content else { continue };
        if sequence.sysex.is_empty() {
            continue;
        }
        let base = s.tempo.samples_to_ticks(clip.start, s.sample_rate);
        // The window in clip ticks, one tick wider on each side so rounding never drops a message.
        let near = s.tempo.samples_to_ticks(from, s.sample_rate).saturating_sub(base).saturating_sub(1)
            ..=s.tempo.samples_to_ticks(to, s.sample_rate).saturating_sub(base).saturating_add(1);
        let mut rest = sequence.sysex.as_slice();
        while let Some((first, after)) = rest.split_first() {
            // F0 starts a message, and F7 packets go on with it until one ends in F7. An F7 packet on its own is no SysEx.
            let more = after.iter().take_while(|p| p.status == 0xF7).count();
            let packets = rest.get(..=more).unwrap_or(rest);
            rest = after.get(more..).unwrap_or(&[]);
            // A start trim hid what is before tick 0.
            if first.status != 0xF0 || first.tick < 0 {
                continue;
            }
            let Some(last) = packets.iter().position(|p| p.data.last() == Some(&0xF7)) else { continue };
            let Some(packets) = packets.get(..=last) else { continue };
            let Some(tick) = packets.last().map(|p| delayed_tick(p.tick, delay)).filter(|tick| near.contains(tick)) else { continue };
            let at = event_sample(s, clip, base.saturating_add(tick));
            if at >= from && at < to && at < clip.end() {
                let mut parts = std::iter::once(&[0xF0][..]).chain(packets.iter().map(|p| p.data.as_slice()));
                inst.plugin.sysex(usize::try_from(at - pos).unwrap_or(0), &mut parts);
            }
        }
    }
}

/// The track's offset moved the clips under the playhead: end what no clip has sounding at the new place, before
/// [`chase_controllers`] sends the controllers of that place. A pedal that is down there would hold those notes.
pub(crate) fn release_moved(s: &Session, t: &Track, pos: Samples, inst: &mut PluginSlot, notes: &mut ClipNotes, live: &mut LiveNotes) {
    let pos = pos.saturating_sub(midi_offset(s, t));
    follow_edits(s, t, pos, RealTime::of(s, t), inst, notes, live);
    // A live key or an audition that keeps one of them may let go in this block, and ends it then.
    tell_clip_notes(notes, live);
}

/// Tell `live` which pitches the clips hold on the channel it plays.
pub(crate) fn tell_clip_notes(notes: &ClipNotes, live: &mut LiveNotes) {
    live.set_clip_notes(pitches_in(notes.held().first().copied().unwrap_or(0)));
}

/// Whether the controller `message` at the tick `abs` (from the session start) goes out after the
/// other controllers and the note-ons of its sample: a pedal down on the tick where a note struck
/// and released on one sample ends ([`instant_note`], on `channel` when that is given).
fn follows_instant_note(s: &Session, t: &Track, message: [u8; 3], abs: i64, channel: Option<u8>) -> bool {
    let pedal_down = message[0] & 0xF0 == 0xB0 && message[1] == 64 && message[2] >= 64;
    pedal_down && instant_note(s, t, channel, |start, stop| start < abs && abs <= stop)
}

/// Whether the clips of `t` have a note struck and released on one sample (see [`schedule_notes`])
/// whose start and end ticks (from the session start) `ticks` picks, on `channel` when that is given.
fn instant_note(s: &Session, t: &Track, channel: Option<u8>, ticks: impl Fn(i64, i64) -> bool) -> bool {
    let sr = s.sample_rate;
    let RealTime { duration: dur, delay, .. } = RealTime::of(s, t);
    t.clips().iter().filter(|c| !c.muted).any(|c| {
        let ClipContent::Midi { sequence } = &c.content else { return false };
        let base = s.tempo.samples_to_ticks(c.start, sr);
        sequence.notes.iter().filter(|n| channel.is_none_or(|channel| n.channel == channel)).any(|n| {
            let start = base.saturating_add(delayed_tick(n.start, delay));
            let stop = start.saturating_add(((n.length as f64 * dur) as i64).max(1));
            ticks(start, stop) && event_sample(s, c, start) < c.end() && s.tempo.tick_to_samples(stop, sr).min(c.end()) <= event_sample(s, c, start)
        })
    })
}

/// A controller event as a MIDI 1.0 message on channel 1, with `transpose`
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

/// A channel-1 `message` ([`ctrl_message`]) on `channel` (0 to 15).
fn on_channel(mut message: [u8; 3], channel: u8) -> [u8; 3] {
    message[0] |= channel & 0x0F;
    message
}

const BEND: usize = 128;
const PRESSURE: usize = 129;
const PROGRAM: usize = 130;
const PROGRAM_BANK_MSB: usize = 131;
const PROGRAM_BANK_LSB: usize = 132;
pub(crate) const CHASE_PER_CHANNEL: usize = PROGRAM_BANK_LSB + 1;
const CHASE_SLOTS: usize = 16 * CHASE_PER_CHANNEL;

/// Set in [`ChaseEvent::order`] of an event that playback sends after the others of its sample
/// ([`follows_instant_note`]).
const AFTER_NOTES: usize = 1 << (usize::BITS - 1);

#[derive(Clone, Copy, Default)]
pub(crate) struct ChaseEvent {
    time: i64,
    order: usize,
    message: [u8; 3],
    /// A move of the clips skipped it: it was not played before.
    skipped: bool,
}

impl ChaseEvent {
    /// Where it comes in the order of playback.
    fn place(&self) -> (i64, usize) {
        (self.time, self.order)
    }

    /// Become `event` if that one comes later, or if there is none yet.
    fn keep_later(&mut self, event: ChaseEvent) {
        if self.order == 0 || event.place() > self.place() {
            *self = event;
        }
    }
}

/// Whether a channel that keeps its controller state takes this event again. Program change,
/// bank select, data entry and channel mode messages (CC 120 and up) could change a patch or cut notes.
pub(crate) fn replays_without_reset(kind: CtrlKind) -> bool {
    match kind {
        CtrlKind::PitchBend | CtrlKind::ChannelPressure => true,
        CtrlKind::Cc(n) => !matches!(n & 0x7F, 0 | 6 | 32 | 38 | 96..=101 | 120..),
        CtrlKind::PolyPressure(_) | CtrlKind::Program => false,
    }
}

/// Whether an event chooses a patch: a program change, or a bank select, which counts at the next program change.
pub(crate) fn chooses_patch(kind: CtrlKind) -> bool {
    matches!(kind, CtrlKind::Program | CtrlKind::Cc(0 | 32))
}

/// The last value each control change, pitch bend, channel pressure and program change had on
/// `t` before the clip-time position `pos`, as channel-1 messages: control changes in number
/// order (so bank select, CC 0 and 32, comes before the program), then bend, pressure and
/// program. A controller with no event before `pos` sends nothing, and the channel-mode
/// messages (CC 120-127) are never chased. Each value comes with the clip-time position of the
/// event that set it, so tracks sharing a channel can keep the latest one. Returns the control
/// changes that were given a value, bit `n` for CC `n`.
pub fn chase_events(s: &Session, t: &Track, pos: Samples, mut f: impl FnMut(Samples, [u8; 3])) -> u128 {
    const BEND: usize = 128;
    const PRESSURE: usize = 129;
    const PROGRAM: usize = 130;
    // MIDI Real-Time Properties: the delay moves the track's controllers as it does when they
    // are played (`clip_events`), so a value is in the past here when it was already sent.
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
                // Channel-mode messages (All Sound Off, Reset All Controllers, All Notes Off…)
                // are not values to restore, and sent in number order they would wipe the rest.
                CtrlKind::Cc(n) if n & 0x7F >= 120 => continue,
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
            f(at, ctrl_message(kind, value, 0));
            if slot < 128 {
                sent |= 1u128 << slot;
            }
        }
    }
    sent
}

/// Whether Reset All Controllers clears the value of this slot of [`ChaseEvent`]s (pitch bend,
/// channel pressure, mod wheel, expression and the pedals), as opposed to volume, pan and the like.
pub(crate) fn cleared_by_reset(slot: usize) -> bool {
    matches!(slot, BEND | PRESSURE | 1 | 11 | 64..=69)
}

/// The value Reset All Controllers gives a slot that it clears ([`cleared_by_reset`]).
fn default_message(slot: usize) -> Option<[u8; 3]> {
    cleared_by_reset(slot).then_some(match slot {
        BEND => [0xE0, 0, 64],
        PRESSURE => [0xD0, 0, 0],
        11 => [0xB0, 11, 127],
        cc => [0xB0, cc as u8, 0],
    })
}

pub(crate) fn chase_slot(kind: CtrlKind) -> Option<usize> {
    match kind {
        CtrlKind::Cc(n) => Some(usize::from(n & 0x7F)),
        CtrlKind::PitchBend => Some(BEND),
        CtrlKind::ChannelPressure => Some(PRESSURE),
        CtrlKind::Program => Some(PROGRAM),
        CtrlKind::PolyPressure(_) => None,
    }
}

/// Why [`chase_controllers`] sends the controllers again.
pub(crate) enum Chase {
    /// These channels start anew, bit `n` for channel `n + 1`.
    Reset(u16),
    /// Live input's channel needs a reset during an offset move. Keep sounding clip notes.
    RestoreAfterMove,
    /// The clips moved under the notes that sound: the first clip-time sample the old offset would have played next,
    /// and the delay in ticks ([`rtp_delay`]) they played with. Replay ordinary controllers and bends, restoring
    /// defaults for values that are ahead again or cleared by a skipped reset. The program and the banks are sent where
    /// the new place has others ([`drop_patch_it_has`]), but not where [`Chase::RestoreAfterMove`] sent them in this
    /// block (the last field): a newer bank may wait for the next program by now.
    Moved(Samples, i64, bool),
}

/// Reconcile the clip controllers at `pos`. Channels specified by [`Chase::Reset`] receive a
/// reset, then their latest values and recorded resets in playback order (on one sample too, see
/// [`follows_instant_note`]). Shared or omni
/// receivers therefore hear the latest event regardless of its MIDI channel.
///
/// A hosted instrument's other channels are not reset, but their latest bend, channel pressure and
/// ordinary controllers are sent again (those after the channel's last recorded reset): live input
/// plays on the first channel only, and a receiver that shares its controllers across channels
/// would otherwise keep the live value over what the clips set there.
///
/// The volume and the pan that a live source that is gone had set go back to MIDI's defaults
/// right after the reset ([`LiveNotes::restore_defaults`]), unless the clips give the first
/// channel a value for them: the replay follows, so a receiver that shares them ends on the
/// clips' value.
pub(crate) fn chase_controllers(
    s: &Session,
    t: &Track,
    pos: Samples,
    inst: &mut PluginSlot,
    last: &mut Vec<ChaseEvent>,
    why: Chase,
    live: &mut LiveNotes,
) {
    let multichannel = is_third_party(&inst.id);
    let (channels, moved_from, restored) = match why {
        Chase::Reset(channels) => (channels, None, false),
        Chase::RestoreAfterMove => (1, None, false),
        Chase::Moved(played_to, delay, restored) => (0, Some((played_to, delay)), restored),
    };
    let restoring_after_move = matches!(why, Chase::RestoreAfterMove);
    let reset = if multichannel { channels } else { channels & 1 };
    // Channels that keep their state: a hosted instrument's others, and all of them after a move.
    let kept = if multichannel || moved_from.is_some() { !channels } else { 0 };
    // During a move a built-in instrument has one set of resettable controllers, including the
    // reset itself. A value from any clip channel can keep a shared controller from defaulting.
    let state_channel = |channel, slot| if !multichannel && moved_from.is_some() && (slot == 121 || cleared_by_reset(slot)) { 0 } else { channel };
    for channel in (0..16u8).filter(|channel| reset & (1 << channel) != 0) {
        inst.plugin.midi(0, [0xB0 | channel, 121, 0]);
    }
    let pos = pos.saturating_sub(midi_offset(s, t));
    last.clear();
    last.resize_with(CHASE_SLOTS, ChaseEvent::default);
    // MIDI Real-Time Properties: the delay moves the track's controllers as it does when they
    // are played (`schedule_notes`), so a value is in the past here when it was already sent.
    let delay = rtp_delay(s, t.id);
    let sr = s.sample_rate;
    // Before the move, an event was played where the old delay had it.
    let played = |clip: &Clip, base: i64, tick: i64| {
        moved_from.is_some_and(|(played_to, delay)| event_sample(s, clip, base.saturating_add(delayed_tick(tick, delay))) < played_to.min(clip.end()))
    };
    let candidates = || {
        t.clips()
            .iter()
            .filter_map(|clip| {
                let ClipContent::Midi { sequence } = &clip.content else { return None };
                if clip.muted || clip.start >= pos {
                    return None;
                }
                let base = s.tempo.samples_to_ticks(clip.start, sr);
                let until = pos.min(clip.end());
                Some(sequence.ctrls.iter().filter_map(move |c| {
                    if c.tick < 0 || c.channel >= 16 {
                        return None;
                    }
                    // A live controller restore during a move still has clip notes to preserve.
                    if restoring_after_move && matches!(c.kind, CtrlKind::Cc(n) if matches!(n & 0x7F, 120 | 123..=127)) {
                        return None;
                    }
                    let tick = base.saturating_add(delayed_tick(c.tick, delay));
                    let at = event_sample(s, clip, tick);
                    let skipped = moved_from.is_some() && !played(clip, base, c.tick);
                    // The programs and banks that the instrument has already are dropped below, once the latest is known.
                    let sent = restored && (c.channel == 0 || !multichannel);
                    let patch = moved_from.is_some() && !sent && chooses_patch(c.kind);
                    // A reset is recorded for the filter below, not sent again.
                    if kept & (1 << c.channel) != 0 && !replays_without_reset(c.kind) && !patch && chase_slot(c.kind) != Some(121) {
                        return None;
                    }
                    (at < until).then_some((c, tick, at, skipped))
                }))
            })
            .flatten()
            .enumerate()
    };
    const HOLDING_PEDALS: [usize; 3] = [64, 66, 69];
    let mut skipped_pedal_ups = [[false; HOLDING_PEDALS.len()]; 16];
    // Without such a note no pedal down is sent late: asked once, not for every pedal down.
    let has_instant_notes = instant_note(s, t, None, |_, _| true);
    for (order, (c, tick, at, skipped)) in candidates() {
        let Some(slot) = chase_slot(c.kind) else { continue };
        let channel = usize::from(state_channel(c.channel, slot));
        if skipped && let Some(pedals) = skipped_pedal_ups.get_mut(channel) {
            for (lifted, pedal) in pedals.iter_mut().zip(HOLDING_PEDALS) {
                *lifted |= slot == 121 || (slot == pedal && c.value < 64);
            }
        }
        let index = channel * CHASE_PER_CHANNEL + slot;
        let message = ctrl_message(c.kind, c.value, 0);
        // Playback would have sent what the move skipped by now, after what live input set before. Of the programs and
        // banks not all are sent: see `drop_patches_it_has`.
        if skipped && (c.channel == 0 || !multichannel) && !chooses_patch(c.kind) {
            live.clip_controller(message, 0);
        }
        let late = has_instant_notes && follows_instant_note(s, t, message, tick, multichannel.then_some(c.channel));
        let order = order.saturating_add(1) | if late { AFTER_NOTES } else { 0 };
        if let Some(event) = last.get_mut(index)
            && (event.order == 0 || (at, order) > (event.time, event.order))
        {
            *event = ChaseEvent { time: at, order, message: on_channel(message, c.channel), skipped };
        }
    }
    for (channel, (row, pedals)) in
        last.as_chunks_mut::<CHASE_PER_CHANNEL>().0.iter_mut().zip(skipped_pedal_ups).enumerate().filter(|(ch, _)| kept & (1 << ch) != 0)
    {
        let reset = row.get_mut(121).map(std::mem::take).unwrap_or_default();
        if reset.order != 0 {
            // A reset the instrument already played cleared these older values. A skipped reset
            // owes the same defaults, sent individually so the channel keeps its other state.
            for (slot, event) in row.iter_mut().enumerate().filter(|(slot, _)| cleared_by_reset(*slot)) {
                // Live input may have set one that the clips have not.
                let set = event.order != 0 || channel == 0 && live.has_set(slot);
                if set && (event.time, event.order) < (reset.time, reset.order) {
                    *event = ChaseEvent::default();
                    if reset.skipped
                        && let Some(message) = default_message(slot)
                    {
                        *event = ChaseEvent { message: on_channel(message, channel as u8), ..reset };
                    }
                }
            }
        }
        // If a pedal went down again, release the voices it was holding before restoring it.
        for (lifted, pedal) in pedals.into_iter().zip(HOLDING_PEDALS) {
            if lifted && row.get(pedal).is_some_and(|event| event.order != 0 && event.message[2] >= 64) {
                inst.plugin.midi(0, [0xB0 | channel as u8, pedal as u8, 0]);
            }
        }
    }
    // A controller whose first value is ahead again gets its default before the replay.
    for clip in moved_from.iter().flat_map(|_| t.clips()).filter(|clip| !clip.muted) {
        let ClipContent::Midi { sequence } = &clip.content else { continue };
        let ahead = |tick| event_sample(s, clip, tick) >= pos.min(clip.end());
        let base = s.tempo.samples_to_ticks(clip.start, sr);
        for c in sequence.ctrls.iter().filter(|c| c.tick >= 0 && c.channel < 16) {
            let Some((slot, message)) = chase_slot(c.kind).and_then(|slot| Some((slot, default_message(slot)?))) else { continue };
            if let Some(event) = last.get_mut(usize::from(state_channel(c.channel, slot)) * CHASE_PER_CHANNEL + slot)
                && event.order == 0
                && played(clip, base, c.tick)
                && ahead(base.saturating_add(delayed_tick(c.tick, delay)))
            {
                *event = ChaseEvent { time: i64::MIN, order: 1, message: on_channel(message, c.channel), skipped: false };
            }
        }
    }
    // A newer Bank Select stays pending for the next Program Change. Recover the older
    // selection separately when it was overwritten, even when clips overlap in time.
    let mut needs_bank = [[false; 2]; 16];
    for (needed, slots) in needs_bank.iter_mut().zip(last.as_chunks::<CHASE_PER_CHANNEL>().0) {
        let Some(program) = slots.get(PROGRAM).filter(|program| program.order != 0) else { continue };
        for (needed, cc) in needed.iter_mut().zip([0, 32]) {
            *needed = slots.get(cc).is_some_and(|bank| bank.order != 0 && (bank.time, bank.order) > (program.time, program.order));
        }
    }
    if needs_bank.iter().flatten().any(|&needed| needed) {
        for (order, (c, _, at, skipped)) in candidates() {
            let (component, slot) = match c.kind {
                CtrlKind::Cc(0) => (0, PROGRAM_BANK_MSB),
                CtrlKind::Cc(32) => (1, PROGRAM_BANK_LSB),
                _ => continue,
            };
            let channel = usize::from(c.channel);
            if !needs_bank.get(channel).and_then(|parts| parts.get(component)).copied().unwrap_or(false) {
                continue;
            }
            let base = channel * CHASE_PER_CHANNEL;
            let Some(program) = last.get(base + PROGRAM).copied() else { continue };
            let order = order.saturating_add(1);
            if (at, order) < (program.time, program.order)
                && let Some(bank) = last.get_mut(base + slot)
                && (bank.order == 0 || at >= bank.time)
            {
                *bank = ChaseEvent { time: at, order, message: on_channel(ctrl_message(c.kind, c.value, 0), c.channel), skipped };
            }
        }
    }
    drop_patches_it_has(s, t, last, moved_from, multichannel, live);
    last.retain(|event| event.order != 0);
    last.sort_unstable_by_key(|event| (event.time, event.order));
    // The controllers the clips give the first channel a value for (every channel of an
    // instrument that has one part).
    let from_clips = last.iter().fold(0u128, |sent, event| {
        let [status, cc, _] = event.message;
        if status & 0xF0 == 0xB0 && (status & 0x0F == 0 || !multichannel) { sent | 1u128 << cc } else { sent }
    });
    live.restore_defaults(from_clips, inst.plugin.as_mut());
    for event in last {
        inst.plugin.midi(0, event.message);
    }
}

/// The program and the banks (CC 0 and CC 32) that the clips gave one channel.
#[derive(Clone, Copy, Default)]
struct Patch {
    program: ChaseEvent,
    /// The last banks before the program: it was chosen from these.
    banks: [ChaseEvent; 2],
    /// The last banks of all: they wait for the next program.
    waiting: [ChaseEvent; 2],
}

/// When the clips moved, [`drop_patch_it_has`] for each channel. What is left is sent, and takes the place of the program
/// and the banks of live input on the channel that it plays (on all, if the instrument has one part).
///
/// A hosted instrument may have one part for all channels, which can't be known here. So when a program is sent, the
/// latest one of all channels is sent too, after it, unless live input's is on top there.
fn drop_patches_it_has(
    s: &Session,
    t: &Track,
    last: &mut [ChaseEvent],
    moved_from: Option<(Samples, i64)>,
    multichannel: bool,
    live: &mut LiveNotes,
) {
    let Some((played_to, delay)) = moved_from else { return };
    let played = patches_before_move(s, t, played_to, delay);
    let rows = last.as_chunks_mut::<CHASE_PER_CHANNEL>().0;
    let live_plays = |channel: usize| channel == 0 || !multichannel;
    let has_patch_on_top = live.has_patch_on_top();
    let live_on_top = |channel| has_patch_on_top && live_plays(channel);
    let any_sent = rows.iter().zip(&played).enumerate().any(|(channel, (row, played))| needs_program(row, played, live_on_top(channel)));
    let latest = rows.iter().map(|row| row[PROGRAM].place()).filter(|(_, order)| any_sent && *order != 0).max();
    for (channel, (row, played)) in rows.iter_mut().zip(&played).enumerate() {
        if live_on_top(channel) || latest != Some(row[PROGRAM].place()) {
            drop_patch_it_has(row, played, live_on_top(channel));
        }
        for event in row.iter().filter(|event| live_plays(channel) && event.order != 0) {
            let [status, data1, _] = event.message;
            if ctrl_kind(status, data1).is_some_and(chooses_patch) {
                live.clip_controller(event.message, 0);
            }
        }
    }
}

/// What the clips had given each channel before they moved (`played_to` and `delay` as in [`Chase::Moved`]).
fn patches_before_move(s: &Session, t: &Track, played_to: Samples, delay: i64) -> [Patch; 16] {
    let mut patches = [Patch::default(); 16];
    // The programs first: only then it is known which banks came before them.
    for find_banks in [false, true] {
        let mut order = 0usize;
        for clip in t.clips().iter().filter(|clip| !clip.muted && clip.start < played_to) {
            let ClipContent::Midi { sequence } = &clip.content else { continue };
            let base = s.tempo.samples_to_ticks(clip.start, s.sample_rate);
            for c in sequence.ctrls.iter().filter(|c| c.tick >= 0) {
                order = order.saturating_add(1);
                let Some(patch) = patches.get_mut(usize::from(c.channel)) else { continue };
                let bank = match c.kind {
                    CtrlKind::Program => None,
                    CtrlKind::Cc(0) => Some((&mut patch.banks[0], &mut patch.waiting[0])),
                    CtrlKind::Cc(32) => Some((&mut patch.banks[1], &mut patch.waiting[1])),
                    _ => continue,
                };
                if bank.is_some() != find_banks {
                    continue;
                }
                let time = event_sample(s, clip, base.saturating_add(delayed_tick(c.tick, delay)));
                if time >= played_to.min(clip.end()) {
                    continue;
                }
                let event = ChaseEvent { time, order, message: on_channel(ctrl_message(c.kind, c.value, 0), c.channel), skipped: false };
                let Some((own, waiting)) = bank else {
                    patch.program.keep_later(event);
                    continue;
                };
                waiting.keep_later(event);
                if event.place() < patch.program.place() {
                    own.keep_later(event);
                }
            }
        }
    }
    patches
}

/// Whether a channel needs the program of its `row` after a move: another one than the clips gave it before (`played`), the
/// same one in another bank, or one that the move skipped, as playback would have sent it.
///
/// With `live_on_top`, what live input chose stays, and only what the move skipped goes over it.
fn needs_program(row: &[ChaseEvent; CHASE_PER_CHANNEL], played: &Patch, live_on_top: bool) -> bool {
    let program = row[PROGRAM];
    // Where a newer bank waits, the bank of the program is in a slot of its own.
    let other_bank = [[PROGRAM_BANK_MSB, 0], [PROGRAM_BANK_LSB, 32]].into_iter().zip(&played.banks).any(|(slots, played)| {
        let bank = slots.into_iter().filter_map(|slot| row.get(slot)).find(|bank| bank.order != 0);
        bank.is_some_and(|bank| bank.place() < program.place() && bank.message != played.message)
    });
    let other = other_bank || program.message != played.program.message;
    program.order != 0 && (program.skipped || other && !live_on_top)
}

/// After a move, leave out of a channel's `row` the program and the banks that the instrument has already, as a program
/// that comes again can cut notes. One that it needs ([`needs_program`]) is sent with its banks and then the waiting ones.
fn drop_patch_it_has(row: &mut [ChaseEvent; CHASE_PER_CHANNEL], played: &Patch, live_on_top: bool) {
    if needs_program(row, played, live_on_top) {
        return;
    }
    for slot in [PROGRAM, PROGRAM_BANK_MSB, PROGRAM_BANK_LSB] {
        if let Some(event) = row.get_mut(slot) {
            *event = ChaseEvent::default();
        }
    }
    for (slot, waiting) in [0, 32].into_iter().zip(&played.waiting) {
        if let Some(bank) = row.get_mut(slot).filter(|bank| !bank.skipped && (live_on_top || bank.message == waiting.message)) {
            *bank = ChaseEvent::default();
        }
    }
}

pub(crate) fn chase_scratch() -> Vec<ChaseEvent> {
    Vec::with_capacity(CHASE_SLOTS)
}

/// Session audio shared with a sample-playing instrument.
pub(crate) struct PoolSample(pub(crate) Arc<SourceAudio>);

pub(crate) fn sample_source(audio: &Arc<SourceAudio>) -> Arc<dyn SampleSource> {
    Arc::new(PoolSample(Arc::clone(audio)))
}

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

/// Hands an insert that plays an impulse response (the Convolution Reverb) the audio of its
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
pub(crate) fn sync_sample(track: TrackId, strip: &mut Strip, want: Option<&soundcraft_model::Insert>, s: &Session, offered: &mut Offered) {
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
        let shared = audio.map(|a| {
            offered.sample(track, a).unwrap_or_else(|| {
                offered.made_here();
                sample_source(a)
            })
        });
        inst.plugin.set_sample(shared.clone());
        offered.hand_back_sample(std::mem::replace(&mut strip.sample_source, shared));
    }
    strip.sample = audio.cloned();
}
