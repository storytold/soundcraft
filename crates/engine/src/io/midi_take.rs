//! MIDI played during a record pass, turned into MIDI clips.

use super::midi_spans::{MidiTakePlace, MidiTakeTracks, add_midi_pass};
use super::{Clip, ClipContent, Engine, Range, Samples, Session, TrackId, TrackKind};
use crate::edit::{TimeCtx, add_midi_part};
use soundcraft_midi::ops::QuantizeOptions;
use soundcraft_midi::{CtrlEvent, CtrlKind, Note, Sequence, SysExEvent};
use soundcraft_model::{ClipId, MidiInput, MidiOutput, Route};
use std::collections::{HashMap, HashSet};

/// A MIDI message played during a record pass, at its timeline position; or, with the status
/// [`MidiTakeEvent::LOST`], the point where the input queues dropped events; or, with
/// [`MidiTakeEvent::WRAP`], the point where loop recording went back to the start of the loop;
/// or, with [`MidiTakeEvent::CLOSED`], the point where an input was closed on purpose; or, with
/// [`MidiTakeEvent::SYSEX`], a System Exclusive message. Entries are in the order they were played.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MidiTakeEvent {
    pub at: Samples,
    /// Index into the take's device names.
    pub device: u8,
    pub status: u8,
    pub data1: u8,
    pub data2: u8,
    /// What SoundCraft's own clip output sent to this device came back on its input
    /// ([`soundcraft_mix::LiveMidi::echo`]): not recorded on a track whose MIDI output was that
    /// device and channel when the pass started (it is that track's own playback), recorded on
    /// the others. A release that ends a key or the sustain pedal the take holds down is
    /// recorded there too: it may be the player's own, taken for the echo of the clips'.
    pub echo: bool,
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

    /// The `status` of an entry that says the input `device` was closed on purpose at `at` (the
    /// user closed it): the notes it held end there, as with [`Self::LOST`], but nothing was
    /// dropped, so the take is not incomplete.
    pub const CLOSED: u8 = 0xFD;

    /// The `status` of a System Exclusive message: `data1 | data2 << 8` is the place of its bytes
    /// (`F0` … `F7`) in [`MidiTakeData::sysex`].
    pub const SYSEX: u8 = 0xF0;

    /// Whether this entry ends the notes its device holds: input was lost or closed there.
    fn ends_notes(&self) -> bool {
        self.status == Self::LOST || self.status == Self::CLOSED
    }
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
    /// Loop recording: over the range again and again. `stopped` is where the pass stopped,
    /// inside the loop or, before the first round began, in the pre-roll: the keys still down
    /// end there (a key held from the pre-roll of a pass that never reached the loop leaves
    /// nothing). When that is not known they count as held to the end of the range. `marked`: the take has a [`MidiTakeEvent::WRAP`] entry at every
    /// round, as the audio engine writes them, and only those say that the loop went round (a
    /// release stamped before its press in one round is a late callback, as in a linear pass).
    /// A take without those entries is not `marked`: there a release earlier on the timeline
    /// than its key press is read as the loop having gone round.
    Loop { stopped: Option<Samples>, marked: bool },
}

/// What a record pass made of the MIDI that was played.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MidiTake {
    /// The clips made, or the edit-locked clips recorded into, for each track that received something.
    pub clips: Vec<ClipId>,
    /// Places within the pass where input was dropped ([`MidiTakeEvent::LOST`]): the take is
    /// incomplete when this is not zero.
    pub gaps: usize,
    /// Which inputs those were, for a take placed by [`super::add_midi_tracks`].
    pub dropped: super::DroppedMidi,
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

/// Whether a [`MidiTakeEvent::LOST`] or [`MidiTakeEvent::CLOSED`] entry for `lost` covers `device`.
fn lost_covers(lost: u8, device: u8) -> bool {
    lost == u8::MAX || lost == device
}

/// What `track` recorded of `events` over `range`, in ticks from the start of the range. A key
/// already down when the range starts sounds from its start, as long as it is held; one still down at its end ends there, and one
/// whose device lost input or was closed ends where that happened. Keys are told apart by device, channel and
/// pitch: the same pitch held on two devices gives two notes. A key held while loop recording
/// goes round ([`MidiTakeEvent::WRAP`]) is two notes: to the end of the loop, and from its start;
/// that holds for a key still down when the pass stops too ([`MidiPass::Loop`]). In a pass that
/// did not loop ([`MidiPass::Linear`]) nothing is read as the loop going round.
fn recorded_sequence(s: &Session, input: &MidiRecordInput, range: Range, pass: MidiPass, take: MidiTakeData<'_>, devices: &[String]) -> Sequence {
    let mut b = MidiTakeBuilder::new(s, input, range, pass);
    b.read_take(s, take, devices);
    let held = b.held(s, pass);
    let mut seq = b.seq;
    seq.notes.extend(held);
    // Everything played before the transport starts is at the start of the pass. A key tapped there
    // and pressed again would end its own longer note a tick later: that one stands for both.
    let longer: HashSet<_> = seq.notes.iter().filter(|n| n.length > 1).map(|n| (n.channel, n.pitch, n.start)).collect();
    seq.notes.retain(|n| n.length > 1 || !longer.contains(&(n.channel, n.pitch, n.start)));
    seq.sort();
    seq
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
    /// Sustain pedals recorded down: (device, channel). A release the track's own output echoes
    /// is recorded when it lifts one of these, and not otherwise.
    pedals: HashSet<(u8, u8)>,
    /// The notes that ended so far (in no particular order) and the controllers.
    seq: Sequence,
    /// Entries read so far, also those past [`MAX_MIDI_TAKE_EVENTS`], which are left out.
    entries: usize,
}

/// How a note pressed in one round and released in a later one, or still down, is cut: see
/// [`MidiTakeBuilder::close`].
#[derive(Clone, Copy)]
struct Rounds {
    looped: bool,
    inferred: bool,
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
            pedals: HashSet::new(),
            seq: Sequence::default(),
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
        &self.seq
    }

    /// The tick of the sample `at`, from the start of the range. `s` has the tempo and sample rate
    /// the builder was made for ([`Self::made_for`]), so the tick of the start is worked out once.
    fn tick(&self, s: &Session, at: Samples) -> i64 {
        s.tempo.samples_to_ticks(at, s.sample_rate).saturating_sub(self.origin).max(0)
    }

    fn rounds(&self, s: &Session) -> Rounds {
        Rounds { looped: self.looped, inferred: self.inferred, end_tick: self.tick(s, self.range.end).max(1) }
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
        let events = take.events;
        let room = MAX_MIDI_TAKE_EVENTS.saturating_sub(self.entries);
        self.entries = self.entries.saturating_add(events.len());
        let range = self.range;
        let filter = self.input.filter;
        let input = MidiInput::of(&self.input.route);
        let own = self.input.output.as_ref().map(|(device, channel)| MidiOutput { device, channel: *channel });
        let rounds = self.rounds(s);
        // The last tick a note can start at and still be played: a key pressed within the last
        // samples of the range may round to the tick of its end, where the clip no longer plays.
        let last_start = rounds.end_tick.saturating_sub(1).max(0);
        for e in events.iter().take(room) {
            // The mark sits at the end of the loop, which is the end of the range.
            if e.status == MidiTakeEvent::WRAP {
                self.round = self.round.saturating_add(1);
                continue;
            }
            if e.status == MidiTakeEvent::SYSEX {
                if !filter[usize::from(e.status >> 4)]
                    && e.at >= range.start
                    && e.at < range.end
                    && input.device.is_none_or(|d| devices.get(usize::from(e.device)).is_some_and(|name| name == d))
                    && let Some(msg) = take.sysex.get(usize::from(u16::from_le_bytes([e.data1, e.data2])))
                    && let Some((&status, data)) = msg.split_first().filter(|(status, _)| **status == MidiTakeEvent::SYSEX)
                {
                    let tick = self.tick(s, e.at).min(last_start);
                    self.seq.sysex.push(SysExEvent { tick, status, data: data.to_vec() });
                }
                continue;
            }
            // Loss, close and wrap markers belong to the pass regardless of channel or filter.
            let channel = e.status & 0x0F;
            let device = devices.get(usize::from(e.device)).map(String::as_str);
            // What this track's own playback sent is not recorded, except a release that ends a
            // key or the pedal the take holds down: a release of the player's that was taken for
            // the echo of the clips' identical one must not leave the note to run to the end of
            // the take.
            let ends_held = e.echo
                && match e.status & 0xF0 {
                    0x80 => self.down.contains_key(&(e.device, channel, e.data1 & 0x7F)),
                    0x90 => e.data2 & 0x7F == 0 && self.down.contains_key(&(e.device, channel, e.data1 & 0x7F)),
                    0xB0 => e.data1 & 0x7F == 64 && e.data2 & 0x7F < 64 && self.pedals.contains(&(e.device, channel)),
                    _ => false,
                };
            if !e.ends_notes()
                && (filter[usize::from(e.status >> 4)]
                    || !input.accepts(device, channel)
                    || (e.echo && !ends_held && soundcraft_mix::own_echo(own, device, channel)))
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
            let notes = &mut self.seq.notes;
            if e.ends_notes() {
                let ended: Vec<(u8, u8, u8)> = self.down.keys().copied().filter(|k| lost_covers(e.device, k.0)).collect();
                for key in ended {
                    if let Some(open) = self.down.remove(&key) {
                        self.wrapped |= close(rounds, notes, key, open, (at, 64), (round, e.at));
                    }
                }
                continue;
            }
            let (d1, d2) = (e.data1 & 0x7F, e.data2 & 0x7F);
            let key = (e.device, channel, d1);
            // Like a note start, a controller in the last samples of the range stays where it plays.
            let ctrl = |kind, value| CtrlEvent { tick: at.min(last_start), channel, kind, value };
            match e.status & 0xF0 {
                0x90 if d2 > 0 => {
                    // The same key again without a release: the first note ends here.
                    if let Some(open) = self.down.insert(key, (at.min(last_start), d2, round, e.at.max(range.start))) {
                        self.wrapped |= close(rounds, notes, key, open, (at, 64), (round, e.at));
                    }
                }
                0x80 | 0x90 => {
                    if let Some(open) = self.down.remove(&key) {
                        let release = if e.status & 0xF0 == 0x80 { d2 } else { 64 };
                        self.wrapped |= close(rounds, notes, key, open, (at, release), (round, e.at));
                    }
                }
                0xA0 => self.seq.ctrls.push(ctrl(CtrlKind::PolyPressure(d1), i32::from(d2))),
                0xB0 => {
                    if d1 == 64 {
                        if d2 >= 64 {
                            self.pedals.insert((e.device, channel));
                        } else {
                            self.pedals.remove(&(e.device, channel));
                        }
                    }
                    self.seq.ctrls.push(ctrl(CtrlKind::Cc(d1), i32::from(d2)));
                }
                0xC0 => self.seq.ctrls.push(ctrl(CtrlKind::Program, i32::from(d1))),
                0xD0 => self.seq.ctrls.push(ctrl(CtrlKind::ChannelPressure, i32::from(d1))),
                0xE0 => self.seq.ctrls.push(ctrl(CtrlKind::PitchBend, (i32::from(d2) << 7 | i32::from(d1)) - 8192)),
                _ => {}
            }
        }
    }

    /// The keys still down, as notes, if the pass stopped now as `pass` says. A loop pass stops
    /// somewhere inside the loop, or in the pre-roll before its first round: the keys end there, in
    /// the round the stop is in (a key held from the pre-roll of a pass that never reached the loop
    /// leaves nothing). Otherwise, or
    /// when nothing says where it stopped, they are held to the end of the range, in the round
    /// that was playing (after a round or more, that is the whole loop). Costs as much as there
    /// are keys down, however long the take is.
    pub fn held(&self, s: &Session, pass: MidiPass) -> Vec<Note> {
        // A take cut at the event cap may have lost the marks of its last rounds: the stop
        // position belongs to a round the entries that are left do not reach, and is not used.
        let stop_at = match pass {
            MidiPass::Loop { stopped: Some(at), .. } if self.entries <= MAX_MIDI_TAKE_EVENTS => Some(at.clamp(self.range.start, self.range.end)),
            _ => None,
        };
        let rounds = self.rounds(s);
        let end = stop_at.map_or(rounds.end_tick, |at| self.tick(s, at));
        let mut notes = Vec::new();
        // Stopped before the loop began, in its pre-roll (a stop at or before the loop start is clamped
        // to it, so it is `stop_at == range.start`): a key pressed there was not heard in the loop,
        // unless the pass went round first (by a mark, or a release read as the loop going round).
        let before_loop = self.round == 0 && !self.wrapped && stop_at == Some(self.range.start);
        for (key, open) in &self.down {
            if before_loop && open.3 < self.range.start {
                continue;
            }
            close(rounds, &mut notes, *key, *open, (end, 64), (self.round, stop_at.unwrap_or(self.range.end)));
        }
        notes
    }
}

/// End the note of `key`, pressed as `open` says (start tick, velocity, round, sample), at the
/// tick `end` with the release velocity `release`, in the round `round` at the sample `end_at`.
/// A pass in a line never goes round, and neither does a loop pass between two entries of one
/// round when its rounds are marked: a release stamped before its press ends the note at the
/// press (a note is at least a tick long). Otherwise a key held while the pass went round is two
/// notes (see [`recorded_sequence`]). Returns whether the pass went round in between.
fn close(
    r: Rounds,
    notes: &mut Vec<Note>,
    (_, channel, pitch): (u8, u8, u8),
    (start, velocity, since, pressed): (i64, u8, u32, Samples),
    (end, release): (i64, u8),
    (round, end_at): (u32, Samples),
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
        notes.push(note(start, end, release));
        return false;
    }
    // The pass went round between the key press and the release (loop recording goes back to the
    // start of the loop): the capture said so, or the release is earlier on the timeline than the
    // press. The note is held to the end of the pass and goes on from its start, as it was played.
    // Held for a whole round or more, it covers the loop: the second note then ends where the
    // first begins, so the two do not overlap.
    notes.push(note(start, r.end_tick, 64));
    let end = if rounds > 1 || (rounds == 1 && end_at >= pressed) { start } else { end };
    if end > 0 {
        notes.push(note(0, end, release));
    }
    true
}

/// Follow the keys pressed and released before a record range starts, in `down` (as the take
/// builder keeps them: start tick, velocity, round, the sample the key was pressed at, which for
/// these keys alone is before `start`). A key still down when the range starts goes on from its
/// first tick; one released before it, or whose device lost input or was closed, leaves nothing. Returns
/// false when `e` is left to the range: a lost-input or closed-input entry (for the keys pressed in the range),
/// or an entry for a key pressed in the range, stamped early by a late audio callback.
fn held_into_range(e: &MidiTakeEvent, down: &mut HashMap<(u8, u8, u8), (i64, u8, u32, Samples)>, start: Samples) -> bool {
    if e.ends_notes() {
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
/// received nothing gets no clip. One undo step ("Record"); with `same_pass` the clips join the
/// step the audio takes of this pass already made. A take cuts a time-locked clip around itself and
/// is recorded into an edit-locked MIDI clip ([`crate::edit::record_midi_take`]); it is never held.
/// The result says where input was dropped
/// during the pass.
pub fn add_midi_recording(e: &mut Engine, range: Range, events: &[MidiTakeEvent], devices: &[String], same_pass: bool) -> MidiTake {
    let inputs = midi_record_inputs(e);
    add_midi_recording_from(e, range, MidiPass::Linear, events, devices, &inputs, same_pass)
}

/// MIDI input, output, message kinds and Input Quantize captured at the start of a MIDI record pass.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct MidiRecordInput {
    track: TrackId,
    route: Route,
    filter: [bool; 16],
    /// Device and channel captured for echo filtering.
    output: Option<(String, u8)>,
    /// Input Quantize, when it is on.
    quantize: Option<QuantizeOptions>,
}

impl MidiRecordInput {
    /// The track that records it.
    pub fn track(&self) -> TrackId {
        self.track
    }

    /// The MIDI input the track records from.
    pub fn route(&self) -> &Route {
        &self.route
    }

    /// Whether the pass records a message with this `status` byte: the Input Filter, as it was
    /// when the pass started, lets its kind through.
    pub fn records(&self, status: u8) -> bool {
        !self.filter[usize::from(status >> 4)]
    }
}

/// The MIDI inputs of the record-enabled MIDI and instrument tracks, to keep from the start of a
/// record pass and hand to [`add_midi_recording_from`] at its end.
///
/// Rust callers that stored or unpacked `(TrackId, Route)` pairs should keep the returned
/// `Vec<MidiRecordInput>` intact and pass it by slice. The pairs alone cannot recover the filter
/// in effect at pass start. The `setup.midi_input_filter` command still accepts `filter` and `allow`.
pub fn midi_record_inputs(e: &Engine) -> Vec<MidiRecordInput> {
    midi_inputs_where(e, records_midi_on)
}

/// [`midi_record_inputs`] for the MIDI and instrument tracks among `tracks`, record-enabled or
/// not: what Retrospective Record puts the notes of the last playback on.
pub fn midi_inputs_of(e: &Engine, tracks: &[TrackId]) -> Vec<MidiRecordInput> {
    midi_inputs_where(e, |t| tracks.contains(&t.id) && matches!(t.kind, TrackKind::Instrument | TrackKind::Midi))
}

/// [`midi_record_inputs`] for the MIDI and instrument tracks Record Safe took out of record during
/// the pass under way ([`Engine::safe_takes`]), active ones as with [`midi_record_inputs`]: their
/// takes go on to its end, from these inputs.
pub fn midi_safe_take_inputs(e: &Engine) -> Vec<MidiRecordInput> {
    let kept = e.safe_takes();
    if kept.is_empty() {
        return Vec::new();
    }
    midi_inputs_where(e, |t| kept.contains(&t.id) && !t.inactive && matches!(t.kind, TrackKind::Instrument | TrackKind::Midi))
}

/// The MIDI inputs of the tracks `pick` picks, as they are now.
fn midi_inputs_where(e: &Engine, pick: impl Fn(&soundcraft_model::Track) -> bool) -> Vec<MidiRecordInput> {
    let s = e.session();
    let filter = midi_filter(s);
    let quantize = crate::cmd::event_more::input_quantize_options(s);
    let input = |t: &soundcraft_model::Track| MidiRecordInput {
        track: t.id,
        route: t.mixer.input.clone(),
        filter,
        quantize,
        output: MidiOutput::of(&s.edit, t.id).map(|o| (o.device.to_owned(), o.channel)),
    };
    s.tracks.iter().filter(|t| pick(t)).map(input).collect()
}

/// Input Quantize `seq`, recorded over `range`, to the grid Quantize uses: it counts from the bar the take begins in.
/// Returns the notes as played, for Restore Performance, when any moved. These stay where they were played:
/// - a note at the very start, which may be a key held into the range or around the loop, and the end of one held to its
///   end;
/// - a note the grid would take out of the clip, where it does not play;
/// - of several notes of one pitch that go to the same line, or past each other, all but the nearest.
fn input_quantized(s: &Session, range: Range, opts: &QuantizeOptions, seq: &mut Sequence) -> Option<Sequence> {
    let base = s.tempo.samples_to_ticks(range.start, s.sample_rate);
    let length = s.tempo.samples_to_ticks(range.end, s.sample_rate).saturating_sub(base);
    let into_grid = crate::cmd::event::ticks_into_grid(&s.tempo, base, opts.grid_ticks);
    let played = seq.clone();
    let on_grid = |n: &Note| {
        let mut moved = Note { start: n.start.saturating_add(into_grid), ..*n };
        soundcraft_midi::ops::quantize(std::slice::from_mut(&mut moved), opts);
        moved.start = moved.start.saturating_sub(into_grid);
        if n.start == 0 || !(0..length).contains(&moved.start) {
            return *n;
        }
        // One held to the end of the clip still ends there, and one moved later ends there at the latest.
        if n.end() >= length || moved.end() > length {
            moved.length = length.saturating_sub(moved.start);
        }
        moved
    };
    seq.notes.iter_mut().for_each(|n| *n = on_grid(n));
    let mut keys: HashMap<u8, Vec<usize>> = HashMap::new();
    for (i, n) in played.notes.iter().enumerate() {
        keys.entry(n.pitch).or_default().push(i);
    }
    for key in keys.values() {
        keep_repeats_apart(&played.notes, &mut seq.notes, key);
    }
    seq.sort();
    (*seq != played).then_some(played)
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

/// [`add_midi_recording`] for the tracks listed in `inputs`, each with the MIDI input it recorded
/// from (as [`midi_record_inputs`] gives them), over `range` of a pass that went as `pass` says.
/// A track listed takes the events of its input in `range`, whatever its input, filter or record
/// enable is now: changing the filter, device or channel while recording does not throw away what
/// it already recorded, and neither does taking it out of record. The captured output identifies
/// echoes of the track’s own playback to leave out. Input Quantize applies as it was
/// then too, and keeps the notes as played for Restore Performance. A track not listed gets
/// nothing. The caller lists the tracks that recorded over `range`: those in record from the start
/// of a pass to its end over the pass, and a track whose take started or ended during the pass over
/// its own part of it, in a call of its own.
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
    let parts: Vec<MidiTakePart<'_>> = inputs.iter().map(|input| MidiTakePart { input: input.clone(), pass, take }).collect();
    add_midi_recording_parts(e, range, &parts, devices, same_pass)
}

/// What one track recorded over part of a record pass: the MIDI input it recorded from (with its
/// filter), the entries of that part, and how the part ended (`pass`).
pub struct MidiTakePart<'a> {
    pub input: MidiRecordInput,
    pub pass: MidiPass,
    pub take: MidiTakeData<'a>,
}

/// [`add_midi_take`] with each track's part given on its own. The parts of one track (a loop pass
/// in which it went out of record and back in: each part goes round the whole loop) are one clip
/// over `range` with the notes of all of them, so that no part takes the place of another. Input
/// Quantize is the one of the track's first part.
pub fn add_midi_recording_parts(e: &mut Engine, range: Range, parts: &[MidiTakePart<'_>], devices: &[String], same_pass: bool) -> MidiTake {
    let before = e.session_arc();
    let mut out = MidiTake::default();
    if range.len() <= 0 {
        return out;
    }
    let gaps = |events: &[MidiTakeEvent]| {
        events.iter().take(MAX_MIDI_TAKE_EVENTS).filter(|ev| ev.status == MidiTakeEvent::LOST && ev.at >= range.start && ev.at < range.end).count()
            + usize::from(events.len() > MAX_MIDI_TAKE_EVENTS)
    };
    out.gaps = parts.iter().map(|p| gaps(p.take.events)).max().unwrap_or(0);
    let takes: Vec<(TrackId, String, Sequence, Option<Sequence>)> = {
        let s = e.session();
        s.tracks
            .iter()
            .filter_map(|t| {
                let mut mine = parts.iter().filter(|p| p.input.track == t.id).peekable();
                let first = mine.peek()?.input.clone();
                let mut seq = Sequence::default();
                for part in mine {
                    let got = recorded_sequence(s, &part.input, range, part.pass, part.take, devices);
                    seq.notes.extend(got.notes);
                    seq.ctrls.extend(got.ctrls);
                    seq.sysex.extend(got.sysex);
                }
                seq.sort();
                let played = first.quantize.as_ref().and_then(|opts| input_quantized(s, range, opts, &mut seq));
                Some((t.id, t.name.clone(), seq, played))
            })
            .filter(|(_, _, seq, _)| !seq.notes.is_empty() || !seq.ctrls.is_empty() || !seq.sysex.is_empty())
            .collect()
    };
    let mut report = std::mem::take(&mut e.locked_takes);
    let mut locks = super::TakesOverLocked { over: e.over_edit_locked, report: &mut report };
    for (tid, name, seq, played) in takes {
        let s = e.session_mut();
        let cid = s.new_clip_id();
        // A note still held where the take begins ends there, rather than ringing over what was just played.
        crate::edit::end_held_notes(s, tid, range.start, true);
        // Restore Performance keeps the notes as played by the clip's id; a take recorded into an edit-locked
        // clip hands them on to that clip ([`crate::edit::record_midi_take`]).
        if let Some(played) = played {
            s.midi_originals.insert(cid.0, played);
        }
        out.clips.extend(super::place_take_clips(s, tid, vec![Clip::midi(cid, name, range.start, range.len(), seq)], &mut locks));
    }
    e.locked_takes = report;
    if !out.clips.is_empty() && !same_pass {
        e.push_undo("Record", before);
    }
    e.note_recorded(&out.clips);
    out
}

/// Where a MIDI record pass goes, settled when it starts: what a recovery needs to turn the events
/// played before a crash into the clips Stop would have made.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct MidiRecording {
    pub start: Samples,
    pub punch: Option<Range>,
    /// The loop the pass goes round.
    pub looped: Option<Range>,
    /// The device names, by [`MidiTakeEvent::device`].
    pub devices: Vec<String>,
    /// The tracks in record when it starts.
    pub inputs: Vec<MidiRecordInput>,
}

/// Make the clips of a pass that a crash cut off when the playhead was at `playhead`; keys still
/// down end there. `lost`: some of what was played is in `take` neither itself nor as a mark, so that may be
/// the mark of the loop going round, and keys still down in a loop are held to its end, as Stop does.
/// `tracks` are those that recorded it, settled with the same `lost`. `same_pass` as in [`add_midi_recording`].
pub fn place_midi_recording(
    e: &mut Engine,
    plan: &MidiRecording,
    tracks: &MidiTakeTracks,
    take: MidiTakeData<'_>,
    playhead: Samples,
    lost: bool,
    same_pass: bool,
) -> MidiTake {
    let events = take.events;
    // The playhead is noted now and then, so the last events can be past it; the range takes them in.
    // The mark of a round is no event: after a loop that was left, it says nothing of where the pass got to.
    let played = events.iter().filter(|ev| ev.status != MidiTakeEvent::WRAP);
    let seen = played.map(|ev| ev.at.saturating_add(1)).fold(playhead, Samples::max);
    let (range, pass) = match (plan.looped, plan.punch) {
        (Some(l), _) => {
            // The playhead goes round before what is heard does: one behind the newest event is in the
            // next round, and the keys still down were held to the end of this one.
            let round = events.rsplit(|ev| ev.status == MidiTakeEvent::WRAP).next().unwrap_or_default();
            let stopped = (!lost && round.last().is_none_or(|ev| ev.at <= playhead)).then_some(playhead);
            // In front of a loop that was playing it had not gone round yet: it got as far as the last of the two.
            let before_loop = !lost && plan.punch.is_none() && plan.start < l.start && round.len() == events.len() && seen < l.start;
            let stopped = if before_loop { Some(seen) } else { stopped };
            (l, MidiPass::Loop { stopped, marked: true })
        }
        // A crash in the pre-roll leaves nothing, as a Stop there does.
        (None, Some(p)) => (Range { start: p.start, end: p.end.min(seen).max(p.start) }, MidiPass::Linear),
        (None, None) => (Range { start: plan.start, end: seen }, MidiPass::Linear),
    };
    // The loop of loop recording has its pre-roll in front, which records nothing, and is the punch range too.
    let lead_in = plan.punch.is_none().then_some(plan.start);
    add_midi_pass(e, MidiTakePlace { lead_in, range, pass }, take, &plan.devices, tracks, same_pass)
}

/// The largest retrospective take: what Event › Retrospective Record turns into clips at once.
pub const MAX_RETRO_EVENTS: usize = 16_384;

/// Event › Retrospective Record from MIDI played outside a record pass: `events` (timeline
/// positions, oldest first) over `range` become a clip on each track of `inputs` whose input took
/// any of them, as a take of a pass over `range` would, in one undo step. Only the last
/// [`MAX_RETRO_EVENTS`] events count. A key still down at the end (let go after Stop, which is not
/// seen) is the shortest note. `pass` says how the playback went over `range`: in a line, or
/// round a loop ([`MidiPass::Loop`], whose `stopped` is not used). Round a loop whose rounds are
/// `marked`, the [`MidiTakeEvent::WRAP`] entries say where it went round, so a key held for a
/// whole round or more covers the loop; without them, a release earlier on the timeline than its
/// press says the loop went round between them. The notes as played are kept for Restore
/// Performance, and Input Quantize applies when it is on.
///
/// `made` are the clips made earlier from the same playback. A new clip does not replace what one
/// of them holds: it takes that in, as it is now (edits included; what was undone or deleted stays
/// away). A muted one stays where it is, under the new clip, like a locked clip.
pub fn add_retro_recording(
    e: &mut Engine,
    range: Range,
    pass: MidiPass,
    events: &[MidiTakeEvent],
    devices: &[String],
    inputs: &[MidiRecordInput],
    made: &[ClipId],
) -> MidiTake {
    let before = e.session_arc();
    // The cap first: the releases added below must not push out what was played.
    let mut events = events[events.len().saturating_sub(MAX_RETRO_EVENTS)..].to_vec();
    release_keys_still_down(&mut events);
    let pass = match pass {
        MidiPass::Loop { marked, .. } => MidiPass::Loop { stopped: None, marked },
        MidiPass::Linear => MidiPass::Linear,
    };
    // A muted one is held as a locked clip is while the take is placed, so that it is not cleared.
    let muted: Vec<ClipId> =
        made.iter().copied().filter(|id| e.session().find_clip(*id).is_some_and(|(_, c)| c.muted && !crate::edit::locked(c))).collect();
    set_edit_locked(e, &muted, true);
    let take = add_midi_recording_from(e, range, pass, &events, devices, inputs, true);
    set_edit_locked(e, &muted, false);
    for cid in &take.clips {
        // After the quantize: what an earlier clip holds stays where it is.
        keep_made(e.session_mut(), &before, *cid, made);
    }
    if !take.clips.is_empty() {
        e.push_undo("Retrospective Record", before);
    }
    take
}

fn set_edit_locked(e: &mut Engine, clips: &[ClipId], on: bool) {
    for id in clips {
        if let Some(c) = e.session_mut().find_clip_mut(*id) {
            c.edit_locked = on;
        }
    }
}

/// Put into the new clip `cid` what the clips of `made` on its track held within its range in
/// `before`, the session without it: placing it cleared that. The first of them also gives it its
/// name and colour. Muted and locked clips were not cleared. An edit-locked `cid` is no new clip but one
/// the take was recorded into, which keeps its own name and material.
fn keep_made(s: &mut Session, before: &Session, cid: ClipId, made: &[ClipId]) {
    let new = s.find_clip(cid).filter(|(_, c)| !c.edit_locked);
    let Some((track, range, ClipContent::Midi { sequence })) = new.map(|(t, c)| (t, c.range(), c.content.clone())) else { return };
    let earlier: Vec<&Clip> = before
        .track(track)
        .into_iter()
        .flat_map(|t| t.clips())
        .filter(|c| made.contains(&c.id) && !c.muted && !crate::edit::locked(c) && c.range().intersect(&range).is_some())
        .filter(|c| matches!(c.content, ClipContent::Midi { .. }))
        .collect();
    let Some(first) = earlier.first() else { return };
    let tempo = s.tempo.clone();
    let time = TimeCtx { tempo: &tempo, sr: s.sample_rate };
    let mut played = s.midi_originals.get(&cid.0).cloned().unwrap_or_else(|| sequence.clone());
    let mut now = sequence;
    for c in &earlier {
        add_midi_part(&mut now, c, range, time);
        let mut as_played = (*c).clone();
        if let Some(original) = before.midi_originals.get(&c.id.0) {
            as_played.content = ClipContent::Midi { sequence: original.clone() };
        }
        add_midi_part(&mut played, &as_played, range, time);
    }
    now.sort();
    played.sort();
    if let Some(c) = s.find_clip_mut(cid) {
        c.name.clone_from(&first.name);
        c.color = first.color;
        c.content = ClipContent::Midi { sequence: now };
    }
    s.midi_originals.insert(cid.0, played);
}

/// A key pressed and not released later in `events` gets a release where it was pressed: the
/// shortest note.
fn release_keys_still_down(events: &mut Vec<MidiTakeEvent>) {
    let key = |e: &MidiTakeEvent| (e.device, e.status & 0x0F, e.data1 & 0x7F);
    let is_on = |e: &MidiTakeEvent| e.status & 0xF0 == 0x90 && e.data2 & 0x7F != 0;
    let is_note = |e: &MidiTakeEvent| matches!(e.status & 0xF0, 0x80 | 0x90);
    // From the end: whether a later note message of the same key follows (a release, or a
    // press that ends this one).
    let mut later = std::collections::HashSet::new();
    let mut unreleased = Vec::new();
    for (i, e) in events.iter().enumerate().rev() {
        if !is_note(e) {
            continue;
        }
        if is_on(e) && !later.contains(&key(e)) {
            unreleased.push(i);
        }
        later.insert(key(e));
    }
    // `unreleased` runs from the end, so each insertion leaves the earlier indices in place.
    for i in unreleased {
        let on = events[i];
        events.insert(i + 1, MidiTakeEvent { status: 0x80 | (on.status & 0x0F), data2: 0, ..on });
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
        MidiRecordInput { track: TrackId(1), route: input.route(), filter: midi_filter(s), quantize: None, output: None }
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
        MidiTakeEvent { at, device, status, data1, data2, echo: false }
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
    fn an_echo_of_the_clip_output_is_left_out_of_the_take_of_the_track_that_played_it_only() {
        // Track "Keys" plays its clips to SYN on channel 3 and records from every device; SYN
        // sends them straight back (a loop). Track "Copy" records SYN on purpose (D21: a
        // loopback recording of another track's output).
        let mut e = Engine::default();
        let keys = armed(&mut e, "Keys", "MIDI:*:*");
        let copy = armed(&mut e, "Copy", "MIDI:*:SYN");
        e.execute("track.midi_output", &json!({"tracks": [keys.0], "output": "MIDI:3:SYN"})).unwrap();
        e.execute("track.midi_output", &json!({"tracks": [copy.0], "output": "MIDI:1:Synth"})).unwrap();
        let echo = |at, status, data1, data2| MidiTakeEvent { echo: true, ..ev(at, 1, status, data1, data2) };
        let events = [
            // Played on the keyboard (device 0, KB): both kinds of track keep it where they listen.
            ev(48_000, 0, 0x90, 60, 100),
            ev(60_000, 0, 0x80, 60, 0),
            // The clips' own notes, back from SYN on channel 3.
            echo(50_000, 0x92, 64, 90),
            echo(70_000, 0x82, 64, 0),
            // An echo on another channel is not the playback of "Keys" (its output is channel 3).
            echo(52_000, 0x90, 67, 90),
            echo(62_000, 0x80, 67, 0),
        ];
        let devices = ["KB".to_string(), "SYN".to_string()];
        let range = Range::new(48_000, 96_000);
        add_midi_recording(&mut e, range, &events, &devices, false);
        let pitches = |t| sequence(&e, t, range).notes.iter().map(|n| (n.channel, n.pitch)).collect::<Vec<_>>();
        assert_eq!(pitches(keys), [(0, 60), (0, 67)], "its own playback is not recorded over its clips again");
        assert_eq!(pitches(copy), [(2, 64), (0, 67)], "another track records the loop back");
    }

    #[test]
    fn a_release_taken_for_the_echo_of_the_own_output_still_ends_the_key_and_pedal_the_take_holds() {
        // A keyboard "SYN" is the input of "Keys" and its output (channel 3). The player's release
        // matched a clip release sent to it within the echo window, so it carries the echo flag.
        let devices = ["KB".to_string(), "SYN".to_string()];
        let range = Range::new(48_000, 96_000);
        let take = |echoed: bool| {
            let mut e = Engine::default();
            let keys = armed(&mut e, "Keys", "MIDI:*:*");
            e.execute("track.midi_output", &json!({"tracks": [keys.0], "output": "MIDI:3:SYN"})).unwrap();
            let release = |at, status, data1, data2| MidiTakeEvent { echo: echoed, ..ev(at, 1, status, data1, data2) };
            let events = [
                ev(50_000, 1, 0x92, 64, 90),
                ev(50_000, 1, 0xB2, 64, 127),
                release(60_000, 0x82, 64, 0),
                release(60_000, 0xB2, 64, 0),
                // The clips' own press and its unmatched release are still left out.
                MidiTakeEvent { echo: true, ..ev(70_000, 1, 0x92, 67, 90) },
                MidiTakeEvent { echo: true, ..ev(80_000, 1, 0xB2, 64, 0) },
                MidiTakeEvent { echo: true, ..ev(80_000, 1, 0x82, 72, 0) },
            ];
            add_midi_recording(&mut e, range, &events, &devices, false);
            let s = sequence(&e, keys, range);
            (s.notes.iter().map(|n| (n.pitch, n.length)).collect::<Vec<_>>(), s.ctrls.len())
        };
        let (plain, plain_ctrls) = take(false);
        let (echoed, echoed_ctrls) = take(true);
        assert_eq!(plain.len(), 1);
        assert_eq!((echoed, echoed_ctrls), (plain, plain_ctrls), "the note ends where the player let go, as does the pedal");
        assert_eq!(plain_ctrls, 2);
    }

    #[test]
    fn the_echo_check_uses_the_outputs_the_tracks_had_when_the_pass_started() {
        // "Keys" played to SYN on channel 3 when the pass started; during the pass it moves to
        // Synth, and "Other" moves onto SYN channel 3. The echoes on SYN channel 3 are still the
        // playback of "Keys": it leaves them out, and "Other" records them.
        let mut e = Engine::default();
        let keys = armed(&mut e, "Keys", "MIDI:*:SYN");
        let other = armed(&mut e, "Other", "MIDI:*:SYN");
        e.execute("track.midi_output", &json!({"tracks": [keys.0], "output": "MIDI:3:SYN"})).unwrap();
        e.execute("track.midi_output", &json!({"tracks": [other.0], "output": "MIDI:1:Synth"})).unwrap();
        let inputs = midi_record_inputs(&e);
        e.execute("track.midi_output", &json!({"tracks": [keys.0], "output": "MIDI:3:Synth"})).unwrap();
        e.execute("track.midi_output", &json!({"tracks": [other.0], "output": "MIDI:3:SYN"})).unwrap();
        let echo = |at, status, data1, data2| MidiTakeEvent { echo: true, ..ev(at, 1, status, data1, data2) };
        let events = [echo(50_000, 0x92, 64, 90), echo(70_000, 0x82, 64, 0)];
        let devices = ["KB".to_string(), "SYN".to_string()];
        let range = Range::new(48_000, 96_000);
        add_midi_recording_from(&mut e, range, MidiPass::Linear, &events, &devices, &inputs, false);
        assert!(e.session().track(keys).unwrap().clips().is_empty(), "its own playback is not recorded");
        let pitches = sequence(&e, other, range).notes.iter().map(|n| (n.channel, n.pitch)).collect::<Vec<_>>();
        assert_eq!(pitches, [(2, 64)], "another track's playback is recorded");
    }

    #[test]
    fn a_take_ends_the_note_it_cuts_into_and_leaves_the_others_alone() {
        let mut e = Engine::default();
        let t = armed(&mut e, "Keys", "none");
        let clip = e.execute("midi.new_clip", &json!({"track": t.0, "start": 0, "end": 192_000})).unwrap()["clip"].as_u64().unwrap();
        for (pitch, start, length) in [(60, 0, 5000), (64, 100, 200), (67, 3000, 4000)] {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": pitch, "start_ticks": start, "length_ticks": length})).unwrap();
        }
        let range = Range::new(48_000, 72_000);
        add_midi_recording(&mut e, range, &[ev(50_000, 0, 0x90, 72, 100)], &["Keys".to_string()], false);
        let s = e.session();
        let mut notes = Vec::new();
        for c in s.track(t).unwrap().clips() {
            let ClipContent::Midi { sequence } = &c.content else { panic!("not a MIDI clip") };
            let base = s.tempo.samples_to_ticks(c.start, s.sample_rate);
            notes.extend(sequence.notes.iter().map(|n| (n.pitch, base + n.start, n.length)));
        }
        notes.sort_unstable();
        // The take starts at tick 1920.
        assert_eq!(notes, [(60, 0, 1920), (64, 100, 200), (67, 3000, 4000), (72, 2000, 880)]);
    }

    #[test]
    fn a_take_after_a_clip_ends_the_note_still_ringing_from_it() {
        for locked in [false, true] {
            let mut e = Engine::default();
            let t = armed(&mut e, "Keys", "none");
            let clip = e.execute("midi.new_clip", &json!({"track": t.0, "start": 0, "end": 48_000})).unwrap()["clip"].as_u64().unwrap();
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 0, "length_ticks": 1000})).unwrap();
            let c = e.session_mut().find_clip_mut(soundcraft_model::ClipId(clip)).unwrap();
            (c.length, c.edit_locked) = (12_000, locked);
            let end = |e: &Engine| soundcraft_mix::notes_end(e.session(), e.session().track(t).unwrap(), 48_000 * 600);
            let before = end(&e);
            crate::edit::place_midi_take(e.session_mut(), t, Clip::midi(soundcraft_model::ClipId(999), "take", 12_000, 24_000, Sequence::default()));
            assert_eq!(end(&e), if locked { before } else { 12_000 });
        }
    }

    #[test]
    fn restore_performance_does_not_bring_back_a_note_that_a_later_take_ended() {
        // The first take is on the grid, its performance isn't, and its note is held to the end of the clip.
        // The second take begins inside the clip of the first, and then after it, where the note rings on.
        for (clip_end, take) in [(48_000, 24_000), (12_000, 24_000)] {
            let mut e = Engine::default();
            let t = armed(&mut e, "Keys", "none");
            let clip = e.execute("midi.new_clip", &json!({"track": t.0, "start": 0, "end": clip_end})).unwrap()["clip"].as_u64().unwrap();
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 100, "length_ticks": 1820})).unwrap();
            e.execute("event.flatten_performance", &json!({"clips": [clip]})).unwrap();
            e.execute("event.quantize", &json!({"clips": [clip], "grid": "1/4"})).unwrap();
            crate::edit::place_midi_take(e.session_mut(), t, Clip::midi(soundcraft_model::ClipId(999), "take", take, 24_000, Sequence::default()));
            let end = |e: &Engine| soundcraft_mix::notes_end(e.session(), e.session().track(t).unwrap(), 48_000 * 600);
            assert!((take - 25..=take).contains(&end(&e)), "as quantized: {}", end(&e));
            e.execute("event.restore_performance", &json!({"clips": [clip]})).unwrap();
            let ClipContent::Midi { sequence } = &e.session().track(t).unwrap().clips()[0].content else { panic!() };
            assert_eq!(sequence.notes[0].start, 100, "as played");
            assert!((take - 25..=take).contains(&end(&e)), "as played: {}", end(&e));
        }
    }

    /// docs/midi-input.md, "Record": an earlier note ends where the take begins, except one that can't be stored
    /// short enough. At 1000% duration one tick plays as ten. That note stays and runs a few ticks into the take.
    #[test]
    fn a_take_keeps_a_note_that_is_too_short_to_end_where_it_begins() {
        // The take begins at tick 1920. Each note's start and length, and how far past the take it plays.
        for (start, length, past) in [(1900, 10, 0), (1910, 5, 0), (1911, 5, 1), (1919, 5, 9), (1919, 1, 9)] {
            let mut e = Engine::default();
            let t = armed(&mut e, "Keys", "none");
            let clip = e.execute("midi.new_clip", &json!({"track": t.0, "start": 0, "end": 48_000})).unwrap()["clip"].as_u64().unwrap();
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": start, "length_ticks": length})).unwrap();
            e.session_mut().edit.values.insert(format!("rtp.{}.duration", t.0), 1000.0);
            crate::edit::place_midi_take(e.session_mut(), t, Clip::midi(soundcraft_model::ClipId(999), "take", 48_000, 24_000, Sequence::default()));
            let s = e.session();
            let end = soundcraft_mix::notes_end(s, s.track(t).unwrap(), 48_000 * 600);
            assert_eq!(end, s.tempo.tick_to_samples(1920 + past, s.sample_rate), "{length} ticks from {start}");
        }
    }

    #[test]
    fn a_take_leaves_a_note_alone_that_another_clip_already_ended() {
        let mut e = Engine::default();
        let t = armed(&mut e, "Keys", "none");
        for (start, length) in [(0, 9600), (24_000, 240)] {
            let clip = e.execute("midi.new_clip", &json!({"track": t.0, "start": start, "end": start + 24_000})).unwrap()["clip"].as_u64().unwrap();
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 0, "length_ticks": length})).unwrap();
        }
        let first = |e: &Engine| e.session().track(t).unwrap().clips()[0].content.clone();
        let before = first(&e);
        crate::edit::place_midi_take(e.session_mut(), t, Clip::midi(soundcraft_model::ClipId(999), "take", 72_000, 24_000, Sequence::default()));
        assert!(first(&e) == before);
    }

    #[test]
    fn a_take_ends_a_held_note_that_real_time_properties_stretch() {
        for (properties, length) in
            [(json!({"duration": 200}), 3000), (json!({"duration": 200}), 1500), (json!({"duration": 50, "delay": 300}), 5000)]
        {
            let mut e = Engine::default();
            let t = armed(&mut e, "Keys", "none");
            let clip = e.execute("midi.new_clip", &json!({"track": t.0, "start": 0, "end": 192_000})).unwrap()["clip"].as_u64().unwrap();
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 0, "length_ticks": length})).unwrap();
            for (k, v) in properties.as_object().unwrap() {
                e.session_mut().edit.values.insert(format!("rtp.{}.{k}", t.0), v.as_f64().unwrap());
            }
            assert!(soundcraft_mix::notes_end(e.session(), e.session().track(t).unwrap(), 48_000 * 600) > 48_000);
            crate::edit::place_midi_take(e.session_mut(), t, Clip::midi(soundcraft_model::ClipId(999), "take", 48_000, 24_000, Sequence::default()));
            let end = soundcraft_mix::notes_end(e.session(), e.session().track(t).unwrap(), 48_000 * 600);
            assert!((47_900..=48_000).contains(&end), "{properties}, {length} ticks: ends at {end}");
        }
        // With a negative delay a note after the take can play before it. It isn't the take's to change.
        let mut e = Engine::default();
        let t = armed(&mut e, "Keys", "none");
        let clip = e.execute("midi.new_clip", &json!({"track": t.0, "start": 0, "end": 192_000})).unwrap()["clip"].as_u64().unwrap();
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 2500, "length_ticks": 2000})).unwrap();
        e.session_mut().edit.values.insert(format!("rtp.{}.delay", t.0), -1000.0);
        crate::edit::place_midi_take(e.session_mut(), t, Clip::midi(soundcraft_model::ClipId(999), "take", 48_000, 2500, Sequence::default()));
        let lengths = e.session().track(t).unwrap().clips().iter().filter_map(|c| match &c.content {
            ClipContent::Midi { sequence } => sequence.notes.first().map(|n| n.length),
            _ => None,
        });
        assert_eq!(lengths.collect::<Vec<_>>(), [2000]);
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
    fn a_retrospective_take_is_one_undo_step_quantized_with_its_performance_kept() {
        let mut e = Engine::default();
        let keys = armed(&mut e, "Keys", "none");
        e.execute("event.input_quantize", &json!({"enabled": true, "grid": "1/4"})).unwrap();
        let events = [ev(49_000, 0, 0x90, 60, 100), ev(60_000, 0, 0x80, 60, 0)];
        let range = Range::new(48_000, 60_001);
        let inputs = midi_record_inputs(&e);
        let take = add_retro_recording(&mut e, range, MidiPass::Linear, &events, &["Keys".to_string()], &inputs, &[]);
        assert_eq!(take.clips.len(), 1);
        assert_eq!(sequence(&e, keys, range).notes[0].start, 0, "quantized to the beat");
        assert_eq!(e.session().midi_originals.get(&take.clips[0].0).map(|s| s.notes[0].start), Some(40), "as played: 1000 samples late");
        assert_eq!(e.undo_label(), Some("Retrospective Record"));
        e.run("edit.undo").unwrap();
        assert!(e.session().track(keys).unwrap().clips().is_empty());
    }

    #[test]
    fn a_retrospective_loop_take_with_marked_rounds_covers_the_loop_for_a_key_held_a_whole_round() {
        let mut e = Engine::default();
        let keys = armed(&mut e, "Keys", "none");
        let range = Range::new(0, 96_000);
        let wrap = ev(96_000, 0, MidiTakeEvent::WRAP, 0, 0);
        // Key 62 is let go in the next round, key 60 two rounds on: a whole round and more.
        let events = [ev(84_000, 0, 0x90, 60, 100), ev(90_000, 0, 0x90, 62, 100), wrap, ev(6_000, 0, 0x80, 62, 0), wrap, ev(12_000, 0, 0x80, 60, 0)];
        let inputs = midi_record_inputs(&e);
        let notes = |e: &Engine| sequence(e, keys, range).notes.iter().map(|n| (n.pitch, n.start, n.length)).collect::<Vec<_>>();
        add_retro_recording(&mut e, range, MidiPass::Loop { stopped: None, marked: true }, &events, &["Keys".to_string()], &inputs, &[]);
        assert_eq!(notes(&e), [(60, 0, 3360), (62, 0, 240), (60, 3360, 480), (62, 3600, 240)]);
        // Without the marks, only a release earlier than its press tells of a round.
        e.run("edit.undo").unwrap();
        let unmarked: Vec<MidiTakeEvent> = events.iter().copied().filter(|x| x.status != MidiTakeEvent::WRAP).collect();
        add_retro_recording(&mut e, range, MidiPass::Loop { stopped: None, marked: false }, &unmarked, &["Keys".to_string()], &inputs, &[]);
        assert_eq!(notes(&e), [(60, 0, 480), (62, 0, 240), (60, 3360, 480), (62, 3600, 240)]);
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

    /// Restore Performance still has the original timing after Cancel Take, even in the history of later mix edits.
    #[test]
    fn discarding_a_quantized_punch_restores_the_performance_it_covered() {
        let range = Range::new(0, 96_000);
        for punch in [range, Range::new(48_000, 96_000), Range::new(48_000, 80_000)] {
            let mut e = Engine::default();
            let keys = armed(&mut e, "Keys", "none");
            e.execute("event.input_quantize", &json!({"enabled": true, "grid": "1/4"})).unwrap();
            let notes = [ev(22_000, 0, 0x90, 60, 100), ev(28_000, 0, 0x80, 60, 0), ev(70_000, 0, 0x90, 62, 100), ev(76_000, 0, 0x80, 62, 0)];
            let old = add_midi_recording(&mut e, range, &notes, &[], false).clips[0];
            let before = e.session_arc();
            let played = &before.midi_originals[&old.0];
            assert_ne!(&sequence(&e, keys, range), played);

            let replacement = [ev(71_000, 0, 0x90, 64, 100), ev(75_000, 0, 0x80, 64, 0)];
            let take = add_midi_recording(&mut e, punch, &replacement, &[], false).clips[0];
            let step = e.undo_step().unwrap();
            assert!(e.session().midi_originals.contains_key(&take.0));
            e.execute("mix.mute", &json!({"tracks": [keys.0], "value": true})).unwrap();
            e.execute("mix.volume", &json!({"track": keys.0, "db": -3.0})).unwrap();
            assert!(e.undo());
            assert!(e.discard_take(step));

            let check = |e: &Engine, muted, db| {
                assert_eq!(e.session().midi_originals, before.midi_originals);
                let mix = &e.session().track(keys).unwrap().mixer;
                assert_eq!((mix.mute, mix.volume_db), (muted, db));
            };
            check(&e, true, 0.0);
            assert!(e.undo());
            check(&e, false, 0.0);
            assert!(e.redo() && e.redo());
            check(&e, true, -3.0);
            e.execute("event.restore_performance", &json!({"clips": [old.0]})).unwrap();
            assert_eq!(&sequence(&e, keys, range), played);
        }
    }

    /// Flatten changes what Restore Performance would play, even though the notes on the playlist stay put.
    #[test]
    fn cancel_take_protects_a_later_flatten_on_either_side_of_the_punch() {
        for (punch, kept, on) in [(Range::new(48_000, 96_000), 0, 22_000), (Range::new(24_000, 48_000), 48_000, 70_000)] {
            let mut e = Engine::default();
            let keys = armed(&mut e, "Keys", "none");
            e.execute("event.input_quantize", &json!({"enabled": true, "grid": "1/4"})).unwrap();
            let notes = |at| [ev(at, 0, 0x90, 60, 100), ev(at + 6_000, 0, 0x80, 60, 0)];
            let old = add_midi_recording(&mut e, Range::new(0, 96_000), &notes(on), &[], false).clips[0];
            let other = add_midi_recording(&mut e, Range::new(96_000, 144_000), &notes(118_000), &[], false).clips[0];
            let before = e.session_arc();
            add_midi_recording(&mut e, punch, &notes(punch.start + 10_000), &[], false);
            let step = e.undo_step().unwrap();
            let placed = e.session_arc();
            let piece = placed.track(keys).unwrap().clips().iter().find(|c| c.start == kept).unwrap().id;
            assert_eq!(piece == old, kept == 0, "only the left piece keeps its id");

            e.execute("event.flatten_performance", &json!({"clips": [piece.0]})).unwrap();
            let flattened = e.session_arc();
            let flatten = e.undo_step();
            assert_eq!(placed.track(keys).unwrap().clips(), flattened.track(keys).unwrap().clips());
            assert_ne!(placed.midi_originals[&piece.0], flattened.midi_originals[&piece.0]);
            assert!(!e.discard_take(step));
            assert_eq!(e.session().midi_originals, flattened.midi_originals);
            assert!(e.undo());
            assert_eq!(e.session().midi_originals, placed.midi_originals);
            assert!(!e.discard_take(step), "Redo still holds the flatten");
            assert_eq!(e.redo_step(), flatten);
            assert!(e.redo());
            assert_eq!(e.session().midi_originals, flattened.midi_originals);

            // Branching from before Flatten leaves an edit to a different clip on the very same playlist.
            assert!(e.undo());
            e.execute("event.flatten_performance", &json!({"clips": [other.0]})).unwrap();
            let changed = e.session_arc();
            assert_ne!(changed.midi_originals[&other.0], before.midi_originals[&other.0]);
            assert!(e.discard_take(step));
            assert_eq!(e.session().track(keys).unwrap().clips(), before.track(keys).unwrap().clips());
            assert_eq!(e.session().midi_originals[&other.0], changed.midi_originals[&other.0]);
            assert!(e.undo());
            assert_eq!(e.session().midi_originals, before.midi_originals);
        }
    }

    /// With the only offbeat under the punch, clearing Step Swing changes no notes on the piece left over.
    #[test]
    fn cancel_take_does_not_put_swung_notes_back_after_swing_was_turned_off() {
        let mut e = Engine::default();
        let keys = armed(&mut e, "Keys", "none");
        let notes = [ev(0, 0, 0x90, 60, 100), ev(3_000, 0, 0x80, 60, 0), ev(54_000, 0, 0x90, 62, 100), ev(57_000, 0, 0x80, 62, 0)];
        let old = add_midi_recording(&mut e, Range::new(0, 96_000), &notes, &[], false).clips[0];
        e.execute("midi.step_swing", &json!({"clip": old.0, "amount": 50})).unwrap();
        assert!(crate::clip_effects::swing_state(e.session(), old).is_some());
        e.execute("event.input_quantize", &json!({"enabled": true, "grid": "1/4"})).unwrap();
        let before = e.session_arc();
        let replacement = [ev(70_000, 0, 0x90, 64, 100), ev(76_000, 0, 0x80, 64, 0)];
        let take = add_midi_recording(&mut e, Range::new(48_000, 96_000), &replacement, &[], false).clips[0];
        let step = e.undo_step().unwrap();
        let placed = e.session_arc();
        assert!(placed.midi_originals.contains_key(&take.0));
        e.execute("midi.step_swing", &json!({"clip": old.0, "amount": 0})).unwrap();
        assert_eq!(placed.track(keys).unwrap().clips(), e.session().track(keys).unwrap().clips());
        let key = crate::clip_effects::step_swing_key(old);
        assert!(placed.edit.values.contains_key(&key) && !e.session().edit.values.contains_key(&key));
        assert!(!e.discard_take(step));
        assert!(e.undo());
        assert!(!e.discard_take(step));
        assert!(e.redo());
        assert!(!e.session().edit.values.contains_key(&key));

        // Deleting the track also clears the setting. No edit to the surviving notes would be lost here.
        assert!(e.undo());
        e.execute("track.delete", &json!({"tracks": [keys.0]})).unwrap();
        assert!(e.discard_take(step));
        assert!(e.session().track(keys).is_none() && !e.session().edit.values.contains_key(&key));
        assert!(!e.session().midi_originals.contains_key(&take.0));
        assert!(e.undo());
        assert_eq!(e.session().track(keys).unwrap().clips(), before.track(keys).unwrap().clips());
        assert_eq!(crate::clip_effects::swing_state(e.session(), old), crate::clip_effects::swing_state(&before, old));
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

    /// One bar of 7/8, then 4/4: the beats of bar 2 aren't on lines that count from the start of the session.
    #[test]
    fn input_quantize_keeps_what_is_played_on_the_beat_after_a_bar_of_another_meter() {
        const BAR_2: i64 = 3360;
        let take = |from: i64, keys: &[i64]| {
            let mut e = Engine::default();
            let track = armed(&mut e, "Keys", "none");
            e.execute("event.meter", &json!({"numerator": 7, "denominator": 8, "at": 0})).unwrap();
            e.execute("event.meter", &json!({"numerator": 4, "denominator": 4, "at": BAR_2 * 25})).unwrap();
            assert_eq!(e.session().tempo.meters()[1].tick, BAR_2);
            e.execute("event.input_quantize", &json!({"enabled": true, "grid": "1/4"})).unwrap();
            let press = |at: i64| [ev(at * 25, 0, 0x90, 60, 100), ev((at + 200) * 25, 0, 0x80, 60, 0)];
            let events: Vec<_> = keys.iter().flat_map(|k| press(BAR_2 + k)).collect();
            let range = Range::new((BAR_2 + from) * 25, (BAR_2 + 2 * 3840) * 25);
            add_midi_recording(&mut e, range, &events, &[], false);
            let starts = |e: &Engine| sequence(e, track, range).notes.iter().map(|n| n.start + from).collect::<Vec<_>>();
            let recorded = starts(&e);
            e.execute("edit.select", &json!({"tracks": ["Keys"], "start": range.start, "end": range.end})).unwrap();
            e.execute("event.quantize", &json!({"grid": "1/4"})).unwrap();
            assert_eq!(starts(&e), recorded, "Quantize leaves it where Input Quantize put it");
            recorded
        };
        // From the bar line, from beat 3 of the bar, and from just ahead of the bar.
        assert_eq!(take(0, &[960, 1900, 3000, 4800]), [960, 1920, 2880, 4800]);
        assert_eq!(take(1920, &[2880, 3900, 4700]), [2880, 3840, 4800]);
        assert_eq!(take(-100, &[960, 1900]), [960, 1920]);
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

    /// An input closed on purpose (the MIDI Keyboard window closed by the user) ends the notes
    /// it held, as lost input does, but the take is complete.
    #[test]
    fn a_closed_input_ends_its_notes_without_making_the_take_incomplete() {
        let mut e = Engine::default();
        let all = armed(&mut e, "Keys", "none");
        let range = Range::new(0, 96_000);
        let events = [
            ev(0, 0, 0x90, 60, 100),
            ev(12_000, 1, 0x90, 64, 90),
            ev(24_000, 0, MidiTakeEvent::CLOSED, 0, 0), // device 0 was closed: its key ends here
            ev(48_000, 1, 0x90, 62, 100),               // device 1 plays on
            ev(60_000, 1, 0x80, 62, 0),
        ];
        let take = add_midi_recording(&mut e, range, &events, &["Window".to_string(), "B".to_string()], false);
        assert_eq!((take.clips.len(), take.gaps), (1, 0), "nothing was dropped");
        let notes: Vec<(u8, i64, i64)> = sequence(&e, all, range).notes.iter().map(|n| (n.pitch, n.start, n.length)).collect();
        assert_eq!(notes, [(60, 0, 960), (64, 480, 3360), (62, 1920, 480)], "only the closed device's key ends at the close");
    }
    /// `(channel, pitch, start, length, velocity, release velocity)` of every note.
    fn notes_of(seq: &Sequence) -> Vec<(u8, u8, i64, i64, u8, u8)> {
        seq.notes.iter().map(|n| (n.channel, n.pitch, n.start, n.length, n.velocity, n.release_velocity)).collect()
    }

    /// A loop pass stopped in the pre-roll, with a key pressed there and still down, never reached
    /// the loop: the key leaves no note, so no clip replaces what the loop held. Stopped in the
    /// loop, the same key is held from the loop start to the stop.
    #[test]
    fn a_key_held_in_the_pre_roll_of_a_loop_stopped_before_it_leaves_nothing() {
        // 120 bpm at 48 kHz: a quarter note is 24 000 samples and 960 ticks.
        let s = Session::default();
        let range = Range::new(48_000, 144_000);
        let q = 24_000;
        let pre_roll_key = [ev(range.start - q, 0, 0x90, 60, 100)];
        for at in [range.start - q / 2, range.start] {
            let seq = midi_take_sequence(&s, &MidiInput::default(), range, MidiPass::Loop { stopped: Some(at), marked: true }, &pre_roll_key, &[]);
            assert!(seq.notes.is_empty(), "stopped at {at}: {:?}", notes_of(&seq));
        }
        // Stopped in the loop, the same key is held from the loop start to the stop.
        let got = notes_of(&midi_take_sequence(
            &s,
            &MidiInput::default(),
            range,
            MidiPass::Loop { stopped: Some(range.start + q), marked: true },
            &pre_roll_key,
            &[],
        ));
        assert_eq!(got.iter().map(|n| (n.2, n.3)).collect::<Vec<_>>(), [(0, 960)]);
        // Stopped at the loop start after the loop went round: the key was played into the loop
        // and held for a whole round, so it still covers the loop.
        let wrap = ev(range.end, u8::MAX, MidiTakeEvent::WRAP, 0, 0);
        let went_round = [pre_roll_key[0], wrap];
        let seq = midi_take_sequence(&s, &MidiInput::default(), range, MidiPass::Loop { stopped: Some(range.start), marked: true }, &went_round, &[]);
        assert!(!seq.notes.is_empty(), "a round later the held key is kept");
        let mut e = Engine::default();
        let keys = armed(&mut e, "Keys", "none");
        let clips = e.session().track(keys).map(|t| t.clips().len());
        let undo = e.undo_history().len();
        let inputs = midi_record_inputs(&e);
        let take = add_midi_recording_from(
            &mut e,
            range,
            MidiPass::Loop { stopped: Some(range.start - q / 2), marked: true },
            &pre_roll_key,
            &[],
            &inputs,
            false,
        );
        assert!(take.clips.is_empty(), "no clip");
        assert_eq!(e.session().track(keys).map(|t| t.clips().len()), clips);
        assert_eq!(e.undo_history().len(), undo, "no undo step");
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
        // On its own the take is one undo step called Record.
        let before = e.undo_label().map(str::to_string);
        assert_eq!(add_midi_recording(&mut e, range, &events, &[], false).clips.len(), 1);
        assert_eq!(e.undo_label(), Some("Record"));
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

    /// After a jump back inside the loop, a note from further on doesn't make a key held at the crash any longer.
    #[test]
    fn a_jump_back_in_a_loop_pass_leaves_a_key_held_at_a_crash_as_long_as_it_was() {
        let mut e = Engine::default();
        let keys = armed(&mut e, "Keys", "none");
        let on = Range { start: 48_000, end: 96_000 };
        let plan = MidiRecording { start: on.start, punch: Some(on), looped: Some(on), devices: vec!["Keys".into()], inputs: midi_record_inputs(&e) };
        // A note late in the loop, a jump back, then a key that is still down at the crash.
        let events = [ev(90_000, 0, 0x90, 60, 100), ev(92_000, 0, 0x80, 60, 0), ev(72_000, 0, 0x90, 64, 100)];
        place_midi_recording(
            &mut e,
            &plan,
            &MidiTakeTracks::new(plan.inputs.clone(), Vec::new()),
            MidiTakeData { events: &events, sysex: &[] },
            84_000,
            false,
            false,
        );
        let held: Vec<_> = sequence(&e, keys, on).notes.iter().filter(|n| n.pitch == 64).map(|n| (n.start, n.length)).collect();
        assert_eq!(held, [(960, 480)]);
    }

    /// A key is held as its track goes out of record in the pre-roll of a punch, and the crash comes before the
    /// punch-in: nothing was recorded, as after a Stop there.
    #[test]
    fn a_crash_in_the_pre_roll_leaves_nothing_of_a_track_taken_out_of_record_there() {
        use crate::io::{MidiTakePoint, MidiTakeSpan, PASS_START};
        let mut e = Engine::default();
        armed(&mut e, "Keys", "none");
        let punch = Some(Range { start: 96_000, end: 192_000 });
        let plan = MidiRecording { start: 48_000, punch, looped: None, devices: vec!["Keys".into()], inputs: midi_record_inputs(&e) };
        let out = MidiTakePoint { at: 70_000, time: 0, entry: 1, wraps: 0 };
        let span = MidiTakeSpan { input: plan.inputs[0].clone(), from: None, to: Some(out), sounding: PASS_START, heard: Vec::new() };
        let tracks = MidiTakeTracks::new(Vec::new(), vec![span]);
        let made =
            place_midi_recording(&mut e, &plan, &tracks, MidiTakeData { events: &[ev(60_000, 0, 0x90, 60, 100)], sysex: &[] }, 80_000, false, false);
        assert!(made.clips.is_empty());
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
