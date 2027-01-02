//! The MIDI of a record pass, without a window: collecting what the audio thread wrote down, where
//! the pass started and stopped, and the clips it makes. [`crate::headless`] records with it.

use crate::midi::{MidiFeed, RecordedMidi, RecordedSysex};
use soundcraft_engine::Engine;
use soundcraft_engine::io::{MAX_MIDI_TAKE_EVENTS, MidiPass, MidiRecordInput, MidiTake, MidiTakeData, MidiTakeEvent};
use soundcraft_time::{Range, Samples};

/// What was played during the record pass under way.
#[derive(Debug, Default)]
pub struct PassTake {
    /// What the audio thread wrote down so far.
    pub events: Vec<RecordedMidi>,
    /// SysEx messages collected so far, referenced by [`RecordedMidi::SYSEX`] entries in `events`.
    pub sysex: RecordedSysex,
    /// Entries that never reached `events`.
    pub lost: u64,
    /// The tracks that record, as they were when the pass started.
    pub inputs: Vec<MidiRecordInput>,
}

impl PassTake {
    /// A record pass starts from `start`: whatever was played before is not part of it. From here
    /// on what is played belongs to the pass, also what the audio thread takes in before the
    /// transport starts (placed at `start`).
    pub fn begin(engine: &Engine, feed: &MidiFeed, start: Samples) -> PassTake {
        feed.take_recorded(&mut Vec::new());
        feed.take_recorded_lost();
        let inputs = soundcraft_engine::io::midi_record_inputs(engine);
        feed.begin_pass_from(start);
        PassTake { inputs, ..PassTake::default() }
    }

    /// Collect what was played since the last call. Often enough that the audio thread's queue
    /// does not fill up.
    pub fn collect(&mut self, feed: &MidiFeed) {
        feed.take_recorded_sysex(&mut self.events, &mut self.sysex);
        self.lost = self.lost.saturating_add(u64::from(feed.take_recorded_lost()));
        // A take longer than the engine keeps: say so instead of growing without end.
        if self.events.len() > MAX_MIDI_TAKE_EVENTS {
            self.lost = self.lost.saturating_add((self.events.len() - MAX_MIDI_TAKE_EVENTS) as u64);
            self.events.truncate(MAX_MIDI_TAKE_EVENTS);
        }
    }

    /// Turn the take into clips on the tracks that were record-enabled when the pass started, over
    /// `range` as `pass` says ([`midi_take_span`]). `limit`: the punch-out, past which a pass in a
    /// line keeps nothing. `same_step`: audio takes of this pass already made its undo step.
    /// Returns the take, how many entries never reached it, and how many SysEx messages were dropped.
    pub fn finish(
        mut self,
        engine: &mut Engine,
        feed: &MidiFeed,
        range: Range,
        limit: Option<Samples>,
        pass: MidiPass,
        same_step: bool,
    ) -> (MidiTake, u64, u32) {
        self.collect(feed);
        let sysex_dropped = feed.take_sysex_dropped();
        feed.let_go_of_sysex();
        // Stopped before the audio engine had started the transport: there is no take, and the
        // keys pressed meanwhile make no clip over what the range holds.
        let never_ran = feed.stopped_before_it_ran();
        let events: Vec<MidiTakeEvent> = if never_ran { Vec::new() } else { self.events.iter().map(take_event).collect() };
        let sysex = if never_ran { &[][..] } else { &self.sysex.messages };
        let pass = pass_with_known_stop(pass, self.lost);
        let range = span_keeping_captured(range, pass, limit, &events);
        let data = MidiTakeData { events: &events, sysex };
        let take = soundcraft_engine::io::add_midi_take(engine, range, pass, data, &device_names(feed), &self.inputs, same_step);
        (take, self.lost, sysex_dropped)
    }
}

/// A recorded entry as the take is built from.
fn take_event(e: &RecordedMidi) -> MidiTakeEvent {
    let status = if e.is_lost() {
        MidiTakeEvent::LOST
    } else if e.is_wrap() {
        MidiTakeEvent::WRAP
    } else {
        e.status
    };
    MidiTakeEvent { at: e.at, device: e.port, status, data1: e.data1, data2: e.data2, echo: e.echo }
}

/// The names of the devices a take's events come from, by [`MidiTakeEvent::device`].
fn device_names(feed: &MidiFeed) -> Vec<String> {
    (0..soundcraft_mix::MAX_MIDI_PORTS).map(|i| u8::try_from(i).ok().and_then(|i| feed.ports().name(i)).unwrap_or_default().to_string()).collect()
}

/// After the audio thread was told to stop recording `pass`: wait until it has written down the
/// MIDI played up to there. That takes one audio callback (milliseconds); a device that has
/// stopped calling back never answers, and the wait gives up after a tenth of a second. False then.
#[cfg(not(target_arch = "wasm32"))]
pub fn await_captured(feed: &MidiFeed, pass: u64) -> bool {
    let start = std::time::Instant::now();
    while !feed.captured(pass) && start.elapsed() < std::time::Duration::from_millis(100) {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    feed.captured(pass)
}

/// Where the audio thread said `pass` stopped; `None` while it has not.
pub fn stopped(feed: &MidiFeed, pass: u64) -> Option<PassStop> {
    Some(PassStop { heard: feed.stopped_at(pass)?, rendered: feed.stopped_rendered_at(pass)? })
}

/// Where the audio engine said a record pass stopped, when it confirmed the pass: the playhead
/// the player heard, and the render position, how far the transport had got
/// (`MidiFeed::stopped_at`, `MidiFeed::stopped_rendered_at`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PassStop {
    pub heard: Samples,
    pub rendered: Samples,
}

/// Where a record pass that plays on in a line stopped, from the audio engine's position
/// (`None`: no engine) and the caller's copy of it, which can be behind: the later of the two.
/// (A pass that recorded MIDI gets its stop position from the audio engine's confirmation
/// instead when it came: [`stopped`].)
pub fn pass_stop(engine: Option<Samples>, caller: Samples) -> Samples {
    engine.map_or(caller, |at| at.max(caller))
}

/// Where the MIDI of a record pass goes and how the pass ran over that range. `looped` is the
/// loop the pass recorded over: the loop of loop recording, or the loop that was playing when
/// recording was punched in (the playhead goes on round it, so the take is a loop take though
/// the audio is laid out in a line). `stopped` is where the audio engine said the pass stopped,
/// with its confirmation: the heard position, and the render position (how far the transport
/// had got) at that moment. Playback may have gone on since, so `stopped_at`, read later, can be
/// further on; it is used when the engine gave no answer. Otherwise the pass ran in a line, over
/// the punch range or from where it started to where it stopped (an event recorded at the stop
/// position is still kept: [`span_keeping_captured`]).
pub fn midi_take_span(
    looped: Option<Range>,
    punch: Option<Range>,
    started: Samples,
    stopped_at: Samples,
    stopped: Option<PassStop>,
) -> (Range, MidiPass) {
    match looped {
        Some(l) => (l, MidiPass::Loop { stopped: stopped.map(|s| s.heard), marked: true }),
        // A punch stopped before its end (Stop, or Record pressed again) replaces only what it
        // ran over: the take ends at the stop, so the notes after it stay and a key held at the
        // stop ends there. One stopped before the punch began keeps nothing. One whose transport
        // had reached the punch-out ran to its end and covers the whole range, though the heard
        // position is still an output latency short of it.
        None => match punch {
            Some(p) => {
                let end = match stopped {
                    Some(s) if s.rendered >= p.end => p.end,
                    Some(s) => s.heard,
                    None => stopped_at,
                };
                (Range::new(p.start, end.min(p.end).max(p.start)), MidiPass::Linear)
            }
            // `started` is a heard position too: the pass runs from there to the heard stop.
            None => (Range::new(started, stopped.map_or(stopped_at, |s| s.heard).max(started)), MidiPass::Linear),
        },
    }
}

/// `range`, the span of a pass in a line, made to keep what the pass captured. Its end, the
/// confirmed stop, is exclusive, and the heard position it was read at can be the position of the
/// last event recorded (the output latency grew in between): the range then ends just after the
/// last event, never past `limit` (the punch-out). Events before the stop leave the end where it
/// was. An empty range (stopped at or before the punch-in) grows only for an event at its start:
/// what was played before it stays out. A loop take covers its loop.
pub fn span_keeping_captured(range: Range, pass: MidiPass, limit: Option<Samples>, events: &[MidiTakeEvent]) -> Range {
    if pass != MidiPass::Linear {
        return range;
    }
    let limit = limit.unwrap_or(Samples::MAX);
    let last = events.iter().filter(|e| e.status != MidiTakeEvent::WRAP && e.at >= range.start && e.at < limit).map(|e| e.at.saturating_add(1)).max();
    Range::new(range.start, last.map_or(range.end, |l| l.max(range.end)))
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
