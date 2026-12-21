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

/// The status of a loop recording that placed no audio clip. A take file that could not be read
/// or decoded is reported as such, with its error; only a take that was read and stopped before
/// the middle of its first pass is reported as discarded, as stopped before the loop start when
/// it stopped in the pre-roll (`in_pre_roll`).
fn loop_take_not_placed(load_errors: &[String], in_pre_roll: bool) -> String {
    match load_errors.first() {
        Some(err) => format!("{} ({err})", crate::localization::text("Loop take not placed: its recorded file could not be read")),
        None if in_pre_roll => crate::localization::text("Loop take discarded: recording stopped before the loop start").into(),
        None => crate::localization::text("Loop take discarded: recording stopped before the middle of the first pass").into(),
    }
}

/// The status of a loop recording that placed its takes: how many (one per pass), and what went
/// wrong on the way, with the first error of each kind: a take file that could not be read (a
/// track's take is missing, or ends early), and a take that could not be written to a file of
/// its own (it is kept in memory until the session is saved).
fn loop_takes_placed(placed: &soundcraft_engine::io::PlacedRecording) -> String {
    let mut status = crate::localized_format!("Loop-recorded {} take(s)", placed.loop_takes);
    if let Some(err) = placed.load_errors.first() {
        let what = crate::localization::text("a recorded file could not be read, so a take is missing or ends early");
        status = format!("{status}; {what} ({err})");
    }
    if let Some(err) = placed.write_errors.first() {
        let what = crate::localization::text("a take could not be written to disk and is kept in memory until the session is saved");
        status = format!("{status}; {what} ({err})");
    }
    status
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
        self.begin_recording(takes);
    }

    /// Start the record pass that captures `takes` (none for a MIDI-only pass): punch in at the
    /// playhead while playing, or play from the pre-roll into the selection (looped when loop
    /// recording).
    fn begin_recording(&mut self, takes: Vec<soundcraft_engine::io::Take>) {
        self.lost_shown = 0;
        self.begin_midi_take();
        if let Some(p) = &self.player {
            p.set_recording(true);
        }
        let already_playing = self.is_playing();
        self.engine.transport.recording = true;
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
        let sel = e.selection;
        let (pre, post) = if e.pre_post_roll { (e.pre_roll, e.post_roll) } else { (0, 0) };
        let from = (sel.start - pre).max(0);
        // Loop recording needs a selection the transport will loop: one too short for that is
        // recorded as a punch, like any other selection. Pre-roll plays once, before the first
        // pass, and the passes start at the selection.
        if e.loop_record && !sel.is_empty() && soundcraft_playback::loops(sel) {
            self.record_start = from;
            self.punch = Some(sel);
            // Armed tracks play their clips through the pre-roll; every round after it is
            // inside the loop.
            if let Some(p) = &self.player {
                p.set_punch(self.punch);
            }
            self.start_play(from, None, Some(sel));
            self.plan_recording(takes, Some(sel.len()));
        } else {
            // Record into the selection when there is one (punch), with pre/post-roll if enabled;
            // the take is trimmed back to the punch range afterwards.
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
        let new_playlists = self.ui.loop_record_new_playlists;
        self.take_plan = Some(soundcraft_engine::io::Recording { start: self.record_start, pass, punch: self.punch, rate, takes, new_playlists });
        if let Some(root) = self.autosave_dir.clone() {
            self.queue_autosave(root);
        }
    }

    /// Arm the input for the record-enabled tracks; a session never saved records into its
    /// autosave folder. Returns the takes it records.
    fn arm_recorder(&mut self) -> Result<Vec<soundcraft_engine::io::Take>, String> {
        let unsaved_dir = self.unsaved_media_dir()?;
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
        let plan = plan.unwrap_or_else(|| soundcraft_engine::io::Recording {
            start: self.record_start,
            pass: None,
            punch: self.punch,
            rate: 0,
            takes: Vec::new(),
            new_playlists: self.ui.loop_record_new_playlists,
        });
        // A loop take stopped before the middle of its first pass is discarded.
        let loop_audio = plan.pass.is_some() && !takes.is_empty();
        let mut placed = soundcraft_engine::io::finish_recording(&mut self.engine, &plan, takes);
        // The audio engine may have confirmed the pass while the audio takes were finished: the
        // stop position and what the user is told go by one answer.
        let midi_confirmed = midi_confirmed || self.midi_pass_stopped_at(midi_pass).is_some();
        // MIDI goes where the audio of the pass goes: the loop, the punch range, or all of it. A
        // pass punched in while a loop was playing went on round that loop.
        let midi_loop = match plan.pass {
            Some(len) => {
                let start = plan.punch.map_or(plan.start, |range| range.start);
                Some(Range::new(start, start.saturating_add(len)))
            }
            None => self.play_loop,
        };
        // A loop pass stopped somewhere inside the loop: where, the audio engine said with its
        // confirmation, in step with the rounds it wrote into the take. Its position now may be
        // a round further on; without the confirmation there is no position to trust, and the
        // keys still down are held to the end of the loop (the take is reported as incomplete).
        let midi_start = self.record_start.saturating_sub(std::mem::take(&mut self.record_heard_lag)).max(0);
        let (midi_range, midi_kind) =
            super::midi::midi_take_span(midi_loop, plan.punch, midi_start, stopped_at, self.midi_pass_stopped_at(midi_pass));
        let (midi_clips, midi_problem) = self.finish_midi_take(midi_range, !placed.clips.is_empty(), midi_confirmed, midi_kind);
        // The MIDI of the pass has joined the "Record" step; the new playlists of a loop
        // recording follow as a step of their own, which the first Undo takes back.
        soundcraft_engine::io::add_loop_playlists(&mut self.engine, &mut placed);
        let ids = &placed.clips;
        self.ui.status = if plan.pass.is_some() && midi_clips == 0 {
            if ids.is_empty() && loop_audio {
                // Every position after the pre-roll is inside the loop.
                loop_take_not_placed(&placed.load_errors, plan.punch.is_some_and(|p| stopped_at < p.start))
            } else {
                loop_takes_placed(&placed)
            }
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
                TransportRequest::Record => {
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
                        self.start_recording();
                    }
                }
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
            new_playlists: false,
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

    /// Loop Record goes by Create New Playlists when Loop Recording as it is when recording
    /// starts: off, the takes stay off the playlists but the last one, on the track's playlist,
    /// and one Undo takes the recording back; on, each take but the last is also copied to a new
    /// playlist, as a second step that the first Undo takes back alone. The playlist that was
    /// active stays active either way, and the status counts the takes.
    #[test]
    fn loop_record_follows_the_new_playlists_preference() {
        for new_playlists in [false, true] {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
            let track = app.engine.session().tracks[0].id;
            let dir = std::env::temp_dir().join(format!("soundcraft-loop-pref-{new_playlists}-{}", std::process::id()));
            let take = dir.join("Audio Files/Take_01.wav");
            std::fs::create_dir_all(take.parent().unwrap()).unwrap();
            let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
            let three_passes = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 3 * 4_800]] };
            std::fs::write(&take, craft_audio::encode(&three_passes, &opts).unwrap()).unwrap();
            app.ui.loop_record_new_playlists = new_playlists;
            app.record_start = 48_000;
            app.punch = Some(Range { start: 48_000, end: 52_800 });
            app.plan_recording(vec![soundcraft_engine::io::Take { track, path: take.clone(), channels: 1 }], Some(4_800));
            // A change while recording is for the next recording.
            app.ui.loop_record_new_playlists = !new_playlists;
            app.engine.transport.recording = true;
            let steps = app.engine.undo_history().len();
            app.finish_recording();
            let t = app.engine.session().track(track).unwrap();
            assert_eq!(t.active_playlist, 0, "the main playlist stays active");
            assert_eq!(t.playlists.len(), if new_playlists { 3 } else { 1 }, "the main playlist and one per earlier take");
            assert_eq!(t.clips().len(), 1, "the last take, on the main playlist");
            assert!(app.ui.status.contains('3'), "three takes: {}", app.ui.status);
            let added: Vec<_> = app.engine.undo_history()[steps..].to_vec();
            assert_eq!(added, if new_playlists { vec!["Record", "New Playlists"] } else { vec!["Record"] });
            if new_playlists {
                app.run("edit.undo", json!({})).unwrap();
                let t = app.engine.session().track(track).unwrap();
                assert_eq!((t.playlists.len(), t.clips().len()), (1, 1), "the first undo removes just the new playlists");
            }
            app.run("edit.undo", json!({})).unwrap();
            assert!(app.engine.session().track(track).unwrap().clips().is_empty(), "then the recording is undone");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// Loop Record plays the armed tracks' clips through the pre-roll, as a punch does: the
    /// player gets the loop as its punch range, so before the loop starts an armed track with a
    /// clip there is heard, not silenced (or replaced by its input).
    #[test]
    fn an_armed_track_plays_its_clip_through_the_loop_record_pre_roll() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        // A quiet clip over the first four seconds, placed as an earlier take.
        let clip = std::env::temp_dir().join(format!("soundcraft-loop-pre-roll-clip-{}.wav", std::process::id()));
        let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
        let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.001; 192_000]] };
        std::fs::write(&clip, craft_audio::encode(&buf, &opts).unwrap()).unwrap();
        app.take_plan = Some(soundcraft_engine::io::Recording {
            start: 0,
            pass: None,
            punch: None,
            rate: 48_000,
            takes: vec![soundcraft_engine::io::Take { track, path: clip.clone(), channels: 1 }],
            new_playlists: false,
        });
        app.engine.transport.recording = true;
        app.finish_recording();
        assert_eq!(app.engine.session().track(track).unwrap().clips().len(), 1, "the earlier take is placed");
        // Loop 3 s..4 s after 2 s of pre-roll, with the track armed and no input open.
        app.run("mix.record_arm", json!({"tracks": [track], "value": true})).unwrap();
        app.run("edit.select", json!({"start": 144_000, "end": 192_000})).unwrap();
        app.run("options.loop_record", json!({"value": true})).unwrap();
        app.run("options.pre_post_roll", json!({"value": true})).unwrap();
        app.engine.session_mut().edit.pre_roll = 96_000;
        app.player = Some(soundcraft_playback::Player::new(app.engine.session_arc()));
        app.begin_recording(Vec::new());
        assert_eq!(app.punch, Some(Range { start: 144_000, end: 192_000 }));
        let player = app.player.as_ref().unwrap();
        let mut heard = 0.0f32;
        for _ in 0..50 {
            std::thread::sleep(std::time::Duration::from_millis(10));
            if player.position() >= 140_000 {
                break;
            }
            heard = heard.max(player.meters().tracks.get(&track).map_or(0.0, |m| m.peak[0]));
        }
        player.stop();
        let _ = std::fs::remove_file(&clip);
        assert!(heard > 0.000_1, "the armed track's clip is heard in the pre-roll (peak {heard})");
    }

    /// A loop recording that placed its takes still says what went wrong on the way: a track whose
    /// take file could not be read, and a take that could not be written to disk (kept in memory
    /// until the session is saved). The count is one per pass, not per track or file.
    #[test]
    fn a_loop_recording_reports_a_failed_track_and_an_unwritten_take() {
        let dir = std::env::temp_dir().join(format!("soundcraft-loop-partial-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let audio_files = dir.join("Audio Files");
        std::fs::create_dir_all(&audio_files).unwrap();
        // Three passes on the first track; the second track's file is missing. `lock` runs while
        // the takes are placed.
        let finish = |name: &str, lock: &dyn Fn(bool)| {
            let take = audio_files.join(name);
            let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
            let three_passes = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 3 * 4_800]] };
            std::fs::write(&take, craft_audio::encode(&three_passes, &opts).unwrap()).unwrap();
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.run("track.new", json!({"count": 2, "format": "mono"})).unwrap();
            let tracks: Vec<_> = app.engine.session().tracks.iter().map(|t| t.id).collect();
            app.record_start = 48_000;
            app.punch = Some(Range { start: 48_000, end: 52_800 });
            let takes = vec![
                soundcraft_engine::io::Take { track: tracks[0], path: take, channels: 1 },
                soundcraft_engine::io::Take { track: tracks[1], path: audio_files.join("Gtr_01.wav"), channels: 1 },
            ];
            app.plan_recording(takes, Some(4_800));
            app.engine.transport.recording = true;
            lock(true);
            app.finish_recording();
            lock(false);
            assert_eq!(app.engine.session().track(tracks[0]).unwrap().clips().len(), 1, "the first track's last take is placed");
            app.ui.status.clone()
        };
        let status = finish("Vox_01.wav", &|_| {});
        assert!(status.starts_with("Loop-recorded 3 take(s)"), "three passes, counted once: {status}");
        assert!(status.contains("could not be read") && status.contains("Gtr_01.wav"), "the failed track's file is named: {status}");
        assert!(!status.contains("kept in memory"), "{status}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let lock = |on: bool| {
                std::fs::set_permissions(&audio_files, std::fs::Permissions::from_mode(if on { 0o555 } else { 0o755 })).unwrap();
            };
            lock(true);
            // (a user who writes anywhere, such as root, can't be kept from writing the takes)
            let writes_anyway = std::fs::write(audio_files.join("probe"), b"").is_ok();
            lock(false);
            if !writes_anyway {
                let status = finish("Vox_02.wav", &lock);
                assert!(status.starts_with("Loop-recorded 3 take(s)"), "{status}");
                assert!(status.contains("kept in memory until the session is saved"), "the unwritten takes are reported: {status}");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A loop recording that placed no clip says why: a take file that could not be read is
    /// reported as a load failure, even when recording went past the middle of the first pass;
    /// only a take that was read and stopped before that middle is reported as discarded, as
    /// stopped before the loop start when it stopped in the pre-roll.
    #[test]
    fn a_loop_take_that_fails_to_load_is_not_reported_as_an_early_stop() {
        let dir = std::env::temp_dir().join(format!("soundcraft-loop-status-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let wav = |path: &std::path::Path, frames: usize| {
            let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
            let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; frames]] };
            std::fs::write(path, craft_audio::encode(&buf, &opts).unwrap()).unwrap();
        };
        let finish = |path: std::path::PathBuf, stopped_at: i64| {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
            let track = app.engine.session().tracks[0].id;
            let undo_before = app.engine.undo_label().map(str::to_string);
            // Loop 48 000..96 000 after one second of pre-roll.
            app.record_start = 0;
            app.take_plan = Some(soundcraft_engine::io::Recording {
                start: 0,
                pass: Some(48_000),
                punch: Some(Range { start: 48_000, end: 96_000 }),
                rate: 48_000,
                takes: vec![soundcraft_engine::io::Take { track, path, channels: 1 }],
                new_playlists: false,
            });
            app.engine.transport.recording = true;
            app.engine.transport.position = stopped_at;
            app.finish_recording();
            assert!(app.engine.session().track(track).unwrap().clips().is_empty(), "no clip is placed");
            assert_eq!(app.engine.undo_label().map(str::to_string), undo_before, "nothing to undo");
            app.ui.status.clone()
        };
        let discarded = "Loop take discarded: recording stopped before the middle of the first pass";
        let in_pre_roll = "Loop take discarded: recording stopped before the loop start";
        let not_loaded = "Loop take not placed: its recorded file could not be read";
        // Stopped halfway through the pre-roll: discarded, before the loop start.
        let pre_roll = dir.join("pre-roll.wav");
        wav(&pre_roll, 24_000);
        assert_eq!(finish(pre_roll, 24_000), in_pre_roll);
        // Stopped a quarter of the way into the first pass: discarded, before its middle.
        let early = dir.join("early.wav");
        wav(&early, 60_000);
        assert_eq!(finish(early, 60_000), discarded);
        // Stopped past the middle of the first pass, but the file is missing or is not audio.
        let status = finish(dir.join("missing.wav"), 80_000);
        assert!(status.starts_with(not_loaded), "{status}");
        assert!(status.contains("missing.wav"), "the error names the file: {status}");
        let garbage = dir.join("garbage.wav");
        std::fs::write(&garbage, vec![0x5a_u8; 4_096]).unwrap();
        let status = finish(garbage, 80_000);
        assert!(status.starts_with(not_loaded), "{status}");
        assert!(!status.contains("discarded"), "{status}");
        let _ = std::fs::remove_dir_all(&dir);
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
                new_playlists: false,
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

    /// A loop take as long as the engine plays from disk (2^23 samples) does so once Stop places
    /// it, from its own take file; the shorter last take of the same recording is read into memory.
    #[test]
    fn a_long_loop_take_streams_after_stop() {
        const PASS: usize = 1 << 23;
        let dir = std::env::temp_dir().join(format!("soundcraft-long-loop-take-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let take = dir.join("Audio Files/Take_01.wav");
        std::fs::create_dir_all(take.parent().unwrap()).unwrap();
        let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
        // One whole pass, and a last one stopped past its middle.
        let long = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; PASS + PASS * 3 / 4]] };
        std::fs::write(&take, craft_audio::encode(&long, &opts).unwrap()).unwrap();
        drop(long);
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        let pass = PASS as Samples;
        app.record_start = 0;
        app.punch = Some(Range { start: 0, end: pass });
        app.plan_recording(vec![soundcraft_engine::io::Take { track, path: take.clone(), channels: 1 }], Some(pass));
        app.start_play(0, None, None);
        app.engine.transport.recording = true;
        app.engine.transport_requests.push(TransportRequest::Stop);
        app.handle_transport(1.0 / 60.0);
        assert!(!app.is_playing());
        let s = app.engine.session();
        let takes: Vec<_> =
            s.sources.iter().map(|x| (x.name.as_str(), soundcraft_mix::streamed(s.pool.get(x.id).unwrap()).is_some(), x.frames)).collect();
        assert_eq!(takes, [("Take_01-01", true, PASS as u64), ("Take_01-02", false, (PASS * 3 / 4) as u64)]);
        assert!(s.sources.iter().all(|x| !x.unsaved && std::path::Path::new(&x.path).is_file()), "each take is a file of its own");
        let clips: Vec<_> = s.tracks[0].clips().iter().map(|c| (c.name.as_str(), c.start, c.end())).collect();
        assert_eq!(clips, [("Take_01-02", 0, pass * 3 / 4)], "the last take is on the track");
        assert!(app.ui.status.contains('2'), "two takes: {}", app.ui.status);
        let _ = std::fs::remove_dir_all(&dir);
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
            new_playlists: false,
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
