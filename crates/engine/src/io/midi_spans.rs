//! The parts of a record pass that MIDI tracks recorded when they went in or out of record during it: placed
//! the same by Stop and by a recovery after a crash.

use super::midi_take::{MidiPass, MidiRecordInput, MidiTake, MidiTakeData, MidiTakeEvent, MidiTakePart, add_midi_recording_parts, add_midi_take};
use super::{Engine, Range, Samples};
use soundcraft_model::Route;

/// The tracks that record a MIDI pass.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct MidiTakeTracks {
    /// Those in record from its start to its end.
    pub inputs: Vec<MidiRecordInput>,
    /// Those whose take started or ended during it.
    pub spans: Vec<MidiTakeSpan>,
    /// Some of what was played is missing from the entries, without a mark ([`Self::settle`]).
    #[serde(skip)]
    lost: bool,
}

impl MidiTakeTracks {
    pub fn new(inputs: Vec<MidiRecordInput>, spans: Vec<MidiTakeSpan>) -> MidiTakeTracks {
        MidiTakeTracks { inputs, spans, lost: false }
    }

    /// Once `events` holds the whole take: finds where each change lies among them. `arrived`: when each entry
    /// arrived, on the clock of [`MidiTakePoint::time`]. `lost`: some of it never reached `events`, so it may be
    /// the mark of the loop going round, and no round is known to have ended.
    pub fn settle(&mut self, events: &[MidiTakeEvent], arrived: &[i64], lost: bool) {
        self.lost = lost;
        for span in &mut self.spans {
            span.place(events, arrived);
        }
    }
}

/// A MIDI take of one track over part of a record pass, from its input.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct MidiTakeSpan {
    /// What it records from, with the Input Filter and Input Quantize as they were when it started.
    pub input: MidiRecordInput,
    /// Where it started; `None`: with the pass.
    pub from: Option<MidiTakePoint>,
    /// Where it ended; `None`: with the pass.
    pub to: Option<MidiTakePoint>,
    /// For a span that started during the pass: the moment since which the track played its
    /// input without a break up to `from`. A key pressed from there and still down at `from`
    /// sounds there and is recorded from it; one pressed before does not.
    pub sounding: MidiTakePoint,
    /// The inputs the track played through from `sounding` up to `from`, each from the moment it
    /// did: a key one of them did not take did not sound, or stopped sounding.
    pub heard: Vec<(MidiTakePoint, Route)>,
}

impl MidiTakeSpan {
    /// Once the pass is over and `events` holds the whole take: set the `entry` of each moment of
    /// this span to the entries that came before it ([`entries_before`]).
    fn place(&mut self, events: &[MidiTakeEvent], arrived: &[i64]) {
        let points = self.from.iter_mut().chain(&mut self.to).chain([&mut self.sounding]).chain(self.heard.iter_mut().map(|(point, _)| point));
        for point in points {
            point.entry = entries_before(events, arrived, *point);
        }
    }
}

/// A moment of a record pass: where the player heard the playhead, when it was on the MIDI
/// feed's clock, and how often a loop pass had gone round.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub struct MidiTakePoint {
    pub at: Samples,
    pub time: i64,
    /// How many entries the take held then; once the pass is over, how many came before this
    /// moment ([`MidiTakeSpan::place`]).
    pub entry: usize,
    pub wraps: u32,
}

/// The start of a record pass: before all its entries.
pub const PASS_START: MidiTakePoint = MidiTakePoint { at: 0, time: i64::MIN, entry: 0, wraps: 0 };

/// How many entries of the whole take came before the moment `point`: those the take held then,
/// those up to the last message that had arrived by then though the audio engine wrote it down
/// later (`arrived`: when each entry arrived), and the marks right after them that were due by
/// then: of the loop going round, as often as it had, and of input lost by then.
fn entries_before(events: &[MidiTakeEvent], arrived: &[i64], point: MidiTakePoint) -> usize {
    let by_then = |i: usize| arrived.get(i).is_some_and(|a| *a <= point.time);
    let mark = |e: &MidiTakeEvent| matches!(e.status, MidiTakeEvent::WRAP | MidiTakeEvent::LOST);
    let last = events.iter().enumerate().rposition(|(i, e)| !mark(e) && by_then(i));
    let mut end = last.map_or(0, |i| i + 1).max(point.entry.min(events.len()));
    let wraps = usize::try_from(point.wraps).unwrap_or(usize::MAX);
    let mut marked = events.iter().take(end).filter(|e| e.status == MidiTakeEvent::WRAP).count();
    while let Some(e) = events.get(end) {
        match e.status {
            MidiTakeEvent::WRAP if marked < wraps => marked += 1,
            MidiTakeEvent::LOST if by_then(end) => {}
            _ => break,
        }
        end += 1;
    }
    end
}

/// The entries of the take from where `span`'s track went on sounding its input
/// ([`MidiTakeSpan::sounding`]) up to the start of `span`, without the keys pressed there that an
/// input the track played through from then on did not take, as the mixer goes by them: such a
/// key did not sound through the track, or stopped sounding when the input changed. Nor those
/// that All Sound Off or All Notes Off on their device and channel ended there. `devices` names
/// the devices of the entries.
fn heard_before(events: &[MidiTakeEvent], span: &MidiTakeSpan, devices: &[String]) -> Vec<MidiTakeEvent> {
    let end = span.from.map_or(0, |p| p.entry).min(events.len());
    let begin = span.sounding.entry.min(end);
    // Where each device and channel was last told to end its notes (the two channel mode
    // messages the mixer acts on).
    let silenced: std::collections::HashMap<(u8, u8), usize> = events[begin..end]
        .iter()
        .enumerate()
        .filter(|(_, e)| e.status & 0xF0 == 0xB0 && matches!(e.data1 & 0x7F, 120 | 123))
        .map(|(i, e)| ((e.device, e.status & 0x0F), i))
        .collect();
    events[begin..end]
        .iter()
        .enumerate()
        .filter(|(i, e)| {
            if e.status & 0xF0 != 0x90 || e.data2 & 0x7F == 0 || matches!(e.status, MidiTakeEvent::WRAP | MidiTakeEvent::LOST) {
                return true;
            }
            if silenced.get(&(e.device, e.status & 0x0F)).is_some_and(|off| off > i) {
                return false;
            }
            let at = begin + i;
            let device = devices.get(usize::from(e.device)).map(String::as_str);
            // Each input up to the next change; those that ended before the key was pressed do not count.
            span.heard
                .iter()
                .enumerate()
                .filter(|(k, _)| span.heard.get(k + 1).is_none_or(|(next, _)| next.entry > at))
                .all(|(_, (_, input))| soundcraft_model::MidiInput::of(input).accepts(device, e.status & 0x0F))
        })
        .map(|(_, e)| *e)
        .collect()
}

/// The entries of a loop pass that belong to `span`: those that arrived while it recorded, and the
/// marks of lost input and of the rounds before its end. A key the track was sounding when the
/// span started and still down then is pressed again there, in the round it started in. When
/// the loop went round before the span ended and the take has no mark for it yet (it marks a
/// round with the next entry), the marks it lacks are added, so the keys still down end in the
/// round the span ended in.
fn loop_span_events(events: &[MidiTakeEvent], span: &MidiTakeSpan, devices: &[String]) -> Vec<MidiTakeEvent> {
    let wrap = |at| MidiTakeEvent { at, device: u8::MAX, status: MidiTakeEvent::WRAP, data1: 0, data2: 0 };
    let (from, to) = (span.from.map_or(0, |p| p.entry), span.to.map_or(usize::MAX, |p| p.entry));
    let marker = |e: &MidiTakeEvent| matches!(e.status, MidiTakeEvent::WRAP | MidiTakeEvent::LOST);
    let mut kept: Vec<MidiTakeEvent> =
        events.iter().enumerate().filter(|(i, e)| (from..to).contains(i) || (*i < to && marker(e))).map(|(_, e)| *e).collect();
    if let Some(start) = span.from {
        let before = events.get(..start.entry).unwrap_or(events);
        let held = keys_down(&heard_before(events, span, devices));
        if !held.is_empty() {
            // After the marks of the rounds up to the start: those the take had then, and those
            // it wrote after it, or added here when it wrote none.
            let mut at = before.iter().filter(|e| marker(e)).count();
            let marked = before.iter().filter(|e| e.status == MidiTakeEvent::WRAP).count();
            let mut owed = usize::try_from(start.wraps).unwrap_or(usize::MAX).saturating_sub(marked);
            while owed > 0 && at < kept.len() {
                owed -= usize::from(kept[at].status == MidiTakeEvent::WRAP);
                at += 1;
            }
            if owed > 0 {
                kept.extend(std::iter::repeat_n(wrap(start.at), owed));
                at = kept.len();
            }
            kept.splice(at..at, held.into_iter().map(|e| MidiTakeEvent { at: start.at, ..e }));
        }
    }
    if let Some(end) = span.to {
        let marked = kept.iter().filter(|e| e.status == MidiTakeEvent::WRAP).count();
        let missing = usize::try_from(end.wraps).unwrap_or(usize::MAX).saturating_sub(marked);
        kept.extend(std::iter::repeat_n(wrap(end.at), missing));
    }
    kept
}

/// The keys still down after `events`, as the entries that pressed them. Lost input ends the
/// keys of its device.
fn keys_down(events: &[MidiTakeEvent]) -> Vec<MidiTakeEvent> {
    let key = |e: &MidiTakeEvent| (e.device, e.status & 0x0F, e.data1 & 0x7F);
    let mut down: Vec<MidiTakeEvent> = Vec::new();
    for e in events {
        if e.status == MidiTakeEvent::LOST {
            down.retain(|d| e.device != u8::MAX && e.device != d.device);
        } else if matches!(e.status & 0xF0, 0x80 | 0x90) {
            down.retain(|d| key(d) != key(e));
            if e.status & 0xF0 == 0x90 && e.data2 & 0x7F > 0 {
                down.push(*e);
            }
        }
    }
    down
}

/// `pass` without the stop position of a loop pass when `uncollected` recorded entries never
/// reached the take. One of them may be the mark of the loop going round: the stop position
/// would then be read in the wrong round, and a key held to the stop would end early. Without
/// it the keys still down are held to the end of the loop.
pub fn pass_with_known_stop(pass: MidiPass, uncollected: u64) -> MidiPass {
    match pass {
        MidiPass::Loop { marked, .. } if uncollected > 0 => MidiPass::Loop { stopped: None, marked },
        pass => pass,
    }
}

/// Make the clips of a pass on the tracks that recorded it: those in record from its start to its end over the
/// whole pass, and those whose take started or ended during it over their part of it, each part a clip of its own
/// (in a loop pass, the parts of one track are one clip over the loop). `tracks` is settled
/// ([`MidiTakeTracks::settle`]); the rest is as in [`add_midi_take`].
pub fn add_midi_tracks(
    e: &mut Engine,
    range: Range,
    pass: MidiPass,
    take: MidiTakeData<'_>,
    devices: &[String],
    tracks: &MidiTakeTracks,
    same_pass: bool,
) -> MidiTake {
    let MidiTakeData { events, sysex } = take;
    let mut out = add_midi_take(e, range, pass, take, devices, &tracks.inputs, same_pass);
    let mut add = |out: &mut MidiTake, range: Range, parts: &[MidiTakePart<'_>]| {
        let same_pass = same_pass || !out.clips.is_empty();
        let more = add_midi_recording_parts(e, range, parts, devices, same_pass);
        out.clips.extend(more.clips);
        out.gaps = out.gaps.max(more.gaps);
    };
    match pass {
        // A pass in a line: each span over its own stretch of the timeline, a clip of its own.
        MidiPass::Linear => {
            for span in &tracks.spans {
                let from = span.from.map_or(range.start, |p| p.at.max(range.start).min(range.end));
                let part = Range::new(from, span.to.map_or(range.end, |p| p.at.max(from).min(range.end)));
                // What arrived after it ended is not its own, wherever that was placed.
                let to = span.to.map_or(events.len(), |p| p.entry);
                // A span that started during the pass: a key held into it is recorded from
                // its start only when the track was sounding it then. What arrived after it
                // started was played while it recorded, but the audio engine stamps it with
                // the position it rendered up to less its age and the latency, which can be
                // before the span's start (at most one callback): it is taken as played at the
                // start, so a short note or a controller there is not left out as "before".
                // That is the span's own start, not the start of its part: a take that began in
                // the pre-roll of a punch pass keeps its entries before the punch range, where
                // the take builder treats them as pre-roll.
                let held;
                let events = match span.from {
                    Some(start) => {
                        let own = events.get(start.entry..to).unwrap_or_default().iter().map(|e| MidiTakeEvent { at: e.at.max(start.at), ..*e });
                        held = [heard_before(events, span, devices), own.collect()].concat();
                        &held[..]
                    }
                    None => events.get(..to).unwrap_or_default(),
                };
                add(&mut out, part, &[MidiTakePart { input: span.input.clone(), pass, take: MidiTakeData { events, sysex } }]);
            }
        }
        // A loop pass goes round the same stretch: a span keeps the entries that arrived while
        // it was recording, and the marks of the rounds up to its end. A span that ended during
        // the pass ends the keys still down there, in the round it ended in. The spans of one
        // track are one clip over the loop.
        MidiPass::Loop { marked, .. } => {
            let kept: Vec<Vec<MidiTakeEvent>> = tracks.spans.iter().map(|span| loop_span_events(events, span, devices)).collect();
            let ended = |end: MidiTakePoint| pass_with_known_stop(MidiPass::Loop { stopped: Some(end.at), marked }, u64::from(tracks.lost));
            let parts: Vec<MidiTakePart<'_>> = tracks
                .spans
                .iter()
                .zip(&kept)
                .map(|(span, events)| MidiTakePart {
                    input: span.input.clone(),
                    pass: span.to.map_or(pass, ended),
                    take: MidiTakeData { events, sysex },
                })
                .collect();
            add(&mut out, range, &parts);
        }
    }
    out
}
