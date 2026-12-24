//! MIDI input devices: opening them, following hotplug, and turning what is played during a
//! record pass into MIDI clips.

use super::{Range, Samples, SoundApp, json};
use soundcraft_engine::io::{MidiPass, MidiTakeBuilder, MidiTakeEvent};
use soundcraft_midi::Note;
use soundcraft_model::TrackId;
use soundcraft_playback::midi::{MidiFeed, MidiInputs, RecordedMidi};

/// The MIDI of the record pass under way as its take will hold it, for the Edit window to draw
/// while the pass records ([`SoundApp::update_midi_preview`]). Empty when no pass records MIDI.
#[derive(Debug, Default)]
pub(crate) struct MidiPreview {
    /// The part of the take's range the pass has gone over so far: the record clip being drawn.
    pub(crate) shown: Range,
    /// Where the take's clips start: their notes are placed from here.
    pub(crate) start: Samples,
    /// Each track that records MIDI in this pass, with what it recorded so far.
    pub(crate) tracks: Vec<MidiPreviewTrack>,
    /// Entries of the take read so far: each frame reads only those that arrived since.
    taken: usize,
    /// The device names they were read with, by [`MidiTakeEvent::device`].
    devices: Vec<String>,
    /// The loop went round at least once (a loop pass then covers the whole loop).
    wrapped: bool,
    /// Times the take was read from its start, and entries of the take read in all: for tests.
    #[cfg(test)]
    built: u32,
    #[cfg(test)]
    read: usize,
}

/// What one track recorded so far in the pass under way.
#[derive(Debug)]
pub(crate) struct MidiPreviewTrack {
    pub(crate) track: TrackId,
    /// The notes that ended and the controllers, read entry by entry as they arrived.
    pub(crate) take: MidiTakeBuilder,
    /// The keys still down, as notes that end where the pass would stop now: worked out every
    /// frame (they follow the playhead in a loop pass), from the keys down alone.
    pub(crate) held: Vec<Note>,
}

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
        feed.take_recorded(&mut self.midi_take);
        // Events the audio thread could not hand over (this thread fell behind).
        let uncollected = self.midi_take_lost.saturating_add(u64::from(feed.take_recorded_lost()));
        self.midi_take_lost = 0;
        let events = take_events(&self.midi_take);
        self.midi_take.clear();
        self.midi_preview = MidiPreview::default();
        let devices = feed_devices(feed);
        let pass = pass_with_known_stop(pass, uncollected);
        let inputs = std::mem::take(&mut self.midi_take_inputs);
        let take = soundcraft_engine::io::add_midi_recording_from(&mut self.engine, range, pass, &events, &devices, &inputs, with_audio);
        (take.clips.len(), midi_take_problem(take.gaps, uncollected, confirmed))
    }

    /// Work out what the record pass under way has recorded so far on each track that records
    /// MIDI, as the take will hold it if the pass stops now (Reference Guide p.825: "Newly
    /// recorded MIDI data appears as a clip in the record track"). Called every frame, it reads
    /// only the entries that arrived since the last frame, and works out the keys still down for
    /// where the pass would stop now (in a loop pass they end at the playhead): what a frame
    /// costs does not grow with the take, also in a loop pass where nothing arrives. The take is
    /// read again from its start only when what it reads to changes: the session's tempo or sample
    /// rate, the take's range, or a device name. Other session changes (a fader, automation
    /// written as the pass runs) do not concern it, and neither does the MIDI Input Filter: the
    /// pass keeps the one it started with, as its take does.
    pub(crate) fn update_midi_preview(&mut self) {
        if !self.engine.transport.recording || self.midi_take_inputs.is_empty() {
            if !self.midi_preview.tracks.is_empty() || self.midi_preview.taken > 0 {
                self.midi_preview = MidiPreview::default();
            }
            return;
        }
        let now = self.position();
        let (range, pass) = self.live_midi_span(now);
        // Where the record clip starts before a loop pass goes round (see below).
        let from = self.midi_record_start();
        let feed = self.midi_inputs.as_ref().map(|m| m.feed());
        let s = self.engine.session();
        let live = &mut self.midi_preview;
        let same_devices = match feed {
            Some(f) => {
                live.devices.len() == soundcraft_mix::MAX_MIDI_PORTS
                    && live.devices.iter().enumerate().all(|(i, d)| u8::try_from(i).ok().and_then(|i| f.ports().name(i)).unwrap_or_default() == d)
            }
            None => live.devices.is_empty(),
        };
        let same_takes = live.tracks.len() == self.midi_take_inputs.len()
            && live.tracks.iter().zip(&self.midi_take_inputs).all(|(t, input)| t.take.made_for(s, input, range, pass));
        if !same_takes || !same_devices || live.taken > self.midi_take.len() {
            *live = MidiPreview {
                tracks: self
                    .midi_take_inputs
                    .iter()
                    .map(|input| MidiPreviewTrack { track: input.track(), take: MidiTakeBuilder::new(s, input, range, pass), held: Vec::new() })
                    .collect(),
                devices: feed.map(|f| feed_devices(f)).unwrap_or_default(),
                #[cfg(test)]
                built: live.built + 1,
                #[cfg(test)]
                read: live.read,
                ..MidiPreview::default()
            };
        }
        live.start = range.start;
        let arrived = self.midi_take.get(live.taken..).map(take_events).unwrap_or_default();
        live.taken = self.midi_take.len();
        #[cfg(test)]
        {
            live.read += arrived.len();
        }
        // Entries this thread already lost (the take was cut at the cap, or the audio thread
        // could not hand them over) leave the round of the stop unknown, as at Stop.
        let held_pass = pass_with_known_stop(pass, self.midi_take_lost);
        for t in &mut live.tracks {
            if !arrived.is_empty() {
                t.take.read(s, &arrived, &live.devices);
            }
            t.held = t.take.held(s, held_pass);
        }
        live.wrapped = live.tracks.iter().any(|t| t.take.went_round());
        // A loop pass covers the whole loop once it went round; until then the clip runs from
        // where the pass started recording (a punch-in while a loop plays starts inside the
        // loop) to the playhead. A punch-in while playing starts an output latency before the
        // press: what was played just after it is stamped there, and the take keeps it.
        live.shown = if live.wrapped {
            range
        } else {
            let end = now.clamp(range.start, range.end);
            Range::new(from.clamp(range.start, end), end)
        };
    }

    /// The range the take of the pass under way is built over, and how the pass runs, as at Stop
    /// (`finish_recording`), for a pass that stopped at `now`. A pass that runs on in a line has
    /// no end yet: its range reaches a day past its start, so the notes worked out stay the same
    /// while nothing new arrives, and a key still down reaches past the playhead (the clip drawn
    /// ends there).
    fn live_midi_span(&self, now: Samples) -> (Range, MidiPass) {
        let plan = self.take_plan.as_ref();
        let looped = plan.and_then(recorded_loop).or(self.play_loop);
        let punch = plan.map_or(self.punch, |p| p.punch);
        let start = self.midi_record_start();
        let far = start.saturating_add(i64::from(self.engine.session().sample_rate.hz()).saturating_mul(86_400));
        midi_take_span(looped, punch, start, if looped.is_some() { now } else { far }, looped.map(|_| now))
    }

    /// Where the MIDI of a pass starts: the record start, less the output latency the player was
    /// hearing behind it when the pass was punched in while playing (what was played from the
    /// press on is heard from that much before it). A pass in a line without a punch range takes
    /// its MIDI from here; the record clip drawn while any pass records starts here too, or where
    /// its loop or punch range starts when that is later.
    pub(crate) fn midi_record_start(&self) -> Samples {
        self.record_start.saturating_sub(self.record_heard_lag).max(0)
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
                    m.feed().take_recorded(&mut self.midi_take);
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

/// The recorded entries as the take builder reads them.
fn take_events(recorded: &[RecordedMidi]) -> Vec<MidiTakeEvent> {
    recorded
        .iter()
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
        .collect()
}

/// The names of the devices the entries of a take come from, by [`MidiTakeEvent::device`].
fn feed_devices(feed: &MidiFeed) -> Vec<String> {
    (0..soundcraft_mix::MAX_MIDI_PORTS).map(|i| u8::try_from(i).ok().and_then(|i| feed.ports().name(i)).unwrap_or_default().to_string()).collect()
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

/// The loop a loop record pass goes round. With pre-roll the pass starts before it, and the loop is
/// in `punch`.
pub(crate) fn recorded_loop(plan: &soundcraft_engine::io::Recording) -> Option<Range> {
    let start = plan.punch.map_or(plan.start, |range| range.start);
    plan.pass.map(|len| Range::new(start, start.saturating_add(len)))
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
    use super::{MidiPass, Range, RecordedMidi, SoundApp, midi_pass_waits, midi_take_problem, midi_take_span, pass_stop, pass_with_known_stop};
    use crate::TransportRequest;
    use serde_json::json;
    use soundcraft_midi::Sequence;
    use soundcraft_model::{ClipContent, TrackId};

    /// An app with two MIDI devices, "Keys" and "Pad", and two record-enabled instrument tracks:
    /// one takes every device, one only "Pad".
    fn midi_recording_app() -> (SoundApp, TrackId, TrackId) {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string(), "Pad".to_string()]));
        let mut track = |name: &str, input: &str| {
            let id = app.run("track.new", json!({"name": name, "kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
            app.run("track.input", json!({"tracks": [id], "input": input})).unwrap();
            app.run("mix.record_arm", json!({"tracks": [id], "value": true})).unwrap();
            TrackId(id)
        };
        let (all, pad) = (track("All", "none"), track("Pad", "MIDI:*:Pad"));
        (app, all, pad)
    }

    fn key(at: i64, port: u8, status: u8, pitch: u8) -> RecordedMidi {
        RecordedMidi { at, port, status, data1: pitch, data2: if status == 0x90 { 100 } else { 0 } }
    }

    /// What the preview shows of `track`: the notes that ended, the keys still down and the
    /// controllers, in order.
    fn preview(app: &SoundApp, track: TrackId) -> Sequence {
        let t = app.midi_preview.tracks.iter().find(|t| t.track == track).unwrap();
        let mut seq = t.take.sequence().clone();
        seq.notes.extend(t.held.iter().cloned());
        seq.sort();
        seq
    }

    fn notes(seq: &Sequence) -> Vec<(u8, i64, i64)> {
        seq.notes.iter().map(|n| (n.pitch, n.start, n.length)).collect()
    }

    #[test]
    fn a_midi_pass_shows_what_it_records_while_it_runs_and_its_take_matches() {
        let (mut app, all, pad) = midi_recording_app();
        app.engine.transport_requests.push(TransportRequest::Record);
        app.handle_transport(0.0);
        assert!(app.engine.transport.recording, "{}", app.ui.status);
        app.update_midi_preview();
        // Both recording tracks show a record clip from the start, before anything is played.
        assert_eq!(app.midi_preview.tracks.len(), 2);
        assert!(notes(&preview(&app, all)).is_empty());
        app.handle_transport(0.5);
        app.update_midi_preview();
        let now = app.position();
        assert!(now > 0);
        assert_eq!(app.midi_preview.shown, Range::new(0, now), "the clip reaches the playhead");
        // A key goes down on "Keys" at half a beat (120 bpm, 48 kHz: 12 000 samples, 480 ticks)
        // and is still held: its note is there, and reaches past the playhead (it is cut off
        // there when drawn).
        app.midi_take.push(key(12_000, 0, 0x90, 60));
        app.update_midi_preview();
        let held = notes(&preview(&app, all));
        assert_eq!(held.len(), 1);
        assert_eq!((held[0].0, held[0].1), (60, 480));
        let playhead_tick = app.engine.session().tempo.samples_to_ticks(now, app.engine.session().sample_rate);
        assert!(held[0].1 + held[0].2 >= playhead_tick, "{held:?}");
        assert!(notes(&preview(&app, pad)).is_empty(), "only the tracks whose input takes the device");
        // Released, and a key on "Pad".
        app.handle_transport(0.5);
        app.midi_take.extend([key(18_000, 0, 0x80, 60), key(24_000, 1, 0x90, 36), key(30_000, 1, 0x80, 36)]);
        app.update_midi_preview();
        let shown = (notes(&preview(&app, all)), notes(&preview(&app, pad)));
        assert_eq!(shown, (vec![(60, 480, 240), (36, 960, 240)], vec![(36, 960, 240)]));
        // Stop: the take has what was shown, and the preview is gone.
        app.engine.transport_requests.push(TransportRequest::Record);
        app.handle_transport(0.0);
        assert!(!app.engine.transport.recording);
        app.update_midi_preview();
        assert!(app.midi_preview.tracks.is_empty() && app.midi_preview.shown.is_empty());
        let take = |t: TrackId| {
            let clip = app.engine.session().track(t).unwrap().clips().first().unwrap().clone();
            let ClipContent::Midi { sequence } = clip.content else { panic!("not a MIDI clip") };
            (clip.start, notes(&sequence))
        };
        assert_eq!((take(all), take(pad)), ((0, shown.0), (0, shown.1)));
    }

    #[test]
    fn a_loop_record_pass_shows_every_round_on_the_loop_and_ends_held_keys_at_the_playhead() {
        let (mut app, all, _) = midi_recording_app();
        app.run("options.loop_record", json!({"value": true})).unwrap();
        app.run("edit.select", json!({"start": 0, "end": 96_000})).unwrap();
        app.engine.transport_requests.push(TransportRequest::Record);
        app.handle_transport(0.0);
        assert!(app.engine.transport.recording, "{}", app.ui.status);
        app.handle_transport(0.25);
        app.update_midi_preview();
        let now = app.position();
        assert_eq!(app.midi_preview.shown, Range::new(0, now), "the first round reaches the playhead");
        // Round 1: a key from half a second in (960 ticks), held; the loop goes round at its
        // end, 2 s (3840 ticks).
        app.midi_take.extend([key(24_000, 0, 0x90, 60), RecordedMidi { at: 96_000, port: u8::MAX, status: RecordedMidi::WRAP, data1: 0, data2: 0 }]);
        app.update_midi_preview();
        assert_eq!(app.midi_preview.shown, Range::new(0, 96_000), "after a round the clip covers the loop");
        // Held across the end of the loop: to its end, and from its start up to the playhead.
        let seq = preview(&app, all);
        let playhead_tick = app.engine.session().tempo.samples_to_ticks(now, app.engine.session().sample_rate);
        assert_eq!(notes(&seq), [(60, 0, playhead_tick), (60, 960, 3840 - 960)]);
    }

    /// With pre-roll a loop pass starts before its loop. The clip drawn is still over the loop, and holds what the take
    /// holds.
    #[test]
    fn a_loop_pass_with_pre_roll_shows_its_clip_on_the_loop() {
        let (mut app, all, _) = midi_recording_app();
        app.run("options.loop_record", json!({"value": true})).unwrap();
        app.run("edit.select", json!({"start": 96_000, "end": 192_000})).unwrap();
        let edit = &mut app.engine.session_mut().edit;
        (edit.pre_post_roll, edit.pre_roll) = (true, 48_000);
        app.engine.transport_requests.push(TransportRequest::Record);
        app.handle_transport(0.0);
        assert!(app.engine.transport.recording, "{}", app.ui.status);
        app.update_midi_preview();
        assert_eq!(app.midi_preview.shown, Range::new(96_000, 96_000), "nothing is drawn over the pre-roll");
        // A key late in the first round, then the loop goes round.
        let wrap = RecordedMidi { at: 192_000, port: u8::MAX, status: RecordedMidi::WRAP, data1: 0, data2: 0 };
        app.midi_take.extend([key(168_000, 0, 0x90, 60), key(180_000, 0, 0x80, 60), wrap]);
        app.update_midi_preview();
        let drawn = (app.midi_preview.shown, notes(&preview(&app, all)));
        assert_eq!(drawn.1.len(), 1, "the late key is drawn");
        app.engine.transport_requests.push(TransportRequest::Record);
        app.handle_transport(0.0);
        let clip = &app.engine.session().track(all).unwrap().clips()[0];
        let ClipContent::Midi { sequence } = &clip.content else { panic!("not a MIDI clip") };
        assert_eq!(drawn, (clip.range(), notes(sequence)), "drawn as its take is laid out");
    }

    #[test]
    fn a_pass_punched_in_while_a_loop_plays_shows_its_first_round_from_the_punch_in() {
        let (mut app, _, _) = midi_recording_app();
        // The loop 0..96 000 plays; Record at 72 000 (1.5 s in).
        app.run("options.loop_playback", json!({"value": true})).unwrap();
        app.run("edit.select", json!({"start": 0, "end": 96_000})).unwrap();
        app.play_from_selection();
        app.handle_transport(1.5);
        assert_eq!(app.position(), 72_000);
        app.engine.transport_requests.push(TransportRequest::Record);
        app.handle_transport(0.0);
        assert!(app.engine.transport.recording, "{}", app.ui.status);
        app.handle_transport(0.25);
        app.update_midi_preview();
        let now = app.position();
        assert!(now > 72_000);
        assert_eq!(app.midi_preview.shown, Range::new(72_000, now), "nothing before the punch-in was recorded");
        assert_eq!(app.midi_preview.start, 0, "the notes are placed from the start of the loop");
        // Once the loop went round the clip covers the loop.
        app.midi_take.push(RecordedMidi { at: 96_000, port: u8::MAX, status: RecordedMidi::WRAP, data1: 0, data2: 0 });
        app.update_midi_preview();
        assert_eq!(app.midi_preview.shown, Range::new(0, 96_000));
    }

    #[test]
    fn a_punch_in_while_a_loop_plays_shows_what_its_take_recovers_from_before_the_press() {
        let (mut app, all, _) = midi_recording_app();
        // The loop 0..96 000 plays; Record at 72 000, with the player 2 400 samples behind: a
        // key played and released just after the press is stamped before it, and the take keeps it.
        app.run("options.loop_playback", json!({"value": true})).unwrap();
        app.run("edit.select", json!({"start": 0, "end": 96_000})).unwrap();
        app.play_from_selection();
        app.handle_transport(1.5);
        app.engine.transport_requests.push(TransportRequest::Record);
        app.handle_transport(0.0);
        assert!(app.engine.transport.recording, "{}", app.ui.status);
        app.record_heard_lag = 2_400;
        app.handle_transport(0.25);
        app.midi_take.extend([key(70_000, 0, 0x90, 60), key(71_000, 0, 0x80, 60)]);
        app.update_midi_preview();
        let now = app.position();
        assert_eq!(app.midi_preview.shown, Range::new(69_600, now), "the clip shows the recovered note");
        assert_eq!(app.midi_preview.start, 0, "the notes are placed from the start of the loop");
        assert_eq!(notes(&preview(&app, all)).len(), 1);
    }

    #[test]
    fn a_silent_loop_pass_does_not_work_the_take_out_again_and_what_arrives_is_read_once() {
        let (mut app, all, _) = midi_recording_app();
        app.run("options.loop_record", json!({"value": true})).unwrap();
        app.run("edit.select", json!({"start": 0, "end": 96_000})).unwrap();
        app.engine.transport_requests.push(TransportRequest::Record);
        app.handle_transport(0.0);
        assert!(app.engine.transport.recording, "{}", app.ui.status);
        app.handle_transport(0.3);
        // A long take: a mod wheel stream of 10 000 entries, and a key held from 12 000 (480
        // ticks).
        app.midi_take.extend((0..10_000u16).map(|i| RecordedMidi { at: i64::from(i), port: 0, status: 0xB0, data1: 1, data2: (i % 128) as u8 }));
        app.midi_take.push(key(12_000, 0, 0x90, 60));
        app.update_midi_preview();
        let (built, read) = (app.midi_preview.built, app.midi_preview.read);
        assert_eq!(read, 10_001);
        // Frames go by and nothing arrives: the held key follows the playhead, and the take is
        // neither worked out again nor read again.
        for _ in 0..10 {
            app.handle_transport(0.02);
            app.update_midi_preview();
            let s = app.engine.session();
            let playhead = s.tempo.samples_to_ticks(app.position(), s.sample_rate);
            assert_eq!(notes(&preview(&app, all)), [(60, 480, playhead - 480)]);
        }
        assert_eq!((app.midi_preview.built, app.midi_preview.read), (built, read), "silence costs nothing");
        // A session change that does not concern the take (a fader move, as automation writes
        // on every frame while the transport runs): the same.
        let t = all.0;
        app.run("mix.volume", json!({"tracks": [t], "db": -6.0})).unwrap();
        app.update_midi_preview();
        assert_eq!((app.midi_preview.built, app.midi_preview.read), (built, read));
        // What arrives is read once, not the whole take again.
        app.midi_take.push(key(14_000, 0, 0x80, 60));
        app.update_midi_preview();
        assert_eq!((app.midi_preview.built, app.midi_preview.read), (built, read + 1));
        assert_eq!(notes(&preview(&app, all)), [(60, 480, 80)]);
        // Nor does a change of the MIDI Input Filter, which is for the next pass.
        app.run("setup.midi_input_filter", json!({"filter": ["cc"]})).unwrap();
        app.update_midi_preview();
        assert_eq!((app.midi_preview.built, app.midi_preview.read), (built, read + 1));
        assert_eq!(preview(&app, all).ctrls.len(), 10_000);
    }

    #[test]
    fn the_preview_keeps_the_midi_input_filter_the_pass_started_with() {
        let (mut app, all, _) = midi_recording_app();
        app.engine.transport_requests.push(TransportRequest::Record);
        app.handle_transport(0.0);
        app.handle_transport(0.5);
        app.midi_take.extend([key(12_000, 0, 0x90, 60), key(18_000, 0, 0x80, 60)]);
        app.update_midi_preview();
        assert_eq!(notes(&preview(&app, all)).len(), 1);
        // Notes are filtered out while the pass records: that is for the next pass, so the take keeps
        // this note and the ones after it, and so does the preview.
        app.run("setup.midi_input_filter", json!({"filter": ["notes"]})).unwrap();
        assert!(app.engine.transport.recording);
        app.midi_take.extend([key(19_000, 0, 0x90, 62), key(20_000, 0, 0x80, 62)]);
        app.update_midi_preview();
        assert_eq!(notes(&preview(&app, all)).iter().map(|n| n.0).collect::<Vec<_>>(), [60, 62]);
    }

    #[test]
    fn a_loop_preview_that_lost_entries_holds_its_keys_to_the_end_of_the_loop_as_stop_does() {
        let (mut app, all, _) = midi_recording_app();
        app.run("options.loop_record", json!({"value": true})).unwrap();
        app.run("edit.select", json!({"start": 0, "end": 96_000})).unwrap();
        app.engine.transport_requests.push(TransportRequest::Record);
        app.handle_transport(0.0);
        assert!(app.engine.transport.recording, "{}", app.ui.status);
        app.handle_transport(0.75);
        // A key held from half a second in (960 ticks).
        app.midi_take.push(key(24_000, 0, 0x90, 60));
        app.update_midi_preview();
        let s = app.engine.session();
        let playhead = s.tempo.samples_to_ticks(app.position(), s.sample_rate);
        assert_eq!(notes(&preview(&app, all)), [(60, 960, playhead - 960)], "a whole take: to the playhead");
        // Entries went missing (the take was cut at the cap, or the audio thread dropped them):
        // the round of the stop is not known, and Stop holds the key to the end of the loop.
        app.midi_take_lost = 1;
        app.update_midi_preview();
        assert_eq!(notes(&preview(&app, all)), [(60, 960, 3840 - 960)]);
    }

    #[test]
    fn a_punch_in_while_playing_shows_what_its_take_recovers_from_before_the_press() {
        let (mut app, all, _) = midi_recording_app();
        app.run("edit.select", json!({"start": 0, "end": 480_000})).unwrap();
        app.play_from_selection();
        app.handle_transport(1.5);
        assert_eq!(app.position(), 72_000);
        app.engine.transport_requests.push(TransportRequest::Record);
        app.handle_transport(0.0);
        assert!(app.engine.transport.recording, "{}", app.ui.status);
        // The player was hearing 2 400 samples behind the press: the take starts that much
        // earlier, and a key played and released in between is in it.
        app.record_heard_lag = 2_400;
        app.handle_transport(0.25);
        app.midi_take.extend([key(70_000, 0, 0x90, 60), key(71_000, 0, 0x80, 60)]);
        app.update_midi_preview();
        let now = app.position();
        assert_eq!(app.midi_preview.shown, Range::new(69_600, now));
        assert_eq!(app.midi_preview.start, 69_600);
        let shown = notes(&preview(&app, all));
        assert_eq!(shown.len(), 1, "{shown:?}");
        app.engine.transport_requests.push(TransportRequest::Record);
        app.handle_transport(0.0);
        let clip = app.engine.session().track(all).unwrap().clips().first().unwrap().clone();
        let ClipContent::Midi { sequence } = clip.content else { panic!("not a MIDI clip") };
        assert_eq!((clip.start, notes(&sequence)), (69_600, shown), "the take holds what was shown");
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
