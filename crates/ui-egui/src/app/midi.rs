//! MIDI input devices: opening them, following hotplug, and turning what is played during a
//! record pass into MIDI clips.

use super::{Range, Samples, SoundApp, TrackId, json};
use soundcraft_engine::io::{MidiPass, MidiTakeEvent, MidiTakePart};
use soundcraft_playback::midi::MidiInputs;

impl SoundApp {
    /// Whether a MIDI input port is open.
    pub(crate) fn midi_connected(&self) -> bool {
        self.midi_inputs.as_ref().is_some_and(|m| m.feed().connected() > 0)
    }

    /// Hand the MIDI inputs to a (new) audio engine.
    pub(crate) fn attach_midi(&self, player: &soundcraft_playback::Player) {
        if let Some(m) = &self.midi_inputs {
            // A pass the old engine never confirmed is not this one's to answer: it starts idle.
            m.feed().forgive_passes();
            player.set_midi(std::sync::Arc::clone(m.feed()));
        }
    }

    /// Whether the audio engine still owes the confirmation of an earlier record pass
    /// ([`Self::await_midi_capture`] gave up on it): a pass that records MIDI waits for it
    /// (`MidiFeed::pass_owed` says why).
    pub(crate) fn midi_pass_pending(&self) -> bool {
        self.midi_inputs.as_ref().is_some_and(|m| m.feed().pass_owed())
    }

    /// A record pass starts: whatever was played before is not part of it.
    pub(crate) fn begin_midi_take(&mut self) {
        if let Some(m) = &self.midi_inputs {
            m.feed().take_recorded(&mut self.midi_take);
            m.feed().take_recorded_lost();
        }
        self.midi_take.clear();
        self.midi_take_lost = 0;
        self.midi_take_inputs = soundcraft_engine::io::midi_record_inputs(&self.engine);
        self.midi_take_changes = MidiTakeChanges::default();
        // From here on what is played belongs to the pass (punching in while playing: also what
        // the audio engine takes in before it hears of the pass).
        if let Some(m) = &self.midi_inputs {
            m.feed().begin_pass();
        }
    }

    /// A record pass is about to be stopped: its number on the MIDI feed, when there is MIDI to
    /// wait for. The audio engine is told to stop recording with it
    /// (`Player::end_recording`) and answers for that pass alone ([`Self::await_midi_capture`]).
    ///
    /// That is decided by what the pass set out to record, not by the devices connected now: a
    /// pass whose last device was unplugged before Stop still has its notes on the way to the
    /// take, and the engine still has to say it is done with it before another pass starts.
    pub(crate) fn end_midi_pass(&self) -> Option<u64> {
        let feed = self.midi_inputs.as_ref()?.feed();
        let tracks = self.midi_take_inputs.len() + self.midi_take_changes.spans.len();
        midi_pass_waits(self.player.is_some(), tracks).then(|| feed.end_pass())
    }

    /// After the audio engine was told to stop recording: wait until it has written down the MIDI
    /// played up to the stop of `pass`, so that a note pressed just before Stop is in the clip.
    /// That takes one audio callback (milliseconds). An audio device that has stopped calling
    /// back never answers; the wait gives up after a tenth of a second and the take is built
    /// from what is there. False when it gave up: the take may lack its last notes. The answer
    /// to an earlier pass that comes in late does not count for this one.
    pub(crate) fn await_midi_capture(&self, pass: Option<u64>) -> bool {
        let (Some(pass), Some(m)) = (pass, &self.midi_inputs) else { return true };
        #[cfg(not(target_arch = "wasm32"))]
        {
            let start = std::time::Instant::now();
            while !m.feed().captured(pass) && start.elapsed() < std::time::Duration::from_millis(100) {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            m.feed().captured(pass)
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (pass, m);
            true
        }
    }

    /// Where the playhead the player heard stood when the audio engine confirmed the end of `pass`
    /// ([`Self::await_midi_capture`]): the stop position that goes with the take it wrote.
    /// `None` when it did not confirm, or there was no MIDI to wait for.
    pub(crate) fn midi_pass_stopped_at(&self, pass: Option<u64>) -> Option<Samples> {
        self.midi_inputs.as_ref()?.feed().stopped_at(pass?)
    }

    /// During a record pass, follow the MIDI and instrument tracks put in or taken out of record,
    /// or given another MIDI input, since the last look: a track put in record records from now;
    /// one taken out ends its take now; one given another input ends its take now and records
    /// again once it is taken out of record and put back. (Audio tracks cannot change during a
    /// pass: the commands refuse it.) Runs every frame, before the transport requests.
    ///
    /// The moment of a change is where the player hears the playhead now, as the entries of the
    /// take are placed, and the take first collects what the audio engine wrote down so far, so
    /// that everything played before the change comes before it in the take.
    pub(crate) fn follow_midi_record_changes(&mut self) {
        if !self.engine.transport.recording {
            return;
        }
        self.collect_midi_take();
        let looped = self.midi_pass_loop();
        let (pos, lag) = match &self.player {
            Some(p) => (p.position(), p.heard_lag(self.engine.session().sample_rate.hz())),
            None => (self.engine.transport.position, 0),
        };
        let changes = &mut self.midi_take_changes;
        // The playhead going back in a loop pass: the loop went round. The take marks a round
        // only with the next entry it writes, so it may not have the mark yet.
        if looped.is_some() && changes.playhead.is_some_and(|before| pos < before) {
            changes.rounds = changes.rounds.saturating_add(1);
        }
        changes.playhead = Some(pos);
        let (heard, wraps) = heard_at(pos, lag, looped, changes.rounds);
        let live = soundcraft_engine::io::midi_record_inputs(&self.engine);
        let now = MidiTakePoint { at: heard, entry: self.midi_take.len(), wraps };
        changes.input_ended.retain(|t| live.iter().any(|(id, _)| id == t));
        // Whether `track`, recording from `input`, goes on: false ends its take here.
        let goes_on = |track: TrackId, input: &soundcraft_model::Route, ended: &mut Vec<TrackId>| match live.iter().find(|(id, _)| *id == track) {
            Some((_, now)) if now == input => true,
            Some(_) => {
                ended.push(track);
                false
            }
            None => false,
        };
        let mut ended_from_start = Vec::new();
        self.midi_take_inputs.retain(|(track, input)| {
            let on = goes_on(*track, input, &mut changes.input_ended);
            if !on {
                ended_from_start.push(MidiTakeSpan { track: *track, input: input.clone(), from: None, to: Some(now) });
            }
            on
        });
        for span in changes.spans.iter_mut().filter(|s| s.to.is_none()) {
            if !goes_on(span.track, &span.input, &mut changes.input_ended) {
                span.to = Some(now);
            }
        }
        changes.spans.extend(ended_from_start);
        for (track, input) in live {
            let recording =
                self.midi_take_inputs.iter().any(|(id, _)| *id == track) || changes.spans.iter().any(|s| s.track == track && s.to.is_none());
            if !recording && !changes.input_ended.contains(&track) {
                changes.spans.push(MidiTakeSpan { track, input, from: Some(now), to: None });
            }
        }
    }

    /// Turn the MIDI played during the pass into clips on the MIDI and instrument tracks that
    /// were recording it: those record-enabled when it started, over the whole pass, and those
    /// whose take started or ended during it ([`Self::follow_midi_record_changes`]), over their
    /// part of it, each part a clip of its own (in a loop pass, the parts of one track are one
    /// clip over the loop). These are the tracks the end of the pass waited for
    /// ([`Self::end_midi_pass`]). The pass is one undo step. `with_audio`: audio takes of this
    /// pass already made its undo step. `confirmed`: the audio engine said it had written down everything
    /// played up to the stop ([`Self::await_midi_capture`]). `pass`: whether it was a loop pass,
    /// and where that stopped inside the loop; keys still down end there. Returns how many
    /// clips, and what to tell the user when the take is not complete.
    pub(crate) fn finish_midi_take(&mut self, range: Range, with_audio: bool, confirmed: bool, pass: MidiPass) -> (usize, Option<String>) {
        let Some(m) = &self.midi_inputs else { return (0, None) };
        let feed = m.feed();
        feed.take_recorded(&mut self.midi_take);
        // Events the audio thread could not hand over (this thread fell behind).
        let uncollected = self.midi_take_lost.saturating_add(u64::from(feed.take_recorded_lost()));
        self.midi_take_lost = 0;
        let events: Vec<MidiTakeEvent> = self
            .midi_take
            .drain(..)
            .map(|e| MidiTakeEvent {
                at: e.at,
                device: e.port,
                status: if e.is_lost() {
                    MidiTakeEvent::LOST
                } else if e.is_wrap() {
                    MidiTakeEvent::WRAP
                } else {
                    e.status
                },
                data1: e.data1,
                data2: e.data2,
            })
            .collect();
        let devices: Vec<String> = (0..soundcraft_mix::MAX_MIDI_PORTS)
            .map(|i| u8::try_from(i).ok().and_then(|i| feed.ports().name(i)).unwrap_or_default().to_string())
            .collect();
        let pass = pass_with_known_stop(pass, uncollected);
        let inputs = std::mem::take(&mut self.midi_take_inputs);
        let take = soundcraft_engine::io::add_midi_recording_from(&mut self.engine, range, pass, &events, &devices, &inputs, with_audio);
        let (mut clips, mut gaps) = (take.clips.len(), take.gaps);
        let spans = std::mem::take(&mut self.midi_take_changes).spans;
        match pass {
            // A pass in a line: each span over its own stretch of the timeline, a clip of its own.
            MidiPass::Linear => {
                for span in spans {
                    let from = span.from.map_or(range.start, |p| p.at.max(range.start).min(range.end));
                    let part = Range::new(from, span.to.map_or(range.end, |p| p.at.max(from).min(range.end)));
                    let input = [(span.track, span.input)];
                    let same_pass = with_audio || clips > 0;
                    let take = soundcraft_engine::io::add_midi_recording_from(&mut self.engine, part, pass, &events, &devices, &input, same_pass);
                    clips += take.clips.len();
                    gaps = gaps.max(take.gaps);
                }
            }
            // A loop pass goes round the same stretch: a span keeps the entries played while it
            // was recording, and the marks of the rounds up to its end. A span that ended during
            // the pass ends the keys still down there, in the round it ended in. The spans of one
            // track are one clip over the loop.
            MidiPass::Loop { marked, .. } => {
                let kept: Vec<Vec<MidiTakeEvent>> = spans.iter().map(|span| loop_span_events(&events, span)).collect();
                let parts: Vec<MidiTakePart<'_>> = spans
                    .iter()
                    .zip(&kept)
                    .map(|(span, events)| MidiTakePart {
                        track: span.track,
                        input: span.input.clone(),
                        pass: match span.to {
                            Some(end) => pass_with_known_stop(MidiPass::Loop { stopped: Some(end.at), marked }, uncollected),
                            None => pass,
                        },
                        events,
                    })
                    .collect();
                let same_pass = with_audio || clips > 0;
                let take = soundcraft_engine::io::add_midi_recording_parts(&mut self.engine, range, &parts, &devices, same_pass);
                clips += take.clips.len();
                gaps = gaps.max(take.gaps);
            }
        }
        (clips, midi_take_problem(gaps, uncollected, confirmed))
    }

    /// Open the MIDI inputs once, hand them to the audio engine, and keep following devices that
    /// are plugged in or removed. Collects what is played while recording.
    pub(crate) fn service_midi(&mut self, now: f64) {
        let Some(p) = &self.player else { return };
        match &mut self.midi_inputs {
            None => {
                let m = MidiInputs::open(self.ui.midi_inputs_off.clone());
                p.set_midi(std::sync::Arc::clone(m.feed()));
                self.midi_inputs = Some(m);
                self.midi_scan_at = now;
            }
            Some(m) => {
                if (now - self.midi_scan_at).abs() >= 2.0 {
                    self.midi_scan_at = now;
                    m.rescan();
                }
            }
        }
        if self.engine.transport.recording {
            self.collect_midi_take();
        }
    }

    /// Collect into the take what the audio engine wrote down of the current pass so far.
    fn collect_midi_take(&mut self) {
        let Some(m) = &self.midi_inputs else { return };
        m.feed().take_recorded(&mut self.midi_take);
        self.midi_take_lost = self.midi_take_lost.saturating_add(u64::from(m.feed().take_recorded_lost()));
        // A take longer than the engine keeps: say so instead of growing without end.
        let most = soundcraft_engine::io::MAX_MIDI_TAKE_EVENTS;
        if self.midi_take.len() > most {
            self.midi_take_lost = self.midi_take_lost.saturating_add((self.midi_take.len() - most) as u64);
            self.midi_take.truncate(most);
        }
    }

    /// The loop the current record pass goes round: the loop of loop recording, or the loop that
    /// was playing when recording was punched in.
    pub(crate) fn midi_pass_loop(&self) -> Option<Range> {
        match self.take_plan.as_ref().and_then(|plan| plan.pass.map(|len| (plan.start, len))) {
            Some((start, len)) => Some(Range::new(start, start.saturating_add(len))),
            None => self.play_loop,
        }
    }

    /// Use or ignore a MIDI input port. Remembered in the UI prefs.
    pub fn set_midi_input_enabled(&mut self, name: &str, on: bool) {
        if let Some(m) = &mut self.midi_inputs {
            m.set_enabled(name, on);
            self.ui.midi_inputs_off = m.disabled().to_vec();
        }
        // The session's own record of the devices in use follows the switch.
        let _ = self.run("setup.midi_input_devices", json!({ if on { "enable" } else { "disable" }: [name] }));
    }
}

/// The MIDI takes of a record pass that start or end during it.
#[derive(Default)]
pub(crate) struct MidiTakeChanges {
    spans: Vec<MidiTakeSpan>,
    /// Tracks whose take ended when their input changed: they stay out of this pass until they
    /// are taken out of record and put back.
    input_ended: Vec<TrackId>,
    /// Where the playhead stood at the last look.
    playhead: Option<Samples>,
    /// How often the playhead went round the loop of a loop pass so far.
    rounds: u32,
}

/// A MIDI take of one track over part of a record pass, from its input.
struct MidiTakeSpan {
    track: TrackId,
    input: soundcraft_model::Route,
    /// Where it started; `None`: with the pass.
    from: Option<MidiTakePoint>,
    /// Where it ended; `None`: with the pass.
    to: Option<MidiTakePoint>,
}

/// A moment of a record pass: where the player heard the playhead, how many entries the take
/// held, and how often a loop pass had gone round.
#[derive(Clone, Copy)]
struct MidiTakePoint {
    at: Samples,
    entry: usize,
    wraps: u32,
}

/// Where the player hears the playhead at `pos` with `lag` of output latency, as the entries of
/// a take are placed, and how often it heard the loop go round, when the playhead went round it
/// `rounds` times. Just after the playhead went round, the player still hears the end of the
/// round before. Before the playhead first went round, a position ahead of the loop start was
/// not heard in the pass yet (it started from there): it counts as the start.
fn heard_at(pos: Samples, lag: Samples, looped: Option<Range>, rounds: u32) -> (Samples, u32) {
    let at = pos.saturating_sub(lag.max(0));
    match looped {
        Some(l) if !l.is_empty() && at < l.start => match rounds {
            0 => (l.start, 0),
            _ => (l.start + (at - l.start).rem_euclid(l.len()), rounds - 1),
        },
        _ => (at, rounds),
    }
}

/// The entries of a loop pass that belong to `span`: those written while it recorded, and the
/// marks of lost input and of the rounds before its end. When the loop went round before the
/// span ended and the take has no mark for it yet (it marks a round with the next entry), the
/// marks it lacks are added, so the keys still down end in the round the span ended in.
fn loop_span_events(events: &[MidiTakeEvent], span: &MidiTakeSpan) -> Vec<MidiTakeEvent> {
    let (from, to) = (span.from.map_or(0, |p| p.entry), span.to.map_or(usize::MAX, |p| p.entry));
    let marker = |e: &MidiTakeEvent| matches!(e.status, MidiTakeEvent::WRAP | MidiTakeEvent::LOST);
    let mut kept: Vec<MidiTakeEvent> =
        events.iter().enumerate().filter(|(i, e)| (from..to).contains(i) || (*i < to && marker(e))).map(|(_, e)| *e).collect();
    if let Some(end) = span.to {
        let marked = kept.iter().filter(|e| e.status == MidiTakeEvent::WRAP).count();
        let missing = usize::try_from(end.wraps).unwrap_or(usize::MAX).saturating_sub(marked);
        kept.extend(std::iter::repeat_n(MidiTakeEvent { at: end.at, device: u8::MAX, status: MidiTakeEvent::WRAP, data1: 0, data2: 0 }, missing));
    }
    kept
}

/// Whether the end of a record pass waits for the audio engine's answer: there is an engine
/// (without one nothing takes MIDI in), and `tracks` MIDI or instrument tracks recorded during
/// the pass, from its start or from when they were put in record. How many devices are connected at Stop does not count.
fn midi_pass_waits(engine: bool, tracks: usize) -> bool {
    engine && tracks > 0
}

/// `pass` without the stop position of a loop pass when `uncollected` recorded entries never
/// reached the take. One of them may be the mark of the loop going round: the stop position
/// would then be read in the wrong round, and a key held to the stop would end early. Without
/// it the keys still down are held to the end of the loop.
fn pass_with_known_stop(pass: MidiPass, uncollected: u64) -> MidiPass {
    match pass {
        MidiPass::Loop { marked, .. } if uncollected > 0 => MidiPass::Loop { stopped: None, marked },
        pass => pass,
    }
}

/// Where the MIDI of a record pass goes and how the pass ran over that range. `looped` is the
/// loop the pass recorded over: the loop of loop recording, or the loop that was playing when
/// recording was punched in (the playhead goes on round it, so the take is a loop take though
/// the audio is laid out in a line). `stopped` is where the audio engine said a loop pass
/// stopped. Otherwise the pass ran in a line, over the punch range or from where it started to
/// where it stopped.
pub(crate) fn midi_take_span(
    looped: Option<Range>,
    punch: Option<Range>,
    started: Samples,
    stopped_at: Samples,
    stopped: Option<Samples>,
) -> (Range, MidiPass) {
    match looped {
        Some(l) => (l, MidiPass::Loop { stopped, marked: true }),
        None => (punch.unwrap_or(Range::new(started, stopped_at)), MidiPass::Linear),
    }
}

/// Where a record pass that plays on in a line stopped, from the audio engine's position
/// (`None`: no engine) and the UI's copy of it, which is a frame behind: the later of the two.
/// (A loop pass gets its stop position from the audio engine's confirmation instead:
/// `SoundApp::midi_pass_stopped_at`.)
pub(crate) fn pass_stop(engine: Option<Samples>, ui: Samples) -> Samples {
    engine.map_or(ui, |at| at.max(ui))
}

/// What to tell the user about a MIDI take that is not complete: input was dropped at `gaps`
/// places, `uncollected` recorded events never reached this thread, or the audio engine did not
/// confirm the end of the pass (`confirmed` false). `None` for a complete take.
fn midi_take_problem(gaps: usize, uncollected: u64, confirmed: bool) -> Option<String> {
    let mut problems = Vec::new();
    if gaps > 0 || uncollected > 0 {
        log::warn!("MIDI recording: input was dropped at {gaps} place(s); {uncollected} recorded event(s) were not collected");
        problems.push(crate::localization::text("MIDI input was dropped during the take: it is incomplete, and notes held at that point end there"));
    }
    if !confirmed {
        log::warn!("MIDI recording: the audio engine did not confirm the end of the pass; the last notes may be missing");
        problems.push(crate::localization::text(
            "The audio engine did not answer when the pass ended: the last MIDI notes played may be missing from the take",
        ));
    }
    (!problems.is_empty()).then(|| problems.join("; "))
}

#[cfg(test)]
mod tests {
    use super::{MidiPass, Range, heard_at, midi_pass_waits, midi_take_problem, midi_take_span, pass_stop, pass_with_known_stop};

    #[test]
    fn a_change_during_a_pass_is_placed_where_the_player_hears_it() {
        // The playhead at 96 000 with 4 800 samples of output latency: what is played now is
        // stamped at 91 200, and so is a track put in or out of record now.
        assert_eq!(heard_at(96_000, 4_800, None, 0), (91_200, 0));
        // In a loop the player still hears the round before, just after the playhead went round.
        let l = Range::new(0, 96_000);
        assert_eq!(heard_at(1_000, 4_800, Some(l), 1), (92_200, 0));
        assert_eq!(heard_at(50_000, 0, Some(l), 2), (50_000, 2));
        // A loop pass from stop: nothing of it was heard yet.
        assert_eq!(heard_at(1_000, 4_800, Some(Range::new(500, 96_000)), 0), (500, 0));
    }

    #[test]
    fn the_stop_of_a_loop_pass_is_not_used_when_entries_of_the_take_went_missing() {
        let pass = MidiPass::Loop { stopped: Some(24_000), marked: true };
        assert_eq!(pass_with_known_stop(pass, 0), pass, "a whole take keeps its stop");
        // One entry never arrived: it may be the mark of a round, so the round of the stop is
        // not known.
        assert_eq!(pass_with_known_stop(pass, 1), MidiPass::Loop { stopped: None, marked: true });
        assert_eq!(pass_with_known_stop(MidiPass::Linear, 3), MidiPass::Linear);
    }

    #[test]
    fn a_pass_punched_in_while_a_loop_plays_is_a_loop_take_over_that_loop() {
        // The loop 0..96 000 plays; Record at 72 000, Stop at 24 000 in the next round. In a
        // line from 72 000 to 24 000 nothing played would be inside the range.
        let l = Range::new(0, 96_000);
        assert_eq!(midi_take_span(Some(l), None, 72_000, 24_000, Some(24_000)), (l, MidiPass::Loop { stopped: Some(24_000), marked: true }));
        // The audio engine did not say where it stopped: still that loop.
        assert_eq!(midi_take_span(Some(l), None, 72_000, 24_000, None), (l, MidiPass::Loop { stopped: None, marked: true }));
        // No loop: the punch range, or from the start of the pass to its stop.
        let punch = Range::new(10, 20);
        assert_eq!(midi_take_span(None, Some(punch), 0, 50, None), (punch, MidiPass::Linear));
        assert_eq!(midi_take_span(None, None, 5, 50, Some(7)), (Range::new(5, 50), MidiPass::Linear));
    }

    #[test]
    fn a_pass_in_a_line_ends_at_the_later_of_the_engines_position_and_the_uis() {
        assert_eq!(pass_stop(Some(1_000), 95_000), 95_000);
        assert_eq!(pass_stop(Some(96_000), 95_000), 96_000);
        assert_eq!(pass_stop(None, 7), 7, "without an engine the UI's is all there is");
    }

    #[test]
    fn a_pass_waits_for_the_engine_whatever_is_connected_when_it_stops() {
        // The last device was unplugged before Stop: the pass still recorded MIDI tracks.
        assert!(midi_pass_waits(true, 1));
        assert!(!midi_pass_waits(true, 0), "no MIDI track was recorded");
        assert!(!midi_pass_waits(false, 2), "no engine takes MIDI in");
    }

    #[test]
    fn a_take_whose_end_was_not_confirmed_is_reported_as_incomplete() {
        assert_eq!(midi_take_problem(0, 0, true), None, "a complete take has nothing to report");
        // The audio engine never answered: no loss was counted, but the last notes may be missing.
        let unconfirmed = midi_take_problem(0, 0, false).unwrap();
        assert!(unconfirmed.contains("did not answer") && unconfirmed.contains("may be missing"), "{unconfirmed}");
        let dropped = midi_take_problem(1, 0, true).unwrap();
        assert!(dropped.contains("was dropped") && !dropped.contains("did not answer"), "{dropped}");
        assert!(midi_take_problem(0, 3, true).is_some());
        let both = midi_take_problem(2, 0, false).unwrap();
        assert!(both.contains("was dropped") && both.contains("did not answer"), "{both}");
    }

    /// An app with instrument tracks named `names` on one MIDI device, recording from 0.
    fn recording(names: &[&str]) -> super::SoundApp {
        let mut app = super::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        for n in names {
            app.run("track.new", serde_json::json!({"name": n, "kind": "instrument", "format": "mono"})).unwrap();
        }
        app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
        app
    }

    fn arm(app: &mut super::SoundApp, track: usize, on: bool) {
        let id = app.engine.session().tracks[track].id.0;
        app.run("mix.record_arm", serde_json::json!({"tracks": [id], "value": on})).unwrap();
    }

    /// A short note on MIDI channel `channel` (0-based) at `at`.
    fn note(app: &mut super::SoundApp, at: i64, channel: u8) {
        use soundcraft_playback::midi::RecordedMidi;
        app.midi_take.push(RecordedMidi { at, port: 0, status: 0x90 | channel, data1: 60, data2: 100 });
        app.midi_take.push(RecordedMidi { at: at + 2_400, port: 0, status: 0x80 | channel, data1: 60, data2: 0 });
    }

    /// Plays on to `to`, a frame at a time.
    fn play_to(app: &mut super::SoundApp, to: i64) {
        while app.engine.transport.position < to {
            let left = (to - app.engine.transport.position) as f32 / 48_000.0;
            app.handle_transport(left.min(1.0 / 60.0));
        }
    }

    /// Each clip of a track as (start, end, note starts in samples at 120 bpm and 48 kHz).
    fn clips(app: &super::SoundApp, track: usize) -> Vec<(i64, i64, Vec<i64>)> {
        let s = app.engine.session();
        s.tracks[track]
            .clips()
            .iter()
            .map(|c| {
                let notes = match &c.content {
                    soundcraft_model::ClipContent::Midi { sequence } => sequence.notes.iter().map(|n| c.range().start + n.start * 25).collect(),
                    _ => Vec::new(),
                };
                (c.range().start, c.range().end, notes)
            })
            .collect()
    }

    fn stop(app: &mut super::SoundApp) {
        app.run("transport.stop", serde_json::json!({})).unwrap();
        app.handle_transport(0.0);
    }

    /// A MIDI track put in record during a pass records from that moment, and one taken out ends
    /// its take there: each gets what was played while it was in record, and nothing else. The
    /// pass is one undo step.
    #[test]
    fn midi_tracks_put_in_or_out_of_record_during_a_pass_record_while_they_are_in() {
        let mut app = recording(&["A", "B"]);
        arm(&mut app, 0, true);
        app.run("transport.record", serde_json::json!({})).unwrap();
        app.handle_transport(0.0);
        note(&mut app, 24_000, 0);
        play_to(&mut app, 48_000);
        let switched = app.engine.transport.position;
        arm(&mut app, 1, true);
        arm(&mut app, 0, false);
        note(&mut app, 72_000, 0);
        play_to(&mut app, 120_000);
        stop(&mut app);
        let (a, b) = (clips(&app, 0), clips(&app, 1));
        assert_eq!(a.len(), 1, "{a:?}");
        assert!(a[0].1 <= switched + 1_000 && a[0].2 == [24_000], "A ends when it was taken out: {a:?}");
        assert_eq!(b.len(), 1, "{b:?}");
        assert!(b[0].0 >= switched && b[0].0 <= switched + 1_000 && b[0].2 == [72_000], "B records from when it was put in: {b:?}");
        assert!(app.ui.status.contains('2'), "{}", app.ui.status);
        app.run("edit.undo", serde_json::json!({})).unwrap();
        assert!(clips(&app, 0).is_empty() && clips(&app, 1).is_empty(), "one undo removes the pass");
    }

    /// Changing a recording MIDI track's input during a pass ends its take there: what was played
    /// on either input after that is not recorded (until it is put in record again).
    #[test]
    fn a_midi_input_changed_during_a_pass_ends_the_take_there() {
        let mut app = recording(&["A"]);
        let id = app.engine.session().tracks[0].id.0;
        app.run("track.input", serde_json::json!({"tracks": [id], "input": "MIDI:1:Keys"})).unwrap();
        arm(&mut app, 0, true);
        app.run("transport.record", serde_json::json!({})).unwrap();
        app.handle_transport(0.0);
        note(&mut app, 24_000, 0);
        play_to(&mut app, 48_000);
        let changed = app.engine.transport.position;
        app.run("track.input", serde_json::json!({"tracks": [id], "input": "MIDI:2:Keys"})).unwrap();
        note(&mut app, 72_000, 1);
        note(&mut app, 96_000, 0);
        play_to(&mut app, 120_000);
        assert!(app.engine.transport.recording, "the pass goes on");
        // Taken out and put back in record: it records again, from the new input.
        arm(&mut app, 0, false);
        app.handle_transport(0.0);
        arm(&mut app, 0, true);
        let again = app.engine.transport.position;
        note(&mut app, 144_000, 1);
        play_to(&mut app, 168_000);
        stop(&mut app);
        let a = clips(&app, 0);
        assert_eq!(a.len(), 2, "{a:?}");
        assert!(a[0].1 <= changed + 1_000 && a[0].2 == [24_000], "the take ends at the change: {a:?}");
        assert!(a[1].0 >= again && a[1].2 == [144_000], "back in record, the new input: {a:?}");
    }

    /// In a loop pass a MIDI track put in record keeps what was played from then on, round the
    /// loop, and not what was played before.
    #[test]
    fn a_midi_track_put_in_record_during_a_loop_pass_keeps_what_followed() {
        let mut app = recording(&["A", "B"]);
        arm(&mut app, 0, true);
        app.run("options.loop_record", serde_json::json!({"value": true})).unwrap();
        app.run("edit.select", serde_json::json!({"start": 0, "end": 96_000})).unwrap();
        app.run("transport.record", serde_json::json!({})).unwrap();
        app.handle_transport(0.0);
        note(&mut app, 24_000, 0);
        play_to(&mut app, 48_000);
        arm(&mut app, 1, true);
        app.handle_transport(0.0);
        note(&mut app, 72_000, 0);
        play_to(&mut app, 90_000);
        stop(&mut app);
        let (a, b) = (clips(&app, 0), clips(&app, 1));
        assert!(a.iter().any(|c| c.2.contains(&24_000) && c.2.contains(&72_000)), "A has both: {a:?}");
        assert!(b.iter().any(|c| c.2 == [72_000]), "B has only the note after it was put in record: {b:?}");
    }

    /// The notes of each clip of a track as (start, end) in samples at 120 bpm and 48 kHz.
    fn note_spans(app: &super::SoundApp, track: usize) -> Vec<Vec<(i64, i64)>> {
        let s = app.engine.session();
        s.tracks[track]
            .clips()
            .iter()
            .map(|c| match &c.content {
                soundcraft_model::ClipContent::Midi { sequence } => {
                    sequence.notes.iter().map(|n| (c.range().start + n.start * 25, c.range().start + (n.start + n.length) * 25)).collect()
                }
                _ => Vec::new(),
            })
            .collect()
    }

    /// One entry the audio engine wrote into the take.
    fn entry(app: &mut super::SoundApp, at: i64, status: u8, data1: u8) {
        use soundcraft_playback::midi::RecordedMidi;
        app.midi_take.push(RecordedMidi { at, port: 0, status, data1, data2: if status == 0x90 { 100 } else { 0 } });
    }

    /// Plays round the loop 0..96 000 into its next round, up to `to`.
    fn play_round_to(app: &mut super::SoundApp, to: i64) {
        play_to(app, 95_000);
        while app.engine.transport.position >= to {
            app.handle_transport(1.0 / 60.0);
        }
        play_to(app, to);
    }

    /// Loop recording over 0..96 000 with track A in record.
    fn loop_pass(app: &mut super::SoundApp) {
        arm(app, 0, true);
        app.run("options.loop_record", serde_json::json!({"value": true})).unwrap();
        app.run("edit.select", serde_json::json!({"start": 0, "end": 96_000})).unwrap();
        app.run("transport.record", serde_json::json!({})).unwrap();
        app.handle_transport(0.0);
    }

    /// A key still down when its track is taken out of record during a loop pass ends there, in
    /// that round: its release in a later round is not part of the take, and neither are the
    /// later rounds.
    #[test]
    fn a_key_held_when_its_track_leaves_record_in_a_loop_pass_ends_there() {
        let mut app = recording(&["A"]);
        loop_pass(&mut app);
        entry(&mut app, 24_000, 0x90, 60);
        play_to(&mut app, 48_000);
        let out = app.engine.transport.position;
        arm(&mut app, 0, false);
        app.handle_transport(0.0);
        entry(&mut app, 96_000, soundcraft_playback::midi::RecordedMidi::WRAP, 0);
        entry(&mut app, 60_000, 0x80, 60);
        play_round_to(&mut app, 72_000);
        stop(&mut app);
        assert_eq!(note_spans(&app, 0), [vec![(24_000, out)]]);

        // Held across the loop end with nothing else played, and taken out in the next round:
        // from the start of the loop to there, and to the end of the loop.
        let mut app = recording(&["A"]);
        loop_pass(&mut app);
        entry(&mut app, 60_000, 0x90, 60);
        play_round_to(&mut app, 24_000);
        let out = app.engine.transport.position;
        arm(&mut app, 0, false);
        app.handle_transport(0.0);
        play_to(&mut app, 48_000);
        stop(&mut app);
        assert_eq!(note_spans(&app, 0), [vec![(0, out), (60_000, 96_000)]]);
    }

    /// A track taken out of record and put back during one loop pass keeps what it played in
    /// both stretches: one clip over the loop, not the second stretch alone.
    #[test]
    fn a_track_out_and_back_in_record_during_a_loop_pass_keeps_both_stretches() {
        let mut app = recording(&["A"]);
        loop_pass(&mut app);
        note(&mut app, 12_000, 0);
        play_to(&mut app, 24_000);
        arm(&mut app, 0, false);
        app.handle_transport(0.0);
        play_to(&mut app, 48_000);
        arm(&mut app, 0, true);
        app.handle_transport(0.0);
        note(&mut app, 60_000, 0);
        play_to(&mut app, 90_000);
        stop(&mut app);
        assert_eq!(clips(&app, 0), [(0, 96_000, vec![12_000, 60_000])]);
        assert!(app.ui.status.contains('1'), "one clip: {}", app.ui.status);
    }

    /// An audio track keeps its record enable through the pass: the command refuses the change.
    #[test]
    fn an_audio_tracks_record_enable_does_not_change_during_a_pass() {
        let mut app = recording(&["A"]);
        app.run("track.new", serde_json::json!({"name": "Mic", "format": "mono"})).unwrap();
        arm(&mut app, 0, true);
        app.run("transport.record", serde_json::json!({})).unwrap();
        app.handle_transport(0.0);
        let mic = app.engine.session().tracks[1].id.0;
        assert!(app.run("mix.record_arm", serde_json::json!({"tracks": [mic], "value": true})).is_err());
        assert!(!app.engine.session().tracks[1].mixer.record_arm);
        assert!(app.ui.status.contains("while recording"), "{}", app.ui.status);
    }
}
