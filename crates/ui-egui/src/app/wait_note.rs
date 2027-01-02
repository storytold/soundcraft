//! Wait for Note: in Record Ready, the record pass starts with the first MIDI event played, in
//! place of Play, and that event is at the start point.
//!
//! The MIDI feed notes when that event arrives, on its device thread ([`MidiFeed::wait_for_event`]);
//! this frame loop then starts the pass through [`SoundApp::start_recording`], the one place a
//! pass starts. The pass begins from the event's arrival, and the audio engine places the
//! playhead by it ([`soundcraft_playback::Player::play_from_event`]), so the event and what was
//! played after it keep their places however long the frame took. The audio input starts
//! recording in that frame, in the block the playhead starts in: the audio takes start where
//! the audio engine started it, or a loop pass's takes open with silence up to it
//! ([`SoundApp::place_audio_after`]).

use super::{Samples, SoundApp};
use soundcraft_engine::WAIT_FOR_NOTE;
use soundcraft_model::MidiInput;
use soundcraft_playback::midi::MidiFeed;
use std::sync::Arc;

/// The status line while waiting.
const WAITING: &str = "Wait for Note: recording starts with the first MIDI event you play. Stop or Record again cancels.";
/// Record Ready with Wait for Note on, and nothing it could wait for.
pub(super) const AUDIO_ONLY: &str =
    "Record Ready: Wait for Note waits only for MIDI, and no MIDI or instrument track is record-enabled. Press Play or Space to record.";

/// Why a wait for a note could not begin, or could not go on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NoNoteInput {
    /// No connected MIDI input device is one that a record-enabled track listens to.
    NoDevice,
    /// The MIDI Input Filter keeps every kind of message that could start a pass out of the take.
    AllFiltered,
}

impl NoNoteInput {
    /// The status line: the wait was cancelled (`was` waiting), or could not begin.
    fn status(self, was: bool) -> &'static str {
        match (self, was) {
            (NoNoteInput::NoDevice, true) => {
                "Wait for Note cancelled: no connected MIDI input device is one that a record-enabled track listens to (Setup > Playback Engine lists them)."
            }
            (NoNoteInput::NoDevice, false) => {
                "Cannot wait for a note: no connected MIDI input device is one that a record-enabled track listens to (Setup > Playback Engine lists them)."
            }
            (NoNoteInput::AllFiltered, true) => {
                "Wait for Note cancelled: the MIDI Input Filter keeps every kind of message out of the take, so nothing played could start the pass (Setup > MIDI > MIDI Input Filter)."
            }
            (NoNoteInput::AllFiltered, false) => {
                "Cannot wait for a note: the MIDI Input Filter keeps every kind of message out of the take, so nothing played could start the pass (Setup > MIDI > MIDI Input Filter)."
            }
        }
    }
}

impl SoundApp {
    /// Whether Wait for Note is on (`options.wait_for_note`, saved with the session).
    pub fn wait_for_note(&self) -> bool {
        self.engine.session().edit.flag(WAIT_FOR_NOTE)
    }

    /// Whether a record pass from stop waits for a MIDI event: Wait for Note is on and a MIDI or
    /// instrument track is record-enabled. With only audio tracks there is nothing to wait for:
    /// the pass starts as without it.
    pub(crate) fn pass_waits_for_note(&self) -> bool {
        self.wait_for_note() && soundcraft_engine::io::records_midi(&self.engine)
    }

    /// Whether an audio track is record-enabled: its input starts recording in the frame that
    /// starts the pass.
    fn pass_records_audio(&self) -> bool {
        self.engine.session().tracks.iter().any(|t| t.mixer.record_arm && !t.inactive && matches!(t.kind, soundcraft_model::TrackKind::Audio))
    }

    /// Record Ready, waiting for the MIDI event that starts the pass. Record, Play and Wait for
    /// Note flash.
    pub fn waiting_for_note(&self) -> bool {
        self.record_ready() && self.pass_waits_for_note()
    }

    /// Every frame: while waiting, tell the MIDI feed which inputs count and start the pass
    /// once one of them has sent an event. A wait that no input could end is cancelled with the
    /// reason, never left to wait in silence.
    pub(crate) fn service_wait_for_note(&mut self, ctx: &egui::Context) {
        self.settle_note_lead(false);
        // A dialog needs an answer first, and New Session, Open and the like replace the session
        // the pass would record into: the transport is disarmed, so no note starts a pass behind
        // it. Checked before the wait goes on, so a note noted meanwhile starts nothing.
        self.disarm_behind_dialog();
        let waiting = self.waiting_for_note();
        let was = std::mem::replace(&mut self.note_wait, waiting);
        self.engine.transport.waiting_for_note = waiting;
        let feed = self.midi_inputs.as_ref().map(|m| Arc::clone(m.feed()));
        if !waiting {
            if was {
                if let Some(feed) = &feed {
                    feed.stop_waiting();
                }
                // The wait ended (the pass started, Stop, Record again, Wait for Note or the last
                // MIDI track switched off): its message goes, and Record Ready's comes back while
                // the transport is still armed.
                if self.ui.status == crate::localization::text(WAITING) {
                    self.ui.status =
                        if self.record_ready() { crate::localization::text(super::playback::RECORD_READY).into() } else { String::new() };
                }
            }
            // Still armed: say whether Wait for Note waits, as the pass will start.
            if self.record_ready() {
                let (ready, audio_only) = (crate::localization::text(super::playback::RECORD_READY), crate::localization::text(AUDIO_ONLY));
                if self.wait_for_note() && self.ui.status == ready {
                    self.ui.status = audio_only.into();
                } else if !self.wait_for_note() && self.ui.status == audio_only {
                    self.ui.status = ready.into();
                }
            }
            return;
        }
        let inputs = match &feed {
            Some(f) => self.note_inputs(f).map(|inputs| (inputs, f)),
            None => Err(NoNoteInput::NoDevice),
        };
        let ((ports, kinds), feed) = match inputs {
            Ok(inputs) => inputs,
            Err(why) => {
                self.note_wait = false;
                self.engine.transport.waiting_for_note = false;
                self.leave_record_ready();
                if let Some(feed) = &feed {
                    feed.stop_waiting();
                }
                self.ui.status = crate::localization::text(why.status(was)).into();
                return;
            }
        };
        feed.wait_for_event(ports, kinds);
        // The transport stands where the pass will start, and says so (`transport.status`): the
        // insertion point or the start of the selection, without a pre-roll. A selection
        // made without locating leaves the transport's own position elsewhere until then.
        self.engine.transport.position = self.record_ready_start().unwrap_or_else(|| soundcraft_engine::playback_range(self.engine.session())).start;
        // Also when Record Ready's own message took its place: a Stop and a Record in one frame
        // arm the transport again while the wait goes on.
        if !was || self.ui.status == crate::localization::text(super::playback::RECORD_READY) {
            self.ui.status = crate::localization::text(WAITING).into();
        }
        match feed.waited_event() {
            Some(at) => self.start_on_note(Arc::clone(feed), at),
            // The event is noticed on the next frame: keep them coming while waiting. The MIDI
            // take and the playhead go by the feed's stamps, not by this frame, so a normal
            // frame interval does. An audio track recorded in the same pass is different: its
            // input starts recording in the frame that sees the event, and what it hears in
            // between is not in the take, so that frame comes sooner.
            None => ctx.request_repaint_after_secs(if self.pass_records_audio() { 0.005 } else { 1.0 / 60.0 }),
        }
    }

    /// Forget an event an earlier wait noted, and stop waiting until the next frame sets the
    /// inputs again. Not on the way into a pass: the audio engine holds the events from the
    /// one that starts it until the pass has begun from it (see `start_on_note`).
    pub(super) fn forget_waited_note(&mut self) {
        if let Some(m) = &self.midi_inputs {
            m.feed().stop_waiting();
        }
    }

    /// The inputs whose events start the pass: for each channel, the open ports
    /// ([`soundcraft_mix::midi_port_bit`]) a record-enabled MIDI or instrument track takes it from,
    /// and the kinds of message the MIDI Input Filter lets into such a track's take. These are read
    /// as a pass would take them when it starts ([`soundcraft_engine::io::midi_record_inputs`]).
    /// Why nothing could start the pass otherwise: no open port is one of them, or the filter
    /// keeps out every kind of message that could.
    fn note_inputs(&self, feed: &MidiFeed) -> Result<([u64; 16], u32), NoNoteInput> {
        let open: Vec<(String, u8)> = match &self.midi_inputs {
            Some(m) => m.ports().iter().filter(|p| p.open).map(|p| (p.name.clone(), feed.ports().assign(&p.name))).collect(),
            None => return Err(NoNoteInput::NoDevice),
        };
        let (mut ports, mut kinds) = ([0u64; 16], 0u32);
        for record in soundcraft_engine::io::midi_record_inputs(&self.engine) {
            let input = MidiInput::of(record.route());
            for (name, port) in &open {
                for (channel, mask) in (0u8..).zip(ports.iter_mut()) {
                    if input.accepts(Some(name), channel) {
                        *mask |= soundcraft_mix::midi_port_bit(*port);
                    }
                }
            }
            // Note-on to pitch bend: a note-off is never the event that starts a pass.
            kinds |= (0x9u8..=0xE).filter(|k| record.records(k << 4)).fold(0u32, |m, k| m | 1 << (k & 7));
        }
        if ports.iter().all(|p| *p == 0) {
            Err(NoNoteInput::NoDevice)
        } else if kinds == 0 {
            Err(NoNoteInput::AllFiltered)
        } else {
            Ok((ports, kinds))
        }
    }

    /// The event that arrived at `at` starts the pass, as Play would. The pre-roll is skipped:
    /// the player's note is the start, so there is nothing to count in.
    fn start_on_note(&mut self, feed: Arc<MidiFeed>, at: i64) {
        self.note_start = Some(at);
        self.start_recording(None);
        self.note_start = None;
        // The audio engine holds what came since `at` by the start of the pass from here on.
        feed.stop_waiting();
        self.note_wait = false;
        self.engine.transport.waiting_for_note = false;
        if !self.engine.transport.recording {
            // `start_recording` said why.
            return;
        }
        if self.ui.status == crate::localization::text(WAITING) {
            self.ui.status.clear();
        }
        // The audio input records from now, which is about this far past the start point on the
        // playhead (the audio engine adds the output latency, see `play_from_event`): the audio
        // takes go where the audio engine says it was, or, in a loop pass, open with that much
        // silence.
        let rate = self.engine.session().sample_rate;
        let lag = self.player.as_ref().map_or(0, |p| p.heard_lag(rate.hz()));
        let since = rate.samples(feed.now_micros().saturating_sub(at).max(0) as f64 / 1e6);
        self.place_audio_after((since.max(0) as Samples).saturating_add(lag));
    }

    /// The audio takes of the pass start `since` frames after its start point, as measured
    /// here: the audio engine places the playhead in the block the input began recording in,
    /// and says how far that was ([`Self::settle_note_lead`]), which is where the takes go. The
    /// take plan says so, and so does the autosave, which `plan_recording` queued with the plan
    /// as it was. A loop pass keeps the loop's own layout, which places every pass from the
    /// start of the take: its takes open with that much silence instead (the recorder was armed
    /// to wait for it), so each pass's audio is where it was played in the loop. Nothing from
    /// before the event is kept: recording starts with it.
    fn place_audio_after(&mut self, since: Samples) {
        if self.take_plan.as_ref().is_none_or(|plan| plan.takes.is_empty()) {
            return;
        }
        self.note_lead = Some(since);
        self.settle_note_lead(false);
    }

    /// Place the audio takes of a pass that a note started by how far past its start point
    /// the audio engine started the playhead, in the block the input began recording in as
    /// with Play. Without an audio engine, or once `stopping` before it has said, by the delay
    /// measured when the pass started.
    pub(super) fn settle_note_lead(&mut self, stopping: bool) {
        let started = self.player.as_ref().map(soundcraft_playback::Player::event_start);
        self.settle_note_lead_by(started, stopping);
    }

    /// [`Self::settle_note_lead`] with what the audio engine said: `None` without one, `Some(None)`
    /// while it has not said yet. A pass that is no loop moves its takes there, a loop pass's
    /// takes open with that much silence.
    fn settle_note_lead_by(&mut self, started: Option<Option<Samples>>, stopping: bool) {
        let Some(measured) = self.note_lead else { return };
        let lead = match started {
            Some(at) => at.or(stopping.then_some(measured)),
            None => Some(measured),
        };
        let Some(lead) = lead else { return };
        self.note_lead = None;
        let lead = lead.max(0);
        let Some(plan) = &mut self.take_plan else { return };
        if plan.pass.is_none() {
            plan.start = plan.start.saturating_add(lead);
            if let Some(root) = self.autosave_dir.clone() {
                self.queue_autosave(root);
            }
            return;
        }
        // At the rate the takes are recorded at.
        let Some(r) = &self.recorder else { return };
        let hz = i128::from(self.engine.session().sample_rate.hz());
        let frames = (i128::from(lead) * i128::from(plan.rate) + hz / 2).checked_div(hz).unwrap_or(0);
        r.lead(u64::try_from(frames).unwrap_or(0));
    }
}

#[cfg(test)]
mod tests {
    use super::SoundApp;
    use serde_json::json;
    use soundcraft_engine::io::{Recording, Take};
    use soundcraft_playback::record::Recorder;
    use soundcraft_time::Range;

    /// The take plan moved to where the audio input started is what the autosave keeps: a
    /// session recovered after a crash during the pass places its takes where Stop would.
    #[test]
    fn the_autosave_keeps_the_take_plan_moved_to_where_the_audio_starts() {
        let dir = std::env::temp_dir().join(format!("soundcraft-note-autosave-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.autosave_dir = Some(dir.clone());
        let take = Take { track: soundcraft_model::TrackId(1), path: dir.join("Vox_01.wav"), channels: 1, bus: false, input_offset: 0 };
        app.take_plan = Some(Recording {
            start: 48_000,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![take],
            new_playlists: false,
            placed: Vec::new(),
        });
        // As `plan_recording` does when the pass starts.
        app.queue_autosave(dir.clone());
        app.place_audio_after(480);
        app.autosaver.as_ref().unwrap().flush().unwrap();
        let saved = std::fs::read_dir(&dir).unwrap().flatten().map(|d| d.path().join("recording.json")).find(|p| p.exists()).unwrap();
        let plan: Recording = serde_json::from_slice(&std::fs::read(saved).unwrap()).unwrap();
        assert_eq!(plan.start, 48_480);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The audio engine starts the playhead in the block the input begins recording in, which
    /// is later than the delay the frame loop measures (Mac, RME UFX loopback, buffer 256: a
    /// linear pass's pulses were 58-211 frames early against a pass from Play). The takes of a
    /// pass that a note started go by the audio engine's count, linear or looped, and by the
    /// measured delay only when the pass stops before it has said.
    #[test]
    fn a_pass_started_by_a_note_places_its_audio_where_the_audio_engine_started_the_playhead() {
        let (start, pass, pulse, measured, started) = (48_000i64, 4_800i64, 1_000i64, 119i64, 177i64);
        for (looped, said) in [(false, true), (true, true), (false, false)] {
            let what = format!("loop {looped}, engine said {said}");
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.run("track.new", json!({"name": "Vox", "kind": "audio", "format": "mono"})).unwrap();
            app.run("mix.record_arm", json!({"value": true})).unwrap();
            let edit = &mut app.engine.session_mut().edit;
            edit.loop_record = looped;
            edit.selection = if looped { Range::new(start, start + pass) } else { Range::point(start) };
            app.recorder = Some(Recorder::without_device(48_000, 1));
            // Every pass of a loop on a playlist of its own, so each is on the timeline.
            app.ui.loop_record_new_playlists = true;
            app.note_start = Some(0);
            app.start_recording(None);
            app.note_start = None;
            assert!(app.engine.transport.recording, "{what}: {}", app.ui.status);
            // As `place_audio_after` leaves it with an audio engine that has not said yet.
            app.note_lead = Some(measured);
            app.settle_note_lead_by(Some(None), false);
            assert_eq!(app.take_plan.as_ref().unwrap().start, start, "{what}: nothing placed before the engine says");
            let first = if said {
                app.settle_note_lead_by(Some(Some(started)), false);
                started
            } else {
                app.settle_note_lead_by(Some(None), true);
                measured
            };
            // A pulse 1000 frames into each `pass`, as the input hears it from where the
            // playhead started.
            let heard: Vec<f32> = (first..3 * pass).map(|n| if n % pass == pulse { 1.0 } else { 0.0 }).collect();
            heard.chunks(256).for_each(|block| app.recorder.as_ref().unwrap().feed(block));
            let take = app.take_plan.as_ref().unwrap().takes[0].path.clone();
            app.stop_play();
            let want: Vec<(usize, i64)> =
                (0..3).map(|k| if looped { (usize::try_from(k).unwrap(), start + pulse) } else { (0, start + k * pass + pulse) }).collect();
            assert_eq!(pulses(&app, &take), want, "{what}");
            if let Some(dir) = &app.fallback_take_dir {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    }

    /// Where each pulse of the recorded take sits on the timeline, by playlist (a loop pass
    /// puts each pass after the first on a new one).
    fn pulses(app: &SoundApp, take: &std::path::Path) -> Vec<(usize, i64)> {
        let audio = craft_audio::decode(&std::fs::read(take).unwrap(), None).unwrap().1.channels.remove(0);
        let track = &app.engine.session().tracks[0];
        let mut out = Vec::new();
        for (playlist, p) in track.playlists.iter().enumerate() {
            for c in &p.clips {
                let from = usize::try_from(c.source_offset()).unwrap();
                let kept = audio.iter().enumerate().skip(from).take(usize::try_from(c.length).unwrap());
                out.extend(kept.filter(|(_, v)| **v > 0.5).map(|(n, _)| (playlist, c.start + i64::try_from(n - from).unwrap())));
            }
        }
        out
    }

    /// A Loop Record pass that a note started is armed `since` after the loop start the playhead
    /// left from, and the loop cannot move: its take opens with that much silence, so each
    /// pass's audio sits where it was played in the loop, as in a loop pass from Play. A pass
    /// that is no loop still moves its take to where the input began, and a loop pass from Play
    /// is armed at the loop start.
    #[test]
    fn a_loop_pass_started_by_a_note_keeps_the_audio_of_each_pass_on_the_loop() {
        let (start, pass, pulse, since) = (48_000i64, 4_800i64, 1_000i64, 337i64);
        let on_loop = vec![(0, start + pulse), (1, start + pulse), (2, start + pulse)];
        let along = vec![(0, start + pulse), (0, start + pass + pulse), (0, start + 2 * pass + pulse)];
        for (note, looped, want) in [(true, true, on_loop.clone()), (false, true, on_loop), (true, false, along)] {
            let what = format!("note {note}, loop {looped}");
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.run("track.new", json!({"name": "Vox", "kind": "audio", "format": "mono"})).unwrap();
            app.run("mix.record_arm", json!({"value": true})).unwrap();
            let edit = &mut app.engine.session_mut().edit;
            edit.loop_record = looped;
            edit.selection = if looped { Range::new(start, start + pass) } else { Range::point(start) };
            app.recorder = Some(Recorder::without_device(48_000, 1));
            // Every pass of a loop on a playlist of its own, so each is on the timeline.
            app.ui.loop_record_new_playlists = true;
            // As `start_on_note` does, with an input armed `since` after the event.
            app.note_start = note.then_some(0);
            app.start_recording(None);
            app.note_start = None;
            assert!(app.engine.transport.recording, "{what}: {}", app.ui.status);
            let armed_at = if note {
                app.place_audio_after(since);
                since
            } else {
                0
            };
            // Three passes of a pulse 1000 frames into the loop, as the input hears them from
            // where it was armed.
            let heard: Vec<f32> = (armed_at..3 * pass).map(|n| if n % pass == pulse { 1.0 } else { 0.0 }).collect();
            heard.chunks(256).for_each(|block| app.recorder.as_ref().unwrap().feed(block));
            let take = app.take_plan.as_ref().unwrap().takes[0].path.clone();
            assert_eq!(app.take_plan.as_ref().unwrap().start, if looped || !note { start } else { start + since }, "{what}");
            app.stop_play();
            assert!(!app.engine.transport.recording, "{what}");
            assert_eq!(pulses(&app, &take), want, "{what}");
            if let Some(dir) = &app.fallback_take_dir {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    }

    /// A pass that a note started, then a crash: a recovery makes the clip Stop makes, with that note at the start of the
    /// pass. In a line, over a range to punch into, and round a Loop Record loop; a pre-roll is skipped.
    #[test]
    fn a_pass_a_note_started_is_recovered_as_stop_leaves_it() {
        for (end, looped) in [(48_000, false), (144_000, false), (144_000, true)] {
            let case = format!("selected up to {end}, loop recording: {looped}");
            let dir = tempfile::tempdir().unwrap();
            let engine = soundcraft_engine::Engine::default();
            let player = soundcraft_playback::Player::new(engine.session_arc());
            let mut app = SoundApp::new(engine, Some(player), crate::Services::default());
            app.autosave_dir = Some(dir.path().to_owned());
            let keys = app.run("track.new", json!({"kind": "instrument", "name": "Keys"})).unwrap()["tracks"][0].as_u64().unwrap();
            app.run("mix.record_arm", json!({"tracks": [keys], "value": true})).unwrap();
            app.run("track.output", json!({"tracks": [keys], "output": "none"})).unwrap();
            app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Keys".into()]));
            app.attach_midi(app.player.as_ref().unwrap());
            app.run("edit.select", json!({"start": 48_000, "end": end})).unwrap();
            app.run("options.loop_record", json!({"value": looped})).unwrap();
            let edit = &mut app.engine.session_mut().edit;
            (edit.pre_post_roll, edit.pre_roll) = (true, 24_000);
            let ctx = egui::Context::default();
            let frames = |app: &mut SoundApp, ms: u64| {
                let until = std::time::Instant::now() + std::time::Duration::from_millis(ms);
                while std::time::Instant::now() < until {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    app.handle_transport(0.005);
                    app.service_midi(0.005);
                    app.service_wait_for_note(&ctx);
                }
            };
            let feed = std::sync::Arc::clone(app.midi_inputs.as_ref().unwrap().feed());
            let port = feed.ports().assign("Keys");
            app.run("options.wait_for_note", json!({"value": true})).unwrap();
            app.run("transport.record_ready", json!({})).unwrap();
            frames(&mut app, 50);
            assert!(app.waiting_for_note(), "{case}: {}", app.ui.status);
            // The second key comes before the window has noticed the first.
            feed.receive(port, &[0x90, 50, 100]);
            std::thread::sleep(std::time::Duration::from_millis(20));
            feed.receive(port, &[0x90, 53, 90]);
            frames(&mut app, 100);
            feed.receive(port, &[0x80, 50, 0]);
            feed.receive(port, &[0x80, 53, 0]);
            frames(&mut app, 100);
            assert!(app.engine.transport.recording, "{case}: {}", app.ui.status);

            app.autosave_changes();
            app.autosaver.as_ref().unwrap().flush().unwrap();
            let folder = std::fs::read_dir(dir.path()).unwrap().flatten().map(|d| d.path()).find(|d| d.is_dir()).unwrap();
            let (_copy, left) = crate::app::playback::tests::left_by_a_crash_now(&folder);
            let mut next = soundcraft_engine::Engine::default();
            soundcraft_engine::autosave::recover(&mut next, &left).unwrap();
            app.run("transport.stop", json!({})).unwrap();
            frames(&mut app, 50);

            // (where each clip starts, and its notes; a pass in a line ends later at Stop than at the crash)
            let clips = |e: &soundcraft_engine::Engine| -> Vec<_> {
                let notes = |c: &soundcraft_model::Clip| match &c.content {
                    soundcraft_model::ClipContent::Midi { sequence } => sequence.notes.clone(),
                    _ => Vec::new(),
                };
                e.session().tracks.iter().flat_map(|t| t.clips()).map(|c| (c.start, notes(c))).collect()
            };
            let stopped = clips(&app.engine);
            assert_eq!(stopped.len(), 1, "{case}: {stopped:?}");
            let notes: Vec<_> = stopped[0].1.iter().map(|n| (n.pitch, n.start == 0)).collect();
            assert_eq!((stopped[0].0, notes), (48_000, vec![(50, true), (53, false)]), "{case}");
            assert_eq!(clips(&next), stopped, "{case}");
        }
    }
}
