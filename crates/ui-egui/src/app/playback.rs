use super::audio::{age_meters, feed_meter};
use super::plugins::failed_plugin_status;
use super::{Gesture, MainWindow, MeterDisplay, Range, Samples, SoundApp, TrackId, TransportRequest, json};

/// Whether another automation-write pass is due: the transport moved at least
/// `step` since `last` in either direction. `last == i64::MIN` marks "never
/// written", so the first pass after (re)start is always due. Saturating
/// arithmetic keeps restarts and loop wraps overflow-free: the previous
/// `(pos - last).abs()` panicked in debug builds on the first playing frame,
/// when `last` is still `i64::MIN`.
pub(crate) fn automation_step_due(pos: Samples, last: Samples, step: Samples) -> bool {
    last == i64::MIN || pos.saturating_sub(last) >= step || last.saturating_sub(pos) >= step
}

impl SoundApp {
    pub fn is_playing(&self) -> bool {
        self.engine.transport.playing
    }

    /// Why the last Record press did nothing, for a few seconds and while it still holds.
    pub(crate) fn record_hint(&self) -> Option<&'static str> {
        let (at, why) = self.record_hint?;
        let fresh = self.last_frame.unwrap_or_default() - at < 4.0;
        (fresh && !self.engine.session().tracks.iter().any(|t| t.mixer.record_arm)).then_some(why)
    }

    /// Where a punch on the fly begins: the audio engine's own playhead as the input was armed
    /// (`armed_at`; read now for a pass without audio). The transport's copy is read back once
    /// per frame, after the frame's requests, so by now it can be a callback or more behind, and
    /// the take would be placed that much early. At the end of a loop, the audio engine stands
    /// there until its next callback goes round: what it records next is from the loop's start.
    fn punch_in_at(&self, armed_at: Option<Samples>) -> Samples {
        match &self.player {
            Some(p) if self.is_playing() => match (armed_at.unwrap_or_else(|| p.position()), self.play_loop) {
                (at, Some(l)) if at >= l.end => l.start,
                (at, _) => at,
            },
            _ => self.position(),
        }
    }

    /// Current transport position (playhead while playing, else the edit insertion).
    pub fn position(&self) -> Samples {
        if self.engine.transport.playing { self.engine.transport.position } else { self.engine.session().edit.selection.start }
    }

    fn start_play(&mut self, from: Samples, end: Option<Samples>, looped: Option<Range>) {
        if let Some(p) = &self.player {
            p.update_session(self.engine.session_arc(), self.engine.state_generations());
            // One round for both places: a second call would replace the first one's cues.
            match looped {
                Some(l) => soundcraft_mix::cue_streams(self.engine.session(), &[from, l.start]),
                None => soundcraft_mix::cue_streams(self.engine.session(), &[from]),
            }
            p.play(from, end, looped);
        } else {
            self.sim = Some((from, end, looped));
        }
        // The loop as the audio engine takes it: a range too short to loop is played once.
        self.play_loop = looped.filter(|l| soundcraft_playback::loops(*l));
        self.engine.transport.playing = true;
        self.engine.transport.position = from;
        self.last_write_at = i64::MIN;
        // A fresh start resumes the playhead follow: clear a manual hold and
        // re-sync the follow tracker so the current view is not mistaken for
        // an outside move on the first frame.
        self.edit_layout.follow_hold = false;
        self.edit_layout.last_scroll = self.engine.session().edit.zoom.scroll;
        self.edit_layout.last_follow_to = None;
    }

    /// Move the transport to `at`; a playing one goes on from there.
    fn locate_transport(&mut self, at: Samples) {
        if self.is_playing() {
            if let Some(p) = &self.player {
                // One round for both places, so the loop start keeps the destination's cue.
                match self.play_loop.filter(|looped| looped.start != at) {
                    Some(looped) => soundcraft_mix::cue_streams(self.engine.session(), &[at, looped.start]),
                    None => soundcraft_mix::cue_streams(self.engine.session(), &[at]),
                }
                p.locate(at);
            }
            if let Some(sim) = &mut self.sim {
                sim.0 = at;
            }
            self.last_write_at = i64::MIN;
        }
        self.engine.transport.position = at;
    }

    pub(crate) fn stop_play(&mut self) {
        // A pass still waiting to be armed never starts.
        self.cancel_arming();
        if let Some(p) = &self.player {
            // Half-speed is a separate command. Stop must not leave that rate for the next Play.
            p.set_speed(1.0);
            p.stop();
        }
        // Stopped before the takes are placed: a long take then plays from its file, which the
        // engine opens only once the transport no longer runs.
        self.engine.transport.playing = false;
        if self.engine.transport.recording {
            self.finish_recording();
        }
        self.sim = None;
        self.play_loop = None;
        self.engine.transport.recording = false;
        let stop_at = self.engine.transport.position;
        // Snapshot the session flags first: `session_mut` below needs a
        // mutable borrow, so no session borrow may span it.
        let (follow_insertion, after_playback) = {
            let s = self.engine.session();
            (s.edit.insertion_follows_playback, s.edit.scrolling == "after_playback")
        };
        if follow_insertion {
            let pos = self.engine.transport.position;
            self.engine.session_mut().edit.selection = Range::point(pos);
        }
        if after_playback {
            // After Playback never scrolls while playing, so bring the stopped
            // position into view now (only if it is off-screen); every other
            // mode keeps its view.
            let at = stop_at.max(0);
            let (scroll, spp) = {
                let z = &self.engine.session().edit.zoom;
                (z.scroll, z.samples_per_px.max(0.01))
            };
            let width = f64::from(self.edit_layout.timeline[2] - self.edit_layout.timeline[0]).max(0.0);
            let end = scroll.saturating_add((width * spp) as Samples);
            if at < scroll || at >= end {
                let _ = self.engine.execute("view.scroll", &json!({ "to": at }));
            }
        }
        self.edit_layout.follow_hold = false;
    }

    fn start_recording(&mut self) {
        self.request_pass(!self.is_playing());
    }

    /// The record-enabled audio tracks a pass plans takes for (`plan_takes`), each with the input
    /// and width its take is planned from.
    fn armed_audio_inputs(&self) -> Vec<(TrackId, soundcraft_model::Route, usize)> {
        let tracks = self.engine.session().tracks.iter();
        tracks
            .filter(|t| t.mixer.record_arm && t.kind == soundcraft_model::TrackKind::Audio && !t.inactive)
            .map(|t| (t.id, t.mixer.input.clone(), t.channels()))
            .collect()
    }

    /// Check a record pass against the session as it is now, arm it and start it, or leave it
    /// waiting for its input (`record_arming`). `from_stop`: it was asked for while the transport
    /// stood.
    fn request_pass(&mut self, from_stop: bool) {
        // A take Stop couldn't read keeps its plan for recovery (`finish_recording`): a new pass
        // would replace that plan, and with it where the take goes. Refused before anything
        // starts: the recorder, MIDI, the transport, the autosave and the session stay as they are.
        if self.take_plan.is_some() {
            let why = crate::localization::text(
                "Cannot record: the last take couldn't be read from its Media Folder and is still waiting to be placed. Reconnect the folder, then quit SoundCraft and open it again to recover that take before recording another.",
            );
            self.ui.status = why.into();
            return;
        }
        let armed = self.engine.session().tracks.iter().any(|t| t.mixer.record_arm);
        if !armed {
            let why = if self.engine.session().tracks.is_empty() {
                crate::localization::text("Nothing to record on yet: add a track with Track › New…, then click its R button.")
            } else {
                crate::localization::text("No track is record-enabled: click the R button on the track to record.")
            };
            self.ui.status = why.into();
            self.record_hint = Some((self.last_frame.unwrap_or_default(), why));
            return;
        }
        // A pass records audio, MIDI or both: it needs one of them ready. The audio input is
        // only opened for audio tracks. An inactive track keeps its record button but takes no
        // part (`plan_takes` leaves it out too), so it must not make the pass an audio one.
        let audio_tracks = self.engine.session().tracks.iter().any(|t| t.mixer.record_arm && !t.inactive && !t.kind.is_midi());
        let midi_tracks = soundcraft_engine::io::records_midi(&self.engine);
        let midi_ready = midi_tracks && self.midi_connected();
        if midi_tracks && self.midi_pass_pending() {
            self.ui.status = crate::localization::text(
                "Cannot record: the audio engine has not finished the previous record pass yet (is the audio device running?)",
            )
            .into();
            return;
        }
        if audio_tracks {
            self.ensure_input();
        }
        let (takes, armed_at) = if audio_tracks {
            // An audio track is record-enabled: its audio has to be recordable. A pass that would
            // quietly record only the MIDI tracks is refused, with the reason.
            match self.arm_recorder() {
                Ok((takes, Some(at))) => (takes, Some(at)),
                Ok((takes, None)) => {
                    // The input waits for a callback of an earlier try: the pass starts once it is
                    // armed (`poll_arming`, after each frame's transport requests).
                    self.record_arming = Some(takes);
                    self.record_arming_from_stop = from_stop;
                    self.record_arming_inputs = self.armed_audio_inputs();
                    return;
                }
                Err(err) => {
                    self.ui.status = crate::localized_format!("Cannot record: {err}", err = err);
                    return;
                }
            }
        } else if midi_ready {
            // MIDI alone makes a pass.
            (Vec::new(), None)
        } else {
            self.ui.status =
                crate::localization::text("Cannot record: no MIDI input device is connected (Setup > Playback Engine lists them)").into();
            return;
        };
        self.start_pass(takes, armed_at, from_stop);
    }

    /// Arm the input for the pass waiting since `start_recording` (`record_arming`), once the
    /// input callback it waits for has ended, and start the pass from where the playhead stands
    /// then. A pass asked for from stop starts as a pass from stop, also when a Play started the
    /// transport while it waited. It records onto the tracks as they are set when it starts: when
    /// the record-enabled audio tracks or their inputs changed during the wait, or a MIDI track is
    /// record-enabled while the previous MIDI pass is still owed, it is asked for again, with every
    /// check of the press. Called every frame.
    fn poll_arming(&mut self) {
        // Playback that ended by itself (its end reached) while the pass waited: the read-back
        // below only notices it afterwards, and the pass would start on a playback that is over.
        // A pass from stop (the transport not playing) is not affected.
        if self.record_arming.is_some() && self.engine.transport.playing && self.player.as_ref().is_some_and(|p| !p.is_playing()) {
            self.cancel_arming();
            return;
        }
        let Some(takes) = self.record_arming.take() else { return };
        let from_stop = self.record_arming_from_stop;
        let midi_owed = soundcraft_engine::io::records_midi(&self.engine) && self.midi_pass_pending();
        if midi_owed || self.record_arming_inputs != self.armed_audio_inputs() {
            // The planned take files go; a callback still held up holds off the new arming too.
            self.cancel_arming();
            self.request_pass(from_stop);
            return;
        }
        let still = self.position();
        let player = self.player.as_ref();
        let Some(r) = &mut self.recorder else {
            self.ui.status = crate::localized_format!("Cannot record: {err}", err = crate::localization::text("no audio input device"));
            return;
        };
        match r.retry_arm(&|| player.map_or(still, soundcraft_playback::Player::position)) {
            Ok(soundcraft_playback::record::Armed::At(at)) => self.start_pass(takes, Some(at), from_stop),
            Ok(soundcraft_playback::record::Armed::Waiting) => self.record_arming = Some(takes),
            Err(err) => self.ui.status = crate::localized_format!("Cannot record: {err}", err = err),
        }
    }

    /// Record pressed: start a pass, or end the one recording. Pressed again before the input
    /// was armed, the pass never starts.
    fn record_pressed(&mut self) {
        if self.cancel_arming() {
            return;
        }
        if self.engine.transport.recording {
            // Punching out ends the take; while playing, the transport keeps running, like
            // QuickPunch. `finish_recording` places the take without touching playback.
            if self.is_playing() {
                self.finish_recording();
            } else {
                self.stop_play();
            }
        } else {
            self.start_recording();
        }
    }

    /// Give up the pass waiting to be armed (`record_arming`), if there is one: its take files go.
    pub(super) fn cancel_arming(&mut self) -> bool {
        let waiting = self.record_arming.take().is_some();
        if let Some(r) = &mut self.recorder {
            r.cancel_arm();
        }
        waiting
    }

    /// Start the record pass whose input is armed (at `armed_at`, the audio engine's playhead; `None`
    /// for a pass of MIDI alone) for `takes`. A pass punched in while the transport plays is an
    /// on-the-fly pass, unless it was asked for from stop (`from_stop`) and waited: that one starts
    /// from stop, with the selection's punch range, pre-roll and loop record, though a Play has
    /// started the transport meanwhile.
    fn start_pass(&mut self, takes: Vec<soundcraft_engine::io::Take>, armed_at: Option<Samples>, from_stop: bool) {
        self.lost_shown = 0;
        self.begin_midi_take();
        if let Some(p) = &self.player {
            p.set_recording(true);
        }
        let already_playing = self.is_playing() && !from_stop;
        self.engine.transport.recording = true;
        self.record_heard_lag = None;
        if already_playing {
            // Punch in on the fly at the audio engine's playhead. The player hears it one output
            // latency later, and what is played before the engine's next callback is placed
            // before it: the MIDI take starts where the player was hearing (`midi_take_start`).
            self.record_start = self.punch_in_at(armed_at);
            let rate = self.engine.session().sample_rate.hz();
            self.record_heard_lag = Some(self.player.as_ref().map_or(0, |p| p.heard_lag(rate)));
            self.punch = None;
            self.plan_recording(takes, None);
            return;
        }
        let e = self.engine.session().edit.clone();
        let sel = e.selection;
        // Loop recording needs a selection the transport will loop: one too short for that is
        // recorded as a punch, like any other selection.
        if e.loop_record && !sel.is_empty() && soundcraft_playback::loops(sel) {
            self.record_start = sel.start;
            self.punch = None;
            self.start_play(sel.start, None, Some(sel));
            self.plan_recording(takes, Some(sel.len()));
        } else {
            // Record into the selection when there is one (punch), with pre/post-roll if enabled;
            // the take is trimmed back to the punch range afterwards.
            let (pre, post) = if e.pre_post_roll { (e.pre_roll, e.post_roll) } else { (0, 0) };
            let from = (sel.start - pre).max(0);
            self.record_start = from;
            self.punch = (!sel.is_empty()).then_some(sel);
            let end = (!sel.is_empty()).then_some(sel.end + post);
            // Armed tracks play their clips through the pre- and post-roll.
            if let Some(p) = &self.player {
                p.set_punch(self.punch);
            }
            self.start_play(from, end, None);
            self.plan_recording(takes, None);
        }
    }

    /// Remember where the armed `takes` go (split into passes of `pass` when loop recording) and
    /// autosave that plan with the session.
    fn plan_recording(&mut self, takes: Vec<soundcraft_engine::io::Take>, pass: Option<Samples>) {
        let rate = self.recorder.as_ref().map_or(0, |r| r.sample_rate);
        self.take_plan = Some(soundcraft_engine::io::Recording { start: self.record_start, pass, punch: self.punch, rate, takes });
        if let Some(root) = self.autosave_dir.clone() {
            self.queue_autosave(root);
        }
    }

    /// Arm the input for the record-enabled tracks. The takes go into the Media Folder set to
    /// record into when there is one (refused while it isn't connected); otherwise a session never
    /// saved records into its autosave folder. Returns the takes it records, and where the audio
    /// engine's playhead stood as the input was armed (`None`: the input waits for a callback of an
    /// earlier try, see `poll_arming`).
    fn arm_recorder(&mut self) -> Result<(Vec<soundcraft_engine::io::Take>, Option<Samples>), String> {
        let media_folder = soundcraft_engine::io::record_folder(&self.engine).map_err(|e| e.to_string())?;
        // Takes recorded into a Media Folder don't need a folder for a session never saved, so
        // without an autosave folder no temporary one is made for them.
        let unsaved_dir = if media_folder.is_some() && self.autosave_dir.is_none() { std::path::PathBuf::new() } else { self.unsaved_media_dir()? };
        let still = self.position();
        let Some(r) = &mut self.recorder else { return Err(crate::localization::text("no audio input device").into()) };
        let mut plan = soundcraft_engine::io::plan_takes(&self.engine, &unsaved_dir, r.channels).map_err(|e| e.to_string())?;
        if plan.is_empty() {
            return Err(crate::localization::text("no audio track is record-enabled").into());
        }
        // The takes are unsaved work: on Unix the folder they go into is owner-only, like the
        // autosaves, before the recorder makes anything in it (other systems get the folder's
        // inherited access: no ACLs are set, so the temporary folder's own per-user access applies).
        if let Some(folder) = &media_folder {
            for (_, _, path) in &mut plan {
                *path = soundcraft_engine::io::take_into(folder, path);
            }
        } else if self.engine.path.is_none() {
            for dir in plan.iter().filter_map(|(_, _, path)| path.parent()) {
                soundcraft_engine::autosave::create_folder(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            }
        }
        let takes = plan
            .iter()
            .map(|(track, inputs, path)| soundcraft_engine::io::Take { track: *track, path: path.clone(), channels: inputs.len() })
            .collect();
        // Each take file holds no more than the session can read back; a longer take goes on in the next.
        let files = soundcraft_playback::record::TakeFiles {
            create_parent: media_folder.is_none(),
            samples: soundcraft_engine::io::take_file_samples(r.sample_rate, self.engine.session().sample_rate.hz()),
            part: soundcraft_engine::io::take_part,
            header: soundcraft_engine::io::take_header,
        };
        let player = self.player.as_ref();
        let at = match r.arm(plan, files, &|| player.map_or(still, soundcraft_playback::Player::position))? {
            soundcraft_playback::record::Armed::At(at) => Some(at),
            soundcraft_playback::record::Armed::Waiting => None,
        };
        Ok((takes, at))
    }

    /// The folder a session never saved keeps its media in (its takes, and imports converted to
    /// files): its folder in the autosave folder. Without a settings folder that goes under the
    /// temporary folder, in a folder of this run's own that nobody else could have made first. A
    /// saved session keeps its media beside its file and never uses this folder.
    pub(crate) fn unsaved_media_dir(&mut self) -> Result<std::path::PathBuf, String> {
        let name = soundcraft_engine::io::sanitize_name(&self.engine.session().name);
        match &self.autosave_dir {
            Some(d) => Ok(d.join(name)),
            None if self.engine.path.is_some() => Ok(std::path::PathBuf::new()),
            None => self.fallback_take_dir(),
        }
    }

    /// The folder for the takes of a session never saved when there is no autosave folder, made on
    /// first use: exclusively and under a name nobody can guess, so another account cannot have
    /// made it first, with open permissions or as a link.
    fn fallback_take_dir(&mut self) -> Result<std::path::PathBuf, String> {
        if let Some(dir) = &self.fallback_take_dir {
            return Ok(dir.clone());
        }
        let dir = soundcraft_engine::autosave::create_unique_folder(&std::env::temp_dir(), "SoundCraft")
            .map_err(|e| format!("temporary take folder: {e}"))?;
        self.fallback_take_dir = Some(dir.clone());
        Ok(dir)
    }

    /// Ends recording, clears the punch state and places the recorded takes
    /// (from the recorder or the take plan when the recorder is already gone).
    fn finish_recording(&mut self) {
        self.engine.transport.recording = false;
        let midi_pass = self.end_midi_pass();
        if let Some(p) = &self.player {
            match midi_pass {
                Some(pass) => p.end_recording(pass),
                None => p.set_recording(false),
            }
        }
        // The audio input stops taking in first: waiting for the MIDI below would otherwise add
        // what the input hears meanwhile to the audio takes. No input device is open when the
        // pass was MIDI only.
        // The audio thread writes down what was played up to the stop; the clips wait for that.
        let plan = self.take_plan.take();
        self.punch = None;
        self.autosaved_rev = 0;
        // The recorder can already be gone (tests run headless): the plan still names the takes,
        // so place what it holds; with neither, there is nothing to place.
        let (takes, problem) = match (&mut self.recorder, &plan) {
            (Some(r), _) => r.finish(),
            (None, Some(plan)) => (plan.takes.iter().map(|t| (t.track, t.path.clone())).collect(), None),
            (None, None) => (Vec::new(), None),
        };
        let midi_confirmed = self.await_midi_capture(midi_pass);
        // Where the pass ended: the audio engine's own position is the freshest.
        let engine_at = self.player.as_ref().map(|p| p.position());
        let stopped_at = super::midi::pass_stop(engine_at, self.engine.transport.position);
        let tracks = takes.len().max(1);
        let plan = plan.unwrap_or_else(|| soundcraft_engine::io::Recording {
            start: self.record_start,
            pass: None,
            punch: self.punch,
            rate: 0,
            takes: Vec::new(),
        });
        // A take in a Media Folder that couldn't be read keeps its plan, for recovery to place it
        // once the folder is back: the autosaves after this Stop still hold it.
        let (ids, kept) = soundcraft_engine::io::finish_recording_keeping(&mut self.engine, &plan, takes);
        self.take_plan = kept;
        // With no autosave folder the plan can't be kept past this Stop either.
        let unkept = self.drop_plan_without_autosave();
        // The audio engine may have confirmed the pass while the audio takes were finished: the
        // stop position and what the user is told go by one answer.
        let midi_confirmed = midi_confirmed || self.midi_pass_stopped_at(midi_pass).is_some();
        // MIDI goes where the audio of the pass goes: the loop, the punch range, or all of it. A
        // pass punched in while a loop was playing went on round that loop.
        let midi_loop = match plan.pass {
            Some(len) => Some(Range::new(plan.start, plan.start.saturating_add(len))),
            None => self.play_loop,
        };
        // A loop pass stopped somewhere inside the loop: where, the audio engine said with its
        // confirmation, in step with the rounds it wrote into the take. Its position now may be
        // a round further on; without the confirmation there is no position to trust, and the
        // keys still down are held to the end of the loop (the take is reported as incomplete).
        let midi_start = self.midi_take_start();
        let (midi_range, midi_kind) =
            super::midi::midi_take_span(midi_loop, plan.punch, midi_start, stopped_at, self.midi_pass_stopped_at(midi_pass));
        let (midi_clips, midi_problem) = self.finish_midi_take(midi_range, !ids.is_empty(), midi_confirmed, midi_kind);
        self.ui.status = if plan.pass.is_some() && midi_clips == 0 {
            crate::localized_format!("Loop-recorded {} take(s)", ids.len() / tracks)
        } else if ids.is_empty() && midi_clips == 0 && plan.punch.is_some_and(|p| stopped_at < p.start) {
            crate::localization::text("Stopped before the punch-in point: nothing was recorded").to_string()
        } else if ids.is_empty() && midi_clips == 0 {
            crate::localization::text("Nothing was recorded: the record-enabled tracks received no input").to_string()
        } else {
            crate::localized_format!("Recorded {} clip(s)", ids.len() + midi_clips)
        };
        // A take that lost MIDI input, or whose end was not confirmed, is not reported as complete.
        if let Some(p) = midi_problem {
            self.ui.status = format!("{} ({p})", self.ui.status);
        }
        if let Some(p) = problem {
            log::warn!("recording: {p}");
            self.ui.status = format!("{} ({p})", self.ui.status);
        }
        if let Some(note) = unkept {
            self.ui.status = format!("{} {note}", self.ui.status);
        }
    }

    /// While playing, record volume automation from fader positions for tracks in Write mode, and
    /// for Touch/Latch tracks whose fader is (or, for Latch, was) being moved. Send levels follow the
    /// same rules, per send, from its slot or its floating send window. Each point replaces the
    /// automation since the previous one, and Stop writes a last point. A pass and whatever is
    /// dragged during it, its fader included, are one undo step.
    pub(crate) fn write_automation(&mut self) {
        use soundcraft_model::AutomationMode as M;
        const PASS: &str = "automation_pass";
        let playing = self.is_playing();
        let may_write =
            playing && self.engine.session().tracks.iter().any(|t| matches!(t.mixer.automation_mode, M::Write | M::Touch | M::Latch | M::TouchLatch));
        self.engine.hold_merge(may_write.then_some(PASS));
        if !playing && self.touched.is_empty() && self.touched_sends.is_empty() {
            self.last_write_at = i64::MIN;
            return;
        }
        let pos = self.engine.transport.position;
        let step = self.engine.session().sample_rate.samples(0.02);
        if playing && !automation_step_due(pos, self.last_write_at, step) {
            return;
        }
        let from = std::mem::replace(&mut self.last_write_at, if playing { pos } else { i64::MIN });
        // The gesture state cached from the known UI phase, never hidden-tick stale input.
        let dragging = self.pointer_down;
        let fader_track = match &self.gesture {
            Some(Gesture::Fader { track, .. }) => Some(*track),
            _ => None,
        };
        let send_fader = match &self.gesture {
            Some(Gesture::SendFader { track, slot }) => Some((*track, *slot)),
            _ => None,
        };
        let writes: Vec<(TrackId, f32)> = self
            .engine
            .session()
            .tracks
            .iter()
            .filter_map(|t| {
                let m = t.mixer.automation_mode;
                let touched_now = dragging && fader_track == Some(t.id);
                let write = match m {
                    M::Write => true,
                    M::Touch => touched_now,
                    M::Latch | M::TouchLatch => touched_now || self.touched.contains(&t.id),
                    _ => false,
                };
                write.then_some((t.id, t.mixer.volume_db))
            })
            .collect();
        let send_writes: Vec<(TrackId, usize, f32)> = self
            .engine
            .session()
            .tracks
            .iter()
            .flat_map(|t| {
                let m = t.mixer.automation_mode;
                t.mixer.sends.iter().enumerate().filter_map(move |(slot, s)| s.as_ref().map(|s| (t.id, m, slot, s.level_db)))
            })
            .filter(|&(t, m, slot, _)| {
                let touched_now = dragging && send_fader == Some((t, slot));
                match m {
                    M::Write => true,
                    M::Touch => touched_now,
                    M::Latch | M::TouchLatch => touched_now || self.touched_sends.contains(&(t, slot)),
                    _ => false,
                }
            })
            .map(|(t, _, slot, db)| (t, slot, db))
            .collect();
        let points: Vec<(TrackId, String, f32)> = writes
            .iter()
            .map(|&(t, v)| (t, "volume".to_string(), v))
            .chain(send_writes.iter().map(|&(t, slot, v)| (t, format!("send_{}_level", (b'a' + slot as u8) as char), v)))
            .collect();
        for &(t, _) in &writes {
            self.touched.insert(t);
        }
        for &(t, slot, _) in &send_writes {
            self.touched_sends.insert((t, slot));
        }
        for (t, param, v) in points {
            let mut point = serde_json::json!({"track": t.0, "param": param, "at": pos, "value": v});
            if from != i64::MIN {
                point["from"] = from.into();
            }
            let _ = self.engine.execute_merged("automation.set_point", &point, PASS);
        }
        if !playing {
            self.touched.clear();
            self.touched_sends.clear();
            self.engine.end_merge();
        }
    }

    /// Play from the selection, honouring loop playback and selection end.
    pub fn play_from_selection(&mut self) {
        let s = self.engine.session();
        let sel = s.edit.selection;
        let preroll = if s.edit.pre_post_roll { s.edit.pre_roll } else { 0 };
        let postroll = if s.edit.pre_post_roll { s.edit.post_roll } else { 0 };
        if s.edit.loop_playback && !sel.is_empty() {
            self.start_play(sel.start, None, Some(sel));
        } else if !sel.is_empty() {
            self.start_play((sel.start - preroll).max(0), Some(sel.end + postroll), None);
        } else {
            self.start_play((sel.start - preroll).max(0), None, None);
        }
    }

    /// Apply engine transport requests to the player and recorder, read back the position and refresh meters. A reset
    /// request also clears per-document capture, edit-gesture and meter state.
    pub(crate) fn handle_transport(&mut self, dt: f32) {
        let reqs: Vec<TransportRequest> = std::mem::take(&mut self.engine.transport_requests);
        for r in reqs {
            match r {
                TransportRequest::ResetSession => {
                    if let Some(p) = &self.player {
                        p.stop();
                        p.set_recording(false);
                        p.set_speed(1.0);
                        p.locate(self.engine.transport.position);
                    }
                    self.sim = None;
                    // The old capture belongs to the replaced document, never to the new one.
                    self.record_arming = None;
                    self.recorder = None;
                    self.recorder_failed = false;
                    self.punch = None;
                    self.gesture = None;
                    self.touched.clear();
                    self.touched_sends.clear();
                    self.last_write_at = i64::MIN;
                    self.edit_layout.follow_hold = false;
                    self.meters.clear();
                    self.main_meter = MeterDisplay::default();
                }
                TransportRequest::Play => {
                    if !self.is_playing() {
                        self.play_from_selection();
                    }
                }
                TransportRequest::PlayFrom(at) => {
                    if self.is_playing() {
                        // Playing on from `at` drops the end and loop of the earlier selection.
                        if let Some(p) = &self.player {
                            soundcraft_mix::cue_streams(self.engine.session(), &[at]);
                            p.play(at, None, None);
                        }
                        if let Some(sim) = &mut self.sim {
                            *sim = (at, None, None);
                        }
                        self.play_loop = None;
                        self.last_write_at = i64::MIN;
                        self.engine.transport.position = at;
                    } else {
                        self.start_play(at, None, None);
                    }
                }
                TransportRequest::Stop | TransportRequest::Pause => self.stop_play(),
                TransportRequest::TogglePlay => {
                    if self.is_playing() {
                        self.stop_play();
                    } else {
                        self.play_from_selection();
                    }
                }
                TransportRequest::Record => self.record_pressed(),
                TransportRequest::Locate(at) => self.locate_transport(at),
                TransportRequest::ReturnToZero => {
                    self.locate_transport(0);
                    // Decided here, after the earlier requests of this pass: only a stopped Return to Zero
                    // brings the session start into view; playback keeps its view and follow.
                    if !self.is_playing() && self.engine.session().edit.zoom.scroll > 0 {
                        let _ = self.engine.execute("view.scroll", &json!({"to": 0}));
                    }
                }
                TransportRequest::PlaySelection => {
                    // A range plays once and stops at its end; an insertion point plays on from
                    // there, as Play does.
                    let sel = self.engine.session().edit.selection;
                    let end = (!sel.is_empty()).then_some(sel.end);
                    self.start_play(sel.start, end, None);
                }
                TransportRequest::HalfSpeed => {
                    if let Some(p) = &self.player {
                        p.set_speed(0.5);
                    }
                    self.play_from_selection();
                }
                TransportRequest::Scrub(at) => self.engine.transport.position = at,
                TransportRequest::AllNotesOff => {}
            }
        }
        // After the requests: a Stop, a second Record or a new document gives up a pass waiting
        // to be armed before it is retried.
        self.poll_arming();
        // Read back the position.
        if let Some(p) = &self.player {
            let playing = p.is_playing();
            let ended = self.engine.transport.playing && !playing;
            if ended {
                p.set_speed(1.0);
            }
            if self.engine.transport.playing {
                self.engine.transport.position = p.position();
            }
            let now = self.uptime;
            let meter_interval = if self.ui.window == MainWindow::Mix { 1.0 / 60.0 } else { 1.0 / 20.0 };
            if now - self.last_meter_poll >= meter_interval {
                let fresh = p.take_meters(&mut self.meter_snapshot);
                age_meters(&mut self.meter_snapshot, fresh, now, &mut self.last_meter_block);
                self.last_meter_poll = now;
            }
            let snap = &self.meter_snapshot;
            for (id, m) in &snap.tracks {
                let d = self.meters.entry(*id).or_default();
                feed_meter(d, m.peak, &m.peaks, m.gain_reduction_db, dt);
                if m.plugin_failures.count != d.plugin_failures {
                    d.plugin_failures = m.plugin_failures.count;
                    if let Some(msg) = failed_plugin_status(self.engine.session(), *id, m.plugin_failures.last) {
                        self.ui.status = msg;
                    }
                }
            }
            feed_meter(&mut self.main_meter, snap.main.peak, &snap.main.peaks, 0.0, dt);
            if ended {
                self.stop_play();
            }
        } else if let Some((pos, end, looped)) = &mut self.sim {
            let sr = self.engine.session().sample_rate.as_f64();
            *pos += (f64::from(dt) * sr) as i64;
            if let Some(l) = looped
                && *pos >= l.end
            {
                *pos = l.start;
            }
            let stop = end.is_some_and(|e| *pos >= e);
            self.engine.transport.position = *pos;
            if stop {
                self.stop_play();
            }
        }
        if !self.meters_live() {
            for d in self.meters.values_mut() {
                feed_meter(d, [0.0, 0.0], &[], 0.0, dt);
            }
            feed_meter(&mut self.main_meter, [0.0, 0.0], &[], 0.0, dt);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Stop that can't read a take recorded into a Media Folder (its drive went away as the
    /// recorder finished) keeps the take's plan: the autosave after it holds the plan though
    /// nothing else changed, and the next launch places the take once, where it was recorded.
    #[test]
    fn a_media_folder_take_stop_cant_read_is_placed_at_the_next_launch() {
        stop_an_unread_take_then_relaunch(false, false);
    }

    /// The same after Stop and then SoundCraft's own Quit, which lets unsaved edits go: the plan
    /// of the unread take isn't an edit and stays for the next launch.
    #[test]
    fn a_media_folder_take_stop_cant_read_outlives_quit() {
        stop_an_unread_take_then_relaunch(true, false);
    }

    #[test]
    fn a_media_folder_take_stop_cant_read_outlives_switching_sessions() {
        stop_an_unread_take_then_relaunch(false, true);
    }

    fn stop_an_unread_take_then_relaunch(quit: bool, switch: bool) {
        use soundcraft_engine::io::{Recording, Take};
        let dir = std::env::temp_dir().join(format!("soundcraft-stop-unread-take-{quit}-{switch}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (media, root, song) = (dir.join("Stage"), dir.join("Autosave"), dir.join("Song.scraft"));
        std::fs::create_dir_all(&media).unwrap();
        let launch = || {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.autosave_dir = Some(root.clone());
            app.run("media.configure", json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
            app
        };
        let mut app = launch();
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        app.run("session.save_as", json!({"path": song})).unwrap();
        let take = soundcraft_engine::io::take_into(&media, std::path::Path::new("Vox_01.wav"));
        let audio: Vec<f32> = (0..1_000).map(|i| i as f32 / 1_000.0).collect();
        let header = soundcraft_engine::io::take_header(&take, 48_000, 1, 1_000).unwrap();
        std::fs::write(&take, [header, audio.iter().flat_map(|v| v.to_le_bytes()).collect()].concat()).unwrap();
        let plan = Recording { start: 120, pass: None, punch: None, rate: 48_000, takes: vec![Take { track, path: take.clone(), channels: 1 }] };
        app.record_start = 120;
        app.take_plan = Some(plan.clone());
        app.start_play(120, None, None);
        app.engine.transport.recording = true;
        let aside = dir.join("aside.wav");
        std::fs::rename(&take, &aside).unwrap();
        app.stop_play();
        std::fs::rename(&aside, &take).unwrap();
        assert!(app.engine.session().track(track).unwrap().clips().is_empty() && !app.engine.is_dirty());
        assert_eq!(app.take_plan, Some(plan), "the plan outlives Stop");
        app.autosave_changes();
        app.autosaver.as_ref().unwrap().flush().unwrap();
        let plans = std::fs::read_dir(&root).unwrap().flatten().filter(|d| d.path().join("recording.json").is_file()).count();
        assert_eq!(plans, 1, "the autosave after Stop holds the plan");
        if quit {
            // The Quit menu item's own path: nothing to save, so it quits at once.
            crate::dialogs::run_or_ask(&mut app, "app.quit", json!({})).unwrap();
            assert!(app.quit_requested && app.dialogs.open.is_none());
        }
        if switch {
            // A successful save must not delete the recovery plan either.
            app.run("session.save", json!({})).unwrap();
            app.autosaver.as_ref().unwrap().flush().unwrap();
            assert!(std::fs::read_dir(&root).unwrap().flatten().any(|entry| entry.path().join("recording.json").is_file()));
            let before = app.engine.path.clone();
            // An autosave that can't be written (a folder where its plan file goes): the plan can't
            // be kept, so no switch.
            let plan_file = std::fs::read_dir(&root).unwrap().flatten().map(|d| d.path().join("recording.json")).find(|p| p.is_file()).unwrap();
            let saved_plan = std::fs::read(&plan_file).unwrap();
            std::fs::remove_file(&plan_file).unwrap();
            std::fs::create_dir(&plan_file).unwrap();
            assert!(app.run("session.new", json!({})).is_err(), "cannot switch if the unplaced take cannot be saved");
            assert_eq!(app.engine.path, before);
            assert!(app.take_plan.is_some());
            std::fs::remove_dir(&plan_file).unwrap();
            std::fs::write(&plan_file, saved_plan).unwrap();
            app.run("session.new", json!({})).unwrap();
            assert!(app.take_plan.is_none(), "the replacement must not inherit the old track IDs");
            app.autosaver.as_ref().unwrap().flush().unwrap();
        } else {
            app.close_autosave();
        }

        let mut next = launch();
        let left = soundcraft_engine::autosave::leftovers(&root);
        assert!(left.len() == 1 && left[0].recording, "{left:?}");
        next.recover(&left[0]);
        let clips: Vec<_> = next.engine.session().track(track).unwrap().clips().iter().map(|c| (c.start, c.length)).collect();
        let s = next.engine.session();
        let heard = s.sources.iter().map(|src| s.pool.get(src.id).unwrap().buffer.channels[0].clone()).collect::<Vec<_>>();
        // (the recovered session's own autosave is held by `next`)
        let rest = soundcraft_engine::autosave::leftovers(&root);
        // Quitting the recovered session, which holds no plan any more, drops its unsaved edits
        // as Quit always does: nothing is offered to place the take a second time.
        let after_quit = quit.then(|| {
            next.run("app.quit", json!({})).unwrap();
            next.close_autosave();
            soundcraft_engine::autosave::leftovers(&root)
        });
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(clips, [(120, 1_000)], "placed once, where it was recorded");
        assert_eq!(heard, [audio]);
        assert!(rest.is_empty(), "the plan is given up once placed: {rest:?}");
        assert!(after_quit.as_ref().is_none_or(|left| left.is_empty()), "{after_quit:?}");
    }

    /// With no autosave folder nothing can keep the plan of a take Stop couldn't read: a session
    /// switch gives it up, with a status that says so, instead of being refused for good.
    #[test]
    fn without_an_autosave_folder_a_waiting_take_does_not_block_a_session_switch() {
        use soundcraft_engine::io::{Recording, Take};
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.autosave_dir = None;
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        app.take_plan = Some(Recording {
            start: 0,
            pass: None,
            punch: None,
            rate: 48_000,
            takes: vec![Take { track, path: std::path::PathBuf::from("Vox_01.wav"), channels: 1 }],
        });
        app.run("session.new", json!({})).unwrap();
        assert!(app.take_plan.is_none());
    }

    /// With no autosave folder, Stop gives up the plan of a take it couldn't read as it ends (the
    /// plan can't be kept, and nothing could recover it), says so, and Record isn't refused for it.
    #[test]
    fn without_an_autosave_folder_a_take_stop_cant_read_does_not_block_record() {
        use soundcraft_engine::io::{Recording, Take};
        let dir = std::env::temp_dir().join(format!("soundcraft-stop-unread-take-no-autosave-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let media = dir.join("Stage");
        std::fs::create_dir_all(&media).unwrap();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.autosave_dir = None;
        app.run("media.configure", json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        let take = soundcraft_engine::io::take_into(&media, std::path::Path::new("Vox_01.wav"));
        let header = soundcraft_engine::io::take_header(&take, 48_000, 1, 1_000).unwrap();
        std::fs::write(&take, [header, vec![0; 4_000]].concat()).unwrap();
        app.record_start = 120;
        app.take_plan =
            Some(Recording { start: 120, pass: None, punch: None, rate: 48_000, takes: vec![Take { track, path: take.clone(), channels: 1 }] });
        app.start_play(120, None, None);
        app.engine.transport.recording = true;
        let aside = dir.join("aside.wav");
        std::fs::rename(&take, &aside).unwrap();
        app.stop_play();
        let (plan_left, status) = (app.take_plan.clone(), app.ui.status.clone());
        app.start_recording();
        let after_record = app.ui.status.clone();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(plan_left.is_none(), "{plan_left:?}");
        assert!(status.contains("no autosave folder"), "{status}");
        assert!(!after_record.contains("still waiting to be placed"), "{after_record}");
    }

    /// While a take Stop couldn't read waits to be recovered, Record refuses a new pass, and says
    /// why, before anything starts: here a pass that records MIDI alone and would otherwise start
    /// (an instrument track in record, a MIDI device connected). The take's plan, as autosaved,
    /// stays as it was. With no take waiting, the same press starts the pass.
    #[test]
    fn record_waits_for_a_media_folder_take_stop_cant_read() {
        use soundcraft_engine::io::{Recording, Take};
        let dir = std::env::temp_dir().join(format!("soundcraft-record-after-unread-take-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (media, root, song) = (dir.join("Stage"), dir.join("Autosave"), dir.join("Song.scraft"));
        std::fs::create_dir_all(&media).unwrap();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.autosave_dir = Some(root.clone());
        app.run("media.configure", json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        app.run("track.new", json!({"kind": "instrument"})).unwrap();
        let (track, keys) = (app.engine.session().tracks[0].id, app.engine.session().tracks[1].id);
        app.run("mix.record_arm", json!({"tracks": [keys.0], "value": true})).unwrap();
        app.run("session.save_as", json!({"path": song})).unwrap();
        // The take of the pass before, which Stop can't read: its folder is away for the Stop.
        let take = soundcraft_engine::io::take_into(&media, std::path::Path::new("Vox_01.wav"));
        let header = soundcraft_engine::io::take_header(&take, 48_000, 1, 1_000).unwrap();
        std::fs::write(&take, [header, vec![0; 4_000]].concat()).unwrap();
        let plan = Recording { start: 120, pass: None, punch: None, rate: 48_000, takes: vec![Take { track, path: take.clone(), channels: 1 }] };
        app.record_start = 120;
        app.take_plan = Some(plan.clone());
        app.start_play(120, None, None);
        app.engine.transport.recording = true;
        let aside = dir.join("aside.wav");
        std::fs::rename(&take, &aside).unwrap();
        app.stop_play();
        std::fs::rename(&aside, &take).unwrap();
        assert_eq!(app.take_plan, Some(plan.clone()), "the plan outlives Stop");
        app.autosave_changes();
        app.autosaver.as_ref().unwrap().flush().unwrap();
        let saved_plan = || {
            let mut plans = std::fs::read_dir(&root).unwrap().flatten().filter_map(|d| std::fs::read(d.path().join("recording.json")).ok());
            let first = plans.next();
            assert!(plans.next().is_none(), "one autosave holds a plan");
            first
        };
        let before = saved_plan().expect("the autosave after Stop holds the plan");

        // A MIDI device, none of them real: a MIDI pass could start now.
        app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Keys".into()]));
        assert!(app.midi_connected() && soundcraft_engine::io::records_midi(&app.engine));
        let (revision, autosaved_rev) = (app.engine.revision, app.autosaved_rev);
        app.engine.transport_requests.push(TransportRequest::Record);
        app.handle_transport(1.0 / 60.0);
        let status = app.ui.status.clone();
        let refused = (app.engine.transport.recording, app.is_playing(), app.sim.is_some(), app.midi_take_inputs.len());
        let unchanged = (app.engine.revision == revision, app.autosaved_rev == autosaved_rev, app.take_plan == Some(plan));
        app.autosaver.as_ref().unwrap().flush().unwrap();
        let after = saved_plan();

        // The same press with no take waiting starts the pass.
        app.take_plan = None;
        app.engine.transport_requests.push(TransportRequest::Record);
        app.handle_transport(1.0 / 60.0);
        let started = (app.engine.transport.recording, app.is_playing(), app.midi_take_inputs.len());
        let new_plan = app.take_plan.as_ref().map(|p| p.takes.len());
        app.stop_play();
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(refused, (false, false, false, 0), "nothing starts: recording, transport, MIDI");
        assert_eq!(unchanged, (true, true, true), "the session, its autosave and the plan stay as they were");
        assert_eq!(after, Some(before), "the autosaved plan is the take's still");
        assert!(status.starts_with("Cannot record:") && status.contains("Media Folder"), "{status}");
        assert_eq!(started, (true, true, 1), "an ordinary pass starts");
        assert_eq!(new_plan, Some(0), "a MIDI pass records no audio take");
    }

    #[test]
    fn the_fallback_take_folder_is_made_once_under_the_temporary_folder() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        let a = app.fallback_take_dir().unwrap();
        assert_eq!(a.parent(), Some(std::env::temp_dir().as_path()));
        assert!(a.is_dir());
        assert_eq!(app.fallback_take_dir().unwrap(), a, "the same folder for the rest of the run");
        let _ = std::fs::remove_dir_all(&a);
    }

    /// Punching out (Record pressed again mid-take) ends the take and leaves the transport
    /// running, like QuickPunch: the punch clears, the take is placed inside the punch range,
    /// and playback continues from where it was.
    #[test]
    fn punching_out_while_playing_keeps_the_transport_running() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        // A take already recorded over the punch range, so the punch-out has something to place.
        let take = std::env::temp_dir().join(format!("soundcraft-punch-out-take-{}.wav", std::process::id()));
        let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
        std::fs::write(
            &take,
            craft_audio::encode(&craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 96_000]] }, &opts).unwrap(),
        )
        .unwrap();
        app.record_start = 0;
        app.punch = Some(Range { start: 48_000, end: 96_000 });
        app.take_plan = Some(soundcraft_engine::io::Recording {
            start: 0,
            pass: None,
            punch: app.punch,
            rate: 48_000,
            takes: vec![soundcraft_engine::io::Take { track, path: take.clone(), channels: 1 }],
        });
        // Punch out two seconds in: the playhead must keep its place, not restart from the top.
        app.start_play(96_000, None, None);
        app.engine.transport.recording = true;
        app.engine.transport_requests.push(TransportRequest::Record);
        app.handle_transport(1.0 / 60.0);
        assert!(!app.engine.transport.recording, "the take ends");
        assert!(app.punch.is_none(), "the punch clears");
        assert!(app.is_playing(), "playback continues after the punch-out");
        assert!(app.engine.transport.position >= 96_000, "the playhead keeps its place instead of restarting");
        let clips = app.engine.session().track(track).unwrap().clips().to_vec();
        assert_eq!(clips.len(), 1, "the take is placed");
        assert_eq!(clips[0].start, 48_000, "the take is trimmed to the punch");
        assert_eq!(clips[0].end(), 96_000, "the take covers the punch");
        let _ = std::fs::remove_file(&take);
    }

    /// A take as long as the engine plays from disk (2^23 samples) does so once Stop places it,
    /// and is read into memory when a punch-out places it while the transport runs on.
    #[test]
    fn a_long_take_streams_after_stop_but_not_after_a_punch_out() {
        let take = std::env::temp_dir().join(format!("soundcraft-long-take-{}.wav", std::process::id()));
        let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
        let long = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 1 << 23]] };
        std::fs::write(&take, craft_audio::encode(&long, &opts).unwrap()).unwrap();
        drop(long);
        for punch_out in [false, true] {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
            let track = app.engine.session().tracks[0].id;
            app.record_start = 0;
            app.take_plan = Some(soundcraft_engine::io::Recording {
                start: 0,
                pass: None,
                punch: None,
                rate: 48_000,
                takes: vec![soundcraft_engine::io::Take { track, path: take.clone(), channels: 1 }],
            });
            app.start_play(0, None, None);
            app.engine.transport.recording = true;
            app.engine.transport_requests.push(if punch_out { TransportRequest::Record } else { TransportRequest::Stop });
            app.handle_transport(1.0 / 60.0);
            assert_eq!(app.is_playing(), punch_out);
            let s = app.engine.session();
            let src = s.sources.last().expect("the take is placed");
            let streamed = soundcraft_mix::streamed(s.pool.get(src.id).unwrap()).is_some();
            assert_eq!(streamed, !punch_out, "punch-out: {punch_out}");
        }
        let _ = std::fs::remove_file(&take);
    }

    /// A punch on the fly starts where the audio engine's playhead is as the pass begins, not
    /// at the position the transport last read back from it (a callback or more earlier): the
    /// take would be placed that much early.
    #[test]
    fn a_punch_on_the_fly_starts_at_the_audio_engines_playhead() {
        let engine = soundcraft_engine::Engine::default();
        let player = soundcraft_playback::Player::new(engine.session_arc());
        let mut app = SoundApp::new(engine, Some(player), crate::Services::default());
        // A MIDI pass needs no audio input device: a stand-in keyboard is enough.
        app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Keys".into()]));
        app.run("track.new", json!({"kind": "midi"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        app.run("mix.record_arm", json!({"tracks": [track], "value": true})).unwrap();
        // Playing, with the position read back a callback ago; the audio engine is at 100_256 now.
        app.engine.transport.playing = true;
        app.engine.transport.position = 100_000;
        app.player.as_ref().unwrap().locate(100_256);
        app.start_recording();
        assert!(app.engine.transport.recording, "the pass starts: {}", app.ui.status);
        assert_eq!(app.record_start, 100_256, "the punch-in is the audio engine's playhead");
        assert_eq!(app.take_plan.as_ref().map(|r| r.start), Some(100_256), "the take is planned from there");
    }

    /// A punch on the fly while the audio engine stands at the end of the loop (its next callback
    /// goes round) starts at the loop's start, not outside the loop.
    #[test]
    fn a_punch_on_the_fly_at_the_loop_end_starts_at_the_loop_start() {
        let engine = soundcraft_engine::Engine::default();
        let player = soundcraft_playback::Player::new(engine.session_arc());
        let mut app = SoundApp::new(engine, Some(player), crate::Services::default());
        app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Keys".into()]));
        app.run("track.new", json!({"kind": "midi"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        app.run("mix.record_arm", json!({"tracks": [track], "value": true})).unwrap();
        app.engine.transport.playing = true;
        app.engine.transport.position = 95_744;
        app.play_loop = Some(Range::new(48_000, 96_000));
        app.player.as_ref().unwrap().locate(96_000);
        app.start_recording();
        assert_eq!(app.record_start, 48_000, "the loop end is the loop start");
    }

    /// A note played right after a punch on the fly is in the MIDI take, where it was played. The
    /// audio engine reads the pass at its next callback, whose playhead is the punch-in, and places
    /// what was played since the press where the player was hearing it: before that playhead. A
    /// short note there was dropped, and a held one started late at the punch-in.
    #[test]
    fn a_note_played_right_after_a_punch_on_the_fly_is_in_the_midi_take() {
        use soundcraft_model::ClipContent;
        for held in [false, true] {
            let engine = soundcraft_engine::Engine::default();
            let player = soundcraft_playback::Player::new(engine.session_arc());
            let mut app = SoundApp::new(engine, Some(player), crate::Services::default());
            app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Keys".into()]));
            app.run("track.new", json!({"kind": "midi"})).unwrap();
            let track = app.engine.session().tracks[0].id;
            app.run("mix.record_arm", json!({"tracks": [track], "value": true})).unwrap();
            // Playing; the audio engine is at 102_048 as Record is pressed.
            app.engine.transport.playing = true;
            app.engine.transport.position = 101_024;
            app.player.as_ref().unwrap().locate(102_048);
            app.start_recording();
            assert_eq!(app.record_start, 102_048, "the audio takes start at the audio engine's playhead");
            // Its next callback: the press was heard at 101_600, a note at 101_700 (and released at 101_800).
            app.midi_inputs.as_ref().unwrap().feed().set_heard_at_begin(101_600);
            let key = |at, status| soundcraft_playback::midi::RecordedMidi { at, port: 0, status, data1: 60, data2: 100 };
            app.midi_take.push(key(101_700, 0x90));
            if !held {
                app.midi_take.push(key(101_800, 0x80));
            }
            app.engine.transport.position = 120_000;
            app.player.as_ref().unwrap().locate(120_000);
            app.engine.transport_requests.push(TransportRequest::Stop);
            app.handle_transport(1.0 / 60.0);
            let clips = app.engine.session().track(track).unwrap().clips().to_vec();
            assert_eq!(clips.len(), 1, "held: {held}: the note makes a clip: {}", app.ui.status);
            let ClipContent::Midi { sequence } = &clips[0].content else { panic!("not a MIDI clip") };
            // A tick is 25 samples at 120 BPM and 48 kHz.
            let notes: Vec<(u8, Samples, Samples)> = sequence.notes.iter().map(|n| (n.pitch, clips[0].start + n.start * 25, n.length * 25)).collect();
            let length = if held { 120_000 - 101_700 } else { 100 };
            assert_eq!(notes, [(60, 101_700, length)], "held: {held}: the note is where it was played");
        }
    }

    /// A Locate and a Record press in one frame while playing, with a running audio engine: the
    /// MIDI take starts at the Locate, whichever way it goes, and a clip it passed over stays.
    /// The audio engine reads both in its next callback, after it took the MIDI in with the
    /// playhead from before the Locate; the take started there (forward, it wiped the clip in
    /// between; back, it ended before it began, and the note was lost).
    #[test]
    fn a_locate_and_record_in_one_frame_record_from_the_locate() {
        use soundcraft_model::ClipContent;
        let wait_for = |app: &mut SoundApp, what: &str, done: &dyn Fn(&SoundApp) -> bool| {
            let start = std::time::Instant::now();
            while !done(app) {
                assert!(start.elapsed() < std::time::Duration::from_secs(5), "waited too long for {what}");
                std::thread::sleep(std::time::Duration::from_millis(5));
                app.handle_transport(0.005);
                app.service_midi(0.0);
            }
        };
        for (from, to) in [(100_000, 480_000), (480_000, 48_000)] {
            let engine = soundcraft_engine::Engine::default();
            let player = soundcraft_playback::Player::new(engine.session_arc());
            let mut app = SoundApp::new(engine, Some(player), crate::Services::default());
            app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Keys".into()]));
            app.attach_midi(app.player.as_ref().unwrap());
            app.run("track.new", json!({"kind": "midi"})).unwrap();
            let track = app.engine.session().tracks[0].id;
            app.run("midi.new_clip", json!({"track": track.0, "start": 200_000, "length": 50_000})).unwrap();
            app.run("mix.record_arm", json!({"tracks": [track], "value": true})).unwrap();
            app.engine.transport_requests.push(TransportRequest::PlayFrom(from));
            app.handle_transport(0.0);
            wait_for(&mut app, "playback", &|a| a.player.as_ref().is_some_and(|p| p.position() > from + 4_800));
            app.engine.transport_requests.push(TransportRequest::Locate(to));
            app.engine.transport_requests.push(TransportRequest::Record);
            app.handle_transport(0.0);
            assert!(app.engine.transport.recording, "{from} -> {to}: recording: {}", app.ui.status);
            // The pass is MIDI only, so the punch reads the audio engine's playhead live: the clock
            // thread may have taken the Locate and rendered some callbacks before that read. It is
            // from the Locate and some callbacks on (the range is far wider than a few callbacks,
            // and still short of the playhead from before the Locate in each case).
            assert!((to..to + 400_000).contains(&app.record_start), "{from} -> {to}: the punch-in is the Locate: {}", app.record_start);
            wait_for(&mut app, "the Locate", &|a| a.player.as_ref().is_some_and(|p| p.position() > to + 4_800));
            let feed = std::sync::Arc::clone(app.midi_inputs.as_ref().unwrap().feed());
            feed.receive(0, &[0x90, 60, 100]);
            wait_for(&mut app, "the note", &|a| a.player.as_ref().is_some_and(|p| p.position() > to + 9_600));
            feed.receive(0, &[0x80, 60, 0]);
            wait_for(&mut app, "the release", &|a| a.player.as_ref().is_some_and(|p| p.position() > to + 14_400));
            app.engine.transport_requests.push(TransportRequest::Stop);
            app.handle_transport(0.0);
            let clips = app.engine.session().track(track).unwrap().clips().to_vec();
            let starts: Vec<Samples> = clips.iter().map(|c| c.start).collect();
            assert!(starts.contains(&200_000), "{from} -> {to}: the clip passed over stays: {starts:?}: {}", app.ui.status);
            let new = clips.iter().find(|c| c.start != 200_000);
            let new = new.unwrap_or_else(|| panic!("{from} -> {to}: a new clip: {starts:?}: {}", app.ui.status));
            assert!((to..to + 1_024).contains(&new.start), "{from} -> {to}: the take starts at the Locate: {}", new.start);
            let ClipContent::Midi { sequence } = &new.content else { panic!("not a MIDI clip") };
            assert_eq!(sequence.notes.len(), 1, "{from} -> {to}: the note is in the take");
        }
    }

    /// Playback that ended by itself while a pass waited to be armed: the pass is given up, not
    /// started on a playback that is over (the read-back that notices the end comes after the retry).
    #[test]
    fn a_pass_waiting_while_playback_ends_by_itself_is_given_up() {
        let engine = soundcraft_engine::Engine::default();
        let player = soundcraft_playback::Player::new(engine.session_arc());
        let mut app = SoundApp::new(engine, Some(player), crate::Services::default());
        // The transport still shows playing, the audio engine does not: its end was reached.
        app.engine.transport.playing = true;
        assert!(!app.player.as_ref().unwrap().is_playing());
        app.record_arming = Some(Vec::new());
        app.ui.status = "before".into();
        app.handle_transport(0.0);
        assert!(app.record_arming.is_none(), "the waiting pass is gone");
        assert!(!app.engine.transport.recording, "and it did not start");
        assert_eq!(&*app.ui.status, "before", "quietly: nothing was tried");
    }

    /// A pass asked for from stop that waited to be armed, and a Play that started the transport
    /// meanwhile: it starts as a pass from stop, with the selection's punch range, not as a punch
    /// on the fly at the playhead.
    #[test]
    fn a_pass_from_stop_that_waited_while_play_started_the_transport_keeps_its_punch_range() {
        let sel = Range::new(10_000, 20_000);
        for (from_stop, start, punch) in [(true, 10_000, Some(sel)), (false, 100_256, None)] {
            let engine = soundcraft_engine::Engine::default();
            let player = soundcraft_playback::Player::new(engine.session_arc());
            let mut app = SoundApp::new(engine, Some(player), crate::Services::default());
            app.engine.session_mut().edit.selection = sel;
            app.start_play(100_000, None, None);
            assert!(app.is_playing());
            app.start_pass(Vec::new(), Some(100_256), from_stop);
            assert!(app.engine.transport.recording, "from_stop {from_stop}");
            assert_eq!(app.record_start, start, "from_stop {from_stop}: where the pass starts");
            assert_eq!(app.punch, punch, "from_stop {from_stop}: the punch range");
        }
    }

    /// Record-enable changed while a pass waited to be armed: the audio track disarmed meanwhile
    /// gets no take, and the MIDI track enabled meanwhile is held to the check of the press (no
    /// pass while the previous MIDI pass is owed). A pass from stop stays one, though Play was
    /// pressed during the wait.
    #[test]
    fn a_waiting_pass_goes_by_the_tracks_record_enabled_as_it_starts() {
        let sel = Range::new(10_000, 20_000);
        for owed in [false, true] {
            let engine = soundcraft_engine::Engine::default();
            let player = soundcraft_playback::Player::new(engine.session_arc());
            let mut app = SoundApp::new(engine, Some(player), crate::Services::default());
            app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Keys".into()]));
            app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
            app.run("track.new", json!({"kind": "midi"})).unwrap();
            let (vox, keys) = (app.engine.session().tracks[0].id, app.engine.session().tracks[1].id);
            app.engine.session_mut().edit.selection = sel;
            // As Record from stop leaves a pass that has to wait, with the audio track alone enabled.
            app.run("mix.record_arm", json!({"tracks": [vox], "value": true})).unwrap();
            app.record_arming = Some(vec![soundcraft_engine::io::Take { track: vox, path: std::path::PathBuf::new(), channels: 1 }]);
            app.record_arming_inputs = app.armed_audio_inputs();
            app.record_arming_from_stop = true;
            app.run("mix.record_arm", json!({"tracks": [vox], "value": false})).unwrap();
            app.run("mix.record_arm", json!({"tracks": [keys], "value": true})).unwrap();
            if owed {
                app.midi_inputs.as_ref().unwrap().feed().end_pass();
            }
            app.start_play(100_000, None, None);
            app.handle_transport(0.0);
            assert!(app.record_arming.is_none(), "owed {owed}");
            assert_eq!(app.engine.transport.recording, !owed, "owed {owed}: {}", app.ui.status);
            if owed {
                assert!(app.ui.status.contains("previous record pass"), "{}", app.ui.status);
            } else {
                assert_eq!(app.take_plan.as_ref().map(|p| p.takes.len()), Some(0), "no take for the disarmed track");
                assert_eq!(app.punch, Some(sel), "still a pass from stop");
            }
        }
    }

    /// A Record press while recording but not playing (a player that died mid-take, say)
    /// still stops everything, from where it was.
    #[test]
    fn a_record_press_while_recording_but_stopped_still_stops() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.start_play(96_000, None, None);
        app.engine.transport.playing = false;
        app.engine.transport.recording = true;
        app.engine.transport_requests.push(TransportRequest::Record);
        app.handle_transport(1.0 / 60.0);
        assert!(!app.engine.transport.recording);
        assert!(!app.is_playing());
        assert_eq!(app.engine.transport.position, 96_000, "the playhead stays where it stopped");
    }

    /// A Stop in the pre-roll, before the punch range, keeps nothing: no clip, no take file left
    /// on disk, and the status says it stopped before the punch-in rather than blaming the input.
    #[test]
    fn a_stop_in_the_pre_roll_leaves_no_take_file() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        // What the recorder wrote from the start of the pre-roll up to the Stop.
        let take = std::env::temp_dir().join(format!("soundcraft-pre-roll-stop-take-{}.wav", std::process::id()));
        let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
        std::fs::write(
            &take,
            craft_audio::encode(&craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1; 48_000]] }, &opts).unwrap(),
        )
        .unwrap();
        app.record_start = 0;
        app.punch = Some(Range { start: 96_000, end: 144_000 });
        app.take_plan = Some(soundcraft_engine::io::Recording {
            start: 0,
            pass: None,
            punch: app.punch,
            rate: 48_000,
            takes: vec![soundcraft_engine::io::Take { track, path: take.clone(), channels: 1 }],
        });
        app.start_play(0, None, None);
        app.engine.transport.recording = true;
        app.engine.transport.position = 48_000;
        app.stop_play();
        let exists = take.exists();
        let _ = std::fs::remove_file(&take);
        assert!(app.engine.session().track(track).unwrap().clips().is_empty(), "nothing is placed");
        assert!(!exists, "the unused take file is removed");
        assert!(app.ui.status.contains("punch-in"), "the status names the punch-in: {}", app.ui.status);
    }
}
