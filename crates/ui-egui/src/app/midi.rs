//! MIDI input devices: opening them, following hotplug, and turning what is played during a
//! record pass into MIDI clips.

use super::{Range, Samples, SoundApp, json};
use soundcraft_engine::io::{MidiPass, MidiRecording, MidiTakeEvent};
use soundcraft_playback::midi::{MidiInputs, RecordedMidi};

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
        midi_pass_waits(self.player.is_some(), self.midi_take_inputs.len()).then(|| feed.end_pass())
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

    /// Turn the MIDI played during the pass into clips on the MIDI and instrument tracks that
    /// were record-enabled when it started, and on those only: the same tracks the end of the
    /// pass waited for ([`Self::end_midi_pass`]). `with_audio`: audio takes of this pass already
    /// made its undo step. `confirmed`: the audio engine said it had written down everything
    /// played up to the stop ([`Self::await_midi_capture`]). `pass`: whether it was a loop pass,
    /// and where that stopped inside the loop; keys still down end there. Returns how many
    /// clips, and what to tell the user when the take is not complete.
    pub(crate) fn finish_midi_take(&mut self, range: Range, with_audio: bool, confirmed: bool, pass: MidiPass) -> (usize, Option<String>) {
        let Some(m) = &self.midi_inputs else { return (0, None) };
        let feed = m.feed();
        let known = self.midi_take.len();
        feed.take_recorded(&mut self.midi_take);
        // Events the audio thread could not hand over (this thread fell behind).
        let uncollected = self.midi_take_lost.saturating_add(u64::from(feed.take_recorded_lost()));
        self.midi_take_lost = 0;
        let events: Vec<MidiTakeEvent> = self.midi_take.drain(..).map(|e| take_event(&e)).collect();
        let devices = device_names(m);
        let pass = pass_with_known_stop(pass, uncollected);
        let inputs = std::mem::take(&mut self.midi_take_inputs);
        let take = soundcraft_engine::io::add_midi_recording_from(&mut self.engine, range, pass, &events, &devices, &inputs, with_audio);
        if let Some(w) = &self.autosaver {
            // What was played since the last frame, too: until the clips are autosaved its file is all there is.
            let stopped = match pass {
                // Not known where: the keys still down were held to the end of the loop.
                MidiPass::Loop { stopped, .. } => stopped.unwrap_or(range.end),
                MidiPass::Linear => range.end,
            };
            w.midi_played(events.get(known..).unwrap_or_default().to_vec(), stopped);
            w.midi_placed();
        }
        (take.clips.len(), midi_take_problem(take.gaps, uncollected, confirmed))
    }

    /// Keep what is played in the pass that just started beside the autosave, where a recovery
    /// finds it after a crash: until Stop it is in no clip.
    pub(crate) fn autosave_midi_take(&mut self, pass: Option<Samples>) {
        let looped = loop_of_pass(pass, self.punch, self.record_start, self.play_loop);
        self.midi_playhead = PassPlayhead { looped, ..PassPlayhead::default() };
        let (Some(w), Some(m)) = (&self.autosaver, &self.midi_inputs) else { return };
        if self.autosave_dir.is_none() || self.midi_take_inputs.is_empty() {
            return;
        }
        w.begin_midi(MidiRecording {
            start: self.record_start.saturating_sub(self.record_heard_lag).max(0),
            punch: self.punch,
            looped,
            devices: device_names(m),
            inputs: self.midi_take_inputs.clone(),
        });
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
                if self.engine.transport.recording {
                    let known = self.midi_take.len();
                    let playhead = self.midi_playhead.collect(&mut self.midi_take, |take| m.feed().take_recorded(take), || p.position());
                    if let Some(w) = self.autosaver.as_ref().filter(|_| !self.midi_take_inputs.is_empty()) {
                        w.midi_played(self.midi_take.iter().skip(known).map(take_event).collect(), playhead);
                    }
                    self.midi_take_lost = self.midi_take_lost.saturating_add(u64::from(m.feed().take_recorded_lost()));
                    // A take longer than the engine keeps: say so instead of growing without end.
                    let most = soundcraft_engine::io::MAX_MIDI_TAKE_EVENTS;
                    if self.midi_take.len() > most {
                        self.midi_take_lost = self.midi_take_lost.saturating_add((self.midi_take.len() - most) as u64);
                        self.midi_take.truncate(most);
                    }
                }
            }
        }
    }

    /// Use or ignore a MIDI input port. Remembered in the UI prefs.
    pub fn set_midi_input_enabled(&mut self, name: &str, on: bool) {
        if let Some(m) = &mut self.midi_inputs {
            m.set_enabled(name, on);
            self.ui.midi_inputs_off = m.disabled().to_vec();
        }
        // The session's own record of the devices in use follows the switch. The engine's command
        // directly: `setup.midi_input_devices` in the app comes back here.
        let _ = self.engine.execute("setup.midi_input_devices", &json!({ if on { "enable" } else { "disable" }: [name] }));
    }

    /// `setup.midi_input_devices` in the app: switches the named devices as the Playback Engine's
    /// switches do (kept in the prefs, so a device switched off stays off when it is plugged in
    /// again), and replies with the session's list and the devices' state. Without MIDI input
    /// (`applied: false`) only the session's list changes, as headless.
    pub(crate) fn midi_input_devices_command(&mut self, p: &serde_json::Value) -> Result<serde_json::Value, String> {
        for (key, on) in [("enable", true), ("disable", false)] {
            let names: Vec<String> = p
                .get(key)
                .and_then(serde_json::Value::as_array)
                .map(|a| a.iter().filter_map(|n| n.as_str()).take(64).map(str::to_string).collect())
                .unwrap_or_default();
            for name in names.iter().filter(|n| !n.trim().is_empty()) {
                self.set_midi_input_enabled(name, on);
            }
        }
        let mut out = self.engine.execute("setup.midi_input_devices", &json!({})).map_err(|e| e.to_string())?;
        out["applied"] = json!(self.midi_inputs.is_some());
        out["ports"] = json!(
            self.midi_inputs.as_ref().map(|m| m
                .ports()
                .iter()
                .map(|p| json!({"name": p.name, "enabled": p.enabled, "open": p.open}))
                .collect::<Vec<_>>())
        );
        Ok(out)
    }
}

/// Where the playhead of a record pass is, said in the same round of its loop as the newest entry of
/// the take: a recovery ends the keys still down there.
#[derive(Default)]
pub(crate) struct PassPlayhead {
    /// The loop the pass goes round.
    looped: Option<Range>,
    last: Option<Samples>,
    /// The playhead went round and the take has no mark of it yet: that comes with the next entry.
    ahead: bool,
}

impl PassPlayhead {
    /// Take what the audio engine wrote down (`drain`), then read where the playhead is (`position`).
    /// The engine puts the mark of a new round in the take after the playhead went round, so a position
    /// read before the entries could be one of the round before. One in a round the take has no mark of
    /// says nothing about the newest entry's round, except that this was played to its end.
    fn collect(&mut self, take: &mut Vec<RecordedMidi>, drain: impl FnOnce(&mut Vec<RecordedMidi>), position: impl FnOnce() -> Samples) -> Samples {
        let known = take.len();
        drain(take);
        let now = position();
        if take.iter().skip(known).any(RecordedMidi::is_wrap) {
            self.ahead = false;
        } else if self.last.is_some_and(|last| now < last) {
            self.ahead = true;
        }
        self.last = Some(now);
        self.looped.filter(|_| self.ahead).map_or(now, |l| l.end)
    }

    /// The playhead was moved: where it goes on, even further back, is no new round, and the engine puts
    /// no mark in the take any more for one it went round before.
    pub(crate) fn located(&mut self) {
        self.last = None;
        self.ahead = false;
    }
}

/// Whether the end of a record pass waits for the audio engine's answer: there is an engine
/// (without one nothing takes MIDI in), and `tracks` MIDI or instrument tracks were
/// record-enabled when the pass started. How many devices are connected at Stop does not count.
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

/// What the audio engine wrote down, as the engine crate takes it.
fn take_event(e: &RecordedMidi) -> MidiTakeEvent {
    let status = if e.is_lost() {
        MidiTakeEvent::LOST
    } else if e.is_wrap() {
        MidiTakeEvent::WRAP
    } else {
        e.status
    };
    MidiTakeEvent { at: e.at, device: e.port, status, data1: e.data1, data2: e.data2 }
}

/// The names of the MIDI devices by port.
fn device_names(m: &MidiInputs) -> Vec<String> {
    (0..soundcraft_mix::MAX_MIDI_PORTS).map(|i| u8::try_from(i).ok().and_then(|i| m.feed().ports().name(i)).unwrap_or_default().to_string()).collect()
}

/// The loop a record pass goes round: with loop recording it is `pass` samples long and starts at the
/// punch-in, after the pre-roll, or without one where the pass `started`. A pass punched in while a
/// loop was playing goes on round that one (`playing`).
pub(crate) fn loop_of_pass(pass: Option<Samples>, punch: Option<Range>, started: Samples, playing: Option<Range>) -> Option<Range> {
    let looped = pass.map(|len| {
        let start = punch.map_or(started, |range| range.start);
        Range::new(start, start.saturating_add(len))
    });
    looped.or(playing)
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
    use super::{MidiPass, PassPlayhead, Range, RecordedMidi, midi_pass_waits, midi_take_problem, midi_take_span, pass_stop, pass_with_known_stop};

    /// The loop goes round while the take is collected, or with a key held and nothing played: the
    /// playhead noted with the take is never one of another round than its newest entry.
    #[test]
    fn the_playhead_noted_with_a_loop_take_is_of_the_round_of_its_newest_entry() {
        let on_loop = Range { start: 48_000, end: 96_000 };
        let entry = |at, status| RecordedMidi { at, port: 0, status, data1: 60, data2: 100 };
        let playhead = std::cell::Cell::new(95_000);
        let mut noted = PassPlayhead { looped: Some(on_loop), ..PassPlayhead::default() };
        let mut take = Vec::new();
        assert_eq!(noted.collect(&mut take, |t| t.push(entry(90_000, 0x90)), || playhead.get()), 95_000);
        // Round it goes, and a key is pressed there, just as the entries are read.
        let round = |t: &mut Vec<RecordedMidi>| {
            playhead.set(50_000);
            t.extend([entry(on_loop.end, RecordedMidi::WRAP), entry(49_000, 0x90)]);
        };
        assert_eq!(noted.collect(&mut take, round, || playhead.get()), 50_000);
        // Round again with the key held and nothing new, for as long as that lasts.
        for at in [48_500, 70_000] {
            assert_eq!(noted.collect(&mut take, |_| (), || at), on_loop.end, "the round of that key was played to its end");
        }
        let release = |t: &mut Vec<RecordedMidi>| t.extend([entry(on_loop.end, RecordedMidi::WRAP), entry(71_000, 0x80)]);
        assert_eq!(noted.collect(&mut take, release, || 72_000), 72_000);
        // The user goes back inside the loop, and once more just after it went round.
        for back in [55_000, 60_000] {
            noted.located();
            for at in [back, back + 1_000] {
                assert_eq!(noted.collect(&mut take, |_| (), || at), at, "a jump is no round");
            }
            assert_eq!(noted.collect(&mut take, |_| (), || 48_500), on_loop.end);
        }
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
}
