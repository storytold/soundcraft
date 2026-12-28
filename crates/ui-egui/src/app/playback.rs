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

/// How a record pass runs: punched in where the transport already plays, round a looped
/// selection, or in a line from `from` (one pre-roll early when Pre/Post-Roll is on) that keeps
/// only the `punch` range when it has one and stops at `end` when it has one.
enum PassLayout {
    OnTheFly,
    Loop(Range),
    Line { from: Samples, punch: Option<Range>, end: Option<Samples> },
}

impl PassLayout {
    /// The part of the pass its audio takes keep, in session frames from the start of playback,
    /// with its length (`None`: up to Stop); `None` when they keep all of it.
    fn kept(&self) -> Option<(Samples, Option<Samples>)> {
        match *self {
            PassLayout::Line { from, punch: Some(p), .. } => Some((p.start - from, (p.end != Samples::MAX).then(|| p.len()))),
            _ => None,
        }
    }
}

/// The input frames a take keeps for `from` session frames on (`len` of them, or all the rest),
/// with the input at `input_rate` and the session at `session_rate`.
fn take_window(from: Samples, len: Option<Samples>, input_rate: u32, session_rate: u32) -> soundcraft_playback::record::Window {
    let frames = |n: Samples| {
        let n = u128::try_from(n.max(0)).unwrap_or(0) * u128::from(input_rate) / u128::from(session_rate.max(1));
        u64::try_from(n).unwrap_or(u64::MAX)
    };
    soundcraft_playback::record::Window { from: frames(from), len: len.map(frames) }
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

    /// The transport is about to be moved: under a record pass, which goes on recording, keep how
    /// far it had got.
    fn note_pass_move(&mut self) {
        if self.engine.transport.recording {
            let at = super::midi::pass_stop(self.player.as_ref().map(|p| p.position()), self.engine.transport.position);
            self.pass_moved = Some(self.pass_moved.map_or(at, |far| far.max(at)));
        }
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
        let layout = self.pass_layout();
        let takes = if audio_tracks {
            // An audio track is record-enabled: its audio has to be recordable. A pass that would
            // quietly record only the MIDI tracks is refused, with the reason.
            match self.arm_recorder(layout.kept()) {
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
        self.engine.transport.recording = true;
        self.record_heard_lag = 0;
        self.pass_moved = None;
        match layout {
            PassLayout::OnTheFly => {
                // Punch in on the fly at the current playhead. The player hears it one output
                // latency later: MIDI played from the press on is heard from that much before it.
                self.record_start = self.position();
                let rate = self.engine.session().sample_rate.hz();
                self.record_heard_lag = self.player.as_ref().map_or(0, |p| p.heard_lag(rate));
                self.punch = None;
                self.plan_recording(takes, self.record_start, None);
            }
            PassLayout::Loop(sel) => {
                self.record_start = sel.start;
                self.punch = None;
                self.start_play(sel.start, None, Some(sel));
                self.plan_recording(takes, sel.start, Some(sel.len()));
            }
            PassLayout::Line { from, punch, end } => {
                self.record_start = from;
                self.punch = punch;
                // Armed tracks play their clips through the pre- and post-roll.
                if let Some(p) = &self.player {
                    p.set_punch(self.punch);
                }
                self.start_play(from, end, None);
                // The take files start at the punch-in: the recorder keeps nothing before it.
                self.plan_recording(takes, punch.map_or(from, |p| p.start), None);
            }
        }
    }

    /// How a pass started now runs, from the transport and the selection.
    fn pass_layout(&self) -> PassLayout {
        if self.is_playing() {
            return PassLayout::OnTheFly;
        }
        let e = &self.engine.session().edit;
        let sel = e.selection;
        // Loop recording needs a selection the transport will loop: one too short for that is
        // recorded as a punch, like any other selection.
        if e.loop_record && !sel.is_empty() && soundcraft_playback::loops(sel) {
            return PassLayout::Loop(sel);
        }
        // Record into the selection when there is one (punch), with pre/post-roll if enabled.
        // From an insertion point the pre-roll only plays too: recording starts at the insertion
        // point and runs to Stop.
        let (pre, post) = if e.pre_post_roll { (e.pre_roll, e.post_roll) } else { (0, 0) };
        let from = (sel.start - pre).max(0);
        let punch = if !sel.is_empty() { Some(sel) } else { (from < sel.start).then(|| Range::new(sel.start, Samples::MAX)) };
        let end = (!sel.is_empty()).then_some(sel.end + post);
        PassLayout::Line { from, punch, end }
    }

    /// Remember where the armed `takes` go (their files start at `start`, and split into passes
    /// of `pass` when loop recording) and autosave that plan with the session.
    fn plan_recording(&mut self, takes: Vec<soundcraft_engine::io::Take>, start: Samples, pass: Option<Samples>) {
        let rate = self.recorder.as_ref().map_or(0, |r| r.sample_rate);
        self.take_plan = Some(soundcraft_engine::io::Recording { start, pass, punch: self.punch, rate, takes });
        if let Some(root) = self.autosave_dir.clone() {
            self.queue_autosave(root);
        }
    }

    /// Arm the input for the record-enabled tracks, keeping only the `kept` part of the pass
    /// (session frames from the start of playback; all of it for `None`); a session never saved
    /// records into its autosave folder. Returns the takes it records.
    fn arm_recorder(&mut self, kept: Option<(Samples, Option<Samples>)>) -> Result<Vec<soundcraft_engine::io::Take>, String> {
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
        let window = kept.map_or_else(Default::default, |(from, len)| take_window(from, len, r.sample_rate, self.engine.session().sample_rate.hz()));
        r.arm(plan, files, window)?;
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
        self.engine.transport.recording = false;
        // Where the pass ended: the audio engine's own position is the freshest. Read before the
        // waits below: after a punch-out playback goes on meanwhile.
        let engine_at = self.player.as_ref().map(|p| p.position());
        let stopped_at = super::midi::pass_stop(engine_at, self.engine.transport.position);
        let moved = self.pass_moved.take();
        // How far the pass got: the stop, unless the transport was moved back under it.
        let reached = moved.map_or(stopped_at, |far| far.max(stopped_at));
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
        let plan = plan.unwrap_or_else(|| soundcraft_engine::io::Recording {
            start: self.record_start,
            pass: None,
            punch: self.punch,
            rate: 0,
            takes: Vec::new(),
        });
        let tracks = takes.len().max(1);
        // A punch keeps no audio past where the transport stopped. The input starts taking in
        // before playback does, so a take holds a little more than was played: going by its
        // length alone, it would run past the stop. Stopped before the punch-in, the pass
        // recorded nothing: the punch is empty, nothing is placed, and the take files go.
        // Not so when the transport was moved during the pass (the stop then says nothing about
        // what was recorded), nor for loop passes (the last round's stop would cut every round):
        // those keep the whole punch range.
        let cut_at_stop = moved.is_none() && plan.pass.is_none();
        let punch = plan.punch.map(|p| if cut_at_stop { Range::new(p.start, p.end.min(stopped_at).max(p.start)) } else { p });
        let placed = soundcraft_engine::io::Recording { punch, ..plan.clone() };
        let ids = soundcraft_engine::io::finish_recording(&mut self.engine, &placed, takes);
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
        // A pass in a line stopped while playback goes on (Record pressed again) ends there too,
        // not where the playhead has got to since.
        let midi_start = self.record_start.saturating_sub(std::mem::take(&mut self.record_heard_lag)).max(0);
        // A pass in a line whose transport was moved ends where it got furthest, not at the
        // position the audio engine confirmed, which is where the transport was moved to.
        let confirmed_stop = self.midi_pass_stopped_at(midi_pass).filter(|_| moved.is_none() || midi_loop.is_some());
        let (midi_range, midi_kind) = super::midi::midi_take_span(midi_loop, plan.punch, midi_start, reached, confirmed_stop);
        let (midi_clips, midi_problem) = self.finish_midi_take(midi_range, plan.punch.map(|p| p.end), !ids.is_empty(), midi_confirmed, midi_kind);
        self.ui.status = if plan.pass.is_some() && midi_clips == 0 {
            crate::localized_format!("Loop-recorded {} take(s)", ids.len() / tracks)
        } else if ids.is_empty() && midi_clips == 0 && plan.punch.is_some_and(|p| reached <= p.start) {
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
        self.note_pass_move();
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
                    self.pass_moved = None;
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
                    self.note_pass_move();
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
                TransportRequest::Locate(at) => {
                    self.note_pass_move();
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
                TransportRequest::PlaySelection => {
                    // A range plays once and stops at its end; an insertion point plays on from
                    // there, as Play does.
                    let sel = self.engine.session().edit.selection;
                    let end = (!sel.is_empty()).then_some(sel.end);
                    self.note_pass_move();
                    self.start_play(sel.start, end, None);
                }
                TransportRequest::HalfSpeed => {
                    if let Some(p) = &self.player {
                        p.set_speed(0.5);
                    }
                    self.play_from_selection();
                }
                TransportRequest::Scrub(at) => {
                    self.note_pass_move();
                    self.engine.transport.position = at;
                }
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

    /// A pass with pre-roll from an insertion point writes only what follows the insertion point
    /// into its take file. A long take (2^23 samples) then plays from that file after Stop: its
    /// length comes from the file's header, and its clip starts at the file's first frame, at the
    /// insertion point, and ends at the Stop.
    #[test]
    fn a_long_take_from_an_insertion_point_with_pre_roll_streams_from_its_first_frame() {
        use soundcraft_playback::midi::MidiInputs;
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"name": "Mic", "format": "mono"})).unwrap();
        app.run("track.new", json!({"name": "Keys", "kind": "instrument", "format": "mono"})).unwrap();
        let (mic, keys) = (app.engine.session().tracks[0].id, app.engine.session().tracks[1].id);
        app.run("mix.record_arm", json!({"tracks": [keys.0], "value": true})).unwrap();
        app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
        app.run("options.pre_post_roll", json!({"value": true})).unwrap();
        app.engine.session_mut().edit.pre_roll = 48_000;
        let (insertion, stop) = (144_000, 336_000);
        app.run("edit.select", json!({"start": insertion, "end": insertion})).unwrap();
        let take = take_file("preroll-long-take", 1 << 23);
        record_pass(&mut app, mic, &take, &[], stop);
        let s = app.engine.session();
        let src = s.sources.last().expect("the take is placed");
        assert!(soundcraft_mix::streamed(s.pool.get(src.id).unwrap()).is_some(), "the take plays from its file");
        assert_eq!(src.frames, 1 << 23, "its length is the file's");
        let clips: Vec<_> = s.track(mic).unwrap().clips().iter().map(|c| (c.start, c.end(), c.content.clone())).collect();
        assert_eq!(clips.len(), 1, "{clips:?}");
        assert_eq!(clips[0].0, insertion, "the take starts at the insertion point");
        assert!(clips[0].1.abs_diff(stop) <= 1, "and ends at the Stop: {}", clips[0].1);
        assert!(matches!(clips[0].2, soundcraft_model::ClipContent::Audio { offset: 0, .. }), "from the file's first frame");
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

    /// A mono WAV take of `frames` samples at 48 kHz, as the recorder leaves it.
    fn take_file(name: &str, frames: usize) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("soundcraft-{name}-{}.wav", std::process::id()));
        let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
        let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; frames]] };
        std::fs::write(&path, craft_audio::encode(&audio, &opts).unwrap()).unwrap();
        path
    }

    /// Record from where the transport is now to `stop`, with `take` as the audio track's take
    /// file and `notes` (note-ons, each released 2 400 samples later) played on the MIDI input.
    fn record_pass(app: &mut SoundApp, audio: TrackId, take: &std::path::Path, notes: &[Samples], stop: Samples) {
        use soundcraft_playback::midi::RecordedMidi;
        app.run("transport.record", json!({})).unwrap();
        app.handle_transport(0.0);
        assert!(app.engine.transport.recording);
        if let Some(plan) = &mut app.take_plan {
            plan.takes.push(soundcraft_engine::io::Take { track: audio, path: take.to_path_buf(), channels: 1 });
        }
        for &at in notes {
            app.midi_take.push(RecordedMidi { at, port: 0, status: 0x90, data1: 60, data2: 100 });
            app.midi_take.push(RecordedMidi { at: at + 2_400, port: 0, status: 0x80, data1: 60, data2: 0 });
        }
        let now = app.engine.transport.position;
        app.handle_transport((stop - now) as f32 / 48_000.0);
        app.run("transport.stop", json!({})).unwrap();
        app.handle_transport(0.0);
    }

    /// A track's clips as (start, end), with the note starts in samples for a MIDI clip (120 bpm
    /// at 48 kHz: 25 samples a tick).
    fn clips_of(app: &SoundApp, t: TrackId) -> Vec<(Samples, Samples, Vec<Samples>)> {
        let s = app.engine.session();
        let notes = |c: &soundcraft_model::Clip| match &c.content {
            soundcraft_model::ClipContent::Midi { sequence } => sequence.notes.iter().map(|n| c.range().start + n.start * 25).collect(),
            _ => Vec::new(),
        };
        s.track(t).unwrap().clips().iter().map(|c| (c.range().start, c.range().end, notes(c))).collect()
    }

    /// With Pre/Post-Roll on and only an insertion point, the transport starts one pre-roll
    /// early but recording starts at the insertion point: the audio and MIDI takes begin there,
    /// what was before it stays, and MIDI played during the pre-roll is not recorded.
    #[test]
    fn recording_from_an_insertion_point_leaves_the_pre_roll_alone() {
        use soundcraft_playback::midi::MidiInputs;
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"name": "Mic", "format": "mono"})).unwrap();
        app.run("track.new", json!({"name": "Keys", "kind": "instrument", "format": "mono"})).unwrap();
        let (mic, keys) = (app.engine.session().tracks[0].id, app.engine.session().tracks[1].id);
        // Only the instrument track is armed: without an audio device the pass records MIDI, and
        // the audio track's take is handed to the plan as the recorder would.
        app.run("mix.record_arm", json!({"tracks": [keys.0], "value": true})).unwrap();
        app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
        // The existing material: 0..10 s, a note every second.
        let base = take_file("preroll-base", 480_000);
        record_pass(&mut app, mic, &base, &(0..10).map(|k| 24_000 + 48_000 * k).collect::<Vec<_>>(), 480_000);
        let before = (clips_of(&app, mic), clips_of(&app, keys));
        assert_eq!((before.0.len(), before.1.len()), (1, 1));
        // Pre-roll 1 s; insertion at 3 s; a note in the pre-roll and one after the insertion.
        let (insertion, stop) = (144_000, 220_000);
        app.run("options.pre_post_roll", json!({"value": true})).unwrap();
        app.engine.session_mut().edit.pre_roll = 48_000;
        app.run("edit.select", json!({"start": insertion, "end": insertion})).unwrap();
        // The take file starts at the insertion point: the recorder keeps nothing of the pre-roll.
        let take = take_file("preroll-take", usize::try_from(stop - insertion).unwrap());
        record_pass(&mut app, mic, &take, &[110_000, 170_000], stop);
        for (what, track, old) in [("audio", mic, &before.0), ("MIDI", keys, &before.1)] {
            let after = clips_of(&app, track);
            let new = after.iter().find(|c| c.0 >= insertion && c.1 <= stop).unwrap_or_else(|| panic!("{what}: a new clip: {after:?}"));
            assert_eq!(new.0, insertion, "{what}: the take starts at the insertion point: {after:?}");
            // (the transport's step to the stop rounds to a sample)
            assert!(new.1.abs_diff(stop) <= 1, "{what}: and runs to the stop: {after:?}");
            let kept = after.iter().find(|c| c.0 == 0).unwrap();
            assert_eq!(kept.1, insertion, "{what}: the material before the insertion point stays: {after:?}");
            assert!(old[0].2.iter().filter(|n| **n < insertion).all(|n| kept.2.contains(n)), "{what}: its notes too: {after:?}");
        }
        // The take file starts at the insertion point, so the clip plays it from its first frame.
        let offset = app.engine.session().track(mic).unwrap().clips().iter().find(|c| c.range().start == insertion).map(|c| c.content.clone());
        assert!(
            matches!(offset, Some(soundcraft_model::ClipContent::Audio { offset: 0, .. })),
            "the clip starts at the file's first frame: {offset:?}"
        );
        let notes = &clips_of(&app, keys).into_iter().find(|c| c.0 == insertion).unwrap().2;
        assert_eq!(notes, &[170_000], "only the note played after the insertion point is recorded");
        let _ = std::fs::remove_file(&base);
        let _ = std::fs::remove_file(&take);
    }

    /// A pass with pre-roll keeps only its punch range in the take files: the recorder is told to
    /// pass the pre-roll by (and the post-roll, from a selection), and the plan the takes are
    /// placed and recovered by starts at the punch-in. Without pre-roll, or punched in on the fly,
    /// the takes keep the whole pass.
    #[test]
    fn take_files_of_a_pass_with_pre_roll_start_at_the_punch_in() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"name": "Keys", "kind": "instrument", "format": "mono"})).unwrap();
        let keys = app.engine.session().tracks[0].id;
        app.run("mix.record_arm", json!({"tracks": [keys.0], "value": true})).unwrap();
        app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
        app.run("options.pre_post_roll", json!({"value": true})).unwrap();
        app.engine.session_mut().edit.pre_roll = 48_000;
        app.engine.session_mut().edit.post_roll = 24_000;
        let started = |app: &mut SoundApp, start: Samples, end: Samples| {
            app.run("edit.select", json!({"start": start, "end": end})).unwrap();
            let layout = app.pass_layout();
            app.run("transport.record", json!({})).unwrap();
            app.handle_transport(0.0);
            let plan_start = app.take_plan.as_ref().map(|p| p.start);
            app.run("transport.stop", json!({})).unwrap();
            app.handle_transport(0.0);
            (layout.kept(), plan_start)
        };
        assert_eq!(started(&mut app, 144_000, 144_000), (Some((48_000, None)), Some(144_000)), "insertion point: from the insertion point to Stop");
        assert_eq!(started(&mut app, 144_000, 240_000), (Some((48_000, Some(96_000))), Some(144_000)), "selection: the punch range only");
        assert_eq!(started(&mut app, 20_000, 20_000), (Some((20_000, None)), Some(20_000)), "a pre-roll cut short at 0");
        assert_eq!(started(&mut app, 0, 0), (None, Some(0)), "at 0 there is no pre-roll");
        app.run("options.pre_post_roll", json!({"value": false})).unwrap();
        assert_eq!(started(&mut app, 144_000, 240_000), (Some((0, Some(96_000))), Some(144_000)), "no pre-roll: the punch from its start");
        assert_eq!(started(&mut app, 144_000, 144_000), (None, Some(144_000)), "no pre-roll, no punch: everything");
        // Session frames to input frames, at the input's own rate.
        let w = take_window(48_000, Some(96_000), 44_100, 48_000);
        assert_eq!((w.from, w.len), (44_100, Some(88_200)));
        assert_eq!(take_window(48_000, None, 48_000, 48_000), soundcraft_playback::record::Window { from: 48_000, len: None });
    }

    /// Stopped inside the pre-roll before the insertion point: nothing is recorded and no take
    /// file is left. The audio input started a buffer before playback did, so the recorder wrote
    /// the 24 frames that came after the insertion point by its count; they place nothing and
    /// their file goes.
    #[test]
    fn stopping_in_the_pre_roll_of_an_insertion_point_records_nothing() {
        use soundcraft_playback::midi::MidiInputs;
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"name": "Mic", "format": "mono"})).unwrap();
        app.run("track.new", json!({"name": "Keys", "kind": "instrument", "format": "mono"})).unwrap();
        let (mic, keys) = (app.engine.session().tracks[0].id, app.engine.session().tracks[1].id);
        app.run("mix.record_arm", json!({"tracks": [keys.0], "value": true})).unwrap();
        app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
        let base = take_file("preroll-stop-base", 480_000);
        record_pass(&mut app, mic, &base, &[24_000, 300_000], 480_000);
        let before = (clips_of(&app, mic), clips_of(&app, keys));
        let (insertion, pre, stop) = (144_000, 48_000, 143_000);
        app.run("options.pre_post_roll", json!({"value": true})).unwrap();
        app.engine.session_mut().edit.pre_roll = pre;
        app.run("edit.select", json!({"start": insertion, "end": insertion})).unwrap();
        let take = take_file("preroll-stop-take", usize::try_from(stop - (insertion - pre) + 1_024 - pre).unwrap());
        record_pass(&mut app, mic, &take, &[110_000], stop);
        assert_eq!(clips_of(&app, mic), before.0, "audio: the take stopped in the pre-roll places nothing");
        assert!(!take.exists(), "no take file is left");
        assert_eq!(clips_of(&app, keys), before.1, "MIDI: the notes of the pre-roll place nothing");
        let _ = std::fs::remove_file(&base);
        let _ = std::fs::remove_file(&take);
    }

    /// Return to Zero, a locate or playing from elsewhere during a pass leaves the transport short
    /// of what was recorded: stopping there, before the punch-in, still places the take.
    #[test]
    fn a_pass_whose_transport_was_moved_back_keeps_its_take() {
        use soundcraft_playback::midi::{MidiInputs, RecordedMidi};
        let moves = [
            ("transport.rtz", json!({})),
            ("transport.locate", json!({"at": 0})),
            ("transport.play", json!({"from": 0})),
            ("transport.play_selection", json!({})),
            ("transport.half_speed", json!({})),
        ];
        let (start, got_to) = (144_000, 220_000);
        // An insertion point with pre-roll, and a selection without.
        for (end, pre_roll) in [(start, true), (336_000, false)] {
            for (command, params) in &moves {
                let what = format!("{command}, {start}..{end}");
                let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
                app.run("track.new", json!({"name": "Mic", "format": "mono"})).unwrap();
                app.run("track.new", json!({"name": "Keys", "kind": "instrument", "format": "mono"})).unwrap();
                let (mic, keys) = (app.engine.session().tracks[0].id, app.engine.session().tracks[1].id);
                app.run("mix.record_arm", json!({"tracks": [keys.0], "value": true})).unwrap();
                app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
                app.run("options.pre_post_roll", json!({"value": pre_roll})).unwrap();
                app.engine.session_mut().edit.pre_roll = 48_000;
                app.run("edit.select", json!({"start": start, "end": end})).unwrap();
                let take = take_file("moved-pass-take", 60_000);
                app.run("transport.record", json!({})).unwrap();
                app.handle_transport(0.0);
                app.take_plan.as_mut().unwrap().takes.push(soundcraft_engine::io::Take { track: mic, path: take.clone(), channels: 1 });
                app.midi_take.push(RecordedMidi { at: 170_000, port: 0, status: 0x90, data1: 60, data2: 100 });
                app.midi_take.push(RecordedMidi { at: 172_400, port: 0, status: 0x80, data1: 60, data2: 0 });
                let now = app.engine.transport.position;
                app.handle_transport((got_to - now) as f32 / 48_000.0);
                app.run(command, params.clone()).unwrap();
                app.handle_transport(0.0);
                assert!(app.engine.transport.position <= start, "{what}: moved back");
                app.run("transport.stop", json!({})).unwrap();
                app.handle_transport(0.0);
                let audio = clips_of(&app, mic);
                assert_eq!(audio.len(), 1, "{what}: the take is placed: {audio:?}");
                assert_eq!(audio[0].0, start, "{what}: at the punch-in");
                assert!(take.exists(), "{what}: its file is kept");
                let midi = clips_of(&app, keys);
                assert_eq!(midi.len(), 1, "{what}: the MIDI too: {midi:?}");
                assert_eq!((midi[0].0, &midi[0].2), (start, &vec![170_000]), "{what}");
                assert!(midi[0].1.abs_diff(got_to) <= 1, "{what}: up to where the pass got: {midi:?}");
                let _ = std::fs::remove_file(&take);
            }
        }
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
