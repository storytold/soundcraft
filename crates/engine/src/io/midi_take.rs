//! MIDI played during a record pass, turned into MIDI clips.

use super::{Clip, Engine, Range, Samples, Session, TrackId, TrackKind};
use soundcraft_midi::ops::QuantizeOptions;
use soundcraft_midi::{CtrlEvent, CtrlKind, Note, Sequence, SysExEvent};
use soundcraft_model::{ClipId, MidiInput, Route};
use std::collections::{HashMap, HashSet};

mod merge;

/// A MIDI message played during a record pass, at its timeline position; or, with the status
/// [`MidiTakeEvent::LOST`], the point where the input queues dropped events; or, with
/// [`MidiTakeEvent::WRAP`], the point where loop recording went back to the start of the loop;
/// or, with [`MidiTakeEvent::SYSEX`], a System Exclusive message. Entries are in the order they
/// were played.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MidiTakeEvent {
    pub at: Samples,
    /// Index into the take's device names.
    pub device: u8,
    pub status: u8,
    pub data1: u8,
    pub data2: u8,
}

impl MidiTakeEvent {
    /// The `status` of an entry that marks dropped events: events of `device` (of every device
    /// when it is `u8::MAX`) were lost at `at`. Their note-offs may be among them, so the notes
    /// that device held end there.
    pub const LOST: u8 = 0xFF;

    /// The `status` of an entry that says loop recording went round: the entries after it were
    /// played in the next round of the loop. A key held across it sounds to the end of the loop
    /// and on from its start, also when its release is later on the timeline than its press.
    pub const WRAP: u8 = 0xFE;

    /// The `status` of a System Exclusive message: `data1 | data2 << 8` is the place of its bytes
    /// (`F0` … `F7`) in [`MidiTakeData::sysex`].
    pub const SYSEX: u8 = 0xF0;
}

/// What was played during a record pass: its entries, and the bytes of the SysEx messages
/// among them.
#[derive(Debug, Clone, Copy, Default)]
pub struct MidiTakeData<'a> {
    pub events: &'a [MidiTakeEvent],
    /// Each SysEx message from its `F0` to its `F7`, by the place a [`MidiTakeEvent::SYSEX`]
    /// entry names.
    pub sysex: &'a [Vec<u8>],
}

/// How a record pass went over its range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MidiPass {
    /// Once, from its start to its end. Positions only go forward: a release that is stamped
    /// earlier than its key press (the audio callback ran late) ends the note at the press.
    #[default]
    Linear,
    /// Loop recording: over the range again and again. `stopped` is where inside the loop the
    /// pass stopped: the keys still down end there. When that is not known they count as held
    /// to the end of the range. `marked`: the take has a [`MidiTakeEvent::WRAP`] entry at every
    /// round, as the audio engine writes them, and only those say that the loop went round (a
    /// release stamped before its press in one round is a late callback, as in a linear pass).
    /// A take without those entries is not `marked`: there a release earlier on the timeline
    /// than its key press is read as the loop having gone round.
    Loop { stopped: Option<Samples>, marked: bool },
}

/// What a record pass made of the MIDI that was played.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MidiTake {
    /// The clips made: one per track that received something, or, as the record mode says
    /// ([`MidiRecordStyle`]), a take per round of Loop Record or the clips that fill the gaps
    /// between the clips merged into.
    pub clips: Vec<ClipId>,
    /// Clips that were on the tracks already and that MIDI Merge recorded into.
    pub merged: Vec<ClipId>,
    /// Places within the pass where input was dropped ([`MidiTakeEvent::LOST`]): the take is
    /// incomplete when this is not zero.
    pub gaps: usize,
}

/// Whether a record pass would record MIDI: a record-enabled MIDI or instrument track exists.
pub fn records_midi(e: &Engine) -> bool {
    e.session().tracks.iter().any(records_midi_on)
}

fn records_midi_on(t: &soundcraft_model::Track) -> bool {
    t.mixer.record_arm && !t.inactive && matches!(t.kind, TrackKind::Instrument | TrackKind::Midi)
}

/// Capture the recording filter once per pass, indexed by the high nibble of a MIDI status.
fn midi_filter(s: &Session) -> [bool; 16] {
    std::array::from_fn(|kind| match kind {
        0x8 | 0x9 => s.edit.flag("midi.filter.notes"),
        0xA => s.edit.flag("midi.filter.poly_aftertouch"),
        0xB => s.edit.flag("midi.filter.cc"),
        0xC => s.edit.flag("midi.filter.program"),
        0xD => s.edit.flag("midi.filter.mono_aftertouch"),
        0xE => s.edit.flag("midi.filter.pitch_bend"),
        // What is played as 0xF0 in a take: System Exclusive (the other kinds never reach one).
        0xF => s.edit.flag("midi.filter.sysex"),
        _ => true,
    })
}

/// Whether a [`MidiTakeEvent::LOST`] entry for `lost` covers `device`.
fn lost_covers(lost: u8, device: u8) -> bool {
    lost == u8::MAX || lost == device
}

/// What one round of a record pass recorded on a track ([`recorded_rounds`]).
#[derive(Debug, Clone, Default, PartialEq)]
struct RoundTake {
    /// In ticks from the start of the range.
    seq: Sequence,
    /// Whether the track received new material in this round: a note, controller movement or SysEx message. The part of a key held over from the round before, a lone release, a sustain-type
    /// pedal let go (CC 64 to 69 below 64) or dropped input are not new material (a Loop Record
    /// take is made only for a round that received new MIDI). A controller that returns to rest
    /// (mod wheel to 0, pitch bend to centre) is a controller moved, and counts as new material.
    fresh: bool,
}

#[cfg(test)]
fn recorded_sequence(s: &Session, input: &MidiRecordInput, range: Range, pass: MidiPass, take: MidiTakeData<'_>, devices: &[String]) -> Sequence {
    let mut rounds = recorded_rounds(s, input, range, pass, (take, &[]), devices, false);
    rounds.swap_remove(0).seq
}

fn finish_sequence(seq: &mut Sequence) {
    // Everything played before the transport starts is at the start of the pass. A key tapped there
    // and pressed again would end its own longer note a tick later: that one stands for both.
    let longer: HashSet<_> = seq.notes.iter().filter(|n| n.length > 1).map(|n| (n.channel, n.pitch, n.start)).collect();
    seq.notes.retain(|n| n.length > 1 || !longer.contains(&(n.channel, n.pitch, n.start)));
    seq.sort();
}

/// What one track records of a take, worked out entry by entry, as the take builder does at Stop
/// (which reads the whole take at once). The record preview keeps one for each track while a pass
/// records and reads only what arrived since the last frame ([`Self::read`]); the keys still down
/// are worked out apart, for wherever the pass would stop ([`Self::held`]), so what working
/// out a frame costs does not grow with the take. It reads with the MIDI input and Input Filter the track had when the
/// pass started ([`MidiRecordInput`]), as the take does, and holds for the session's tempo and
/// sample rate as they were when it was made ([`Self::made_for`]): a change of one of them changes
/// the whole take. The notes are as played: Input Quantize moves them when the take is made, as where one goes depends on
/// the notes around it.
#[derive(Debug, Clone)]
pub struct MidiTakeBuilder {
    /// What the track records from, settled when the pass started.
    input: MidiRecordInput,
    range: Range,
    looped: bool,
    /// Whether a release earlier on the timeline than its press says that the loop went round.
    inferred: bool,
    /// What it was made for: see [`Self::made_for`].
    sample_rate: soundcraft_time::SampleRate,
    tempo: soundcraft_time::TempoMap,
    /// The tick of the start of the range, worked out once ([`Self::tick`]).
    origin: i64,
    /// The round of the loop being played: it goes up at every `WRAP`.
    round: u32,
    /// Whether a release earlier than its press was read as the loop going round in a take without
    /// marks: `round` does not count those.
    wrapped: bool,
    /// Keys down: (device, channel, pitch) -> (start tick, velocity, round, the sample the key
    /// was pressed at, which is before the range only for a key held into it). Whether the loop
    /// went round between a press and its release is judged by their samples: two positions a
    /// few samples apart may share a tick, and a press in the last samples of the range starts
    /// its note a tick earlier so that it plays.
    down: HashMap<(u8, u8, u8), (i64, u8, u32, Samples)>,
    /// The material recorded so far, in one sequence for the preview or split by marked round.
    takes: Vec<RoundTake>,
    split: bool,
    /// Entries read so far, also those past [`MAX_MIDI_TAKE_EVENTS`], which are left out.
    entries: usize,
}

/// How a note pressed in one round and released in a later one, or still down, is cut: see
/// [`close`].
#[derive(Clone, Copy)]
struct Rounds {
    looped: bool,
    inferred: bool,
    split: bool,
    /// The tick of the end of the range.
    end_tick: i64,
}

impl MidiTakeBuilder {
    /// Nothing read yet for the track of `input` in a pass over `range` that runs as `pass` (where a loop pass stops does
    /// not matter here: see [`Self::held`]).
    pub fn new(s: &Session, input: &MidiRecordInput, range: Range, pass: MidiPass) -> MidiTakeBuilder {
        MidiTakeBuilder {
            input: input.clone(),
            range,
            looped: matches!(pass, MidiPass::Loop { .. }),
            inferred: matches!(pass, MidiPass::Loop { marked: false, .. }),
            sample_rate: s.sample_rate,
            tempo: s.tempo.clone(),
            origin: s.tempo.samples_to_ticks(range.start, s.sample_rate),
            round: 0,
            wrapped: false,
            down: HashMap::new(),
            takes: vec![RoundTake::default()],
            split: false,
            entries: 0,
        }
    }

    /// Whether what was read still holds for the track of `input` in a pass over `range` that runs
    /// as `pass`, with the session `s`: the same input, range and kind of pass, and the same tempo
    /// and sample rate. Other changes to the session (a fader, automation written while the pass
    /// records, the MIDI Input Filter, which the next pass takes up) do not concern the take.
    pub fn made_for(&self, s: &Session, input: &MidiRecordInput, range: Range, pass: MidiPass) -> bool {
        self.input == *input
            && self.range == range
            && self.looped == matches!(pass, MidiPass::Loop { .. })
            && self.inferred == matches!(pass, MidiPass::Loop { marked: false, .. })
            && self.sample_rate == s.sample_rate
            && self.tempo == s.tempo
    }

    /// Entries read so far.
    pub fn entries(&self) -> usize {
        self.entries
    }

    /// Whether loop recording went round in what was read.
    pub fn went_round(&self) -> bool {
        self.round > 0
    }

    /// The notes that ended so far (in no particular order) and the controllers. The keys still
    /// down are not among them: [`Self::held`].
    pub fn sequence(&self) -> &Sequence {
        &self.takes[0].seq
    }

    /// The tick of the sample `at`, from the start of the range. `s` has the tempo and sample rate
    /// the builder was made for ([`Self::made_for`]), so the tick of the start is worked out once.
    fn tick(&self, s: &Session, at: Samples) -> i64 {
        s.tempo.samples_to_ticks(at, s.sample_rate).saturating_sub(self.origin).max(0)
    }

    fn rounds(&self, s: &Session) -> Rounds {
        Rounds { looped: self.looped, inferred: self.inferred, split: self.split, end_tick: self.tick(s, self.range.end).max(1) }
    }

    /// Read `events`, the entries of the take that follow those read so far. `devices` names the
    /// devices by [`MidiTakeEvent::device`].
    pub fn read(&mut self, s: &Session, events: &[MidiTakeEvent], devices: &[String]) {
        self.read_take(s, MidiTakeData { events, sysex: &[] }, devices);
    }

    /// [`Self::read`] for entries that may be System Exclusive messages: `take` has the entries
    /// that follow those read so far, and the bytes of the messages they name. A message has no
    /// channel: the track keeps those of the device its input listens to (of every device, when it
    /// listens to all), whatever channel it is set to, unless the Input Filter keeps SysEx out.
    /// A message inside the last samples of the range stays where it plays, as a controller does.
    pub fn read_take(&mut self, s: &Session, take: MidiTakeData<'_>, devices: &[String]) {
        self.read_rounds(s, take, devices, &[]);
    }

    fn read_rounds(&mut self, s: &Session, take: MidiTakeData<'_>, devices: &[String], sysex_rounds: &[u32]) {
        let events = take.events;
        let room = MAX_MIDI_TAKE_EVENTS.saturating_sub(self.entries);
        self.entries = self.entries.saturating_add(events.len());
        let range = self.range;
        let filter = self.input.filter;
        let input = MidiInput::of(&self.input.route);
        let rounds = self.rounds(s);
        // The last tick a note can start at and still be played: a key pressed within the last
        // samples of the range may round to the tick of its end, where the clip no longer plays.
        let last_start = rounds.end_tick.saturating_sub(1).max(0);
        let last_round = self.round.saturating_add(if self.split && !sysex_rounds.is_empty() {
            events.iter().take(room).filter(|e| e.status == MidiTakeEvent::WRAP).count() as u32
        } else {
            0
        });
        for e in events.iter().take(room) {
            // The mark sits at the end of the loop, which is the end of the range.
            if e.status == MidiTakeEvent::WRAP {
                self.round = self.round.saturating_add(1);
                continue;
            }
            if e.status == MidiTakeEvent::SYSEX {
                let index = usize::from(u16::from_le_bytes([e.data1, e.data2]));
                if !filter[usize::from(e.status >> 4)]
                    && e.at >= range.start
                    && e.at < range.end
                    && input.device.is_none_or(|d| devices.get(usize::from(e.device)).is_some_and(|name| name == d))
                    && let Some(msg) = take.sysex.get(index)
                    && let Some((&status, data)) = msg.split_first().filter(|(status, _)| **status == MidiTakeEvent::SYSEX)
                {
                    let tick = self.tick(s, e.at).min(last_start);
                    let round = sysex_rounds.get(index).map_or(self.round, |&round| round.min(last_round));
                    let round = take_round(&mut self.takes, self.split, round);
                    round.seq.sysex.push(SysExEvent { tick, status, data: data.to_vec() });
                    round.fresh = true;
                }
                continue;
            }
            // Loss and wrap markers belong to the pass regardless of channel or filter.
            let channel = e.status & 0x0F;
            if e.status != MidiTakeEvent::LOST
                && (filter[usize::from(e.status >> 4)] || !input.accepts(devices.get(usize::from(e.device)).map(String::as_str), channel))
            {
                continue;
            }
            if e.at < range.start {
                // Before the range (the pre-roll, or before the punch-in): a key pressed there and
                // still down when the range starts is recorded from the start of the range, "the
                // start of the note is quantized to the punch-in point" (Reference Guide p.822).
                // An entry there that ends a note pressed in the range is a late callback, as below.
                if self.round > 0 || held_into_range(e, &mut self.down, range.start) {
                    continue;
                }
            }
            if e.at >= range.end {
                continue;
            }
            let at = self.tick(s, e.at);
            let round = self.round;
            let takes = &mut self.takes;
            let end_note = |takes: &mut Vec<RoundTake>, key, open, release| {
                close(rounds, key, open, (at, release), (round, e.at), |slot, note| {
                    let take = take_round(takes, rounds.split, slot);
                    take.seq.notes.push(note);
                    take.fresh |= slot == 0 && open.3 < range.start;
                })
            };
            if e.status == MidiTakeEvent::LOST {
                let ended: Vec<(u8, u8, u8)> = self.down.keys().copied().filter(|k| lost_covers(e.device, k.0)).collect();
                for key in ended {
                    if let Some(open) = self.down.remove(&key) {
                        self.wrapped |= end_note(takes, key, open, 64);
                    }
                }
                continue;
            }
            let (d1, d2) = (e.data1 & 0x7F, e.data2 & 0x7F);
            let key = (e.device, channel, d1);
            // Like a note start, a controller in the last samples of the range stays where it plays.
            let ctrl = |kind, value| CtrlEvent { tick: at.min(last_start), channel, kind, value };
            let moved = match e.status & 0xF0 {
                0x90 if d2 > 0 => {
                    // The same key again without a release: the first note ends here.
                    if let Some(open) = self.down.insert(key, (at.min(last_start), d2, round, e.at.max(range.start))) {
                        self.wrapped |= end_note(takes, key, open, 64);
                    }
                    take_round(takes, rounds.split, round).fresh = true;
                    None
                }
                0x80 | 0x90 => {
                    if let Some(open) = self.down.remove(&key) {
                        let release = if e.status & 0xF0 == 0x80 { d2 } else { 64 };
                        self.wrapped |= end_note(takes, key, open, release);
                    }
                    None
                }
                0xA0 => Some(ctrl(CtrlKind::PolyPressure(d1), i32::from(d2))),
                0xB0 => Some(ctrl(CtrlKind::Cc(d1), i32::from(d2))),
                0xC0 => Some(ctrl(CtrlKind::Program, i32::from(d1))),
                0xD0 => Some(ctrl(CtrlKind::ChannelPressure, i32::from(d1))),
                0xE0 => Some(ctrl(CtrlKind::PitchBend, (i32::from(d2) << 7 | i32::from(d1)) - 8192)),
                _ => None,
            };
            if let Some(ctrl) = moved {
                let take = take_round(takes, rounds.split, round);
                take.seq.ctrls.push(ctrl);
                // A sustain-type pedal let go is not new material.
                take.fresh |= !matches!(ctrl.kind, CtrlKind::Cc(64..=69)) || d2 >= 64;
            }
        }
    }

    /// The keys still down, as notes, if the pass stopped now as `pass` says. A loop pass stops
    /// somewhere inside the loop: the keys end there, in the round the stop is in. Otherwise, or
    /// when nothing says where it stopped, they are held to the end of the range, in the round
    /// that was playing (after a round or more, that is the whole loop). Costs as much as there
    /// are keys down, however long the take is.
    pub fn held(&self, s: &Session, pass: MidiPass) -> Vec<Note> {
        let mut notes = Vec::new();
        self.held_notes(s, pass, |_, note, _| notes.push(note));
        notes
    }

    fn held_notes(&self, s: &Session, pass: MidiPass, mut emit: impl FnMut(u32, Note, bool)) {
        // A take cut at the event cap may have lost the marks of its last rounds: the stop
        // position belongs to a round the entries that are left do not reach, and is not used.
        let stop_at = match pass {
            MidiPass::Loop { stopped: Some(at), .. } if self.entries <= MAX_MIDI_TAKE_EVENTS => Some(at.clamp(self.range.start, self.range.end)),
            _ => None,
        };
        let rounds = self.rounds(s);
        let end = stop_at.map_or(rounds.end_tick, |at| self.tick(s, at));
        // Stopped before the loop began, in its pre-roll: a key pressed there was not heard in the loop,
        // unless the pass went round first (by a mark, or a release read as the loop going round).
        let before_loop = self.round == 0 && !self.wrapped && stop_at == Some(self.range.start);
        for (key, open) in &self.down {
            if before_loop && open.3 < self.range.start {
                continue;
            }
            close(rounds, *key, *open, (end, 64), (self.round, stop_at.unwrap_or(self.range.end)), |round, note| {
                emit(round, note, round == 0 && open.3 < self.range.start);
            });
        }
    }
}

/// The take a round writes to: its own when split, otherwise the single piled take.
fn take_round(takes: &mut Vec<RoundTake>, split: bool, round: u32) -> &mut RoundTake {
    let i = if split { round as usize } else { 0 };
    if i >= takes.len() {
        takes.resize_with(i + 1, RoundTake::default);
    }
    &mut takes[i]
}

fn recorded_rounds(
    s: &Session,
    input: &MidiRecordInput,
    range: Range,
    pass: MidiPass,
    (take, sysex_rounds): (MidiTakeData<'_>, &[u32]),
    devices: &[String],
    split: bool,
) -> Vec<RoundTake> {
    let mut b = MidiTakeBuilder::new(s, input, range, pass);
    b.split = split && matches!(pass, MidiPass::Loop { marked: true, .. });
    b.read_rounds(s, take, devices, sysex_rounds);
    let mut takes = std::mem::take(&mut b.takes);
    b.held_notes(s, pass, |round, note, fresh| {
        let take = take_round(&mut takes, b.split, round);
        take.seq.notes.push(note);
        take.fresh |= fresh;
    });
    // The round the pass stopped in is there even when nothing was played in it.
    take_round(&mut takes, b.split, b.round);
    for t in &mut takes {
        finish_sequence(&mut t.seq);
    }
    takes
}

/// End the note of `key`, pressed as `open` says (start tick, velocity, round, sample), at the
/// tick `end` with the release velocity `release`, in the round `round` at the sample `end_at`.
/// A pass in a line never goes round, and neither does a loop pass between two entries of one
/// round when its rounds are marked: a release stamped before its press ends the note at the
/// press (a note is at least a tick long). Otherwise a key held while the pass went round is two
/// notes (see [`recorded_sequence`]). Returns whether the pass went round in between.
fn close(
    r: Rounds,
    (_, channel, pitch): (u8, u8, u8),
    (start, velocity, since, pressed): (i64, u8, u32, Samples),
    (end, release): (i64, u8),
    (round, end_at): (u32, Samples),
    mut emit: impl FnMut(u32, Note),
) -> bool {
    let note = |start: i64, end: i64, release: u8| Note {
        pitch,
        velocity,
        release_velocity: release,
        channel,
        start,
        length: end.saturating_sub(start).max(1),
    };
    let rounds = round.saturating_sub(since);
    if !r.looped || (rounds == 0 && (end_at >= pressed || !r.inferred)) {
        emit(since, note(start, end, release));
        return false;
    }
    // The pass went round between the key press and the release (loop recording goes back to the
    // start of the loop): the capture said so, or the release is earlier on the timeline than the
    // press. The note is held to the end of the pass and goes on from its start, as it was played.
    // Held for a whole round or more, it covers the loop: the second note then ends where the
    // first begins, so the two do not overlap.
    emit(since, note(start, r.end_tick, 64));
    if r.split {
        for middle in since.saturating_add(1)..round {
            emit(middle, note(0, r.end_tick, 64));
        }
        if end > 0 {
            emit(round, note(0, end, release));
        }
        return true;
    }
    let end = if rounds > 1 || (rounds == 1 && end_at >= pressed) { start } else { end };
    if end > 0 {
        emit(round, note(0, end, release));
    }
    true
}

/// Follow the keys pressed and released before a record range starts, in `down` (as the take
/// builder keeps them: start tick, velocity, round, the sample the key was pressed at, which for
/// these keys alone is before `start`). A key still down when the range starts goes on from its
/// first tick; one released before it, or whose device lost input, leaves nothing. Returns
/// false when `e` is left to the range: a lost-input entry (for the keys pressed in the range),
/// or an entry for a key pressed in the range, stamped early by a late audio callback.
fn held_into_range(e: &MidiTakeEvent, down: &mut HashMap<(u8, u8, u8), (i64, u8, u32, Samples)>, start: Samples) -> bool {
    if e.status == MidiTakeEvent::LOST {
        down.retain(|k, open| open.3 >= start || !lost_covers(e.device, k.0));
        return false;
    }
    let channel = e.status & 0x0F;
    let key = (e.device, channel, e.data1 & 0x7F);
    let note = matches!(e.status & 0xF0, 0x80 | 0x90);
    if note && down.get(&key).is_some_and(|open| open.3 >= start) {
        return false;
    }
    match e.status & 0xF0 {
        0x90 if e.data2 & 0x7F > 0 => {
            down.insert(key, (0, e.data2 & 0x7F, 0, e.at));
        }
        0x80 | 0x90 => {
            down.remove(&key);
        }
        _ => {}
    }
    true
}

/// Most events of one MIDI record pass that are kept.
pub const MAX_MIDI_TAKE_EVENTS: usize = 1 << 20;

/// Turn the MIDI played during a record pass that went once over `range` into a clip on every
/// MIDI and instrument track that is record-enabled now, each taking the events of its MIDI input
/// (device and channel). `devices` names the devices by [`MidiTakeEvent::device`]. A track that
/// received nothing gets no clip. One undo step ("MIDI Recording"); with `same_pass` the clips join the step the audio takes of this pass already
/// made ("Record"). The result says where input was dropped
/// during the pass.
pub fn add_midi_recording(e: &mut Engine, range: Range, events: &[MidiTakeEvent], devices: &[String], same_pass: bool) -> MidiTake {
    let inputs = midi_record_inputs(e);
    add_midi_recording_from(e, range, MidiPass::Linear, events, devices, &inputs, same_pass)
}

/// Input, message kinds and Input Quantize selected for a track at the start of a MIDI record pass.
#[derive(Clone, Debug, PartialEq)]
pub struct MidiRecordInput {
    track: TrackId,
    route: Route,
    filter: [bool; 16],
    /// Input Quantize, when it is on.
    quantize: Option<QuantizeOptions>,
}

impl MidiRecordInput {
    /// The track that records it.
    pub fn track(&self) -> TrackId {
        self.track
    }
}

/// The MIDI inputs of the record-enabled MIDI and instrument tracks, to keep from the start of a
/// record pass and hand to [`add_midi_recording_from`] at its end.
///
/// Rust callers that stored or unpacked `(TrackId, Route)` pairs should keep the returned
/// `Vec<MidiRecordInput>` intact and pass it by slice. The pairs alone cannot recover the filter
/// in effect at pass start. The `setup.midi_input_filter` command still accepts `filter` and `allow`.
pub fn midi_record_inputs(e: &Engine) -> Vec<MidiRecordInput> {
    let s = e.session();
    let filter = midi_filter(s);
    let quantize = crate::cmd::event_more::input_quantize_options(s);
    let input = |t: &soundcraft_model::Track| MidiRecordInput { track: t.id, route: t.mixer.input.clone(), filter, quantize };
    s.tracks.iter().filter(|t| records_midi_on(t)).map(input).collect()
}

/// Input Quantize `seq`, recorded over `range`, to the grid of the session: a clip may start between two of its lines.
/// Returns the notes as played, for Restore Performance, when any moved. These stay where they were played:
/// - a note at the very start, which may be a key held into the range or around the loop, and the end of one held to its
///   end;
/// - a note the grid would take out of the clip, where it does not play;
/// - of several notes of one pitch that go to the same line, or past each other, all but the nearest.
fn input_quantized(s: &Session, range: Range, opts: &QuantizeOptions, seq: &mut Sequence) -> Option<Sequence> {
    let played = seq.clone();
    quantize_notes(s, range, opts, &played.notes, &mut seq.notes, |_, _| true);
    seq.sort();
    (*seq != played).then_some(played)
}

/// Move notes in place, keeping their indices paired with the notes as played.
fn quantize_notes(s: &Session, range: Range, opts: &QuantizeOptions, played: &[Note], notes: &mut [Note], can_move: impl Fn(i64, i64) -> bool) {
    let base = s.tempo.samples_to_ticks(range.start, s.sample_rate);
    let length = s.tempo.samples_to_ticks(range.end, s.sample_rate).saturating_sub(base);
    let on_grid = |n: &Note| {
        let mut moved = Note { start: n.start.saturating_add(base), ..*n };
        soundcraft_midi::ops::quantize(std::slice::from_mut(&mut moved), opts);
        moved.start = moved.start.saturating_sub(base);
        if n.start == 0 || !(0..length).contains(&moved.start) || !can_move(n.start, moved.start) {
            return *n;
        }
        // One held to the end of the clip still ends there, and one moved later ends there at the latest.
        if n.end() >= length || moved.end() > length {
            moved.length = length.saturating_sub(moved.start);
        }
        moved
    };
    notes.iter_mut().for_each(|n| *n = on_grid(n));
    let mut keys: HashMap<u8, Vec<usize>> = HashMap::new();
    for (i, n) in played.iter().enumerate() {
        keys.entry(n.pitch).or_default().push(i);
    }
    for key in keys.values() {
        keep_repeats_apart(played, notes, key);
    }
}

/// Of the notes at `key` in `played` and `notes`, all of one pitch and in the order they start in `played`: keep each one
/// that ended before another began ahead of it in `notes` too. A release ends whatever sounds at its pitch, on any
/// channel, so a note moved later would cut off the next one. Notes that sounded together as played (from two devices or
/// two rounds of a loop) may still do so.
fn keep_repeats_apart(played: &[Note], notes: &mut [Note], key: &[usize]) {
    let mut by_end = key.to_vec();
    by_end.sort_by_key(|&i| played[i].end());
    // Putting a note back only ever moves an earlier one earlier and a later one later, so this ends.
    loop {
        // For each note, the one that starts last now among those that ended before it.
        let mut ended = by_end.iter().copied().peekable();
        let mut latest: Option<usize> = None;
        let mut pairs = Vec::new();
        for &b in key {
            while let Some(a) = ended.next_if(|&a| played[a].end() <= played[b].start) {
                latest = latest.filter(|&l| notes[l].start > notes[a].start).or(Some(a));
            }
            pairs.extend(latest.map(|a| (a, b)));
        }
        let mut settled = true;
        for (a, b) in pairs.into_iter().rev() {
            while notes[a].start >= notes[b].start {
                let moved = |i: usize| notes[i].start.abs_diff(played[i].start);
                let stays = if moved(a) <= moved(b) { b } else { a };
                notes[stays] = played[stays];
                settled = false;
            }
        }
        if settled {
            break;
        }
    }
    // End each note by the first start among those that began after it ended.
    let mut later = key.iter().rev().copied().peekable();
    let mut first = i64::MAX;
    for &a in by_end.iter().rev() {
        while let Some(b) = later.next_if(|&b| played[b].start >= played[a].end()) {
            first = first.min(notes[b].start);
        }
        notes[a].length = notes[a].length.min(first.saturating_sub(notes[a].start)).max(1);
    }
}

/// [`add_midi_recording`] for the tracks that were in record when the pass started, with the MIDI
/// inputs they had then (`inputs`, from [`midi_record_inputs`]), and for a pass that went over
/// `range` as `pass` says. What a pass records is settled when it starts: a track listed takes
/// the events of that input for the whole pass, so changing the filter, device or channel while recording
/// does not throw away what it already recorded, and neither does taking it out of record. Input
/// Quantize applies as it was then too, and keeps the notes as played for Restore Performance. A
/// track that is not listed gets nothing, also when it was record-enabled during the pass: it
/// would get what was played before that, and the caller that waits for the end of the take
/// decides whether to wait by this same list.
pub fn add_midi_recording_from(
    e: &mut Engine,
    range: Range,
    pass: MidiPass,
    events: &[MidiTakeEvent],
    devices: &[String],
    inputs: &[MidiRecordInput],
    same_pass: bool,
) -> MidiTake {
    add_midi_take(e, range, pass, MidiTakeData { events, sysex: &[] }, devices, inputs, same_pass)
}

/// [`add_midi_recording_from`] for a take that may hold SysEx messages (`take`). Each track keeps
/// the messages of the device its input listens to at their positions, unless Setup › MIDI ›
/// Input Filter keeps SysEx out; a pass that played only SysEx still makes a clip.
pub fn add_midi_take(
    e: &mut Engine,
    range: Range,
    pass: MidiPass,
    take: MidiTakeData<'_>,
    devices: &[String],
    inputs: &[MidiRecordInput],
    same_pass: bool,
) -> MidiTake {
    record_midi(e, range, pass, (take, &[]), devices, inputs, Write::Piled { same_pass })
}

/// How MIDI Merge Release mode writes controllers recorded in MIDI Merge mode. It applies to the
/// continuous controllers: control changes, pitch bend and channel (mono) aftertouch. Program
/// changes and polyphonic aftertouch are merged as they are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeRelease {
    /// Old values of a moved controller give way from its first to its last new value; after
    /// that they play on.
    #[default]
    LatchUntilNextEvent,
    /// Old values give way from the first new value until the pass stops; in a loop pass the last
    /// value holds over the later rounds.
    Latch,
}

impl MergeRelease {
    pub const ALL: [Self; 2] = [Self::Latch, Self::LatchUntilNextEvent];

    /// The text shown for the mode.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Latch => "Latch",
            Self::LatchUntilNextEvent => "Latch Until Next Event",
        }
    }

    /// The command and settings identifier of the mode.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Latch => "latch",
            Self::LatchUntilNextEvent => "latch_until_next_event",
        }
    }

    /// The mode an identifier names.
    pub fn parse(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.id() == id)
    }
}

/// How the MIDI of a record pass is written into the tracks: the record mode it ran in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MidiRecordStyle {
    /// Loop Record: every round of the loop in which a track received new material is a take of
    /// its own, the length of the loop, replacing what the loop covers without deleting it: the
    /// first on the track's playlist, each further one on a new playlist that becomes the
    /// track's. MIDI Merge has no effect.
    pub loop_record: bool,
    /// MIDI Merge, round by round of the pass (one entry for a pass that did not loop): on, what
    /// was played is merged into the MIDI already on the track; off, it replaces what the range
    /// covers. A round past the last entry has the last entry's state; none at all is off.
    pub merge: Vec<bool>,
    /// How merged controllers are written.
    pub release: MergeRelease,
    /// The pass also recorded audio, whose takes already made its undo step: the MIDI joins it.
    pub same_pass: bool,
    /// Where a pass punched in while the loop was playing started (where the audio engine's
    /// playhead stood when it began): its first round covers only from there, so a replacing
    /// first round leaves what lies before the punch-in point. Should the point be the UI's own
    /// playhead instead (used when the audio engine did not say), which may lag behind, the round
    /// starts no later than the first thing it recorded.
    pub punched_in: Option<Samples>,
}

impl MidiRecordStyle {
    /// Whether MIDI Merge was on in `round`.
    fn merges(&self, round: usize) -> bool {
        !self.loop_record && self.merge.get(round).or(self.merge.last()).copied().unwrap_or(false)
    }
}

/// [`add_midi_recording_from`], recorded as `style` says ([`MidiRecordStyle`]). A loop pass is
/// taken round by round: with MIDI Merge each round is merged into the track in turn, so what
/// was played in a round counts as already there for the next (drum machine style loop
/// recording). Without it the last round that received new material replaces the range, and a
/// round with nothing new played changes nothing (each later take replaces the one before it).
/// The pass is one undo step, with every take
/// and playlist it made. `sysex_rounds` gives the round where each message in `take.sysex`
/// began. When there is no corresponding entry, the take's wrap marks give its round.
pub fn add_midi_recording_with(
    e: &mut Engine,
    range: Range,
    pass: MidiPass,
    take: (MidiTakeData<'_>, &[u32]),
    devices: &[String],
    inputs: &[MidiRecordInput],
    style: &MidiRecordStyle,
) -> MidiTake {
    record_midi(e, range, pass, take, devices, inputs, Write::Styled(style))
}

/// How [`record_midi`] writes a pass.
enum Write<'a> {
    /// Every round of the pass in one clip that replaces the range ([`add_midi_recording_from`]).
    Piled { same_pass: bool },
    /// As the record mode says ([`add_midi_recording_with`]).
    Styled(&'a MidiRecordStyle),
}

fn record_midi(
    e: &mut Engine,
    range: Range,
    pass: MidiPass,
    take: (MidiTakeData<'_>, &[u32]),
    devices: &[String],
    inputs: &[MidiRecordInput],
    write: Write<'_>,
) -> MidiTake {
    let (style, same_pass) = match write {
        Write::Piled { same_pass } => (None, same_pass),
        Write::Styled(style) => (Some(style), style.same_pass),
    };
    let events = take.0.events;
    let before = e.session_arc();
    let mut out = MidiTake::default();
    if range.len() <= 0 {
        return out;
    }
    out.gaps =
        events.iter().take(MAX_MIDI_TAKE_EVENTS).filter(|ev| ev.status == MidiTakeEvent::LOST && ev.at >= range.start && ev.at < range.end).count()
            + usize::from(events.len() > MAX_MIDI_TAKE_EVENTS);
    let takes: Vec<(TrackId, String, Vec<RoundTake>, Option<QuantizeOptions>)> = {
        let s = e.session();
        s.tracks
            .iter()
            .filter_map(|t| {
                let input = inputs.iter().find(|i| i.track == t.id)?;
                let rounds = recorded_rounds(s, input, range, pass, take, devices, style.is_some());
                Some((t.id, t.name.clone(), rounds, input.quantize))
            })
            .collect()
    };
    let changed = match style {
        None => {
            for (tid, name, rounds, quantize) in takes {
                let Some(mut seq) = rounds.into_iter().next().map(|r| r.seq).filter(|q| !sequence_empty(q)) else { continue };
                let s = e.session_mut();
                let played = quantize.as_ref().and_then(|opts| input_quantized(s, range, opts, &mut seq));
                let cid = place_recorded_midi(s, tid, &name, range, seq, played);
                out.clips.push(cid);
            }
            !out.clips.is_empty()
        }
        Some(style) => {
            let stop = match pass {
                MidiPass::Loop { stopped: Some(at), .. } if events.len() <= MAX_MIDI_TAKE_EVENTS => at.clamp(range.start, range.end),
                _ => range.end,
            };
            let mut changed = false;
            for (tid, name, rounds, quantize) in takes {
                // A track no round writes to is left as it is: taking the session for writing
                // would mark the document as modified with no undo step to go with it.
                if !writes_any(&rounds, (range, stop), style) {
                    continue;
                }
                let s = e.session_mut();
                changed |= if style.loop_record && rounds.len() > 1 {
                    place_round_takes(s, tid, &name, range, &rounds, quantize.as_ref(), &mut out)
                } else {
                    write_rounds(s, tid, &name, (range, stop), &rounds, (style, quantize.as_ref()), &mut out)
                };
            }
            changed
        }
    };
    if changed && !same_pass {
        e.push_undo("MIDI Recording", before);
    }
    e.note_recorded(&out.clips);
    out
}

fn sequence_empty(seq: &Sequence) -> bool {
    seq.notes.is_empty() && seq.ctrls.is_empty() && seq.sysex.is_empty()
}

fn place_recorded_midi(s: &mut Session, tid: TrackId, name: &str, range: Range, seq: Sequence, played: Option<Sequence>) -> ClipId {
    let cid = s.new_clip_id();
    crate::edit::place_clip(s, tid, Clip::midi(cid, name, range.start, range.len(), seq));
    if let Some(played) = played {
        s.midi_originals.insert(cid.0, played);
    }
    cid
}

/// Whether [`place_round_takes`] or [`write_rounds`] would make or change a clip for `rounds`:
/// in Loop Record with more than one round, a fresh round makes a take; otherwise a round that
/// covers something and holds something writes when it merges, is fresh, or the pass did not
/// loop (a round that only let go of a sustain pedal is not fresh).
fn writes_any(rounds: &[RoundTake], (range, stop): (Range, Samples), style: &MidiRecordStyle) -> bool {
    if style.loop_record && rounds.len() > 1 {
        return rounds.iter().any(|r| r.fresh);
    }
    let looped = rounds.len() > 1;
    rounds.iter().enumerate().any(|(i, r)| {
        let until = if i + 1 == rounds.len() { stop } else { range.end };
        let empty = sequence_empty(&r.seq);
        until > range.start && !empty && (style.merges(i) || r.fresh || !looped)
    })
}

/// Loop Record: a take of the loop's length for every round in which the track received new
/// material, the first on the track's playlist, each further one on a new playlist named after
/// the track and numbered, which becomes the track's (as audio loop recording lays out its
/// passes). Whether any was made.
fn place_round_takes(
    s: &mut Session,
    tid: TrackId,
    name: &str,
    range: Range,
    rounds: &[RoundTake],
    quantize: Option<&QuantizeOptions>,
    out: &mut MidiTake,
) -> bool {
    let mut first = true;
    for r in rounds.iter().filter(|r| r.fresh) {
        if !first && let Some(t) = s.track_mut(tid) {
            t.playlists.push(soundcraft_model::Playlist::new(format!("{}.{:02}", t.name, t.playlists.len() + 1)));
            t.active_playlist = t.playlists.len() - 1;
        }
        first = false;
        let mut seq = r.seq.clone();
        let played = quantize.and_then(|opts| input_quantized(s, range, opts, &mut seq));
        let cid = place_recorded_midi(s, tid, name, range, seq, played);
        out.clips.push(cid);
    }
    !first
}

/// The rounds of a pass written one after another, each merged or replacing as MIDI Merge was
/// in it ([`MidiRecordStyle::merges`]). `stop` is where the pass stopped: the last round ends
/// there. The clips made and merged into are added to `out`. Whether the track changed.
fn write_rounds(
    s: &mut Session,
    tid: TrackId,
    name: &str,
    (range, stop): (Range, Samples),
    rounds: &[RoundTake],
    (style, quantize): (&MidiRecordStyle, Option<&QuantizeOptions>),
    out: &mut MidiTake,
) -> bool {
    let looped = rounds.len() > 1;
    let mut latch = merge::Latch::new(style.release);
    let mut changed = false;
    // This track's clips: those of the tracks written before it stay in `out` as they are.
    let (mut clips, mut merged) = (Vec::new(), Vec::new());
    for (i, r) in rounds.iter().enumerate() {
        let last = i + 1 == rounds.len();
        let empty = sequence_empty(&r.seq);
        // The last round of a loop pass ends at the stop, the first one too when the pass stopped
        // before the loop went round. A round stopped at its very start covered nothing and
        // changes nothing.
        let until = if last { stop } else { range.end };
        if until <= range.start {
            continue;
        }
        if style.merges(i) {
            let punched_in = style.punched_in.filter(|_| i == 0);
            let (made, into) = merge::merge_take(s, tid, name, range, (until, punched_in), (&r.seq, quantize), &mut latch);
            changed |= !made.is_empty() || !into.is_empty();
            clips.extend(made);
            for m in into {
                if !merged.contains(&m) {
                    merged.push(m);
                }
            }
        } else if !empty && (r.fresh || !looped) {
            // A last loop round cut short by Stop replaces only what it covered: what was there
            // after the stop stays (Replace overwrites only within the record range). A Loop
            // Record take is the loop's length.
            let end = if style.loop_record { range.end } else { until };
            // A first round punched in while the loop played covers only from the punch-in
            // point: what lies before it was not recorded over and stays. That point is
            // where the audio engine began the pass; should it be the UI's playhead instead,
            // which may lag behind (even by a round), the round starts no later than the first
            // thing it recorded.
            let start = match style.punched_in {
                Some(at) if i == 0 && !style.loop_record => {
                    let first =
                        r.seq.notes.iter().map(|n| n.start).chain(r.seq.ctrls.iter().map(|c| c.tick)).chain(r.seq.sysex.iter().map(|p| p.tick)).min();
                    let base = s.tempo.samples_to_ticks(range.start, s.sample_rate);
                    let first = first.map_or(at, |t| s.tempo.tick_to_samples(base.saturating_add(t), s.sample_rate));
                    at.min(first).clamp(range.start, end)
                }
                _ => range.start,
            };
            if end <= start {
                continue;
            }
            let shift = s.tempo.samples_to_ticks(start, s.sample_rate) - s.tempo.samples_to_ticks(range.start, s.sample_rate);
            let mut seq = r.seq.clone();
            if shift > 0 {
                for n in &mut seq.notes {
                    n.start = (n.start - shift).max(0);
                }
                for c in &mut seq.ctrls {
                    c.tick = (c.tick - shift).max(0);
                }
                for p in &mut seq.sysex {
                    p.tick = (p.tick - shift).max(0);
                }
            }
            latch = merge::Latch::new(style.release);
            let span = Range::new(start, end);
            let played = quantize.and_then(|opts| input_quantized(s, span, opts, &mut seq));
            let cid = place_recorded_midi(s, tid, name, span, seq, played);
            clips.push(cid);
            changed = true;
        }
    }
    // A later round may have replaced what an earlier one made or merged into.
    let alive = |id: &ClipId| s.track(tid).is_some_and(|t| t.clips().iter().any(|c| c.id == *id));
    clips.retain(alive);
    merged.retain(|id| alive(id) && !clips.contains(id));
    out.clips.extend(clips);
    out.merged.extend(merged);
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use soundcraft_model::ClipContent;

    /// [`add_midi_take`] for the tracks record-enabled now, as its own undo step.
    fn take_with_sysex(e: &mut Engine, range: Range, pass: MidiPass, take: MidiTakeData<'_>, devices: &[String]) -> MidiTake {
        let inputs = midi_record_inputs(e);
        add_midi_take(e, range, pass, take, devices, &inputs, false)
    }

    /// XG System On, as a synthesizer receives it.
    const XG_ON: [u8; 9] = [0xF0, 0x43, 0x10, 0x4C, 0x00, 0x00, 0x7E, 0x00, 0xF7];

    fn armed(e: &mut Engine, name: &str, input: &str) -> TrackId {
        let id = e.execute("track.new", &json!({"name": name, "kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
        e.execute("track.input", &json!({"tracks": [id], "input": input})).unwrap();
        e.execute("mix.record_arm", &json!({"tracks": [id], "value": true})).unwrap();
        TrackId(id)
    }

    /// A track with the MIDI input `input`, as a pass that starts now records it.
    fn record_input(s: &Session, input: &MidiInput<'_>) -> MidiRecordInput {
        MidiRecordInput { track: TrackId(1), route: input.route(), filter: midi_filter(s), quantize: None }
    }

    /// A pass settles what it records when it starts, so protecting the track doesn't lose the take.
    #[test]
    fn a_take_under_way_is_kept_when_its_track_goes_into_record_safe() {
        let mut e = Engine::default();
        let t = armed(&mut e, "Keys", "none");
        let inputs = midi_record_inputs(&e);
        e.execute("mix.record_safe", &json!({"track": t.0})).unwrap();
        let events = [ev(1_000, 0, 0x90, 60, 100), ev(2_000, 0, 0x80, 60, 0)];
        let range = Range::new(0, 48_000);
        add_midi_recording_from(&mut e, range, MidiPass::Linear, &events, &["Keys".into()], &inputs, false);
        assert_eq!(sequence(&e, t, range).notes.len(), 1);
        assert!(midi_record_inputs(&e).is_empty(), "the next pass leaves the track alone");
    }

    fn midi_take_sequence(
        s: &Session,
        input: &MidiInput<'_>,
        range: Range,
        pass: MidiPass,
        events: &[MidiTakeEvent],
        devices: &[String],
    ) -> Sequence {
        recorded_sequence(s, &record_input(s, input), range, pass, MidiTakeData { events, sysex: &[] }, devices)
    }

    fn ev(at: Samples, device: u8, status: u8, data1: u8, data2: u8) -> MidiTakeEvent {
        MidiTakeEvent { at, device, status, data1, data2 }
    }

    fn sequence(e: &Engine, t: TrackId, range: Range) -> Sequence {
        let clip = e.session().track(t).unwrap().clips().first().unwrap().clone();
        assert_eq!(clip.range(), range);
        let ClipContent::Midi { sequence } = clip.content else { panic!("not a MIDI clip") };
        sequence
    }

    /// Its notes are as unsaved as before once an edit gives them to a new clip.
    #[test]
    fn a_midi_take_stays_unsaved_when_it_is_consolidated_or_split() {
        for split in [false, true] {
            let mut e = Engine::default();
            let keys = armed(&mut e, "Keys", "none");
            let events = [ev(48_000, 0, 0x90, 60, 100), ev(60_000, 0, 0x80, 60, 0), ev(80_000, 0, 0x90, 64, 100), ev(90_000, 0, 0x80, 64, 0)];
            let take = add_midi_recording(&mut e, Range::new(48_000, 96_000), &events, &["Keys".to_string()], false).clips[0];
            if split {
                e.execute("edit.separate", &json!({"tracks": [keys.0], "at": 72_000})).unwrap();
                e.execute("edit.select", &json!({"clips": [take.0]})).unwrap();
                e.execute("edit.clear", &json!({})).unwrap();
            } else {
                e.execute("edit.consolidate", &json!({"tracks": [keys.0], "start": 48_000, "end": 96_000})).unwrap();
            }
            assert!(e.session().find_clip(take).is_none() && !e.session().track(keys).unwrap().clips().is_empty());
            assert!(e.has_unsaved_recording(), "split: {split}");
            e.mark_clean();
            assert!(!e.has_unsaved_recording(), "split: {split}");
            e.execute("edit.undo", &json!({})).unwrap();
            assert_eq!(e.has_unsaved_recording(), split, "only what was cleared isn't in the file");
        }
    }

    /// Saved with something else in the take's place, then brought back by Undo: other clips in the
    /// file, even ones with the same notes, don't pass for the take, whatever clip its notes are in.
    #[test]
    fn a_midi_take_that_undo_brings_back_is_not_taken_for_another_clip_in_the_file() {
        let events = [ev(48_000, 0, 0x90, 60, 100), ev(60_000, 0, 0x80, 60, 0), ev(80_000, 0, 0x90, 64, 100), ev(90_000, 0, 0x80, 64, 0)];
        let range = Range::new(48_000, 96_000);
        for case in
            ["empty clip in its place", "consolidated and cleared", "half of it cleared", "another track plays the same", "other part in its place"]
        {
            let mut e = Engine::default();
            let keys = armed(&mut e, "Keys", "none");
            if case == "another track plays the same" {
                add_midi_recording(&mut e, range, &events, &["Keys".to_string()], false);
                e.execute("track.duplicate", &json!({"tracks": [keys.0]})).unwrap();
                e.mark_clean();
                let first = e.session().track(keys).unwrap().clips()[0].id;
                e.execute("clip.clear", &json!({"clips": [first.0]})).unwrap();
            }
            add_midi_recording(&mut e, range, &events, &["Keys".to_string()], false);
            let first = |e: &Engine| e.session().track(keys).unwrap().clips()[0].id.0;
            match case {
                "empty clip in its place" => e.execute("midi.new_clip", &json!({"track": keys.0, "start": 48_000, "end": 96_000})),
                "consolidated and cleared" => {
                    e.execute("edit.consolidate", &json!({"tracks": [keys.0], "start": 48_000, "end": 96_000})).unwrap();
                    let clip = first(&e);
                    e.execute("clip.clear", &json!({"clips": [clip]}))
                }
                "half of it cleared" => {
                    e.execute("edit.separate", &json!({"tracks": [keys.0], "at": 72_000})).unwrap();
                    let clip = first(&e);
                    e.execute("clip.clear", &json!({"clips": [clip]}))
                }
                "another track plays the same" => {
                    let clip = first(&e);
                    e.execute("clip.clear", &json!({"clips": [clip]}))
                }
                _ => {
                    // The same keys, played softer.
                    let softer = events.map(|x| ev(x.at, x.device, x.status, x.data1, x.data2 / 2));
                    add_midi_recording(&mut e, range, &softer, &["Keys".to_string()], false);
                    Ok(json!({}))
                }
            }
            .unwrap();
            e.mark_clean();
            assert!(!e.has_unsaved_recording(), "{case}: just saved");
            e.execute("edit.undo", &json!({})).unwrap();
            assert!(e.has_unsaved_recording(), "{case}: the file was saved without it");
            e.execute("edit.redo", &json!({})).unwrap();
            assert!(!e.has_unsaved_recording(), "{case}: as saved again");
            e.execute("edit.undo", &json!({})).unwrap();
            e.mark_clean();
            assert!(!e.has_unsaved_recording(), "{case}: saved with it");
        }
    }

    /// A take of pedal and bend data only is not in the file because another clip there holds the
    /// same values.
    #[test]
    fn a_controller_only_midi_take_is_not_taken_for_another_clip_with_the_same_values() {
        let mut e = Engine::default();
        armed(&mut e, "Keys", "none");
        let events = |at| [ev(at, 0, 0xB0, 64, 127), ev(at + 1_000, 0, 0xE0, 0, 96)];
        add_midi_recording(&mut e, Range::new(48_000, 96_000), &events(60_000), &["Keys".to_string()], false);
        let take = add_midi_recording(&mut e, Range::new(96_000, 144_000), &events(108_000), &["Keys".to_string()], false).clips[0];
        e.execute("clip.clear", &json!({"clips": [take.0]})).unwrap();
        e.mark_clean();
        assert!(!e.has_unsaved_recording());
        e.execute("edit.undo", &json!({})).unwrap();
        assert!(e.session().find_clip(take).is_some() && e.has_unsaved_recording(), "the file has the other clip, not this take");
    }

    /// What is left of a take after cuts is still the take: the part Undo brings back counts, though
    /// the rest of its notes are gone from the session.
    #[test]
    fn a_part_of_a_midi_take_that_undo_brings_back_is_unsaved() {
        let mut e = Engine::default();
        let keys = armed(&mut e, "Keys", "none");
        let events = [ev(48_000, 0, 0x90, 60, 100), ev(60_000, 0, 0x80, 60, 0), ev(80_000, 0, 0x90, 64, 100), ev(90_000, 0, 0x80, 64, 0)];
        add_midi_recording(&mut e, Range::new(48_000, 96_000), &events, &["Keys".to_string()], false);
        e.execute("edit.separate", &json!({"tracks": [keys.0], "at": 72_000})).unwrap();
        let clips = |e: &Engine| e.session().track(keys).unwrap().clips().iter().map(|c| c.id.0).collect::<Vec<_>>();
        let right = clips(&e)[1];
        e.execute("clip.clear", &json!({"clips": [right]})).unwrap();
        let left = clips(&e)[0];
        e.execute("clip.clear", &json!({"clips": [left]})).unwrap();
        e.mark_clean();
        assert!(!e.has_unsaved_recording());
        e.execute("edit.undo", &json!({})).unwrap();
        assert!(e.has_unsaved_recording(), "the first half is back and not in the file");
    }

    #[test]
    fn a_midi_take_cut_before_a_save_and_pasted_after_it_is_unsaved() {
        let mut e = Engine::default();
        armed(&mut e, "Keys", "none");
        let events = [ev(48_000, 0, 0x90, 60, 100), ev(60_000, 0, 0x80, 60, 0)];
        let take = add_midi_recording(&mut e, Range::new(48_000, 96_000), &events, &["Keys".to_string()], false).clips[0];
        e.execute("edit.select", &json!({"clips": [take.0]})).unwrap();
        e.execute("edit.cut", &json!({})).unwrap();
        e.mark_clean();
        assert!(!e.has_unsaved_recording());
        e.execute("edit.paste", &json!({})).unwrap();
        assert!(e.has_unsaved_recording(), "the file was saved without it");
        e.mark_clean();
        assert!(!e.has_unsaved_recording());
        e.execute("edit.paste", &json!({"at": 480_000})).unwrap();
        assert!(e.is_dirty() && !e.has_unsaved_recording(), "one more copy of a take the file has");
    }

    /// Edits after a save, and Undo of them, don't make a saved take a new recording.
    #[test]
    fn notes_drawn_after_a_save_are_not_a_new_recording() {
        let mut e = Engine::default();
        let keys = armed(&mut e, "Keys", "none");
        let events = [ev(48_000, 0, 0x90, 60, 100), ev(60_000, 0, 0x80, 60, 0)];
        add_midi_recording(&mut e, Range::new(48_000, 96_000), &events, &["Keys".to_string()], false);
        e.mark_clean();
        e.execute("track.duplicate", &json!({"tracks": [keys.0]})).unwrap();
        assert!(e.is_dirty() && !e.has_unsaved_recording(), "more notes than the file, none of them recorded");
        e.execute("edit.undo", &json!({})).unwrap();
        assert!(!e.has_unsaved_recording());
    }

    #[test]
    fn a_midi_take_that_undo_brings_back_after_a_save_without_it_is_unsaved() {
        let mut e = Engine::default();
        let keys = armed(&mut e, "Keys", "none");
        let events = [ev(48_000, 0, 0x90, 60, 100), ev(60_000, 0, 0x80, 60, 0)];
        let take = add_midi_recording(&mut e, Range::new(48_000, 96_000), &events, &["Keys".to_string()], false).clips[0];
        e.execute("edit.select", &json!({"clips": [take.0]})).unwrap();
        e.execute("edit.clear", &json!({})).unwrap();
        e.mark_clean();
        assert!(!e.has_unsaved_recording());
        e.execute("edit.undo", &json!({})).unwrap();
        assert!(e.session().find_clip(take).is_some() && e.has_unsaved_recording());
        // The other playlists are in the session, and in the file, as well.
        e.execute("track.playlist_new", &json!({"track": keys.0})).unwrap();
        assert!(e.session().find_clip(take).is_none() && e.has_unsaved_recording());
        e.mark_clean();
        e.execute("track.playlist_select", &json!({"track": keys.0, "index": 0})).unwrap();
        assert!(e.session().find_clip(take).is_some() && !e.has_unsaved_recording());
    }

    /// A save of the take is gone from the file once a template is written over it.
    #[test]
    fn a_saved_midi_take_is_unsaved_again_once_a_template_replaces_the_session_file() {
        let dir = std::env::temp_dir().join(format!("soundcraft-replaced-take-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut e = Engine::default();
        armed(&mut e, "Keys", "none");
        let events = [ev(48_000, 0, 0x90, 60, 100), ev(60_000, 0, 0x80, 60, 0)];
        add_midi_recording(&mut e, Range::new(48_000, 96_000), &events, &["Keys".to_string()], false);
        let session = dir.join("Song.scraft").to_string_lossy().into_owned();
        e.execute("session.save_as", &json!({"path": session})).unwrap();
        assert!(!e.has_unsaved_recording());
        e.execute("session.save_template", &json!({"path": session, "replace": true})).unwrap();
        assert!(e.has_unsaved_recording(), "the file holds the template now");
        e.execute("session.save", &json!({"replace": true})).unwrap();
        assert!(!e.has_unsaved_recording());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn midi_played_during_a_pass_becomes_a_clip_on_each_record_enabled_midi_track() {
        let mut e = Engine::default();
        let all = armed(&mut e, "Keys", "none");
        let pad = armed(&mut e, "Pad", "MIDI:10:Pad");
        let idle = armed(&mut e, "Idle", "MIDI:*:Nothing");
        assert_eq!(e.session().busses.len(), 0, "a MIDI input is not a bus name");
        assert!(records_midi(&e));
        let events = [
            ev(40_000, 0, 0x90, 59, 80),  // before the pass, released inside it: from the pass start
            ev(48_000, 0, 0x90, 60, 100), // one beat at 120 bpm, 48 kHz: 24 000 samples = 960 ticks
            ev(50_000, 0, 0x80, 59, 0),
            ev(60_000, 1, 0x99, 36, 127),
            ev(72_000, 0, 0x80, 60, 30),
            ev(72_000, 0, 0xE0, 0, 96),
            ev(84_000, 1, 0x99, 36, 0),
            ev(90_000, 0, 0xB0, 64, 127),
            ev(95_000, 0, 0x90, 67, 90), // still down at the end
            ev(96_000, 0, 0x90, 72, 90), // after the pass
        ];
        let devices = ["Keys".to_string(), "Pad".to_string()];
        let range = Range::new(48_000, 96_000);
        let before = e.session().tracks.iter().map(|t| t.clips().len()).sum::<usize>();
        let take = add_midi_recording(&mut e, range, &events, &devices, false);
        assert!(e.has_unsaved_recording());
        assert_eq!((before, take.clips.len(), take.gaps), (0, 2, 0), "the track whose device was silent gets no clip");
        let keys = sequence(&e, all, range);
        let notes: Vec<(u8, u8, i64, i64, u8)> = keys.notes.iter().map(|n| (n.channel, n.pitch, n.start, n.length, n.release_velocity)).collect();
        assert_eq!(notes, [(0, 59, 0, 80, 0), (0, 60, 0, 960, 30), (9, 36, 480, 960, 64), (0, 67, 1880, 40, 64)]);
        assert_eq!(
            keys.ctrls.iter().map(|c| (c.tick, c.kind, c.value)).collect::<Vec<_>>(),
            [(960, CtrlKind::PitchBend, 4096), (1680, CtrlKind::Cc(64), 127)]
        );
        let pads = sequence(&e, pad, range);
        assert_eq!((pads.notes.len(), pads.notes[0].pitch, pads.ctrls.len()), (1, 36, 0), "only its device and channel");
        assert!(e.session().track(idle).unwrap().clips().is_empty());
        // One undo step for the pass; the input filter keeps kinds out.
        e.run("edit.undo").unwrap();
        assert_eq!(e.session().tracks.iter().map(|t| t.clips().len()).sum::<usize>(), 0);
        e.execute("setup.midi_input_filter", &json!({"filter": ["pitch_bend", "cc"]})).unwrap();
        add_midi_recording(&mut e, range, &events, &devices, false);
        assert!(sequence(&e, all, range).ctrls.is_empty());
        assert!(add_midi_recording(&mut e, Range::new(5, 5), &events, &devices, false).clips.is_empty());
    }

    #[test]
    fn a_control_port_is_recorded_only_on_a_track_that_chose_it() {
        let mut e = Engine::default();
        let all = armed(&mut e, "Keys", "none");
        let control = armed(&mut e, "Control", "MIDI:*:Pro Mackie/HUI");
        let range = Range::new(0, 48_000);
        let events = [
            ev(1_000, 0, 0x90, 60, 100),
            ev(2_000, 1, 0xB0, 64, 65), // a knob; on an instrument, the sustain pedal
            ev(3_000, 0, 0x80, 60, 0),
        ];
        add_midi_recording(&mut e, range, &events, &["Pro USB MIDI".to_string(), "Pro Mackie/HUI".to_string()], false);
        let keys = sequence(&e, all, range);
        assert_eq!((keys.notes.len(), keys.ctrls.len()), (1, 0));
        let chosen = sequence(&e, control, range);
        assert_eq!((chosen.notes.len(), chosen.ctrls.len()), (0, 1));
    }

    /// The pass starts a sixteenth off the beat: the grid is the session's, not one that starts with the clip.
    #[test]
    fn input_quantize_puts_recorded_notes_on_the_session_grid_and_restore_performance_takes_them_off() {
        let mut e = Engine::default();
        let keys = armed(&mut e, "Keys", "none");
        let range = Range::new(54_000, 96_000); // 24 000 samples = 960 ticks
        let events = [
            ev(70_000, 0, 0x90, 60, 100), // 2 000 samples before the third beat
            ev(72_000, 0, 0xB0, 64, 127),
            ev(76_000, 0, 0x80, 60, 0),
            ev(95_000, 0, 0x90, 64, 100), // the fourth beat is where the clip ends
            ev(95_500, 0, 0x80, 64, 0),
        ];
        let record = |e: &mut Engine| add_midi_recording(e, range, &events, &[], false).clips[0];
        record(&mut e);
        let played = sequence(&e, keys, range);
        e.run("edit.undo").unwrap();

        e.execute("event.input_quantize", &json!({"enabled": true, "grid": "1/4"})).unwrap();
        let clip = record(&mut e);
        let got = sequence(&e, keys, range);
        let s = e.session();
        let third_beat = s.tempo.samples_to_ticks(72_000, s.sample_rate) - s.tempo.samples_to_ticks(range.start, s.sample_rate);
        assert_eq!((got.notes[0].start, got.notes[0].length), (third_beat, played.notes[0].length));
        assert_eq!(got.notes[1], played.notes[1], "a note that would leave the clip stays, or it would not play");
        assert_eq!(got.ctrls, played.ctrls);

        e.execute("edit.select", &json!({"clips": [clip.0]})).unwrap();
        e.execute("event.restore_performance", &json!({})).unwrap();
        assert_eq!(sequence(&e, keys, range), played);
        // The recording is one undo step, quantized or not.
        e.run("edit.undo").unwrap();
        e.run("edit.undo").unwrap();
        assert!(e.session().track(keys).unwrap().clips().is_empty() && e.session().midi_originals.is_empty());
    }

    /// Quantized notes of `keys` (press, release) in ticks, all of one pitch, over `range` ticks.
    fn quantized(grid: &str, range: std::ops::Range<i64>, pass: MidiPass, keys: &[(i64, i64)]) -> Vec<(i64, i64)> {
        let mut e = Engine::default();
        let track = armed(&mut e, "Keys", "none");
        e.execute("event.input_quantize", &json!({"enabled": true, "grid": grid})).unwrap();
        let events: Vec<_> = keys.iter().flat_map(|&(on, off)| [ev(on * 25, 0, 0x90, 60, 100), ev(off * 25, 0, 0x80, 60, 0)]).collect();
        let range = Range::new(range.start * 25, range.end * 25);
        let inputs = midi_record_inputs(&e);
        add_midi_recording_from(&mut e, range, pass, &events, &[], &inputs, false);
        sequence(&e, track, range).notes.iter().map(|n| (n.start, n.end())).collect()
    }

    /// Record, hear that it is loose, switch Input Quantize on, undo the take, record again.
    #[test]
    fn undoing_the_loose_take_leaves_input_quantize_on() {
        let mut e = Engine::default();
        let keys = armed(&mut e, "Keys", "none");
        let range = Range::new(0, 96_000);
        // 1,100 ticks: the 1/4 grid puts it at 960, the 1/16 grid that it would fall back to at 1,200.
        let events = [ev(27_500, 0, 0x90, 60, 100), ev(32_500, 0, 0x80, 60, 0)];
        add_midi_recording(&mut e, range, &events, &[], false);
        e.execute("event.input_quantize", &json!({"enabled": true, "grid": "1/4", "strength": 80, "swing": 20})).unwrap();
        for option in ["options.click", "options.countoff", "options.midi_merge", "options.loop_record"] {
            e.execute(option, &json!({"value": true})).unwrap();
        }
        let kept = |e: &Engine| {
            let ed = &e.session().edit;
            let quantize = ["grid_ticks", "strength", "swing"].map(|k| ed.value(&format!("midi.input_quantize.{k}"), -1.0));
            (ed.click && ed.countoff && ed.midi_merge && ed.loop_record, ed.flag("midi.input_quantize"), quantize)
        };
        let set = (true, true, [960.0, 80.0, 20.0]);
        assert_eq!(kept(&e), set);
        e.run("edit.undo").unwrap();
        assert_eq!(kept(&e), set, "Undo leaves them as set");
        e.run("edit.redo").unwrap();
        assert_eq!(kept(&e), set, "and so does Redo");
        e.run("edit.undo").unwrap();
        e.execute("event.input_quantize", &json!({"strength": 100, "swing": 0})).unwrap();
        add_midi_recording(&mut e, range, &events, &[], false);
        let start = sequence(&e, keys, range).notes[0].start;
        assert_eq!(start, 960, "the new take is on the 1/4 grid");
    }

    /// The release of a note silences the next one of its pitch when it comes after its start.
    #[test]
    fn input_quantize_never_lets_a_repeated_key_cut_itself_off() {
        // Fast repeats, early and late by turns, and three in a row that are nearest to the same line.
        let repeats = [(5, 250), (262, 455), (465, 730), (742, 935), (945, 1190), (1420, 1435), (1437, 1445), (1450, 1600)];
        for grid in ["1/16", "1/8", "1/4"] {
            let got = quantized(grid, 0..3840, MidiPass::Linear, &repeats);
            assert_eq!(got.len(), repeats.len());
            assert!(got.windows(2).all(|w| w[0].0 < w[0].1 && w[0].1 <= w[1].0), "{grid}: {got:?}");
        }
    }

    /// Two rounds of a loop are in one clip: a tap from another round does not hide the note before a repeat.
    #[test]
    fn input_quantize_keeps_repeats_apart_around_a_note_of_another_round() {
        let loop_pass = MidiPass::Loop { stopped: None, marked: false };
        let got = quantized("1/4", 0..3840, loop_pass, &[(500, 1300), (1310, 2700), (600, 700)]);
        let long = got.iter().find(|n| n.1 - n.0 > 1000).expect("the long note");
        assert!(got.iter().all(|n| n == long || n.1 <= long.0 || n.1 >= long.1), "a release cuts the long note: {got:?}");
    }

    /// Notes that move part of the way to a line can end up past one that stays, and that one past the one before it.
    #[test]
    fn input_quantize_with_partial_strength_keeps_the_order_and_leaves_other_pitches_alone() {
        let note = |pitch, start| Note { pitch, velocity: 100, release_velocity: 64, channel: 0, start, length: 1 };
        let mut seq = Sequence { notes: vec![note(60, 6), note(60, 8), note(60, 12), note(64, 12)], ..Default::default() };
        let opts = QuantizeOptions { grid_ticks: 24, strength: 0.5, ..QuantizeOptions::default() };
        let other = {
            let mut alone = Sequence { notes: vec![note(64, 12)], ..Default::default() };
            input_quantized(&Session::default(), Range::new(7 * 25, 21 * 25), &opts, &mut alone);
            alone.notes[0]
        };
        input_quantized(&Session::default(), Range::new(7 * 25, 21 * 25), &opts, &mut seq);
        let repeats: Vec<_> = seq.notes.iter().filter(|n| n.pitch == 60).collect();
        assert!(repeats.windows(2).all(|w| w[0].end() <= w[1].start), "{repeats:?}");
        assert!(seq.notes.contains(&other), "a chord moves together");
    }

    #[test]
    fn input_quantize_leaves_the_held_ends_of_a_note_at_the_ends_of_the_take() {
        // Held into a punch-in between two lines of the grid.
        assert_eq!(quantized("1/4", 1600..5760, MidiPass::Linear, &[(1000, 2800)]), [(0, 1200)]);
        // Held around the loop: no gap where it goes round.
        let round = quantized("1/4", 0..3840, MidiPass::Loop { stopped: None, marked: false }, &[(1040, 500)]);
        assert_eq!(round, [(0, 500), (960, 3840)]);
    }

    #[test]
    fn input_quantize_ends_a_note_moved_later_within_the_clip() {
        assert_eq!(quantized("1/4", 0..1920, MidiPass::Linear, &[(800, 1900)]), [(960, 1920)]);
    }

    /// Like the input filter: what a pass records is settled when it starts.
    #[test]
    fn input_quantize_switched_during_a_pass_waits_for_the_next() {
        let mut e = Engine::default();
        let keys = armed(&mut e, "Keys", "none");
        let range = Range::new(0, 96_000);
        let events = [ev(25_000, 0, 0x90, 60, 100), ev(30_000, 0, 0x80, 60, 0)];
        let before = midi_record_inputs(&e);
        e.execute("event.input_quantize", &json!({"enabled": true, "grid": "1/4"})).unwrap();
        add_midi_recording_from(&mut e, range, MidiPass::Linear, &events, &[], &before, false);
        let played = sequence(&e, keys, range).notes[0].start;
        e.run("edit.undo").unwrap();
        add_midi_recording(&mut e, range, &events, &[], false);
        assert_ne!(sequence(&e, keys, range).notes[0].start, played, "the next pass quantizes");
        assert_eq!(played, e.session().tempo.samples_to_ticks(25_000, e.session().sample_rate), "this one does not");
    }

    #[test]
    fn a_key_held_into_the_punch_in_is_recorded_from_the_punch_in() {
        // Reference Guide p.822: played before the punch-in point, released after it.
        let s = Session::default();
        let range = Range::new(48_000, 144_000);
        let events = [
            ev(24_000, 0, 0x90, 60, 100), // held into the range
            ev(30_000, 0, 0x90, 62, 100), // pressed and released before it: nothing
            ev(36_000, 0, 0x80, 62, 0),
            ev(40_000, 0, 0x90, 64, 90), // another one released before it
            ev(44_000, 0, 0x80, 64, 0),
            ev(72_000, 0, 0x80, 60, 30), // the held key, released one quarter into the range
            ev(96_000, 0, 0x90, 67, 100),
            ev(120_000, 0, 0x80, 67, 0),
        ];
        let got = notes_of(&midi_take_sequence(&s, &MidiInput::default(), range, MidiPass::Linear, &events, &[]));
        assert_eq!(got, [(0, 60, 0, 960, 100, 30), (0, 67, 1920, 960, 100, 0)]);
        // A key still down at the end of the range covers all of it.
        let got = notes_of(&midi_take_sequence(&s, &MidiInput::default(), range, MidiPass::Linear, &events[..1], &[]));
        assert_eq!(got, [(0, 60, 0, 3840, 100, 64)]);
    }

    #[test]
    fn the_same_pitch_on_two_devices_is_two_notes_and_lost_input_ends_only_its_device() {
        let mut e = Engine::default();
        let all = armed(&mut e, "Keys", "none");
        let range = Range::new(0, 96_000);
        let events = [
            ev(0, 0, 0x90, 60, 100),
            ev(12_000, 1, 0x90, 60, 90), // the same pitch and channel from another device
            ev(24_000, 0, 0x80, 60, 0),  // ends the first device's note only
            ev(24_000, 0, 0x90, 64, 100),
            ev(36_000, 0, MidiTakeEvent::LOST, 0, 0), // device 0 lost input: its note-off never comes
            ev(48_000, 1, 0x80, 60, 0),
            ev(60_000, 1, 0x90, 67, 100),
            ev(72_000, u8::MAX, MidiTakeEvent::LOST, 0, 0), // every device
            ev(200_000, 0, MidiTakeEvent::LOST, 0, 0),      // after the pass
        ];
        let take = add_midi_recording(&mut e, range, &events, &["A".to_string(), "B".to_string()], false);
        assert_eq!((take.clips.len(), take.gaps), (1, 2), "the take says it is incomplete");
        let notes: Vec<(u8, i64, i64)> = sequence(&e, all, range).notes.iter().map(|n| (n.pitch, n.start, n.length)).collect();
        assert_eq!(notes, [(60, 0, 960), (60, 480, 1440), (64, 960, 480), (67, 2400, 480)]);
    }
    /// `(channel, pitch, start, length, velocity, release velocity)` of every note.
    fn notes_of(seq: &Sequence) -> Vec<(u8, u8, i64, i64, u8, u8)> {
        seq.notes.iter().map(|n| (n.channel, n.pitch, n.start, n.length, n.velocity, n.release_velocity)).collect()
    }

    #[test]
    fn note_edge_cases_make_the_notes_a_player_would_expect() {
        // 120 bpm at 48 kHz: a quarter note is 24 000 samples and 960 ticks.
        let s = Session::default();
        let range = Range::new(0, 96_000);
        let q = 24_000;
        let cases: [(&str, Vec<MidiTakeEvent>, Vec<(u8, u8, i64, i64, u8, u8)>); 8] = [
            (
                "tapped and then held before the transport starts: the held note, which the tap would cut off",
                vec![ev(0, 0, 0x90, 60, 90), ev(0, 0, 0x80, 60, 0), ev(0, 0, 0x90, 60, 100), ev(q, 0, 0x80, 60, 10)],
                vec![(0, 60, 0, 960, 100, 10)],
            ),
            (
                "the same key again without a release: the first note ends where the second starts",
                vec![ev(0, 0, 0x90, 60, 100), ev(q, 0, 0x90, 60, 90), ev(2 * q, 0, 0x80, 60, 0)],
                vec![(0, 60, 0, 960, 100, 64), (0, 60, 960, 960, 90, 0)],
            ),
            ("a note-on with velocity 0 is a release", vec![ev(0, 0, 0x90, 60, 100), ev(q, 0, 0x90, 60, 0)], vec![(0, 60, 0, 960, 100, 64)]),
            ("a note-off keeps its release velocity", vec![ev(0, 0, 0x90, 60, 100), ev(q, 0, 0x80, 60, 30)], vec![(0, 60, 0, 960, 100, 30)]),
            (
                "data bytes above 127 are masked",
                vec![ev(0, 0, 0x91, 0x80 | 60, 0x80 | 100), ev(q, 0, 0x81, 0x80 | 60, 0xFF)],
                vec![(1, 60, 0, 960, 100, 127)],
            ),
            ("a key still down at the end of the pass ends there", vec![ev(q, 0, 0x90, 60, 100)], vec![(0, 60, 960, 2880, 100, 64)]),
            ("a release without a key down is nothing", vec![ev(q, 0, 0x80, 60, 0), ev(q, 0, 0x90, 61, 0)], vec![]),
            (
                "a note on and off at the same sample is one tick long, not empty",
                vec![ev(q, 0, 0x90, 60, 100), ev(q, 0, 0x80, 60, 0)],
                vec![(0, 60, 960, 1, 100, 0)],
            ),
        ];
        for (what, events, want) in cases {
            let seq = midi_take_sequence(&s, &MidiInput::default(), range, MidiPass::Linear, &events, &[]);
            assert_eq!(notes_of(&seq), want, "{what}");
            assert!(seq.notes.iter().all(|n| n.length > 0 && n.pitch < 128 && n.velocity < 128 && n.channel < 16), "{what}");
        }
        // Controller data is masked too: a pitch bend of two 0xFF bytes is full up, not more.
        let seq =
            midi_take_sequence(&s, &MidiInput::default(), range, MidiPass::Linear, &[ev(0, 0, 0xE0, 0xFF, 0xFF), ev(0, 0, 0xB0, 0x87, 0xFF)], &[]);
        assert_eq!(seq.ctrls.iter().map(|c| (c.kind, c.value)).collect::<Vec<_>>(), [(CtrlKind::PitchBend, 8191), (CtrlKind::Cc(7), 127)]);
    }

    #[test]
    fn a_take_read_in_pieces_is_the_take_read_at_once() {
        // The record preview reads a take as it arrives: every way of cutting it gives what the
        // take builder makes of it at Stop. Keys held across the loop end, a key held into the
        // range, lost input and controllers; with the pass stopped at several places.
        let s = Session::default();
        let range = Range::new(24_000, 120_000);
        let events = [
            ev(12_000, 0, 0x90, 59, 90), // held into the range
            ev(30_000, 0, 0x90, 60, 100),
            ev(36_000, 0, 0xB0, 1, 64),
            ev(40_000, 0, 0x80, 59, 0),
            ev(60_000, 1, 0x90, 62, 100),
            ev(70_000, 1, MidiTakeEvent::LOST, 0, 0),
            ev(100_000, 0, 0x90, 64, 80),
            ev(120_000, u8::MAX, MidiTakeEvent::WRAP, 0, 0),
            ev(30_000, 0, 0x80, 60, 20), // a round later
            ev(50_000, 0, 0xE0, 0, 70),
        ];
        let input = record_input(&s, &MidiInput::default());
        let sorted = |mut seq: Sequence| {
            seq.sort();
            (notes_of(&seq), seq.ctrls.len())
        };
        for pass in [MidiPass::Linear, MidiPass::Loop { stopped: None, marked: true }, MidiPass::Loop { stopped: Some(60_000), marked: true }] {
            let whole = sorted(midi_take_sequence(&s, &MidiInput::default(), range, pass, &events, &[]));
            for cut in 0..=events.len() {
                let mut b = MidiTakeBuilder::new(&s, &input, range, pass);
                b.read(&s, &events[..cut], &[]);
                b.read(&s, &events[cut..], &[]);
                let mut seq = b.sequence().clone();
                seq.notes.extend(b.held(&s, pass));
                assert_eq!(sorted(seq), whole, "{pass:?}, cut at {cut}");
                assert_eq!(b.entries(), events.len());
                assert!(b.made_for(&s, &input, range, pass));
            }
        }
        // What it was made for: another range, tempo or input is another take; the session's filter is not.
        let b = MidiTakeBuilder::new(&s, &input, range, MidiPass::Linear);
        assert!(!b.made_for(&s, &input, Range::new(0, 120_000), MidiPass::Linear));
        assert!(!b.made_for(&s, &input, range, MidiPass::Loop { stopped: None, marked: true }));
        let mut faster = s.clone();
        faster.tempo = soundcraft_time::TempoMap::new(140.0, 4, 4).unwrap();
        assert!(!b.made_for(&faster, &input, range, MidiPass::Linear));
        let mut filtered = s.clone();
        filtered.edit.flags.insert("midi.filter.cc".to_string());
        assert!(b.made_for(&filtered, &input, range, MidiPass::Linear), "the filter is settled when the pass starts");
        assert!(!b.made_for(&filtered, &record_input(&filtered, &MidiInput::default()), range, MidiPass::Linear));
    }

    #[test]
    fn a_note_held_across_the_loop_point_is_split_at_it() {
        // A loop of four quarter notes (3840 ticks), recorded over several times: the timeline
        // position goes back to the start, so a release can be earlier than its key press.
        let s = Session::default();
        let (q, range) = (24_000, Range::new(0, 96_000));
        let events = [
            ev(q / 2, 0, 0x90, 64, 100), // within one time round: an ordinary note
            ev(q, 0, 0x80, 64, 0),
            ev(3 * q + q / 2, 0, 0x90, 60, 100), // pressed half a quarter before the loop point…
            ev(q / 2, 0, 0x80, 60, 40),          // …released half a quarter after it
            ev(3 * q, 0, 0x90, 67, 100),         // pressed, then pressed again after the loop point
            ev(q, 0, 0x90, 67, 90),
            ev(2 * q, 0, 0x80, 67, 0),
            ev(3 * q, 1, 0x90, 72, 100), // its device loses input after the loop point
            ev(q, 1, MidiTakeEvent::LOST, 0, 0),
            ev(3 * q, 0, 0x90, 48, 100), // released exactly at the loop start: nothing after it
            ev(0, 0, 0x80, 48, 0),
        ];
        let seq = midi_take_sequence(&s, &MidiInput::default(), range, MidiPass::Loop { stopped: None, marked: false }, &events, &[]);
        let mut got = notes_of(&seq);
        got.sort_by_key(|n| (n.1, n.2));
        let want = [
            (0, 48, 2880, 960, 100, 64),
            (0, 60, 0, 480, 100, 40),    // from the loop start to the release
            (0, 60, 3360, 480, 100, 64), // from the key press to the loop point
            (0, 64, 480, 480, 100, 0),
            (0, 67, 0, 960, 100, 64), // the first press, carried over the loop point…
            (0, 67, 960, 960, 90, 0), // …ends where the key is pressed again
            (0, 67, 2880, 960, 100, 64),
            (0, 72, 0, 960, 100, 64),
            (0, 72, 2880, 960, 100, 64),
        ];
        assert_eq!(got, want);
        assert!(seq.notes.iter().all(|n| n.start >= 0 && n.start + n.length <= 3840), "every note is inside the loop");
    }

    #[test]
    fn a_note_held_into_the_next_round_is_split_even_when_its_release_is_later_on_the_timeline() {
        // The same loop. The capture says where it went round; positions alone cannot.
        let s = Session::default();
        let (q, range) = (24_000, Range::new(0, 96_000));
        let wrap = ev(4 * q, u8::MAX, MidiTakeEvent::WRAP, 0, 0);
        let events = [
            ev(q / 2, 0, 0x90, 60, 100), // pressed at half a quarter in the first round…
            ev(q, 0, 0x90, 64, 100),     // (an ordinary note within the first round)
            ev(2 * q, 0, 0x80, 64, 0),
            ev(3 * q, 0, 0x90, 67, 100), // (held over two rounds)
            wrap,
            ev(q, 0, 0x80, 60, 40),      // …released at one quarter in the second
            ev(2 * q, 0, 0x90, 72, 100), // an ordinary note within the second round
            ev(3 * q, 0, 0x80, 72, 0),
            wrap,
            ev(q, 0, 0x80, 67, 0),
            ev(2 * q, 0, 0x90, 48, 100), // still down when the pass ends: to the end of the loop
        ];
        let held = events;
        let seq = midi_take_sequence(&s, &MidiInput::default(), range, MidiPass::Loop { stopped: None, marked: true }, &events, &[]);
        let mut got = notes_of(&seq);
        got.sort_by_key(|n| (n.1, n.2));
        let want = [
            (0, 48, 1920, 1920, 100, 64),
            (0, 60, 0, 480, 100, 40),    // from the loop start: up to its own start, so the two
            (0, 60, 480, 3360, 100, 64), // parts cover what was held and do not overlap
            (0, 64, 960, 960, 100, 0),
            (0, 67, 0, 2880, 100, 0), // held for more than a round: the whole loop
            (0, 67, 2880, 960, 100, 64),
            (0, 72, 1920, 960, 100, 0),
        ];
        assert_eq!(got, want);
        assert!(seq.notes.iter().all(|n| n.start >= 0 && n.start + n.length <= 3840), "every note is inside the loop");
        // Keys still down when the pass stops, after the loop went round. One was pressed at half
        // a quarter in the first round, one at three quarters in the second.
        let keys = [ev(q / 2, 0, 0x90, 60, 100), wrap, ev(3 * q, 0, 0x90, 64, 100), wrap];
        let stopped = |at: i64| {
            let mut got =
                notes_of(&midi_take_sequence(&s, &MidiInput::default(), range, MidiPass::Loop { stopped: Some(at), marked: true }, &keys, &[]));
            got.sort_by_key(|n| (n.1, n.2));
            got.iter().map(|n| (n.1, n.2, n.3)).collect::<Vec<_>>()
        };
        // Stopped at one quarter in the third round: the first key was held for two rounds and
        // covers the loop; the second went round once and is held from the loop start to the stop.
        assert_eq!(stopped(q), [(60, 0, 480), (60, 480, 3360), (64, 0, 960), (64, 2880, 960)]);
        // Stopped past both presses: both cover the loop, without overlapping themselves.
        assert_eq!(stopped(3 * q + q / 2), [(60, 0, 480), (60, 480, 3360), (64, 0, 2880), (64, 2880, 960)]);
        // Without the stop position a key still down counts as held to the end of the loop.
        let got = notes_of(&midi_take_sequence(&s, &MidiInput::default(), range, MidiPass::Loop { stopped: None, marked: true }, &keys, &[]));
        assert_eq!(got.len(), 4, "{got:?}");
        // In one round a stop ends the key where it is, like the end of the range does.
        let one_round = [ev(q, 0, 0x90, 60, 100)];
        let got =
            notes_of(&midi_take_sequence(&s, &MidiInput::default(), range, MidiPass::Loop { stopped: Some(2 * q), marked: true }, &one_round, &[]));
        assert_eq!(got.iter().map(|n| (n.2, n.3)).collect::<Vec<_>>(), [(960, 960)]);
        let events = held;
        // The marks are not gaps: the take is complete.
        let mut e = Engine::default();
        armed(&mut e, "Keys", "none");
        assert_eq!(add_midi_recording(&mut e, range, &events, &[], false).gaps, 0);
    }

    #[test]
    fn a_release_stamped_before_its_press_in_a_pass_that_did_not_loop_is_one_short_note() {
        // The audio callback ran late: the key press was written down at 1 024, and the release,
        // taken by a later callback, at 672. Nothing went round.
        let s = Session::default();
        let range = Range::new(0, 96_000);
        let events = [ev(24_000, 0, 0x90, 60, 100), ev(23_000, 0, 0x80, 60, 40), ev(48_000, 0, 0x90, 64, 100), ev(72_000, 0, 0x80, 64, 0)];
        let got = notes_of(&midi_take_sequence(&s, &MidiInput::default(), range, MidiPass::Linear, &events, &[]));
        assert_eq!(got, [(0, 60, 960, 1, 100, 40), (0, 64, 1920, 960, 100, 0)], "one note at the press, not two around the clip's ends");
        // The same entries from a loop take without marks are a note held across the loop point.
        let got = notes_of(&midi_take_sequence(&s, &MidiInput::default(), range, MidiPass::Loop { stopped: None, marked: false }, &events, &[]));
        assert_eq!(got.iter().filter(|n| n.1 == 60).count(), 2);
        // In a loop take with marks no mark lies between the two: a late callback again.
        let got = notes_of(&midi_take_sequence(&s, &MidiInput::default(), range, MidiPass::Loop { stopped: None, marked: true }, &events, &[]));
        assert_eq!(got, [(0, 60, 960, 1, 100, 40), (0, 64, 1920, 960, 100, 0)]);
        // A key pressed in the last sample of the range starts at the last tick that plays.
        let unmarked = MidiPass::Loop { stopped: None, marked: false };
        // In a take without marks, a key pressed there and released a tick's worth earlier in
        // the next round went round the loop: judged by where it was pressed, not where it starts.
        let round = [ev(95_999, 0, 0x90, 60, 100), ev(95_975, 0, 0x80, 60, 0)];
        let got = notes_of(&midi_take_sequence(&s, &MidiInput::default(), range, unmarked, &round, &[]));
        assert_eq!(got.iter().map(|n| (n.2, n.3)).collect::<Vec<_>>(), [(0, 3839), (3839, 1)], "the tail and the round after it");
        // Two positions within one tick: a release 22 samples before the press went round too,
        // and a release 22 samples after it is one short note.
        let near = [ev(24_011, 0, 0x90, 60, 100), ev(23_989, 0, 0x80, 60, 0)];
        let got = notes_of(&midi_take_sequence(&s, &MidiInput::default(), range, unmarked, &near, &[]));
        assert_eq!(got.iter().map(|n| (n.2, n.3)).collect::<Vec<_>>(), [(0, 960), (960, 2880)]);
        let forward = [ev(23_989, 0, 0x90, 60, 100), ev(24_011, 0, 0x80, 60, 0)];
        let got = notes_of(&midi_take_sequence(&s, &MidiInput::default(), range, unmarked, &forward, &[]));
        assert_eq!(got.iter().map(|n| (n.2, n.3)).collect::<Vec<_>>(), [(960, 1)]);
        // A controller there stays inside the clip too.
        let cc = [ev(95_999, 0, 0xB0, 7, 90)];
        let seq = midi_take_sequence(&s, &MidiInput::default(), range, MidiPass::Linear, &cc, &[]);
        assert_eq!(seq.ctrls.iter().map(|c| c.tick).collect::<Vec<_>>(), [3839]);
        let late = [ev(95_999, 0, 0x90, 60, 100)];
        let got = notes_of(&midi_take_sequence(&s, &MidiInput::default(), range, MidiPass::Linear, &late, &[]));
        assert_eq!(got.iter().map(|n| (n.2, n.3)).collect::<Vec<_>>(), [(3839, 1)], "not at the tick of the clip's end");
        // A mark of the loop going round means nothing in a pass that did not loop.
        let marked = [ev(24_000, 0, 0x90, 60, 100), ev(96_000, u8::MAX, MidiTakeEvent::WRAP, 0, 0), ev(48_000, 0, 0x80, 60, 0)];
        let got = notes_of(&midi_take_sequence(&s, &MidiInput::default(), range, MidiPass::Linear, &marked, &[]));
        assert_eq!(got.iter().map(|n| (n.2, n.3)).collect::<Vec<_>>(), [(960, 960)]);
        // A punch range: a key pressed in it whose release is stamped before its start is one
        // short note at the press too, and a key pressed and released before it stays out.
        let punch = Range::new(48_000, 144_000);
        let events = [
            ev(30_000, 0, 0x90, 62, 100),
            ev(36_000, 0, 0x80, 62, 0),
            ev(49_000, 0, 0x90, 60, 100),
            ev(47_000, 0, 0x80, 60, 40),
            ev(72_000, 0, 0x90, 64, 100),
            ev(47_400, 0, 0xB0, 64, 127), // a controller stamped there is still left out
            ev(47_500, u8::MAX, MidiTakeEvent::LOST, 0, 0),
        ];
        let seq = midi_take_sequence(&s, &MidiInput::default(), punch, MidiPass::Linear, &events, &[]);
        assert_eq!(notes_of(&seq), [(0, 60, 40, 1, 100, 40), (0, 64, 960, 1, 100, 64)]);
        assert!(seq.ctrls.is_empty());
    }

    #[test]
    fn the_stop_position_of_a_loop_pass_is_not_one_of_the_capped_entries() {
        // Exactly as many entries as a take keeps, the last a key that is still down at the stop.
        let s = Session::default();
        let range = Range::new(0, 96_000);
        let mut events = vec![ev(-1, 0, 0xB0, 1, 0); MAX_MIDI_TAKE_EVENTS - 1];
        events.push(ev(24_000, 0, 0x90, 60, 100));
        let got =
            notes_of(&midi_take_sequence(&s, &MidiInput::default(), range, MidiPass::Loop { stopped: Some(48_000), marked: true }, &events, &[]));
        assert_eq!(got.iter().map(|n| (n.2, n.3)).collect::<Vec<_>>(), [(960, 960)], "the key ends at the stop, not at the loop end");
        let mut e = Engine::default();
        armed(&mut e, "Keys", "none");
        let inputs = midi_record_inputs(&e);
        let take = add_midi_recording_from(&mut e, range, MidiPass::Loop { stopped: Some(48_000), marked: true }, &events, &[], &inputs, false);
        assert_eq!((take.clips.len(), take.gaps), (1, 0), "and a full take is not reported as cut");
        // One entry more and the take is cut: the stop may be in a round whose mark was cut off,
        // so the key is held to the end of the loop instead of ending early.
        events.push(ev(96_000, u8::MAX, MidiTakeEvent::WRAP, 0, 0));
        let got =
            notes_of(&midi_take_sequence(&s, &MidiInput::default(), range, MidiPass::Loop { stopped: Some(48_000), marked: true }, &events, &[]));
        assert_eq!(got.iter().map(|n| (n.2, n.3)).collect::<Vec<_>>(), [(960, 2880)]);
    }

    #[test]
    fn a_stop_in_the_loop_pre_roll_keeps_the_parts_in_the_loop() {
        let mut e = Engine::default();
        let tracks = [armed(&mut e, "Keys", "none"), armed(&mut e, "Pad", "none")];
        let range = Range::new(96_000, 192_000);
        add_midi_recording(&mut e, range, &[ev(120_000, 0, 0x90, 60, 100), ev(144_000, 0, 0x80, 60, 0)], &[], false);
        let parts = tracks.map(|t| sequence(&e, t, range));
        let inputs = midi_record_inputs(&e);
        // A key pressed in the pre-roll and still down at the stop, before the loop or right where it starts.
        let held = ev(50_000, 0, 0x90, 72, 100);
        let pass = |stopped: Samples| MidiPass::Loop { stopped: Some(stopped), marked: true };
        for stopped in [60_000, range.start] {
            let take = add_midi_recording_from(&mut e, range, pass(stopped), &[held], &[], &inputs, false);
            assert!(take.clips.is_empty(), "nothing was played in the loop (stopped at {stopped})");
        }
        assert_eq!(tracks.map(|t| sequence(&e, t, range)), parts);
        e.run("edit.undo").unwrap();
        assert!(tracks.iter().all(|t| e.session().track(*t).unwrap().clips().is_empty()), "the stops made no undo step");
        // What was played in the loop is recorded: the key itself once the loop started, also when
        // the pass stopped where the next round starts, and a key pressed in the loop before the
        // playhead was moved in front of it.
        let notes = |stopped: Samples, events: &[MidiTakeEvent]| {
            let seq = midi_take_sequence(e.session(), &MidiInput::default(), range, pass(stopped), events, &[]);
            seq.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect::<Vec<_>>()
        };
        assert_eq!(notes(120_000, &[held]), [(72, 0, 960)]);
        assert_eq!(notes(range.start, &[held, ev(range.end, u8::MAX, MidiTakeEvent::WRAP, 0, 0)]), [(72, 0, 3840)]);
        assert_eq!(notes(60_000, &[ev(120_000, 0, 0x90, 60, 100)]).len(), 1);
        // In a take without marks, a release earlier than its press says the pass went round: a
        // key held from the pre-roll is not left out then.
        let unmarked = MidiPass::Loop { stopped: Some(range.start), marked: false };
        let went_round = [held, ev(130_000, 0, 0x90, 60, 100), ev(100_000, 0, 0x80, 60, 0)];
        let seq = midi_take_sequence(e.session(), &MidiInput::default(), range, unmarked, &went_round, &[]);
        assert_eq!(seq.notes.iter().filter(|n| n.pitch == 72).count(), 1);
        // Without such a release the pass did not go round, and the key is left out.
        let seq = midi_take_sequence(e.session(), &MidiInput::default(), range, unmarked, &[held], &[]);
        assert!(seq.notes.is_empty());
    }

    #[test]
    fn a_track_taken_out_of_record_during_the_pass_keeps_what_it_recorded() {
        let mut e = Engine::default();
        let t = armed(&mut e, "Keys", "none");
        let range = Range::new(0, 48_000);
        let events = [ev(100, 0, 0x90, 60, 100), ev(200, 0, 0x80, 60, 0)];
        let inputs = midi_record_inputs(&e);
        e.execute("mix.record_arm", &json!({"tracks": [t.0], "value": false})).unwrap();
        let take = add_midi_recording_from(&mut e, range, MidiPass::Linear, &events, &[], &inputs, false);
        assert_eq!(take.clips.len(), 1, "it was record-enabled when the pass started");
        assert_eq!(notes_of(&sequence(&e, t, range)).iter().map(|n| n.1).collect::<Vec<_>>(), [60]);
        // A track that was not record-enabled at the start, and is not now, records nothing.
        e.run("edit.undo").unwrap();
        assert!(add_midi_recording_from(&mut e, range, MidiPass::Linear, &events, &[], &[], false).clips.is_empty());
        // Nor does one that was put in record during the pass: it would get what was played
        // before that, and nobody waited for the end of its take.
        e.execute("mix.record_arm", &json!({"tracks": [t.0], "value": true})).unwrap();
        assert!(add_midi_recording_from(&mut e, range, MidiPass::Linear, &events, &[], &[], false).clips.is_empty());
        assert!(e.session().track(t).unwrap().clips().is_empty());
    }

    #[test]
    fn a_midi_take_keeps_its_starting_filter_until_the_next_pass() {
        let mut e = Engine::default();
        let t = armed(&mut e, "Keys", "none");
        let range = Range::new(12_000, 48_000);
        let events = [
            ev(0, 0, 0x90, 60, 100), // held through the punch
            ev(18_000, 0, 0x80, 60, 0),
            ev(24_000, 0, 0x90, 62, 100),
            ev(36_000, 0, 0x80, 62, 0),
        ];
        let inputs = midi_record_inputs(&e);
        e.execute("setup.midi_input_filter", &json!({"mode": "all_except", "kinds": ["notes"]})).unwrap();
        let first = add_midi_recording_from(&mut e, range, MidiPass::Linear, &events, &[], &inputs, false);
        assert_eq!(first.clips.len(), 1);
        assert_eq!(sequence(&e, t, range).notes.iter().map(|n| (n.pitch, n.start)).collect::<Vec<_>>(), [(60, 0), (62, 480)]);

        e.run("edit.undo").unwrap();
        assert!(e.session().edit.flag("midi.filter.notes"), "undoing Record keeps the new filter");
        let next = midi_record_inputs(&e);
        e.execute("setup.midi_input_filter", &json!({"allow": ["notes"]})).unwrap();
        assert!(add_midi_recording_from(&mut e, range, MidiPass::Linear, &events, &[], &next, false).clips.is_empty());
        assert_eq!(add_midi_recording(&mut e, range, &events, &[], false).clips.len(), 1);
    }

    #[test]
    fn a_track_records_the_input_it_had_when_the_pass_started() {
        let mut e = Engine::default();
        let t = armed(&mut e, "Keys", "MIDI:*:A");
        let other = armed(&mut e, "Other", "MIDI:*:B");
        let devices = ["A".to_string(), "B".to_string()];
        let range = Range::new(0, 48_000);
        let events = [ev(100, 0, 0x90, 60, 100), ev(200, 0, 0x80, 60, 0), ev(300, 1, 0x90, 72, 100), ev(400, 1, 0x80, 72, 0)];
        let inputs = midi_record_inputs(&e);
        assert_eq!(inputs.len(), 2);
        // During the pass the first track is switched to device B.
        e.execute("track.input", &json!({"tracks": [t.0], "input": "MIDI:*:B"})).unwrap();
        let take = add_midi_recording_from(&mut e, range, MidiPass::Linear, &events, &devices, &inputs, false);
        assert_eq!(take.clips.len(), 2);
        assert_eq!(notes_of(&sequence(&e, t, range)).iter().map(|n| n.1).collect::<Vec<_>>(), [60], "what it recorded from A is kept");
        assert_eq!(notes_of(&sequence(&e, other, range)).iter().map(|n| n.1).collect::<Vec<_>>(), [72]);
        // The next pass uses the input as it is when that pass starts.
        e.run("edit.undo").unwrap();
        let inputs = midi_record_inputs(&e);
        add_midi_recording_from(&mut e, range, MidiPass::Linear, &events, &devices, &inputs, false);
        assert_eq!(notes_of(&sequence(&e, t, range)).iter().map(|n| n.1).collect::<Vec<_>>(), [72]);
    }

    #[test]
    fn notes_keep_their_musical_place_at_any_tempo_and_sample_rate() {
        for (hz, bpm) in [(44_100u32, 120.0), (48_000, 90.0), (96_000, 60.0), (192_000, 174.5)] {
            let mut s = Session::new("t", soundcraft_time::SampleRate::new(hz).unwrap());
            s.tempo.set_tempo(0, bpm).unwrap();
            // The pass starts one quarter note in and lasts four.
            let q = (f64::from(hz) * 60.0 / bpm).round() as i64;
            let range = Range::new(q, 5 * q);
            let events = [
                ev(2 * q, 0, 0x90, 60, 100), // held to the end of the pass
                ev(3 * q, 0, 0x90, 64, 100),
                ev(4 * q, 0, 0x80, 64, 0),
            ];
            let seq = midi_take_sequence(&s, &MidiInput::default(), range, MidiPass::Linear, &events, &[]);
            let near = |got: i64, want: i64| (got - want).abs() <= 1;
            let n = notes_of(&seq);
            assert_eq!(n.len(), 2, "{hz} Hz, {bpm} bpm");
            assert!(near(n[0].2, 960) && near(n[0].3, 2880), "{hz} Hz, {bpm} bpm: the held note ends with the pass: {n:?}");
            assert!(near(n[1].2, 1920) && near(n[1].3, 960), "{hz} Hz, {bpm} bpm: {n:?}");
        }
    }

    #[test]
    fn each_input_filter_kind_keeps_its_own_messages_out_of_the_take() {
        let events = [
            ev(100, 0, 0x90, 60, 100),
            ev(200, 0, 0x80, 60, 0),
            ev(300, 0, 0xA0, 60, 50),
            ev(400, 0, 0xB0, 1, 60),
            ev(500, 0, 0xC0, 5, 0),
            ev(600, 0, 0xD0, 70, 0),
            ev(700, 0, 0xE0, 0, 80),
            ev(800, 0, MidiTakeEvent::SYSEX, 0, 0),
        ];
        let sysex = [XG_ON.to_vec()];
        let range = Range::new(0, 48_000);
        // What is left of (notes, poly pressure, controllers, programs, channel pressure, bends,
        // SysEx).
        let kept = |filter: &[&str]| {
            let mut e = Engine::default();
            let t = armed(&mut e, "Keys", "none");
            e.execute("setup.midi_input_filter", &json!({ "filter": filter })).unwrap();
            let take = MidiTakeData { events: &events, sysex: &sysex };
            if take_with_sysex(&mut e, range, MidiPass::Linear, take, &[]).clips.is_empty() {
                return [0; 7];
            }
            let seq = sequence(&e, t, range);
            let ctrls = |f: &dyn Fn(&CtrlKind) -> bool| seq.ctrls.iter().filter(|c| f(&c.kind)).count();
            [
                seq.notes.len(),
                ctrls(&|k| matches!(k, CtrlKind::PolyPressure(_))),
                ctrls(&|k| matches!(k, CtrlKind::Cc(_))),
                ctrls(&|k| matches!(k, CtrlKind::Program)),
                ctrls(&|k| matches!(k, CtrlKind::ChannelPressure)),
                ctrls(&|k| matches!(k, CtrlKind::PitchBend)),
                seq.sysex.len(),
            ]
        };
        assert_eq!(kept(&[]), [1; 7]);
        let kinds = ["notes", "poly_aftertouch", "cc", "program", "mono_aftertouch", "pitch_bend", "sysex"];
        for (i, kind) in kinds.into_iter().enumerate() {
            let mut want = [1; 7];
            want[i] = 0;
            assert_eq!(kept(&[kind]), want, "{kind}");
        }
        assert_eq!(kept(&kinds), [0; 7], "nothing left: no clip");
        assert_eq!(kept(&["realtime"]), [1; 7], "real-time messages never reach a take");
        // "Only System Exclusive" (Reference Guide p.828, step 2): the dump and nothing else.
        assert_eq!(kept(&kinds[..6]), [0, 0, 0, 0, 0, 0, 1]);
    }

    #[test]
    fn midi_clips_join_the_undo_step_of_the_audio_takes_of_the_same_pass() {
        let mut e = Engine::default();
        let t = armed(&mut e, "Keys", "none");
        let range = Range::new(0, 48_000);
        let events = [ev(100, 0, 0x90, 60, 100), ev(200, 0, 0x80, 60, 0)];
        let clips = |e: &Engine| e.session().track(t).unwrap().clips().len();
        // On its own the take is one undo step called MIDI Recording.
        let before = e.undo_label().map(str::to_string);
        assert_eq!(add_midi_recording(&mut e, range, &events, &[], false).clips.len(), 1);
        assert_eq!(e.undo_label(), Some("MIDI Recording"));
        e.run("edit.undo").unwrap();
        assert_eq!((clips(&e), e.undo_label().map(str::to_string)), (0, before.clone()));
        // With audio takes of the same pass, it adds no step of its own: theirs covers it.
        assert_eq!(add_midi_recording(&mut e, range, &events, &[], true).clips.len(), 1);
        assert_eq!((clips(&e), e.undo_label().map(str::to_string)), (1, before));
        // A take that makes no clip makes no step either.
        let mut e = Engine::default();
        armed(&mut e, "Keys", "MIDI:*:Nothing");
        let before = e.undo_label().map(str::to_string);
        assert!(add_midi_recording(&mut e, range, &events, &["Keys".to_string()], false).clips.is_empty());
        assert_eq!(e.undo_label().map(str::to_string), before);
    }

    #[test]
    fn a_device_index_without_a_name_reaches_only_tracks_that_take_every_device() {
        let mut e = Engine::default();
        let all = armed(&mut e, "All", "none");
        let keys = armed(&mut e, "Keys", "MIDI:*:Keys");
        let channel = armed(&mut e, "Ch 3", "MIDI:3:*");
        let range = Range::new(0, 48_000);
        // Device 200 is past the name list; `u8::MAX` is a port that never got an index.
        let events = [ev(100, 200, 0x92, 60, 100), ev(200, 200, 0x82, 60, 0), ev(300, u8::MAX, 0x90, 62, 100), ev(400, u8::MAX, 0x80, 62, 0)];
        let take = add_midi_recording(&mut e, range, &events, &["Keys".to_string()], false);
        assert_eq!(take.clips.len(), 2);
        assert_eq!(notes_of(&sequence(&e, all, range)).len(), 2);
        assert_eq!(notes_of(&sequence(&e, channel, range)).iter().map(|n| n.1).collect::<Vec<_>>(), [60], "its channel, any device");
        assert!(e.session().track(keys).unwrap().clips().is_empty(), "not the named device");
    }

    #[test]
    fn events_past_the_limit_are_left_out_and_the_take_is_reported_incomplete() {
        let mut e = Engine::default();
        let t = armed(&mut e, "Keys", "none");
        let range = Range::new(0, 48_000);
        // The limit's worth of events from before the pass, then two notes: one inside the limit…
        let mut events = vec![ev(-1, 0, 0xB0, 1, 0); MAX_MIDI_TAKE_EVENTS - 2];
        events.extend([ev(100, 0, 0x90, 60, 100), ev(200, 0, 0x80, 60, 0)]);
        let take = add_midi_recording(&mut e, range, &events, &[], false);
        assert_eq!((take.clips.len(), take.gaps), (1, 0), "exactly the limit is complete");
        e.run("edit.undo").unwrap();
        // …and one past it.
        events.extend([ev(300, 0, 0x90, 72, 100), ev(400, 0, 0x80, 72, 0)]);
        let take = add_midi_recording(&mut e, range, &events, &[], false);
        assert_eq!((take.clips.len(), take.gaps), (1, 1), "the cut is reported");
        assert_eq!(notes_of(&sequence(&e, t, range)).iter().map(|n| n.1).collect::<Vec<_>>(), [60]);
    }

    fn style(loop_record: bool, merge: &[bool], release: MergeRelease) -> MidiRecordStyle {
        MidiRecordStyle { loop_record, merge: merge.to_vec(), release, same_pass: false, punched_in: None }
    }

    /// Record `events` on every record-enabled track as `style` says.
    fn record(e: &mut Engine, range: Range, pass: MidiPass, events: &[MidiTakeEvent], style: &MidiRecordStyle) -> MidiTake {
        let inputs = midi_record_inputs(e);
        add_midi_recording_with(e, range, pass, (MidiTakeData { events, sysex: &[] }, &[]), &[], &inputs, style)
    }

    fn midi_of(c: &Clip) -> &Sequence {
        let ClipContent::Midi { sequence } = &c.content else { panic!("not a MIDI clip") };
        sequence
    }

    /// The pitches of the notes in every clip of the track's playlist, clip by clip.
    fn pitches(e: &Engine, t: TrackId) -> Vec<Vec<u8>> {
        e.session().track(t).unwrap().clips().iter().map(|c| midi_of(c).notes.iter().map(|n| n.pitch).collect()).collect()
    }

    const Q: Samples = 24_000;
    const LOOP: Range = Range { start: 0, end: 4 * Q };
    const WRAP: MidiTakeEvent = MidiTakeEvent { at: 4 * Q, device: u8::MAX, status: MidiTakeEvent::WRAP, data1: 0, data2: 0 };

    #[test]
    fn loop_record_makes_a_take_for_each_round_that_received_new_material() {
        let mut e = Engine::default();
        let t = armed(&mut e, "Keys", "none");
        let events = [
            ev(Q, 0, 0x90, 60, 100), // round 1: a note…
            ev(2 * Q, 0, 0x80, 60, 0),
            ev(3 * Q, 0, 0x90, 67, 100), // …and a key held into round 2
            WRAP,
            ev(Q, 0, 0x80, 67, 0), // round 2: only the release of that key
            WRAP,
            ev(Q, 0, 0x90, 64, 100), // round 3: another note
            ev(2 * Q, 0, 0x80, 64, 0),
            WRAP,
            ev(Q / 2, 0, 0xB0, 1, 90), // round 4, stopped half way: a controller only
        ];
        let pass = MidiPass::Loop { stopped: Some(2 * Q), marked: true };
        let before = e.undo_label().map(str::to_string);
        for merge in [false, true] {
            // MIDI Merge has no effect in Loop Record.
            let take = record(&mut e, LOOP, pass, &events, &style(true, &[merge], MergeRelease::default()));
            assert_eq!(take.clips.len(), 3, "rounds 1, 3 and 4; round 2 played nothing new");
            let track = e.session().track(t).unwrap();
            let names: Vec<&str> = track.playlists.iter().map(|p| p.name.as_str()).collect();
            assert_eq!(names.len(), 3, "{names:?}");
            assert!(names[1].starts_with("Keys.") && names[2].starts_with("Keys.") && names[1] != names[2], "{names:?}");
            assert_eq!(track.active_playlist, 2, "the last take is the track's");
            let takes: Vec<&Clip> = track.playlists.iter().flat_map(|p| p.clips.iter()).collect();
            assert!(takes.iter().all(|c| c.range() == LOOP), "every take is the loop");
            let notes: Vec<Vec<u8>> = takes.iter().map(|c| midi_of(c).notes.iter().map(|n| n.pitch).collect()).collect();
            // Round 1 holds its note and the part of the key held to the loop end; the part held
            // into round 2 made no take of its own.
            assert_eq!(notes, [vec![60, 67], vec![64], vec![]]);
            assert_eq!(midi_of(takes[2]).ctrls.len(), 1);
            // One undo step takes back every take and playlist of the pass.
            assert_eq!(e.undo_label(), Some("MIDI Recording"));
            e.run("edit.undo").unwrap();
            let track = e.session().track(t).unwrap();
            assert_eq!((track.playlists.len(), track.clips().len()), (1, 0));
            assert_eq!(e.undo_label().map(str::to_string), before);
        }
    }

    #[test]
    fn a_loop_record_take_replaces_what_the_loop_covers_and_each_track_counts_its_own_input() {
        let mut e = Engine::default();
        let a = armed(&mut e, "A", "MIDI:*:A");
        let b = armed(&mut e, "B", "MIDI:*:B");
        let devices = ["A".to_string(), "B".to_string()];
        // Something on A's playlist already.
        add_midi_recording(&mut e, LOOP, &[ev(0, 0, 0x90, 50, 100), ev(Q, 0, 0x80, 50, 0)], &devices, false);
        assert_eq!(e.session().track(a).unwrap().clips().len(), 1);
        let events = [ev(Q, 1, 0x90, 60, 100), ev(2 * Q, 1, 0x80, 60, 0), WRAP, ev(Q, 0, 0x90, 62, 100), ev(2 * Q, 0, 0x80, 62, 0)];
        let inputs = midi_record_inputs(&e);
        let pass = MidiPass::Loop { stopped: Some(3 * Q), marked: true };
        let take = add_midi_recording_with(
            &mut e,
            LOOP,
            pass,
            (MidiTakeData { events: &events, sysex: &[] }, &[]),
            &devices,
            &inputs,
            &style(true, &[], MergeRelease::default()),
        );
        assert_eq!(take.clips.len(), 2);
        // A got material in round 2 only: one take, on its own playlist, in place of what was
        // there; B in round 1 only.
        assert_eq!(pitches(&e, a), [vec![62]]);
        assert_eq!(pitches(&e, b), [vec![60]]);
        assert_eq!((e.session().track(a).unwrap().playlists.len(), e.session().track(b).unwrap().playlists.len()), (1, 1));
    }

    #[test]
    fn a_replace_round_cut_short_by_stop_keeps_what_the_earlier_round_played_after_the_stop() {
        let mut e = Engine::default();
        let t = armed(&mut e, "Keys", "none");
        let events = [
            ev(Q / 2, 0, 0x90, 60, 100), // round 1: early and late notes
            ev(Q, 0, 0x80, 60, 0),
            ev(3 * Q, 0, 0x90, 72, 100),
            ev(3 * Q + Q / 4, 0, 0x80, 72, 0),
            WRAP,
            ev(Q / 2, 0, 0x90, 62, 100), // round 2, stopped at 1.5 Q: one note
            ev(Q, 0, 0x80, 62, 0),
        ];
        let stop = Q + Q / 2;
        let pass = MidiPass::Loop { stopped: Some(stop), marked: true };
        record(&mut e, LOOP, pass, &events, &style(false, &[false], MergeRelease::default()));
        let track = e.session().track(t).unwrap();
        let clips: Vec<(Samples, Samples, Vec<u8>)> =
            track.clips().iter().map(|c| (c.start, c.range().end, midi_of(c).notes.iter().map(|n| n.pitch).collect())).collect();
        // Round 2 replaces the loop up to the stop; round 1's late note, after the stop, stays.
        assert_eq!(clips, [(0, stop, vec![62]), (stop, LOOP.end, vec![72])]);
        // Stopped at the wrap itself: the new round covered nothing and changes nothing.
        e.run("edit.undo").unwrap();
        let mut at_wrap = events[..5].to_vec();
        at_wrap.push(ev(0, 0, 0xB0, 1, 9));
        record(&mut e, LOOP, MidiPass::Loop { stopped: Some(0), marked: true }, &at_wrap, &style(false, &[false], MergeRelease::default()));
        assert_eq!(pitches(&e, t), [vec![60, 72]]);
    }

    #[test]
    fn letting_go_of_the_sustain_pedal_in_a_later_round_is_not_new_material() {
        let mut e = Engine::default();
        let t = armed(&mut e, "Keys", "none");
        let events = [
            ev(Q / 4, 0, 0xB0, 64, 127), // round 1: the pedal down, a note…
            ev(Q, 0, 0x90, 60, 100),
            ev(2 * Q, 0, 0x80, 60, 0),
            WRAP,
            ev(Q / 4, 0, 0xB0, 64, 0), // round 2: only the pedal let go
        ];
        let pass = MidiPass::Loop { stopped: Some(Q), marked: true };
        // Replacing: the notes of round 1 stay.
        record(&mut e, LOOP, pass, &events, &style(false, &[false], MergeRelease::default()));
        let notes: Vec<u8> = e.session().track(t).unwrap().clips().iter().flat_map(|c| midi_of(c).notes.iter().map(|n| n.pitch)).collect();
        assert_eq!(notes, [60]);
        // Loop Record: no take, no playlist for round 2.
        e.run("edit.undo").unwrap();
        let take = record(&mut e, LOOP, pass, &events, &style(true, &[], MergeRelease::default()));
        assert_eq!(take.clips.len(), 1);
        let track = e.session().track(t).unwrap();
        assert_eq!((track.playlists.len(), track.active_playlist), (1, 0));
        assert_eq!(pitches(&e, t), [vec![60]]);
        // The pedal pressed, and another controller back at rest, are played.
        for (cc, value) in [(64, 127), (1, 0)] {
            let events = [ev(Q, 0, 0x90, 60, 100), ev(2 * Q, 0, 0x80, 60, 0), WRAP, ev(Q / 4, 0, 0xB0, cc, value)];
            let take = record(&mut e, LOOP, pass, &events, &style(true, &[], MergeRelease::default()));
            assert_eq!(take.clips.len(), 2, "controller {cc} to {value} is a new take");
            e.run("edit.undo").unwrap();
        }
    }

    #[test]
    fn a_pass_that_received_nothing_leaves_the_document_and_its_history_alone() {
        let mut e = Engine::default();
        let t = armed(&mut e, "Keys", "none");
        e.mark_clean();
        let (revision, label) = (e.revision, e.undo_label().map(str::to_string));
        let pass = MidiPass::Loop { stopped: Some(2 * Q), marked: true };
        for style in [
            style(false, &[false], MergeRelease::default()),
            style(false, &[true], MergeRelease::default()),
            style(true, &[], MergeRelease::default()),
        ] {
            for (pass, events) in [(MidiPass::Linear, vec![]), (pass, vec![WRAP]), (pass, vec![ev(0, 0, 0x80, 60, 0)])] {
                let take = record(&mut e, LOOP, pass, &events, &style);
                assert!(take.clips.is_empty() && take.merged.is_empty());
                assert!(!e.dirty, "nothing was recorded, so nothing is unsaved");
                assert_eq!((e.revision, e.undo_label().map(str::to_string)), (revision, label.clone()));
                assert!(e.session().track(t).unwrap().clips().is_empty());
            }
        }
        // A round that only let go of the sustain pedal is no new material: where nothing is
        // merged, a looped pass writes nothing for it either.
        for style in [style(false, &[false], MergeRelease::default()), style(true, &[], MergeRelease::default())] {
            let take = record(&mut e, LOOP, pass, &[WRAP, ev(Q / 4, 0, 0xB0, 64, 0)], &style);
            assert!(take.clips.is_empty() && take.merged.is_empty());
            assert!(!e.dirty, "nothing was written, so nothing is unsaved");
            assert_eq!((e.revision, e.undo_label().map(str::to_string)), (revision, label.clone()));
            assert!(e.session().track(t).unwrap().clips().is_empty());
        }
    }

    #[test]
    fn loop_playback_with_midi_merge_layers_the_rounds_in_one_clip() {
        let mut e = Engine::default();
        let t = armed(&mut e, "Drums", "none");
        let events = [
            ev(0, 0, 0x99, 42, 100), // hi-hats in round 1
            ev(Q / 4, 0, 0x89, 42, 0),
            ev(2 * Q, 0, 0x99, 42, 100),
            ev(2 * Q + Q / 4, 0, 0x89, 42, 0),
            WRAP,
            ev(Q, 0, 0x99, 36, 100), // the kick in round 2
            ev(Q + Q / 4, 0, 0x89, 36, 0),
        ];
        let pass = MidiPass::Loop { stopped: Some(2 * Q), marked: true };
        let take = record(&mut e, LOOP, pass, &events, &style(false, &[true], MergeRelease::default()));
        assert_eq!(take.clips.len(), 1);
        let mut got = pitches(&e, t);
        got[0].sort_unstable();
        assert_eq!(got, [vec![36, 42, 42]], "both rounds, one clip");
        // Without MIDI Merge the last round that played something replaces the earlier ones; a
        // round with nothing new played changes nothing.
        e.run("edit.undo").unwrap();
        let mut silent_last = events.to_vec();
        silent_last.push(WRAP);
        record(&mut e, LOOP, pass, &silent_last, &style(false, &[false], MergeRelease::default()));
        assert_eq!(pitches(&e, t), [vec![36]]);
        // MIDI Merge switched on during round 2: round 2 is merged into round 1.
        e.run("edit.undo").unwrap();
        record(&mut e, LOOP, pass, &silent_last, &style(false, &[false, true], MergeRelease::default()));
        let mut got = pitches(&e, t);
        got[0].sort_unstable();
        assert_eq!(got, [vec![36, 42, 42]]);
    }

    #[test]
    fn a_key_held_over_the_loop_point_in_merge_mode_covers_the_loop_once() {
        let mut e = Engine::default();
        let t = armed(&mut e, "Keys", "none");
        // Pressed in round 1 at three quarters, released in round 3 at one quarter.
        let events = [ev(3 * Q, 0, 0x90, 60, 100), WRAP, WRAP, ev(Q, 0, 0x80, 60, 0)];
        record(&mut e, LOOP, MidiPass::Loop { stopped: Some(2 * Q), marked: true }, &events, &style(false, &[true], MergeRelease::default()));
        let clip = e.session().track(t).unwrap().clips()[0].clone();
        let mut spans: Vec<(i64, i64)> = midi_of(&clip).notes.iter().map(|n| (n.start, n.end())).collect();
        spans.sort_unstable();
        assert_eq!(spans, [(0, 2880), (2880, 3840)], "no two notes of the key overlap");
    }

    /// A track with one MIDI clip over the first two quarters: notes C4 and E4 and a ramp of
    /// controller 1, controller 7 and pitch bend events.
    fn with_a_clip(e: &mut Engine) -> (TrackId, ClipId) {
        let t = armed(e, "Keys", "none");
        let mut events = vec![ev(0, 0, 0x90, 60, 100), ev(Q, 0, 0x80, 60, 0), ev(Q, 0, 0x90, 64, 100), ev(2 * Q - 1, 0, 0x80, 64, 0)];
        for i in 0..8u8 {
            let at = i64::from(i) * Q / 4;
            events.extend([ev(at, 0, 0xB0, 1, i * 16), ev(at, 0, 0xE0, 0, 64 + i), ev(at, 0, 0xB0, 7, 100)]);
        }
        add_midi_recording(e, Range::new(0, 2 * Q), &events, &[], false);
        let host = e.session().track(t).unwrap().clips()[0].id;
        (t, host)
    }

    #[test]
    fn midi_merge_writes_into_the_clips_there_and_fills_only_the_gaps() {
        let mut e = Engine::default();
        let (t, host) = with_a_clip(&mut e);
        let before = e.session().track(t).unwrap().clips()[0].clone();
        // A punch from the second quarter to the fourth: a note inside the clip, one after it.
        let range = Range::new(Q, 4 * Q);
        let events =
            [ev(Q + Q / 2, 0, 0x90, 72, 100), ev(Q + Q / 2 + 100, 0, 0x80, 72, 0), ev(3 * Q, 0, 0x90, 74, 100), ev(3 * Q + 100, 0, 0x80, 74, 0)];
        let take = record(&mut e, range, MidiPass::Linear, &events, &style(false, &[true], MergeRelease::default()));
        assert_eq!(take.merged, [host]);
        let clips = e.session().track(t).unwrap().clips().to_vec();
        assert_eq!(clips.len(), 2);
        assert_eq!((clips[0].id, clips[0].range()), (host, before.range()), "the clip keeps its place and length");
        assert_eq!(clips[1].range(), Range::new(2 * Q, 4 * Q), "the new clip fills the gap and nothing else");
        assert_eq!(take.clips, [clips[1].id]);
        assert_eq!(pitches(&e, t), [vec![60, 64, 72], vec![74]], "what was there plays on");
        // Note positions inside the clip are counted from its start.
        assert_eq!(midi_of(&clips[0]).notes.iter().find(|n| n.pitch == 72).map(|n| n.start), Some(1440));
        e.run("edit.undo").unwrap();
        assert_eq!(e.session().track(t).unwrap().clips(), [before]);
    }

    #[test]
    fn a_new_note_on_a_key_that_is_sounding_ends_the_earlier_one() {
        let mut e = Engine::default();
        let (t, _) = with_a_clip(&mut e);
        // C4 sounds over the first quarter; it is played again half way through it.
        let events = [ev(Q / 2, 0, 0x90, 60, 90), ev(Q, 0, 0x80, 60, 0)];
        record(&mut e, Range::new(0, 2 * Q), MidiPass::Linear, &events, &style(false, &[true], MergeRelease::default()));
        let clip = e.session().track(t).unwrap().clips()[0].clone();
        let c4: Vec<(i64, i64, u8)> = midi_of(&clip).notes.iter().filter(|n| n.pitch == 60).map(|n| (n.start, n.end(), n.velocity)).collect();
        assert_eq!(c4, [(0, 480, 100), (480, 960, 90)]);
    }

    #[test]
    fn the_release_mode_decides_how_far_new_controller_values_replace_the_old() {
        // New values of controller 1 and pitch bend from the first eighth to the second quarter
        // of a punch over the whole clip; controller 7 and a program change are not played over.
        let events = [ev(Q / 2, 0, 0xB0, 1, 5), ev(Q, 0, 0xB0, 1, 6), ev(Q / 2, 0, 0xE0, 0, 0), ev(Q, 0, 0xE0, 0, 1), ev(Q, 0, 0xC0, 9, 0)];
        let range = Range::new(0, 2 * Q);
        let run = |release| {
            let mut e = Engine::default();
            let (t, _) = with_a_clip(&mut e);
            record(&mut e, range, MidiPass::Linear, &events, &style(false, &[true], release));
            let clip = e.session().track(t).unwrap().clips()[0].clone();
            midi_of(&clip).ctrls.clone()
        };
        let ticks = |ctrls: &[CtrlEvent], kind: CtrlKind| ctrls.iter().filter(|c| c.kind == kind).map(|c| c.tick).collect::<Vec<_>>();
        // Latch Until Next Event: the old values between the first and last new value give way;
        // after it the old ramp plays on.
        let lune = run(MergeRelease::LatchUntilNextEvent);
        assert_eq!(ticks(&lune, CtrlKind::Cc(1)), [0, 240, 480, 960, 1200, 1440, 1680]);
        assert_eq!(ticks(&lune, CtrlKind::PitchBend), ticks(&lune, CtrlKind::Cc(1)), "pitch bend is a continuous controller too");
        // Latch: from the first new value to the stop.
        let latch = run(MergeRelease::Latch);
        assert_eq!(ticks(&latch, CtrlKind::Cc(1)), [0, 240, 480, 960]);
        assert_eq!(ticks(&latch, CtrlKind::PitchBend), [0, 240, 480, 960]);
        for ctrls in [&lune, &latch] {
            assert_eq!(ticks(ctrls, CtrlKind::Cc(7)).len(), 8, "a controller not played over is kept");
            assert_eq!(ticks(ctrls, CtrlKind::Program), [960], "a program change is merged as it is");
        }
    }

    #[test]
    fn latch_goes_on_writing_the_last_value_over_the_later_rounds_of_a_loop() {
        let mut e = Engine::default();
        let t = armed(&mut e, "Keys", "none");
        // Controller 1 moved in round 1 only; round 2 plays a note.
        let events = [ev(Q, 0, 0xB0, 1, 10), ev(2 * Q, 0, 0xB0, 1, 20), WRAP, ev(Q / 2, 0, 0x90, 60, 100), ev(Q, 0, 0x80, 60, 0)];
        let pass = MidiPass::Loop { stopped: Some(3 * Q), marked: true };
        let cc1 = |e: &Engine| {
            let clip = e.session().track(t).unwrap().clips()[0].clone();
            midi_of(&clip).ctrls.iter().filter(|c| c.kind == CtrlKind::Cc(1)).map(|c| (c.tick, c.value)).collect::<Vec<_>>()
        };
        record(&mut e, LOOP, pass, &events, &style(false, &[true], MergeRelease::Latch));
        assert_eq!(cc1(&e), [(0, 20)], "round 2 holds the last value over the whole loop");
        e.run("edit.undo").unwrap();
        record(&mut e, LOOP, pass, &events, &style(false, &[true], MergeRelease::LatchUntilNextEvent));
        assert_eq!(cc1(&e), [(960, 10), (1920, 20)], "round 2 leaves round 1's values alone");
    }

    #[test]
    fn an_edit_locked_clip_is_not_merged_into() {
        let mut e = Engine::default();
        let (t, host) = with_a_clip(&mut e);
        e.session_mut().find_clip_mut(host).unwrap().edit_locked = true;
        let before = e.session().track(t).unwrap().clips()[0].clone();
        let events = [ev(Q / 2, 0, 0x90, 72, 100), ev(Q, 0, 0x80, 72, 0)];
        let take = record(&mut e, Range::new(0, 2 * Q), MidiPass::Linear, &events, &style(false, &[true], MergeRelease::default()));
        assert!(take.merged.is_empty());
        let clips = e.session().track(t).unwrap().clips().to_vec();
        assert!(clips.contains(&before), "the locked clip is as it was");
        assert_eq!(take.clips.len(), 1, "what was played is in a new clip over it");
    }

    #[test]
    fn what_is_played_in_the_last_tick_before_an_edit_locked_clip_is_kept() {
        let mut e = Engine::default();
        let (t, host) = with_a_clip(&mut e);
        {
            let c = e.session_mut().find_clip_mut(host).unwrap();
            c.edit_locked = true;
            c.start = Q;
        }
        let locked = e.session().track(t).unwrap().clips()[0].clone();
        // A note and a controller one sample before the locked clip, which round to its first tick.
        let events = [ev(Q - 1, 0, 0x90, 72, 100), ev(Q - 1, 0, 0xB0, 11, 50), ev(Q + Q / 2, 0, 0x80, 72, 0)];
        let range = Range::new(0, 4 * Q);
        let take = record(&mut e, range, MidiPass::Linear, &events, &style(false, &[true], MergeRelease::default()));
        assert!(take.merged.is_empty() && take.clips.len() == 1, "{take:?}");
        let clips = e.session().track(t).unwrap().clips().to_vec();
        assert!(clips.contains(&locked), "the locked clip is as it was");
        let new = clips.iter().find(|c| c.id == take.clips[0]).unwrap();
        assert!(midi_of(new).notes.iter().any(|n| n.pitch == 72), "the note is in the new clip: {:?}", midi_of(new));
        assert!(midi_of(new).ctrls.iter().any(|c| matches!(c.kind, CtrlKind::Cc(11))), "the controller is in the new clip: {:?}", midi_of(new));
    }

    #[test]
    fn without_midi_merge_a_pass_in_a_line_replaces_the_range_as_before() {
        let mut e = Engine::default();
        let (t, _) = with_a_clip(&mut e);
        let events = [ev(Q / 2, 0, 0x90, 72, 100), ev(Q, 0, 0x80, 72, 0)];
        let take = record(&mut e, Range::new(0, 2 * Q), MidiPass::Linear, &events, &style(false, &[false], MergeRelease::default()));
        assert!(take.merged.is_empty());
        assert_eq!(pitches(&e, t), [vec![72]]);
    }

    #[test]
    fn a_first_loop_round_stopped_before_the_wrap_replaces_only_up_to_the_stop() {
        let mut e = Engine::default();
        let t = armed(&mut e, "Keys", "none");
        // On the track already: a note early in the loop and one late in it.
        add_midi_recording(
            &mut e,
            LOOP,
            &[ev(Q / 4, 0, 0x90, 50, 100), ev(Q / 2, 0, 0x80, 50, 0), ev(3 * Q, 0, 0x90, 72, 100), ev(3 * Q + Q / 4, 0, 0x80, 72, 0)],
            &[],
            false,
        );
        // Loop Playback, MIDI Merge off: stopped half way through the second quarter of round 1.
        let events = [ev(Q / 2, 0, 0x90, 62, 100), ev(Q, 0, 0x80, 62, 0)];
        let stop = Q + Q / 2;
        let pass = MidiPass::Loop { stopped: Some(stop), marked: true };
        record(&mut e, LOOP, pass, &events, &style(false, &[false], MergeRelease::default()));
        let spans = |e: &Engine| -> Vec<(Samples, Samples, Vec<u8>)> {
            e.session()
                .track(t)
                .unwrap()
                .clips()
                .iter()
                .map(|c| (c.start, c.range().end, midi_of(c).notes.iter().map(|n| n.pitch).collect()))
                .collect()
        };
        assert_eq!(spans(&e), [(0, stop, vec![62]), (stop, LOOP.end, vec![72])], "the note after the stop stays");
        // A Loop Record take is the loop's length however early the pass stopped.
        e.run("edit.undo").unwrap();
        record(&mut e, LOOP, pass, &events, &style(true, &[], MergeRelease::default()));
        assert_eq!(spans(&e), [(0, LOOP.end, vec![62])]);
    }

    #[test]
    fn each_track_keeps_its_clips_in_the_result_when_several_record() {
        let mut e = Engine::default();
        armed(&mut e, "A", "MIDI:*:A");
        armed(&mut e, "B", "MIDI:*:B");
        let devices = ["A".to_string(), "B".to_string()];
        let events = [ev(0, 0, 0x90, 60, 100), ev(Q, 0, 0x80, 60, 0), ev(0, 1, 0x90, 62, 100), ev(Q, 1, 0x80, 62, 0)];
        let inputs = midi_record_inputs(&e);
        for merge in [false, true] {
            let take = add_midi_recording_with(
                &mut e,
                LOOP,
                MidiPass::Linear,
                (MidiTakeData { events: &events, sysex: &[] }, &[]),
                &devices,
                &inputs,
                &style(false, &[merge], MergeRelease::default()),
            );
            assert_eq!(take.clips.len() + take.merged.len(), 2, "one clip on each track (merge: {merge})");
        }
    }

    #[test]
    fn a_loop_round_stopped_at_its_wrap_does_not_latch_over_the_loop_start() {
        let mut e = Engine::default();
        let t = armed(&mut e, "Keys", "none");
        // Round 1 moves controller 1 at the loop start and half way; the pass stops at the wrap.
        let events = [ev(0, 0, 0xB0, 1, 5), ev(2 * Q, 0, 0xB0, 1, 20), WRAP];
        record(&mut e, LOOP, MidiPass::Loop { stopped: Some(0), marked: true }, &events, &style(false, &[true], MergeRelease::Latch));
        let clip = e.session().track(t).unwrap().clips()[0].clone();
        let cc1: Vec<(i64, i32)> = midi_of(&clip).ctrls.iter().filter(|c| c.kind == CtrlKind::Cc(1)).map(|c| (c.tick, c.value)).collect();
        assert_eq!(cc1, [(0, 5), (1920, 20)]);
    }

    #[test]
    fn a_clip_whose_controllers_give_way_counts_as_merged_into() {
        let mut e = Engine::default();
        let t = armed(&mut e, "Keys", "none");
        // Two clips side by side, each with a controller 1 value.
        add_midi_recording(&mut e, Range::new(0, Q), &[ev(Q / 2, 0, 0xB0, 1, 40)], &[], false);
        add_midi_recording(&mut e, Range::new(Q, 2 * Q), &[ev(Q + Q / 2, 0, 0xB0, 1, 50)], &[], false);
        let ids: Vec<ClipId> = e.session().track(t).unwrap().clips().iter().map(|c| c.id).collect();
        // Latch: one new value in the first clip writes over the second clip's to the stop.
        let take = record(&mut e, Range::new(0, 2 * Q), MidiPass::Linear, &[ev(Q / 4, 0, 0xB0, 1, 9)], &style(false, &[true], MergeRelease::Latch));
        assert!(midi_of(&e.session().track(t).unwrap().clips()[1]).ctrls.is_empty());
        let mut merged = take.merged.clone();
        merged.sort_unstable();
        assert_eq!(merged, ids);
    }

    #[test]
    fn a_merged_pass_of_one_tick_keeps_its_controller() {
        let mut e = Engine::default();
        let t = armed(&mut e, "Keys", "none");
        let take = record(&mut e, Range::new(0, 1), MidiPass::Linear, &[ev(0, 0, 0xB0, 1, 9)], &style(false, &[true], MergeRelease::default()));
        assert_eq!(take.clips.len(), 1);
        assert_eq!(midi_of(&e.session().track(t).unwrap().clips()[0]).ctrls.len(), 1);
    }

    #[test]
    fn a_clip_shorter_than_a_tick_still_receives_what_is_merged_into_it() {
        let mut e = Engine::default();
        let t = armed(&mut e, "Keys", "none");
        let merge = style(false, &[true], MergeRelease::default());
        record(&mut e, Range::new(0, 1), MidiPass::Linear, &[ev(0, 0, 0xB0, 1, 9)], &merge);
        let take = record(&mut e, Range::new(0, 1), MidiPass::Linear, &[ev(0, 0, 0xB0, 1, 30)], &merge);
        assert!(take.clips.is_empty());
        let clips = e.session().track(t).unwrap().clips();
        assert_eq!(clips.len(), 1);
        assert_eq!(midi_of(&clips[0]).ctrls.iter().map(|c| c.value).collect::<Vec<_>>(), [30]);
    }

    #[test]
    fn a_note_played_at_the_start_of_a_clip_shorter_than_a_tick_goes_where_it_can_sound_whole() {
        // Playback ends a note at its clip's end: in a clip shorter than a tick, a note would
        // hardly sound. The controller stays in that clip; the note goes into the gap after it.
        let mut e = Engine::default();
        let t = armed(&mut e, "Keys", "none");
        let merge = style(false, &[true], MergeRelease::default());
        record(&mut e, Range::new(0, 1), MidiPass::Linear, &[ev(0, 0, 0xB0, 1, 9)], &merge);
        let events = [ev(0, 0, 0xB0, 1, 30), ev(0, 0, 0x90, 60, 100), ev(Q / 2, 0, 0x80, 60, 0)];
        record(&mut e, Range::new(0, Q), MidiPass::Linear, &events, &merge);
        let clips: Vec<(Samples, Samples, Vec<(u8, i64, i64)>, Vec<i32>)> = e
            .session()
            .track(t)
            .unwrap()
            .clips()
            .iter()
            .map(|c| {
                let m = midi_of(c);
                (c.start, c.range().end, m.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect(), m.ctrls.iter().map(|c| c.value).collect())
            })
            .collect();
        assert_eq!(clips, [(0, 1, vec![], vec![30]), (1, Q, vec![(60, 0, 480)], vec![])]);
    }

    #[test]
    fn a_replacing_pass_punched_into_a_playing_loop_leaves_what_lies_before_the_punch_in() {
        let mut e = Engine::default();
        let t = armed(&mut e, "Keys", "none");
        add_midi_recording(
            &mut e,
            LOOP,
            &[ev(Q / 4, 0, 0x90, 50, 100), ev(Q / 2, 0, 0x80, 50, 0), ev(3 * Q, 0, 0x90, 72, 100), ev(3 * Q + Q / 4, 0, 0x80, 72, 0)],
            &[],
            false,
        );
        // Record pressed at the third quarter of the playing loop; stopped in that round.
        let events = [ev(2 * Q + Q / 4, 0, 0x90, 74, 100), ev(2 * Q + Q / 2, 0, 0x80, 74, 0)];
        let stop = 2 * Q + 3 * Q / 4;
        let style = MidiRecordStyle { punched_in: Some(2 * Q), ..style(false, &[false], MergeRelease::default()) };
        record(&mut e, LOOP, MidiPass::Loop { stopped: Some(stop), marked: true }, &events, &style);
        let track = e.session().track(t).unwrap();
        let clips: Vec<(Samples, Samples, Vec<(u8, i64)>)> =
            track.clips().iter().map(|c| (c.start, c.range().end, midi_of(c).notes.iter().map(|n| (n.pitch, n.start)).collect())).collect();
        assert_eq!(clips, [(0, 2 * Q, vec![(50, 240)]), (2 * Q, stop, vec![(74, 240)]), (stop, LOOP.end, vec![(72, 240)])]);
        // A later round played the whole loop over: it replaces all of it.
        e.run("edit.undo").unwrap();
        let events =
            [ev(2 * Q + Q / 4, 0, 0x90, 74, 100), ev(2 * Q + Q / 2, 0, 0x80, 74, 0), WRAP, ev(Q / 4, 0, 0x90, 76, 100), ev(Q / 2, 0, 0x80, 76, 0)];
        record(&mut e, LOOP, MidiPass::Loop { stopped: None, marked: true }, &events, &style);
        assert_eq!(pitches(&e, t), [vec![76]]);
    }

    #[test]
    fn a_punched_in_round_keeps_what_it_recorded_before_the_punch_in_point_the_ui_saw() {
        // The UI read the playhead a moment before the audio engine began the pass (here: before
        // the loop went round on it): what the round recorded lies before that point.
        let mut e = Engine::default();
        let t = armed(&mut e, "Keys", "none");
        let events = [ev(Q / 4, 0, 0x90, 74, 100), ev(Q / 2, 0, 0x80, 74, 0)];
        let style = MidiRecordStyle { punched_in: Some(3 * Q), ..style(false, &[false], MergeRelease::default()) };
        record(&mut e, LOOP, MidiPass::Loop { stopped: Some(Q), marked: true }, &events, &style);
        let track = e.session().track(t).unwrap();
        let clips: Vec<(Samples, Samples, Vec<(u8, i64)>)> =
            track.clips().iter().map(|c| (c.start, c.range().end, midi_of(c).notes.iter().map(|n| (n.pitch, n.start)).collect())).collect();
        assert_eq!(clips, [(Q / 4, Q, vec![(74, 0)])]);
    }

    #[test]
    fn sysex_played_during_a_pass_is_recorded_on_the_tracks_listening_to_its_device() {
        let mut e = Engine::default();
        let all = armed(&mut e, "All", "none");
        let synth_ch2 = armed(&mut e, "Synth ch 2", "MIDI:2:Synth");
        let other = armed(&mut e, "Other", "MIDI:*:Pad");
        // A part's voice: XG Multi Part, part 2, program 25 (two messages from "Synth"), then a
        // note from "Pad" so that "Other" has a clip of its own.
        let voice = [0xF0, 0x43, 0x10, 0x4C, 0x08, 0x01, 0x03, 0x18, 0xF7];
        let sysex = [XG_ON.to_vec(), voice.to_vec()];
        let events = [
            ev(24_000, 0, MidiTakeEvent::SYSEX, 1, 0), // before the pass: not recorded
            ev(48_000, 0, MidiTakeEvent::SYSEX, 0, 0),
            ev(60_000, 0, MidiTakeEvent::SYSEX, 1, 0),
            ev(61_000, 1, 0x90, 60, 100),
            ev(62_000, 1, 0x80, 60, 0),
            ev(70_000, 0, MidiTakeEvent::SYSEX, 9, 0), // names no message: left out
        ];
        let devices = ["Synth".to_string(), "Pad".to_string()];
        let range = Range::new(48_000, 96_000);
        let take = MidiTakeData { events: &events, sysex: &sysex };
        let made = take_with_sysex(&mut e, range, MidiPass::Linear, take, &devices);
        assert_eq!((made.clips.len(), made.gaps), (3, 0));
        let packets = |t| sequence(&e, t, range).sysex.iter().map(|p| (p.tick, p.status, p.data.clone())).collect::<Vec<_>>();
        // At its arrival position (120 bpm, 48 kHz: 24 000 samples a beat of 960 ticks), with its
        // bytes as they came; the status byte is the event's own.
        let want = vec![(0, 0xF0, XG_ON[1..].to_vec()), (480, 0xF0, voice[1..].to_vec())];
        assert_eq!(packets(all), want);
        assert_eq!(packets(synth_ch2), want, "SysEx has no channel: a track on the device takes it");
        assert!(packets(other).is_empty(), "another device's track does not");
        assert_eq!(sequence(&e, other, range).notes.len(), 1);
        // The notes are as without SysEx.
        assert_eq!(sequence(&e, all, range).notes.len(), 1);
    }

    #[test]
    fn a_pass_that_played_only_sysex_makes_a_clip() {
        let mut e = Engine::default();
        let t = armed(&mut e, "Synth", "none");
        let range = Range::new(0, 48_000);
        let events = [ev(0, 0, MidiTakeEvent::SYSEX, 0, 0)];
        let sysex = [XG_ON.to_vec()];
        let take = MidiTakeData { events: &events, sysex: &sysex };
        assert_eq!(take_with_sysex(&mut e, range, MidiPass::Linear, take, &[]).clips.len(), 1);
        let seq = sequence(&e, t, range);
        assert!(seq.notes.is_empty() && seq.ctrls.is_empty());
        assert_eq!(seq.sysex.len(), 1);
        // A take without the bytes (the plain entry point) records nothing.
        e.run("edit.undo").unwrap();
        assert!(add_midi_recording(&mut e, range, &events, &[], false).clips.is_empty());
    }

    #[test]
    fn sysex_of_every_round_of_a_loop_pass_is_kept_in_time_order() {
        let mut e = Engine::default();
        let t = armed(&mut e, "Synth", "none");
        let range = Range::new(0, 48_000);
        let a = vec![0xF0, 0x7E, 0x7F, 0x09, 0x01, 0xF7];
        let b = vec![0xF0, 0x43, 0x10, 0x4C, 0x00, 0x00, 0x7E, 0x00, 0xF7];
        // Round 1 plays `b` late in the loop; round 2 plays `a` early in it.
        let events =
            [ev(40_000, 0, MidiTakeEvent::SYSEX, 1, 0), ev(48_000, u8::MAX, MidiTakeEvent::WRAP, 0, 0), ev(12_000, 0, MidiTakeEvent::SYSEX, 0, 0)];
        let sysex = [a.clone(), b.clone()];
        let take = MidiTakeData { events: &events, sysex: &sysex };
        let pass = MidiPass::Loop { stopped: Some(24_000), marked: true };
        take_with_sysex(&mut e, range, pass, take, &[]);
        let seq = sequence(&e, t, range);
        assert_eq!(seq.sysex.iter().map(|p| (p.tick, p.data.clone())).collect::<Vec<_>>(), [(480, a[1..].to_vec()), (1600, b[1..].to_vec())]);
    }

    #[test]
    fn recorded_sysex_is_kept_by_a_session_save_and_reopen() {
        let mut e = Engine::default();
        let t = armed(&mut e, "Synth", "none");
        let range = Range::new(0, 48_000);
        let events = [ev(24_000, 0, MidiTakeEvent::SYSEX, 0, 0)];
        let sysex = [XG_ON.to_vec()];
        take_with_sysex(&mut e, range, MidiPass::Linear, MidiTakeData { events: &events, sysex: &sysex }, &[]);
        let dir = std::env::temp_dir().join(format!("sc-sysex-take-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("take.scraft");
        crate::io::save_session(&mut e, &path.to_string_lossy()).unwrap();
        let mut back = Engine::default();
        crate::io::open_session(&mut back, &path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let seq = sequence(&back, t, range);
        assert_eq!(seq.sysex.iter().map(|p| (p.tick, p.status, p.data.clone())).collect::<Vec<_>>(), [(960, 0xF0, XG_ON[1..].to_vec())]);
    }
}
