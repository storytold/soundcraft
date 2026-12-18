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

    /// Current transport position (playhead while playing, else the edit insertion).
    pub fn position(&self) -> Samples {
        if self.engine.transport.playing { self.engine.transport.position } else { self.engine.session().edit.selection.start }
    }

    fn start_play(&mut self, from: Samples, end: Option<Samples>, looped: Option<Range>) {
        if let Some(p) = &self.player {
            p.update_session(self.engine.session_arc());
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

    pub(crate) fn stop_play(&mut self) {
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
        // A selection moved or made during the record pass is where the transport goes after it.
        let cued = std::mem::take(&mut self.selection_cued);
        if follow_insertion && !cued {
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

    /// Start a record pass, into `asked` when the Record was asked with another selection than
    /// the edit selection now (a Return to Zero after it moved that), else the edit selection.
    fn start_recording(&mut self, asked: Option<Range>) {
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
        let takes = if audio_tracks {
            // An audio track is record-enabled: its audio has to be recordable. A pass that would
            // quietly record only the MIDI tracks is refused, with the reason.
            match self.arm_recorder() {
                Ok(takes) => takes,
                Err(err) => {
                    self.ui.status = crate::localized_format!("Cannot record: {err}", err = err);
                    return;
                }
            }
        } else if midi_ready {
            // MIDI alone makes a pass.
            Vec::new()
        } else {
            self.ui.status =
                crate::localization::text("Cannot record: no MIDI input device is connected (Setup > Playback Engine lists them)").into();
            return;
        };
        self.lost_shown = 0;
        self.begin_midi_take();
        if let Some(p) = &self.player {
            p.set_recording(true);
        }
        let already_playing = self.is_playing();
        self.engine.transport.recording = true;
        self.record_selection = Some(self.engine.session().edit.selection);
        // A selection kept from an earlier pass that was punched out on the fly is not this one's.
        self.selection_cued = false;
        self.record_heard_lag = 0;
        if already_playing {
            // Punch in on the fly at the current playhead. The player hears it one output
            // latency later: MIDI played from the press on is heard from that much before it.
            self.record_start = self.position();
            let rate = self.engine.session().sample_rate.hz();
            self.record_heard_lag = self.player.as_ref().map_or(0, |p| p.heard_lag(rate));
            self.punch = None;
            self.plan_recording(takes, None);
            return;
        }
        let e = self.engine.session().edit.clone();
        let sel = asked.unwrap_or(e.selection);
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

    /// Arm the input for the record-enabled tracks; a session never saved records into its
    /// autosave folder. Returns the takes it records.
    fn arm_recorder(&mut self) -> Result<Vec<soundcraft_engine::io::Take>, String> {
        let name = soundcraft_engine::io::sanitize_name(&self.engine.session().name);
        // Without a settings folder the takes go under the temporary folder, in a folder of this
        // run's own that nobody else could have made first.
        let unsaved_dir = match &self.autosave_dir {
            Some(d) => d.join(name),
            // A saved session records beside its file: `plan_takes` never uses this folder.
            None if self.engine.path.is_some() => std::path::PathBuf::new(),
            None => self.fallback_take_dir()?,
        };
        let Some(r) = &mut self.recorder else { return Err(crate::localization::text("no audio input device").into()) };
        let plan = soundcraft_engine::io::plan_takes(&self.engine, &unsaved_dir, r.channels).map_err(|e| e.to_string())?;
        if plan.is_empty() {
            return Err(crate::localization::text("no audio track is record-enabled").into());
        }
        // The takes are unsaved work: on Unix the folder they go into is owner-only, like the
        // autosaves, before the recorder makes anything in it (other systems get the folder's
        // inherited access: no ACLs are set, so the temporary folder's own per-user access applies).
        if self.engine.path.is_none() {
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
            samples: soundcraft_engine::io::take_file_samples(r.sample_rate, self.engine.session().sample_rate.hz()),
            part: soundcraft_engine::io::take_part,
        };
        r.arm(plan, files)?;
        Ok(takes)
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
        self.end_record_pass(false);
    }

    /// Ends the record pass where the transport is now, as a locate ends it: the audio takes of a
    /// pass in a line are trimmed there too, so nothing the input took in after that point is kept.
    fn finish_recording_at_locate(&mut self) {
        self.end_record_pass(true);
    }

    /// [`Self::finish_recording`], with the audio takes cut at the pass's end when `cut`.
    fn end_record_pass(&mut self, cut: bool) {
        self.engine.transport.recording = false;
        // A selection made during the pass (a drag in the track area) stays after Stop.
        if self.record_selection.take().is_some_and(|at_start| at_start != self.engine.session().edit.selection) {
            self.selection_cued = true;
        }
        let midi_pass = self.end_midi_pass();
        if let Some(p) = &self.player {
            match midi_pass {
                Some(pass) => p.end_recording(pass),
                None => p.set_recording(false),
            }
        }
        // A locate ends the pass at the press. The player runs on while the takes are finished
        // below, so where it is now is the end, not where it is after that.
        let pressed_at = cut.then(|| super::midi::pass_stop(self.player.as_ref().map(|p| p.position()), self.engine.transport.position));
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
        let stopped_at = pressed_at.unwrap_or_else(|| super::midi::pass_stop(engine_at, self.engine.transport.position));
        let tracks = takes.len().max(1);
        let plan = plan.unwrap_or_else(|| soundcraft_engine::io::Recording {
            start: self.record_start,
            pass: None,
            punch: self.punch,
            rate: 0,
            takes: Vec::new(),
        });
        // A pass in a line that a locate ended keeps the record start to the press, inside the
        // punch range when there is one. An empty span keeps nothing: the pass ended before its
        // punch range began. A pass that went round a loop is laid out as Stop lays it out.
        let cut_punch = (cut && plan.pass.is_none() && self.play_loop.is_none()).then(|| {
            let kept = Range::new(plan.start, stopped_at.max(plan.start));
            plan.punch.map_or(kept, |p| p.intersect(&kept).unwrap_or(Range::point(kept.start)))
        });
        let ids = match cut_punch {
            Some(punch) => {
                let trimmed = soundcraft_engine::io::Recording { punch: Some(punch), ..plan.clone() };
                soundcraft_engine::io::finish_recording(&mut self.engine, &trimmed, takes)
            }
            None => soundcraft_engine::io::finish_recording(&mut self.engine, &plan, takes),
        };
        // The MIDI take is cut there too; without a punch range it already runs to the press.
        let midi_punch = plan.punch.and(cut_punch).or(plan.punch);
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
        let midi_start = self.record_start.saturating_sub(std::mem::take(&mut self.record_heard_lag)).max(0);
        let (midi_range, midi_kind) =
            super::midi::midi_take_span(midi_loop, midi_punch, midi_start, stopped_at, self.midi_pass_stopped_at(midi_pass));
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

    /// Move the transport to `at`. During a record pass, a loop pass too, this ends the pass
    /// here: the takes are what Stop here would leave (a pass in a line runs from the record start
    /// to this moment), and the transport plays on from `at` in a line, without the end or the
    /// loop the pass would have kept. Returns `Some` when it ended a pass: whether the transport
    /// was going round a loop.
    fn locate(&mut self, at: Samples) -> Option<bool> {
        let ended = self.engine.transport.recording.then_some(self.play_loop.is_some());
        if ended.is_some() {
            self.finish_recording_at_locate();
        }
        // The selection the locate moved is the transport's, not one made during the pass.
        self.selection_cued = false;
        if self.is_playing() {
            if let Some(p) = &self.player {
                match ended {
                    Some(_) => {
                        soundcraft_mix::cue_streams(self.engine.session(), &[at]);
                        p.play(at, None, None);
                    }
                    None => {
                        // One round for both places, so the loop start keeps the destination's cue.
                        match self.play_loop.filter(|looped| looped.start != at) {
                            Some(looped) => soundcraft_mix::cue_streams(self.engine.session(), &[at, looped.start]),
                            None => soundcraft_mix::cue_streams(self.engine.session(), &[at]),
                        }
                        p.locate(at);
                    }
                }
            }
            if let Some(sim) = &mut self.sim {
                if ended.is_some() {
                    *sim = (at, None, None);
                } else {
                    sim.0 = at;
                }
            }
            self.last_write_at = i64::MIN;
        }
        if ended.is_some() {
            self.play_loop = None;
        }
        self.engine.transport.position = at;
        ended
    }

    /// [`Self::locate`], then stop the transport there when that ended a record pass: any pass,
    /// or only one that was going round a loop when `loop_only`. `cue_after` is whether a `Cue`
    /// follows in the same batch: the selection its command set came after the stop, so the stop
    /// keeps it.
    fn locate_then_stop(&mut self, at: Samples, loop_only: bool, cue_after: bool) {
        if !(self.engine.transport.recording && (self.play_loop.is_some() || !loop_only)) {
            self.locate(at);
            return;
        }
        // The transport stops before the takes are placed, as on Stop: a long take then plays
        // from its file, which the engine opens only once the transport no longer runs.
        if let Some(p) = &self.player {
            p.stop();
        }
        self.engine.transport.playing = false;
        self.finish_recording_at_locate();
        self.locate(at);
        self.selection_cued = cue_after;
        self.stop_play();
    }

    /// Apply engine transport requests to the player and recorder, read back the position and refresh meters. A reset
    /// request also clears per-document capture, edit-gesture and meter state.
    pub(crate) fn handle_transport(&mut self, dt: f32) {
        let reqs: Vec<TransportRequest> = std::mem::take(&mut self.engine.transport_requests);
        let mut reqs = reqs.into_iter();
        while let Some(r) = reqs.next() {
            // A command queued after this one in the same batch already set the selection.
            let cue_after = reqs.as_slice().iter().any(|q| matches!(q, TransportRequest::Cue(_)));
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
                    self.recorder = None;
                    self.recorder_failed = false;
                    self.punch = None;
                    self.selection_cued = false;
                    self.record_selection = None;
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
                TransportRequest::Record | TransportRequest::RecordInto(_) => {
                    if self.engine.transport.recording {
                        // Punching out ends the take; while playing, the transport keeps
                        // running, like QuickPunch. `finish_recording` places the take
                        // without touching playback.
                        if self.is_playing() {
                            self.finish_recording();
                        } else {
                            self.stop_play();
                        }
                    } else {
                        let asked = match r {
                            TransportRequest::RecordInto(sel) => Some(sel),
                            _ => None,
                        };
                        self.start_recording(asked);
                    }
                }
                // Recording goes on: the selection the command moved applies after Stop.
                TransportRequest::Cue(_) if self.engine.transport.recording => self.selection_cued = true,
                TransportRequest::Locate(at) | TransportRequest::Cue(at) => {
                    self.locate(at);
                }
                // Rewind or Fast Forward that ends a pass stops a step away from the press.
                TransportRequest::Step(at) => self.locate_then_stop(at, false, cue_after),
                // Go to End stops at the end after a loop pass; after a pass in a line it plays on.
                TransportRequest::GoToEnd(at) => self.locate_then_stop(at, true, cue_after),
                // Asked here, not when the command ran: a Record queued just before has started
                // its pass by now.
                TransportRequest::ReturnToZero => self.locate_then_stop(0, false, cue_after),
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

    #[test]
    fn the_fallback_take_folder_is_made_once_under_the_temporary_folder() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        let a = app.fallback_take_dir().unwrap();
        assert_eq!(a.parent(), Some(std::env::temp_dir().as_path()));
        assert!(a.is_dir());
        assert_eq!(app.fallback_take_dir().unwrap(), a, "the same folder for the rest of the run");
        let _ = std::fs::remove_dir_all(&a);
    }

    /// An instrument track recording MIDI from 192 000, half a second into the pass, with a note
    /// played at 200 000.
    fn midi_pass() -> SoundApp {
        use soundcraft_playback::midi::MidiInputs;
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"name": "Keys", "kind": "instrument", "format": "mono"})).unwrap();
        app.run("mix.record_arm", json!({"value": true})).unwrap();
        app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
        app.run("transport.locate", json!({"at": 192_000})).unwrap();
        app.handle_transport(1.0 / 60.0);
        app.run("transport.record", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        app.handle_transport(0.5);
        assert!(app.engine.transport.recording && app.engine.transport.position > 200_000);
        play_note(&mut app, 200_000);
        app
    }

    fn play_note(app: &mut SoundApp, at: Samples) {
        use soundcraft_playback::midi::RecordedMidi;
        app.midi_take.push(RecordedMidi { at, port: 0, status: 0x90, data1: 60, data2: 100 });
        app.midi_take.push(RecordedMidi { at: at + 2_400, port: 0, status: 0x80, data1: 60, data2: 0 });
    }

    /// The first track's clips as (start, end, notes).
    fn takes(app: &SoundApp) -> Vec<(Samples, Samples, usize)> {
        let s = app.engine.session();
        let notes = |c: &soundcraft_model::Clip| match &c.content {
            soundcraft_model::ClipContent::Midi { sequence } => sequence.notes.len(),
            _ => 0,
        };
        s.tracks[0].clips().iter().map(|c| (c.range().start, c.range().end, notes(c))).collect()
    }

    /// A locate during a record pass (a ruler click, Go to End) ends the pass there: one clip
    /// from the record start to the press, with what was played in it and nothing played after,
    /// and the transport plays on from the new place without recording.
    #[test]
    fn a_locate_during_a_record_pass_ends_the_take_there_and_plays_on() {
        for (cmd, params) in [("transport.locate", json!({"at": 57_600})), ("transport.go_to_end", json!({}))] {
            let mut app = midi_pass();
            let pressed = app.engine.transport.position;
            app.run(cmd, params).unwrap();
            app.handle_transport(1.0 / 60.0);
            assert!(!app.engine.transport.recording, "{cmd}: the pass ends");
            assert!(app.is_playing(), "{cmd}: the transport plays on");
            let moved_to = app.engine.transport.position;
            assert_ne!(moved_to, pressed, "{cmd}: the transport moved");
            play_note(&mut app, moved_to + 4_800);
            app.handle_transport(1.0);
            app.run("transport.stop", json!({})).unwrap();
            app.handle_transport(1.0 / 60.0);
            assert_eq!(takes(&app), [(192_000, pressed, 1)], "{cmd}: one take, from the record start to the press");
        }
    }

    /// Rewind and Fast Forward during a record pass end the take at the press and stop the
    /// transport one step (a second) before or after it.
    #[test]
    fn rewind_and_fast_forward_during_a_record_pass_end_the_take_and_stop_a_step_away() {
        for (cmd, step) in [("transport.rewind", -48_000), ("transport.fast_forward", 48_000)] {
            for follow in [false, true] {
                let mut app = midi_pass();
                app.run("options.insertion_follows_playback", json!({"value": follow})).unwrap();
                let pressed = app.engine.transport.position;
                app.run(cmd, json!({})).unwrap();
                app.handle_transport(1.0 / 60.0);
                assert!(!app.engine.transport.recording && !app.is_playing(), "{cmd}: the transport stops");
                assert_eq!(app.position(), pressed + step, "{cmd}: a step from the press (insertion follows playback: {follow})");
                assert_eq!(takes(&app), [(192_000, pressed, 1)], "{cmd}: one take, from the record start to the press");
            }
        }
    }

    /// Return to Zero during a record pass ends the take there and stops the transport at zero.
    #[test]
    fn return_to_zero_during_a_record_pass_ends_the_take_and_stops_at_zero() {
        for follow in [false, true] {
            let mut app = midi_pass();
            app.run("options.insertion_follows_playback", json!({"value": follow})).unwrap();
            let pressed = app.engine.transport.position;
            app.run("transport.rtz", json!({})).unwrap();
            app.handle_transport(1.0 / 60.0);
            assert!(!app.engine.transport.recording && !app.is_playing(), "the transport stops");
            assert_eq!(app.position(), 0, "at zero (insertion follows playback: {follow})");
            assert_eq!(takes(&app), [(192_000, pressed, 1)], "one take, from the record start to the press");
        }
    }

    /// An audio take ended by a locate is trimmed at the locate: what the input took in after it
    /// is not kept.
    #[test]
    fn an_audio_take_ended_by_a_locate_is_trimmed_there() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        // The take file holds more than the pass played up to the locate.
        let take = std::env::temp_dir().join(format!("soundcraft-locate-take-{}.wav", std::process::id()));
        let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
        std::fs::write(
            &take,
            craft_audio::encode(&craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 96_000]] }, &opts).unwrap(),
        )
        .unwrap();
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
        app.handle_transport(0.5);
        let pressed = app.engine.transport.position;
        app.run("transport.locate", json!({"at": 0})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert!(!app.engine.transport.recording && app.is_playing(), "the pass ends and the transport plays on");
        let clips = app.engine.session().track(track).unwrap().clips().to_vec();
        assert_eq!(clips.iter().map(|c| (c.start, c.end())).collect::<Vec<_>>(), [(0, pressed)], "the take ends at the locate");
        let _ = std::fs::remove_file(&take);
    }

    /// Record and Return to Zero handled in one go: the pass Record starts is ended by the
    /// Return to Zero, and the transport stops at zero.
    #[test]
    fn return_to_zero_queued_after_record_still_stops_at_zero() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"name": "Keys", "kind": "instrument", "format": "mono"})).unwrap();
        app.run("mix.record_arm", json!({"value": true})).unwrap();
        app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
        app.run("transport.locate", json!({"at": 192_000})).unwrap();
        app.handle_transport(1.0 / 60.0);
        app.run("transport.record", json!({})).unwrap();
        app.run("transport.rtz", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert!(!app.engine.transport.recording && !app.is_playing(), "the transport stops");
        assert_eq!(app.position(), 0, "at zero");
    }

    /// Record and Return to Zero handled in one go with Loop Record on: the loop pass Record
    /// starts is ended by the Return to Zero, and the transport stops at zero.
    #[test]
    fn return_to_zero_queued_after_loop_record_ends_the_loop_pass_at_zero() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"name": "Keys", "kind": "instrument", "format": "mono"})).unwrap();
        app.run("mix.record_arm", json!({"value": true})).unwrap();
        app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
        app.run("options.loop_record", json!({"value": true})).unwrap();
        app.run("edit.select", json!({"start": 192_000, "end": 384_000})).unwrap();
        app.run("transport.record", json!({})).unwrap();
        app.run("transport.rtz", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert!(!app.engine.transport.recording && !app.is_playing(), "the transport stops");
        assert_eq!((app.position(), app.play_loop), (0, None), "at zero, no loop");
    }

    /// Record, Return to Zero and a locate handled in one go while stopped, with no track to record
    /// on: the locate comes last, so the selection and the next Play are where it went.
    #[test]
    fn a_locate_after_a_queued_record_and_return_to_zero_keeps_its_place() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        app.run("options.insertion_follows_playback", json!({"value": false})).unwrap();
        app.run("transport.record", json!({})).unwrap();
        app.run("transport.rtz", json!({})).unwrap();
        app.run("transport.locate", json!({"at": 48_000})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert!(!app.engine.transport.recording, "nothing is armed");
        assert_eq!(app.engine.session().edit.selection, Range::point(48_000), "the selection the locate left");
        app.run("transport.play", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert!(app.is_playing());
        assert!(app.engine.transport.position >= 48_000, "Play starts where the locate went");
    }

    /// Return to Zero after a queued Record replaces the selection like any Return to Zero:
    /// Restore Last Selection brings back the range it replaced, which Record still recorded over.
    #[test]
    fn return_to_zero_after_a_queued_record_can_be_undone_with_restore_last_selection() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"name": "Keys", "kind": "instrument", "format": "mono"})).unwrap();
        app.run("mix.record_arm", json!({"value": true})).unwrap();
        app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
        app.run("options.loop_record", json!({"value": true})).unwrap();
        let range = Range::new(192_000, 384_000);
        app.run("edit.select", json!({"start": range.start, "end": range.end})).unwrap();
        app.run("transport.record", json!({})).unwrap();
        app.run("transport.rtz", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert!(!app.engine.transport.recording && !app.is_playing(), "Return to Zero ended the pass and stopped");
        assert_eq!(app.engine.session().edit.selection, Range::point(0), "Return to Zero moved the selection");
        app.run("edit.restore_last_selection", json!({})).unwrap();
        assert_eq!(app.engine.session().edit.selection, range, "the range Return to Zero replaced");
    }

    /// A Loop Record pass over 192 000 to 384 000 on an instrument track, half a second in, with a
    /// note played at 200 000. A second, unarmed track holds a clip that ends the session at
    /// 1 008 000.
    fn midi_loop_pass() -> SoundApp {
        use soundcraft_playback::midi::MidiInputs;
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"name": "Keys", "kind": "instrument", "format": "mono"})).unwrap();
        app.run("mix.record_arm", json!({"value": true})).unwrap();
        app.run("track.new", json!({"name": "End", "kind": "instrument", "format": "mono"})).unwrap();
        let end = app.engine.session().tracks[1].id;
        app.run("midi.new_clip", json!({"track": end.0, "start": 960_000, "end": 1_008_000})).unwrap();
        app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
        app.run("options.loop_record", json!({"value": true})).unwrap();
        app.run("edit.select", json!({"tracks": [app.engine.session().tracks[0].id.0], "start": 192_000, "end": 384_000})).unwrap();
        app.run("transport.record", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        app.handle_transport(0.5);
        assert!(app.engine.transport.recording && app.play_loop.is_some() && app.engine.transport.position > 200_000);
        play_note(&mut app, 200_000);
        app
    }

    /// A locate during Loop Record, inside the loop or outside it, ends the loop pass at the
    /// press: the transport plays on from the new place in a line (it no longer goes round the
    /// loop) without recording, and what was played after the locate is not recorded. The take
    /// is what Stop at the press would have left.
    #[test]
    fn a_locate_during_loop_record_ends_the_pass_and_plays_on_in_a_line() {
        for at in [288_000, 480_000] {
            let mut app = midi_loop_pass();
            app.run("options.insertion_follows_playback", json!({"value": true})).unwrap();
            app.run("transport.locate", json!({"at": at})).unwrap();
            app.handle_transport(1.0 / 60.0);
            assert!(!app.engine.transport.recording, "located to {at}: the loop pass ends");
            assert!(app.is_playing() && app.play_loop.is_none(), "located to {at}: plays on, no loop");
            assert!((at..at + 4_800).contains(&app.engine.transport.position), "located to {at}");
            play_note(&mut app, at + 4_800);
            app.handle_transport(4.0);
            assert!(app.engine.transport.position > 384_000, "located to {at}: on past the loop end, no wrap");
            let stopped = app.engine.transport.position;
            app.run("transport.stop", json!({})).unwrap();
            app.handle_transport(1.0 / 60.0);
            assert_eq!(takes(&app), [(192_000, 384_000, 1)], "located to {at}: the loop take, with the note before the locate");
            assert_eq!(app.position(), stopped, "located to {at}: the insertion follows playback to the stop");
        }
    }

    /// Rewind, Return to Zero and Go to End during Loop Record end the loop pass at the press and
    /// stop the transport: a step before the press, at zero, at the end of the session.
    #[test]
    fn rewind_return_to_zero_and_go_to_end_during_loop_record_end_the_pass_and_stop() {
        for cmd in ["transport.rewind", "transport.rtz", "transport.go_to_end"] {
            let mut app = midi_loop_pass();
            let pressed = app.engine.transport.position;
            app.run(cmd, json!({})).unwrap();
            app.handle_transport(1.0 / 60.0);
            assert!(!app.engine.transport.recording && !app.is_playing(), "{cmd}: the loop pass ends and the transport stops");
            let expected = match cmd {
                "transport.rewind" => pressed - 48_000,
                "transport.rtz" => 0,
                _ => 1_008_000,
            };
            assert_eq!(app.position(), expected, "{cmd}");
            assert_eq!(takes(&app), [(192_000, 384_000, 1)], "{cmd}: the loop take");
        }
    }

    /// A marker recall during Loop Record moves only the edit selection: the loop goes on
    /// recording round its loop, and the insertion is at the marker after Stop.
    #[test]
    fn a_marker_recall_during_loop_record_moves_only_the_selection() {
        for follow in [false, true] {
            let mut app = midi_loop_pass();
            app.run("markers.add", json!({"at": 48_000, "number": 1})).unwrap();
            app.run("options.insertion_follows_playback", json!({"value": follow})).unwrap();
            app.run("markers.recall", json!({"number": 1})).unwrap();
            app.handle_transport(1.0 / 60.0);
            assert!(app.engine.transport.recording && app.play_loop.is_some(), "the loop goes on recording");
            app.handle_transport(4.0);
            assert!(app.engine.transport.recording, "still recording after a round");
            app.run("transport.stop", json!({})).unwrap();
            app.handle_transport(1.0 / 60.0);
            assert_eq!(app.position(), 48_000, "at the marker after Stop (insertion follows playback: {follow})");
            assert_eq!(takes(&app), [(192_000, 384_000, 1)], "the loop take");
        }
    }

    /// An audio take of a Loop Record pass ended by a locate is laid out as Stop at the press lays
    /// it out (the loop pass's own rules decide which rounds are kept and which is on the track),
    /// and the transport plays on in a line.
    #[test]
    fn an_audio_loop_take_ended_by_a_locate_is_laid_out_as_at_stop() {
        let layout = |locate: bool| {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
            let track = app.engine.session().tracks[0].id;
            // One round of the loop and a third of the next.
            let take = std::env::temp_dir().join(format!("soundcraft-loop-locate-take-{}-{locate}.wav", std::process::id()));
            let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
            std::fs::write(
                &take,
                craft_audio::encode(&craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 256_000]] }, &opts).unwrap(),
            )
            .unwrap();
            let looped = Range::new(192_000, 384_000);
            app.record_start = looped.start;
            app.take_plan = Some(soundcraft_engine::io::Recording {
                start: looped.start,
                pass: Some(looped.len()),
                punch: None,
                rate: 48_000,
                takes: vec![soundcraft_engine::io::Take { track, path: take.clone(), channels: 1 }],
            });
            app.start_play(looped.start, None, Some(looped));
            app.engine.transport.recording = true;
            app.handle_transport(5.0);
            if locate {
                app.run("transport.locate", json!({"at": 288_000})).unwrap();
                app.handle_transport(1.0 / 60.0);
                assert!(!app.engine.transport.recording && app.is_playing() && app.play_loop.is_none(), "the pass ends, playing on in a line");
            } else {
                app.run("transport.stop", json!({})).unwrap();
                app.handle_transport(1.0 / 60.0);
            }
            let _ = std::fs::remove_file(&take);
            let s = app.engine.session();
            let clips = s.track(track).unwrap().clips().iter().map(|c| (c.start, c.end())).collect::<Vec<_>>();
            (clips, s.tracks.len())
        };
        let at_stop = layout(false);
        assert!(!at_stop.0.is_empty(), "Stop keeps the take");
        assert_eq!(layout(true), at_stop);
    }

    /// A selection dragged during a pass that is punched out on the fly belongs to that pass:
    /// after Stop of the next pass, the insertion follows the transport.
    #[test]
    fn a_selection_kept_from_a_pass_punched_out_on_the_fly_is_not_the_next_ones() {
        let mut app = midi_pass();
        app.run("options.insertion_follows_playback", json!({"value": true})).unwrap();
        app.run("edit.select", json!({"start": 96_000, "end": 144_000})).unwrap();
        app.run("transport.record", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert!(!app.engine.transport.recording && app.is_playing(), "punched out, playing on");
        app.midi_inputs.as_ref().unwrap().feed().forgive_passes();
        app.run("transport.record", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert!(app.engine.transport.recording, "the next pass");
        app.handle_transport(0.25);
        let stopped = app.engine.transport.position;
        app.run("transport.stop", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert_eq!(app.engine.session().edit.selection, Range::point(stopped));
    }

    /// A MIDI pass recording into a selection from 192 000 to 384 000, half a second in, with a
    /// note played at 200 000.
    fn midi_punch_pass() -> SoundApp {
        use soundcraft_playback::midi::MidiInputs;
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"name": "Keys", "kind": "instrument", "format": "mono"})).unwrap();
        app.run("mix.record_arm", json!({"value": true})).unwrap();
        app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
        app.run("edit.select", json!({"start": 192_000, "end": 384_000})).unwrap();
        app.run("transport.record", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        app.handle_transport(0.5);
        assert!(app.engine.transport.recording && app.punch.is_some() && app.engine.transport.position > 200_000);
        play_note(&mut app, 200_000);
        app
    }

    /// A locate that ends a pass recording into a selection: the MIDI take ends at the press, not
    /// at the end of the selection.
    #[test]
    fn a_locate_ending_a_punch_pass_ends_the_midi_take_there() {
        let mut app = midi_punch_pass();
        let pressed = app.engine.transport.position;
        app.run("transport.locate", json!({"at": 48_000})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert!(!app.engine.transport.recording);
        assert_eq!(takes(&app), [(192_000, pressed, 1)], "one take, from the punch start to the press");
    }

    /// A locate that ends a pass recording into a selection drops the end the pass would have
    /// stopped at: the transport plays on from the new place, also past that end.
    #[test]
    fn a_locate_ending_a_punch_pass_plays_on_past_the_punch_end() {
        for at in [48_000, 480_000] {
            let mut app = midi_punch_pass();
            app.run("transport.locate", json!({"at": at})).unwrap();
            app.handle_transport(1.0 / 60.0);
            app.handle_transport(8.0);
            assert!(app.is_playing(), "located to {at}: the transport plays on");
            assert!(app.engine.transport.position > 384_000, "located to {at}: on past the punch end");
        }
    }

    /// A marker recall during a record pass moves only the edit selection: recording goes on, and
    /// the transport is at the marker after Stop.
    #[test]
    fn a_marker_recall_during_a_record_pass_moves_only_the_selection() {
        for follow in [false, true] {
            let mut app = midi_pass();
            app.run("markers.add", json!({"at": 96_000, "number": 1})).unwrap();
            app.run("options.insertion_follows_playback", json!({"value": follow})).unwrap();
            let pressed = app.engine.transport.position;
            app.run("markers.recall", json!({"number": 1})).unwrap();
            app.handle_transport(1.0 / 60.0);
            assert!(app.engine.transport.recording, "recording goes on");
            assert!(app.engine.transport.position >= pressed, "the transport stays on its way");
            app.handle_transport(0.5);
            let at = app.engine.transport.position - 4_800;
            play_note(&mut app, at);
            let stopped = app.engine.transport.position;
            app.run("transport.stop", json!({})).unwrap();
            app.handle_transport(1.0 / 60.0);
            assert_eq!(app.position(), 96_000, "at the marker after Stop (insertion follows playback: {follow})");
            assert_eq!(takes(&app), [(192_000, stopped, 2)], "one take, to the Stop");
        }
    }

    /// Rewind, Fast Forward or Return to Zero and a marker recall handled in the same frame (a
    /// control client's batch) keep their order: a recall after the command that ended the
    /// pass and stopped the transport puts the insertion and the transport at the marker, and one
    /// before it is overridden by the stop, as when they come in separate frames.
    #[test]
    fn a_marker_recall_after_a_stopping_locate_in_the_same_frame_is_kept() {
        for cmd in ["transport.rewind", "transport.fast_forward", "transport.rtz"] {
            for recall_first in [false, true] {
                let mut app = midi_pass();
                app.run("markers.add", json!({"at": 96_000, "number": 1})).unwrap();
                app.run("options.insertion_follows_playback", json!({"value": true})).unwrap();
                let pressed = app.engine.transport.position;
                if recall_first {
                    app.run("markers.recall", json!({"number": 1})).unwrap();
                }
                app.run(cmd, json!({})).unwrap();
                if !recall_first {
                    app.run("markers.recall", json!({"number": 1})).unwrap();
                }
                app.handle_transport(1.0 / 60.0);
                assert!(!app.engine.transport.recording && !app.is_playing(), "{cmd}: the pass ends and the transport stops");
                let expected = match (recall_first, cmd) {
                    (false, _) => 96_000,
                    (true, "transport.rewind") => pressed - 48_000,
                    (true, "transport.fast_forward") => pressed + 48_000,
                    (true, _) => 0,
                };
                let order = if recall_first { "recall, then the command" } else { "the command, then recall" };
                assert_eq!(app.engine.session().edit.selection, Range::point(expected), "{cmd}, {order}: the insertion");
                assert_eq!(app.position(), expected, "{cmd}, {order}: the transport");
            }
        }
    }

    /// Recalling a memory location without a place (kind `none`) during a record pass changes
    /// nothing: recording goes on, and with Insertion Follows Playback on the insertion is where
    /// the transport stopped after Stop, as if nothing had been recalled.
    #[test]
    fn a_location_without_a_place_recalled_during_a_record_pass_leaves_the_insertion_to_playback() {
        let mut app = midi_pass();
        app.run("markers.add", json!({"at": 96_000, "number": 1, "kind": "none"})).unwrap();
        app.run("options.insertion_follows_playback", json!({"value": true})).unwrap();
        app.run("markers.recall", json!({"number": 1})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert!(app.engine.transport.recording, "recording goes on");
        app.handle_transport(0.25);
        let stopped = app.engine.transport.position;
        app.run("transport.stop", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert_eq!(app.engine.session().edit.selection, Range::point(stopped), "the insertion follows playback");
    }

    /// The keys that move the insertion to the previous or next clip edge (L and ' in keyboard
    /// focus) and the MIDI keyboard's step input move the insertion as Tab does: during a record
    /// pass recording goes on, the transport stays on its way, and the insertion is there after
    /// Stop.
    #[test]
    fn clip_edge_keys_and_step_input_during_a_record_pass_move_only_the_insertion() {
        for how in ["next clip edge", "previous clip edge", "step input"] {
            let mut app = midi_pass();
            let t = app.engine.session().tracks[0].id;
            app.run("options.insertion_follows_playback", json!({"value": true})).unwrap();
            let clip = app.run("midi.new_clip", json!({"track": t.0, "start": 48_000, "end": 96_000})).unwrap()["clip"].as_u64().unwrap();
            app.run("midi.new_clip", json!({"track": t.0, "start": 480_000, "end": 528_000})).unwrap();
            app.run("edit.select", json!({"tracks": [t.0], "start": 240_000, "end": 240_000, "exact": true})).unwrap();
            let pressed = app.engine.transport.position;
            let want = match how {
                "next clip edge" => {
                    crate::shortcuts::tab_clip(&mut app, false);
                    480_000
                }
                "previous clip edge" => {
                    crate::shortcuts::tab_clip(&mut app, true);
                    96_000
                }
                _ => {
                    crate::panels::windows::step_input(&mut app, soundcraft_model::ClipId(clip), 60);
                    app.engine.session().edit.selection.start
                }
            };
            assert_ne!(want, 240_000, "{how}: the insertion moved");
            app.handle_transport(1.0 / 60.0);
            assert!(app.engine.transport.recording, "{how}: recording goes on");
            assert!(app.engine.transport.position >= pressed, "{how}: the transport stays on its way");
            app.run("transport.stop", json!({})).unwrap();
            app.handle_transport(1.0 / 60.0);
            assert_eq!(app.engine.session().edit.selection, Range::point(want), "{how}: the insertion is there after Stop");
        }
    }

    /// With Insertion Follows Playback on, a selection made in the track area during a record
    /// pass (a drag) is kept after Stop; a pass with no selection change leaves the insertion
    /// where the transport stopped.
    #[test]
    fn a_selection_made_during_a_record_pass_is_kept_after_stop() {
        for drag in [true, false] {
            let mut app = midi_pass();
            app.run("options.insertion_follows_playback", json!({"value": true})).unwrap();
            if drag {
                app.run("edit.select", json!({"start": 96_000, "end": 144_000})).unwrap();
            }
            app.handle_transport(0.25);
            assert!(app.engine.transport.recording, "recording goes on");
            let stopped = app.engine.transport.position;
            app.run("transport.stop", json!({})).unwrap();
            app.handle_transport(1.0 / 60.0);
            let expected = if drag { Range::new(96_000, 144_000) } else { Range::point(stopped) };
            assert_eq!(app.engine.session().edit.selection, expected, "selection made during the pass: {drag}");
        }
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

    /// A long take (2^23 samples) that Return to Zero, Rewind or Fast Forward ends plays from its
    /// file, as after Stop: the transport stops before the take is placed. One that a locate ends
    /// is read into memory, since the transport plays on. Each take is cut at the press.
    #[test]
    fn a_long_take_ended_by_a_stopping_locate_streams() {
        let take = std::env::temp_dir().join(format!("soundcraft-long-locate-take-{}.wav", std::process::id()));
        let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
        let long = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 1 << 23]] };
        std::fs::write(&take, craft_audio::encode(&long, &opts).unwrap()).unwrap();
        drop(long);
        for (request, stops) in [
            (TransportRequest::ReturnToZero, true),
            (TransportRequest::Step(48_000), true),
            (TransportRequest::Step(144_000), true),
            (TransportRequest::Locate(0), false),
        ] {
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
            app.handle_transport(2.0);
            let pressed = app.engine.transport.position;
            app.engine.transport_requests.push(request.clone());
            app.handle_transport(0.0);
            assert_eq!(app.is_playing(), !stops, "{request:?}");
            let s = app.engine.session();
            let src = s.sources.last().expect("the take is placed");
            let streamed = soundcraft_mix::streamed(s.pool.get(src.id).unwrap()).is_some();
            assert_eq!(streamed, stops, "{request:?}");
            assert_eq!(src.frames, 1 << 23, "{request:?}: the whole file is the source");
            let clips: Vec<_> = s.tracks[0].clips().iter().map(|c| (c.start, c.end())).collect();
            assert_eq!(clips, [(0, pressed)], "{request:?}: cut at the press");
        }
        let _ = std::fs::remove_file(&take);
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
