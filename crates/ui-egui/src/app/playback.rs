use super::audio::{age_meters, feed_meter};
use super::plugins::failed_plugin_status;
use super::{Gesture, MainWindow, MeterDisplay, Range, Samples, SoundApp, TrackId, TransportRequest, json};
use soundcraft_playback::CountOff;

/// Whether another automation-write pass is due: the transport moved at least
/// `step` since `last` in either direction. `last == i64::MIN` marks "never
/// written", so the first pass after (re)start is always due. Saturating
/// arithmetic keeps restarts and loop wraps overflow-free: the previous
/// `(pos - last).abs()` panicked in debug builds on the first playing frame,
/// when `last` is still `i64::MIN`.
pub(crate) fn automation_step_due(pos: Samples, last: Samples, step: Samples) -> bool {
    last == i64::MIN || pos.saturating_sub(last) >= step || last.saturating_sub(pos) >= step
}

/// The status line after a locate during the count-off of a record pass.
const LOCATED: &str = "Located during the count-off: nothing was recorded.";

/// The status line after Play Edit during the count-off of a record pass.
const RESTARTED: &str = "Restarted during the count-off: nothing was recorded.";

/// The status line in Record Ready.
const RECORD_READY: &str = "Record Ready: press Play or Space to record. Record again or Stop cancels.";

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

    #[track_caller]
    fn start_play(&mut self, from: Samples, end: Option<Samples>, looped: Option<Range>) {
        self.start_play_counted(from, end, looped, None);
    }

    /// Start the transport at `from`; with `countoff`, the audio engine first clicks the
    /// count-off bars with the transport standing at `from`, and rolls from there on the sample
    /// the count-off ends. The transport counts as started from now (Stop works, Play does not
    /// start it again).
    #[track_caller]
    fn start_play_counted(&mut self, from: Samples, end: Option<Samples>, looped: Option<Range>, countoff: Option<CountOff>) {
        // Record Ready holds only while stopped: any start ends it (a record pass has left it already).
        self.leave_record_ready();
        // A loss that cancelled it, or stopped an earlier count-off, is no longer this transport's:
        // a later loss gets its own message.
        self.record_ready_lost = None;
        self.countoff_lost = None;
        if let Some(p) = &self.player {
            p.update_session(self.engine.session_arc(), self.engine.state_generations());
            // One round for both places: a second call would replace the first one's cues.
            match looped {
                Some(l) => soundcraft_mix::cue_streams(self.engine.session(), &[from, l.start]),
                None => soundcraft_mix::cue_streams(self.engine.session(), &[from]),
            }
            p.play_counted(from, end, looped, countoff);
        } else {
            self.sim = Some((from, end, looped));
            self.sim_countoff = countoff.map_or(0, |c| c.length());
        }
        self.end_countoff();
        self.countoff_run = countoff.map(|c| (c, String::new()));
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

    #[track_caller]
    pub(crate) fn stop_play(&mut self) {
        // Stop in Record Ready disarms it, recording nothing.
        let armed = self.record_ready();
        self.disarm_record_ready("Record Ready off: Stop was pressed.");
        // Stop during the count-off: the transport never rolled, so the pass has nothing in it.
        let counting = self.countoff_left() > 0;
        let counted_pass = counting && self.engine.transport.recording;
        if let Some(p) = &self.player {
            // Half-speed is a separate command. Stop must not leave that rate for the next Play.
            p.set_speed(1.0);
            p.stop();
        }
        // Stopped before the takes are placed: a long take then plays from its file, which the
        // engine opens only once the transport no longer runs.
        self.engine.transport.playing = false;
        if self.engine.transport.recording {
            // Nothing was played inside a pass stopped during its count-off: what the input and
            // the keys took in meanwhile goes. Recording only begins once the count-off is over,
            // and here it never was.
            self.finish_pass(counted_pass.then(|| crate::localization::text("Stopped during the count-off: nothing was recorded.")));
        }
        self.end_countoff();
        self.sim = None;
        self.sim_countoff = 0;
        self.play_loop = None;
        self.engine.transport.recording = false;
        if armed {
            // Nothing played: the selection and the view are not a playback stop's to move.
            return;
        }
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

    /// Record Ready: the Record button was pressed with the transport stopped. The Record buttons
    /// flash and nothing moves; Play, Space or `transport.play` start the pass, Record again or
    /// Stop leave it without recording.
    pub fn record_ready(&self) -> bool {
        self.engine.transport.record_ready
    }

    /// The Record button from stop: arm the transport. With nothing record-enabled it shows why
    /// (#329's hint) instead, so the button never flashes for a pass that cannot record.
    fn enter_record_ready(&mut self) {
        if self.refuse_while_take_waits() || !self.record_enabled_or_hint() || self.refuse_on_lost_device(self.records_audio()) {
            return;
        }
        self.engine.transport.record_ready = true;
        log::info!("Record Ready on");
        self.ui.status = crate::localization::text(RECORD_READY).into();
    }

    /// Leave Record Ready without recording: nothing is recorded and no undo step is made. Its
    /// status line message goes with it; a later message stays. The log names the caller, so an
    /// unexpected end can be traced.
    #[track_caller]
    pub(crate) fn leave_record_ready(&mut self) {
        if !std::mem::take(&mut self.engine.transport.record_ready) {
            return;
        }
        log::info!("Record Ready off ({})", std::panic::Location::caller());
        if self.ui.status == crate::localization::text(RECORD_READY) {
            self.ui.status.clear();
        }
    }

    /// Record again or Stop in Record Ready: leave it and say so (`why` is the status line).
    #[track_caller]
    fn disarm_record_ready(&mut self, why: &'static str) {
        if self.record_ready() {
            self.leave_record_ready();
            self.ui.status = crate::localization::text(why).into();
        }
    }

    /// Whether the pass records audio. An inactive track keeps its record button but takes no part
    /// (`plan_takes` leaves it out too), so it does not make the pass an audio one.
    pub(super) fn records_audio(&self) -> bool {
        self.engine.session().tracks.iter().any(|t| t.mixer.record_arm && !t.inactive && !t.kind.is_midi())
    }

    /// Whether the take Stop couldn't read still waits to be placed; if so, says so on the
    /// status line.
    fn refuse_while_take_waits(&mut self) -> bool {
        if self.take_plan.is_none() {
            return false;
        }
        self.ui.status = crate::localization::text(
            "Cannot record: the last take couldn't be read from its Media Folder and is still waiting to be placed. Reconnect the folder, then quit SoundCraft and open it again to recover that take before recording another.",
        )
        .into();
        true
    }

    /// Whether a track is record-enabled; if not, says what to do (status line and the hint at
    /// the Record buttons).
    fn record_enabled_or_hint(&mut self) -> bool {
        if self.engine.session().tracks.iter().any(|t| t.mixer.record_arm) {
            return true;
        }
        let why = if self.engine.session().tracks.is_empty() {
            crate::localization::text("Nothing to record on yet: add a track with Track › New…, then click its R button.")
        } else {
            crate::localization::text("No track is record-enabled: click the R button on the track to record.")
        };
        self.ui.status = why.into();
        self.record_hint = Some((self.last_frame.unwrap_or_default(), why));
        false
    }

    /// The one place a record pass starts: Play or Space in Record Ready, the record-now keys and
    /// `transport.record` from stop, and Record while playing (punch in on the fly). The pass is
    /// set up from the tracks and options as they are now. It leaves Record Ready whether or not
    /// the pass can start; when it cannot, the transport stays stopped and the status line says
    /// why. From stop the pass starts at `from` when given (`transport.play {from}`, no punch or
    /// pre-roll), otherwise at the selection (punch, pre-roll, Loop Record).
    #[track_caller]
    pub(crate) fn start_recording(&mut self, from: Option<Samples>) {
        self.leave_record_ready();
        // A take Stop couldn't read keeps its plan for recovery (`finish_recording`): a new pass
        // would replace that plan, and with it where the take goes. Refused before anything
        // starts: the recorder, MIDI, the transport, the autosave and the session stay as they are.
        if self.refuse_while_take_waits() {
            return;
        }
        if !self.record_enabled_or_hint() {
            return;
        }
        // A pass records audio, MIDI or both: it needs one of them ready. The audio input is
        // only opened for audio tracks.
        let audio_tracks = self.records_audio();
        if self.refuse_on_lost_device(audio_tracks) {
            return;
        }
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
        let already_playing = self.is_playing();
        // From stop: where the transport starts, and the count-off before it. Punched in during a
        // count-off, the pass waits for the rest of it.
        let start = (!already_playing).then(|| self.pass_start(from));
        let countoff = start.and_then(|p| self.countoff_for(p.from, true));
        let wait = if already_playing { self.countoff_left() } else { countoff.map_or(0, |c| c.length()) };
        let takes = if audio_tracks {
            // An audio track is record-enabled: its audio has to be recordable. A pass that would
            // quietly record only the MIDI tracks is refused, with the reason.
            match self.arm_recorder(wait) {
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
        let Some(start) = start else {
            // Punch in on the fly at the current playhead (during a count-off: where the
            // transport is going to start). The player hears it one output latency later: MIDI
            // played from the press on is heard from that much before it. Not during a
            // count-off: the take starts where the transport does, and what is played before
            // that stays out of it.
            self.record_start = self.position();
            if wait == 0 {
                let rate = self.engine.session().sample_rate.hz();
                self.record_heard_lag = self.player.as_ref().map_or(0, |p| p.heard_lag(rate));
            }
            self.punch = None;
            self.plan_recording(takes, None);
            return;
        };
        self.record_start = start.from;
        self.punch = start.punch;
        // Armed tracks play their clips through the pre- and post-roll.
        if let Some(p) = &self.player
            && start.punch.is_some()
        {
            p.set_punch(self.punch);
        }
        // Count-off first, then the pre-roll, then recording from the start point: the count-off
        // leads into the transport start, wherever that is.
        self.start_play_counted(start.from, start.end, start.looped, countoff);
        self.plan_recording(takes, start.pass);
    }

    /// How a record pass from stop runs the transport: from `from` when given (`transport.play
    /// {from}`, no punch or pre-roll), otherwise from the selection. Loop Record loops a selection
    /// long enough to loop; any other selection is a punch, with pre/post-roll if enabled, and
    /// the take is trimmed back to the punch range afterwards.
    fn pass_start(&self, from: Option<Samples>) -> PassStart {
        let mut e = self.engine.session().edit.clone();
        if let Some(at) = from {
            e.selection = Range::point(at);
            e.pre_post_roll = false;
        }
        let sel = e.selection;
        // Loop recording needs a selection the transport will loop: one too short for that is
        // recorded as a punch, like any other selection.
        if e.loop_record && !sel.is_empty() && soundcraft_playback::loops(sel) {
            return PassStart { from: sel.start, end: None, looped: Some(sel), punch: None, pass: Some(sel.len()) };
        }
        let (pre, post) = if e.pre_post_roll { (e.pre_roll, e.post_roll) } else { (0, 0) };
        PassStart {
            from: (sel.start - pre).max(0),
            end: (!sel.is_empty()).then_some(sel.end + post),
            looped: None,
            punch: (!sel.is_empty()).then_some(sel),
            pass: None,
        }
    }

    /// The count-off before the transport starts from stop at `at`, if Options › Count Off is on:
    /// the bars Setup › Click/Countoff sets (`countoff_bars`), in the meter and at the tempo in
    /// force at `at`. A play pass counts off too only when Click/Countoff does not keep the
    /// count-off for recording (new sessions keep it for recording).
    fn countoff_for(&self, at: Samples, record: bool) -> Option<CountOff> {
        let s = self.engine.session();
        let e = &s.edit;
        (e.countoff && (record || !e.flag("click.countoff_only_record"))).then(|| CountOff::at(s, at, e.countoff_bars))
    }

    /// Session frames of the count-off still to go before the transport rolls (0: none runs).
    pub fn countoff_left(&self) -> Samples {
        if self.countoff_run.is_none() {
            return 0;
        }
        match &self.player {
            Some(p) => p.countoff_left(),
            None => self.sim_countoff,
        }
    }

    /// The bar being counted off and how many there are, while a count-off runs.
    pub fn countoff_progress(&self) -> Option<(u32, u32)> {
        let (c, _) = self.countoff_run.as_ref()?;
        let left = self.countoff_left();
        (left > 0).then(|| (c.bar_at(c.length().saturating_sub(left)), c.bars))
    }

    /// Follow the count-off: the transport status and the status line say how far it has got;
    /// when it is over, its message goes.
    fn follow_countoff(&mut self) {
        let progress = self.countoff_progress();
        self.engine.transport.counting_off = progress.is_some();
        self.engine.transport.countoff_left = self.countoff_left();
        let Some((bar, bars)) = progress else {
            self.end_countoff();
            return;
        };
        let silent = {
            let e = &self.engine.session().edit;
            !e.click || (e.flag("click.only_during_record") && !self.engine.transport.recording)
        };
        let text = if silent {
            crate::localized_format!("Counting off: bar {bar} of {bars} (the click is off: Options > Click)", bar = bar, bars = bars)
        } else {
            crate::localized_format!("Counting off: bar {bar} of {bars}", bar = bar, bars = bars)
        };
        if let Some((_, shown)) = &mut self.countoff_run
            && *shown != text
        {
            // A message given meanwhile (a device trouble, say) is not covered by the count.
            if shown.is_empty() || self.ui.status == *shown {
                self.ui.status = text.clone();
            }
            *shown = text;
        }
    }

    /// The count-off is over (the transport rolls) or was stopped: its message goes with it.
    fn end_countoff(&mut self) {
        if let Some((_, shown)) = self.countoff_run.take()
            && !shown.is_empty()
            && self.ui.status == shown
        {
            self.ui.status.clear();
        }
        self.engine.transport.counting_off = false;
        self.engine.transport.countoff_left = 0;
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

    /// Arm the input for the record-enabled tracks, the takes starting `wait` session frames from
    /// now (a count-off). The takes go into the Media Folder set to record into when there is one
    /// (refused while it isn't connected); otherwise a session never saved records into its
    /// autosave folder. Returns the takes it records.
    fn arm_recorder(&mut self, wait: Samples) -> Result<Vec<soundcraft_engine::io::Take>, String> {
        let media_folder = soundcraft_engine::io::record_folder(&self.engine).map_err(|e| e.to_string())?;
        // Takes recorded into a Media Folder don't need a folder for a session never saved, so
        // without an autosave folder no temporary one is made for them.
        let unsaved_dir = if media_folder.is_some() && self.autosave_dir.is_none() { std::path::PathBuf::new() } else { self.unsaved_media_dir()? };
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
        // The input runs at its own rate.
        let session_rate = self.engine.session().sample_rate.as_f64().max(1.0);
        let skip = (wait.max(0) as f64 * f64::from(r.sample_rate) / session_rate).round() as usize;
        r.arm_after(plan, files, skip)?;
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
        self.finish_pass(None);
    }

    /// [`Self::finish_recording`]; with `discarded` the pass is thrown away (one stopped or
    /// punched out of during its count-off): its audio takes are deleted instead of placed, its
    /// MIDI goes once the audio engine has written it down, no undo step is made, and the status
    /// line says `discarded`.
    fn finish_pass(&mut self, discarded: Option<&str>) {
        let keep = discarded.is_none();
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
        // The input was armed before the output started counting off, so it can be past its skip
        // while the count-off still runs: a discarded pass's takes can hold audio, and go.
        let takes = if keep {
            takes
        } else {
            for (_, path) in &takes {
                if let Err(e) = std::fs::remove_file(path)
                    && e.kind() != std::io::ErrorKind::NotFound
                {
                    log::warn!("recording: cannot remove the discarded take {}: {e}", path.display());
                }
            }
            Vec::new()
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
        let midi_start = self.record_start.saturating_sub(std::mem::take(&mut self.record_heard_lag)).max(0);
        let (midi_range, midi_kind) =
            super::midi::midi_take_span(midi_loop, plan.punch, midi_start, stopped_at, self.midi_pass_stopped_at(midi_pass));
        if !keep {
            self.discard_midi_take();
            if let Some(p) = problem {
                log::warn!("recording (discarded pass): {p}");
            }
            self.ui.status = discarded.unwrap_or_default().into();
            return;
        }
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

    /// While playing (once any count-off is over), record volume automation from fader positions
    /// for tracks in Write mode, and for Touch/Latch tracks whose fader is (or, for Latch, was)
    /// being moved. Send levels follow the same rules, per send, from its slot or its floating
    /// send window. Each point replaces the automation since the previous one, and Stop writes a
    /// last point. A pass and whatever is dragged during it, its fader included, are one undo step.
    pub(crate) fn write_automation(&mut self) {
        use soundcraft_model::AutomationMode as M;
        const PASS: &str = "automation_pass";
        let playing = self.is_playing();
        // Counting off, the transport stands at its start: the pass writes from when it rolls, and
        // one stopped before that writes nothing.
        if playing && self.countoff_left() > 0 {
            self.last_write_at = i64::MIN;
            return;
        }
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

    /// Record (`button`: the Record buttons, `transport.record_ready`; otherwise F12, Cmd+Space,
    /// `transport.record`). From stop the buttons arm or disarm Record Ready and the keys record at
    /// once; while playing both punch in, and while recording both punch out.
    fn record(&mut self, button: bool) {
        if self.engine.transport.recording {
            // Punching out ends the take; while playing, the transport keeps running, like
            // QuickPunch. `finish_recording` places the take without touching playback. Punching
            // out during the count-off ends a pass that never rolled: like Stop then, nothing of
            // it is placed, but the count-off and playback go on: Record again punches out and
            // the transport keeps running.
            if self.is_playing() && self.countoff_left() > 0 {
                self.finish_pass(Some(crate::localization::text("Punched out during the count-off: nothing was recorded.")));
            } else if self.is_playing() {
                self.finish_recording();
            } else {
                self.stop_play();
            }
        } else if !button || self.is_playing() {
            self.start_recording(None);
        } else if self.record_ready() {
            self.disarm_record_ready("Record Ready off: Record was pressed again.");
        } else {
            self.enter_record_ready();
        }
    }

    /// Play from the selection, honouring loop playback and selection end, after the count-off
    /// when Count Off applies to playback.
    pub fn play_from_selection(&mut self) {
        self.play_selection(true);
    }

    /// [`SoundApp::play_from_selection`]; `count` lets the count-off run first when it is on.
    fn play_selection(&mut self, count: bool) {
        let s = self.engine.session();
        let sel = s.edit.selection;
        let preroll = if s.edit.pre_post_roll { s.edit.pre_roll } else { 0 };
        let postroll = if s.edit.pre_post_roll { s.edit.post_roll } else { 0 };
        let (from, end, looped) = if s.edit.loop_playback && !sel.is_empty() {
            (sel.start, None, Some(sel))
        } else if !sel.is_empty() {
            ((sel.start - preroll).max(0), Some(sel.end + postroll), None)
        } else {
            ((sel.start - preroll).max(0), None, None)
        };
        let countoff = if count { self.countoff_for(from, false) } else { None };
        self.start_play_counted(from, end, looped, countoff);
    }

    /// Apply engine transport requests to the player and recorder, read back the position and refresh meters. A reset
    /// request also clears per-document capture, edit-gesture and meter state.
    /// `transport.play {from}`: record from there in Record Ready, play on from there while
    /// playing, otherwise start there (after the count-off, if one is on).
    fn play_from(&mut self, at: Samples) {
        if self.record_ready() {
            self.start_recording(Some(at));
        } else if self.is_playing() {
            // During the count-off of a record pass this is a locate: the pass goes.
            self.cancel_counted_pass(LOCATED);
            self.play_on_from(at);
        } else {
            let countoff = self.countoff_for(at, false);
            self.start_play_counted(at, None, None, countoff);
        }
    }

    /// Play on from `at` at once, while the transport runs: a count-off ends there.
    fn play_on_from(&mut self, at: Samples) {
        // Drops the end and loop of the earlier selection.
        if let Some(p) = &self.player {
            soundcraft_mix::cue_streams(self.engine.session(), &[at]);
            p.play(at, None, None);
        }
        if let Some(sim) = &mut self.sim {
            *sim = (at, None, None);
        }
        // Playing on from elsewhere starts the transport there at once.
        self.sim_countoff = 0;
        self.end_countoff();
        self.play_loop = None;
        self.last_write_at = i64::MIN;
        self.engine.transport.position = at;
    }

    /// Whether a record pass is counting off: the transport has not rolled, so nothing of the
    /// pass has been recorded yet.
    fn counting_off_a_pass(&self) -> bool {
        self.engine.transport.recording && self.is_playing() && self.countoff_left() > 0
    }

    /// A locate or a restart during the count-off of a record pass cancels the pass, as Stop
    /// does then: no clip, no undo step, no take file, no MIDI; `why` is the status line. The
    /// transport is then out of record. Returns whether a pass was cancelled.
    fn cancel_counted_pass(&mut self, why: &'static str) -> bool {
        if !self.counting_off_a_pass() {
            return false;
        }
        self.finish_pass(Some(crate::localization::text(why)));
        true
    }

    /// Move the transport to `at`: while it runs, it plays on from there (a count-off goes on and
    /// rolls from there).
    fn locate(&mut self, at: Samples) {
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

    /// Rewind, Fast Forward, Return to Zero or Go to End to `at`. During the count-off of a record pass they
    /// stop the transport there and the pass goes, as Stop does then; otherwise a locate.
    fn step(&mut self, at: Samples) {
        if !self.counting_off_a_pass() {
            self.locate(at);
            return;
        }
        // Stopped at `at`: the stop puts the insertion there when it follows playback.
        self.engine.transport.position = at;
        self.stop_play();
        self.engine.transport.position = at;
    }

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
                    self.sim_countoff = 0;
                    self.end_countoff();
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
                    if self.record_ready() {
                        self.start_recording(None);
                    } else if !self.is_playing() {
                        self.play_from_selection();
                    }
                }
                TransportRequest::PlayFrom(at) => self.play_from(at),
                TransportRequest::Stop | TransportRequest::Pause => self.stop_play(),
                TransportRequest::TogglePlay => {
                    if self.is_playing() {
                        self.stop_play();
                    } else if self.record_ready() {
                        self.start_recording(None);
                    } else {
                        self.play_from_selection();
                    }
                }
                TransportRequest::Record => self.record(false),
                TransportRequest::RecordReady => self.record(true),
                TransportRequest::Locate(at) => {
                    // During the count-off of a record pass: the pass goes and the transport
                    // plays on from `at` at once, out of record.
                    if self.cancel_counted_pass(LOCATED) {
                        self.play_on_from(at);
                    } else {
                        self.locate(at);
                    }
                }
                TransportRequest::Step(at) => self.step(at),
                TransportRequest::ReturnToZero => {
                    self.step(0);
                    // Decided here, after the earlier requests of this pass: only a stopped Return to Zero
                    // (also one that stopped a record count-off) brings the session start into view;
                    // playback keeps its view and follow.
                    if !self.is_playing() && self.engine.session().edit.zoom.scroll > 0 {
                        let _ = self.engine.execute("view.scroll", &json!({"to": 0}));
                    }
                }
                TransportRequest::GoToEnd(at) => self.step(at),
                // During the count-off of a record pass a cue only moves the selection (done
                // already): the pass goes on from its own start.
                TransportRequest::Cue(at) => {
                    if !self.counting_off_a_pass() {
                        self.locate(at);
                    }
                }
                TransportRequest::PlaySelection => {
                    self.cancel_counted_pass(RESTARTED);
                    // A range plays once and stops at its end; an insertion point plays on from
                    // there, as Play does.
                    let sel = self.engine.session().edit.selection;
                    let end = (!sel.is_empty()).then_some(sel.end);
                    self.start_play(sel.start, end, None);
                }
                TransportRequest::HalfSpeed => {
                    // During the count-off of a record pass it is a Stop: the pass goes and
                    // nothing plays.
                    if self.counting_off_a_pass() {
                        self.stop_play();
                    } else {
                        if let Some(p) = &self.player {
                            p.set_speed(0.5);
                        }
                        // Not counted off: the clicks would be played at half speed too.
                        self.play_selection(false);
                    }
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
            // The count-off first: the transport stands still until it is over.
            let mut step = (f64::from(dt) * sr) as i64;
            let waited = self.sim_countoff.min(step).max(0);
            self.sim_countoff -= waited;
            step -= waited;
            *pos += step;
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
        self.follow_countoff();
        if !self.meters_live() {
            for d in self.meters.values_mut() {
                feed_meter(d, [0.0, 0.0], &[], 0.0, dt);
            }
            feed_meter(&mut self.main_meter, [0.0, 0.0], &[], 0.0, dt);
        }
    }
}

/// How a record pass from stop runs the transport ([`SoundApp::pass_start`]).
#[derive(Clone, Copy)]
struct PassStart {
    /// Where the transport starts: the start point, less the pre-roll.
    from: Samples,
    /// Where it stops by itself: the end of the punch, plus the post-roll.
    end: Option<Samples>,
    /// Loop Record: the loop.
    looped: Option<Range>,
    /// The range the takes are trimmed to.
    punch: Option<Range>,
    /// Loop Record: the length of a pass.
    pass: Option<Samples>,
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
        app.start_recording(None);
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

    /// An app with one record-enabled `kind` track and no audio engine.
    fn armed(kind: &str) -> SoundApp {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"name": "Vox", "kind": kind, "format": "mono"})).unwrap();
        app.run("mix.record_arm", json!({"value": true})).unwrap();
        app
    }

    const THEN: &str = "Reconnect it.";

    /// A track in Write mode writes nothing while the transport stands counting off: a pass
    /// stopped during the count-off leaves its automation and the undo history as they were, and
    /// one that rolls writes from where the transport starts.
    #[test]
    fn write_automation_waits_for_the_count_off() {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        app.run("automation.set_point", json!({"track": "Kick", "at": 0, "value": -30.0})).unwrap();
        app.run("mix.automation_mode", json!({"tracks": ["Kick"], "mode": "write"})).unwrap();
        let undo = app.engine.undo_label().map(str::to_owned);
        let lane =
            |app: &SoundApp| app.engine.session().track_by_name("Kick").unwrap().lane(&soundcraft_model::AutoParam::Volume).unwrap().points.clone();
        let before = lane(&app);
        let countoff = soundcraft_mix::CountOff::at(app.engine.session(), 0, 1);
        app.start_play_counted(0, None, None, Some(countoff));
        assert!(app.countoff_left() > 0, "counting off");
        app.write_automation();
        assert_eq!(lane(&app), before, "written during the count-off");
        app.run("transport.stop", json!({})).unwrap();
        app.handle_transport(0.0);
        app.write_automation();
        assert_eq!(lane(&app), before, "a pass stopped during the count-off changed the automation");
        assert_eq!(app.engine.undo_label().map(str::to_owned), undo, "a pass stopped during the count-off left an undo step");
        // Counted off and rolling: the pass writes.
        app.start_play_counted(0, None, None, Some(countoff));
        app.handle_transport(10.0);
        assert_eq!(app.countoff_left(), 0, "the count-off is over");
        app.write_automation();
        assert_ne!(lane(&app), before, "a pass that rolls writes");
    }

    /// Unplugging a device takes its input and output down a moment apart, in either order: the
    /// status line still says that Record Ready was cancelled, and names both.
    #[test]
    fn a_device_lost_while_armed_says_record_ready_was_cancelled_whichever_side_goes_first() {
        for output_first in [true, false] {
            let mut app = armed("audio");
            app.run("transport.record_ready", json!({})).unwrap();
            app.handle_transport(1.0 / 60.0);
            assert!(app.record_ready());
            for output in [output_first, !output_first] {
                let cause = if output { "“Speakers” is unavailable" } else { "“Mic” is unavailable" };
                app.device_gone(output, cause, THEN);
            }
            let status = app.ui.status.clone();
            assert!(!app.record_ready());
            assert!(status.starts_with("Record Ready cancelled: "), "output first {output_first}: {status}");
            assert!(status.contains("Speakers") && status.contains("Mic"), "output first {output_first}: {status}");
        }
    }

    /// A device lost during a count-off: the transport never rolled, so the status line says the
    /// count-off stopped and nothing was recorded (not that a take is kept), names both sides of
    /// the device whichever goes first, and the next pass is refused until Reconnect.
    #[test]
    fn a_device_lost_during_the_count_off_says_nothing_was_recorded_and_refuses_the_next_pass() {
        for output_first in [true, false] {
            // An instrument track and a (simulated) keyboard: the pass needs no audio input here.
            let mut app = armed("instrument");
            app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
            app.run("options.countoff", json!({"value": true})).unwrap();
            app.run("transport.record", json!({})).unwrap();
            app.handle_transport(1.0 / 60.0);
            assert!(app.countoff_left() > 0, "counting off");
            let counting = app.countoff_left() > 0;
            app.stop_play();
            for (i, output) in [output_first, !output_first].into_iter().enumerate() {
                let cause = if output { "“Speakers” is unavailable" } else { "“Mic” is unavailable" };
                let msg = app.countoff_loss(counting && i == 0, cause, THEN).expect("a count-off loss");
                if !app.device_gone(output, cause, THEN) {
                    app.ui.status = msg;
                }
            }
            let status = app.ui.status.clone();
            assert!(status.starts_with("Count-off stopped: ") && status.contains("Nothing was recorded."), "output first {output_first}: {status}");
            assert!(status.contains("Speakers") && status.contains("Mic"), "output first {output_first}: {status}");
            assert!(!app.engine.transport.recording && !app.is_playing() && app.countoff_left() == 0);
            assert_eq!(app.engine.session().tracks[0].clips().len(), 0);
            app.run("transport.record", json!({})).unwrap();
            app.handle_transport(1.0 / 60.0);
            assert!(!app.is_playing() && app.ui.status.starts_with("Cannot record: "), "{}", app.ui.status);
        }
    }

    /// While a device the pass needs is gone, neither the Record button nor the record-now keys
    /// start anything; they say what is missing. An input that is gone does not stop a MIDI pass.
    #[test]
    fn record_ready_and_record_now_are_refused_while_a_needed_device_is_gone() {
        for (kind, output, refused) in [("audio", true, true), ("audio", false, true), ("instrument", true, true), ("instrument", false, false)] {
            let mut app = armed(kind);
            app.device_gone(output, "“Model 12” is unavailable", THEN);
            for cmd in ["transport.record_ready", "transport.record"] {
                app.run(cmd, json!({})).unwrap();
                app.handle_transport(1.0 / 60.0);
                let status = app.ui.status.clone();
                let case = format!("{kind}, output lost {output}, {cmd}: {status}");
                if refused {
                    assert!(!app.record_ready() && !app.engine.transport.recording && !app.is_playing(), "{case}");
                    assert!(
                        status.starts_with("Cannot record: ") && status.contains("Model 12") && status.contains("Reconnect audio device"),
                        "{case}"
                    );
                } else if cmd == "transport.record_ready" {
                    assert!(app.record_ready(), "{case}");
                }
            }
        }
    }

    /// Windows hands-on: Record Ready once ended 18 s after a Reconnect with nothing on the status
    /// line. Reopening the devices (Reconnect, a device change) and idle frames with a real player
    /// keep it; it ends only through a gesture or a lost device, and says so.
    #[test]
    fn record_ready_survives_a_reconnect_a_device_change_and_idle_frames() {
        let engine = soundcraft_engine::Engine::default();
        let player = soundcraft_playback::Player::new(engine.session_arc());
        let mut app = SoundApp::new(engine, Some(player), crate::Services::default());
        app.run("track.new", json!({"name": "Vox", "format": "mono"})).unwrap();
        app.run("mix.record_arm", json!({"value": true})).unwrap();
        app.run("transport.record_ready", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        let ready = app.ui.status.clone();
        assert!(app.record_ready(), "{ready}");
        app.reconnect_audio();
        let _ = app.apply_audio_config(app.ui.audio.clone());
        for _ in 0..120 {
            app.watch_output();
            app.watch_input();
            app.handle_transport(1.0 / 60.0);
        }
        assert!(app.record_ready() && !app.is_playing() && !app.engine.transport.recording);
        assert_eq!(app.ui.status, ready, "the Record Ready message stays");
    }

    /// A loss that cancelled Record Ready joins the next loss into one message only until the
    /// transport starts or the devices reopen: an output lost while a later pass plays is that
    /// pass's own stop, not Record Ready's.
    #[test]
    fn a_record_ready_cancellation_is_forgotten_once_the_transport_starts_or_the_devices_reopen() {
        for boundary in ["transport.play", "reconnect"] {
            let mut app = armed("audio");
            app.run("transport.record_ready", json!({})).unwrap();
            app.handle_transport(1.0 / 60.0);
            assert!(app.device_gone(false, "“Mic” is unavailable", THEN), "{boundary}: the input loss cancels Record Ready");
            if boundary == "reconnect" {
                app.reconnect_audio();
            } else {
                app.run(boundary, json!({})).unwrap();
                app.handle_transport(1.0 / 60.0);
                assert!(app.is_playing(), "{boundary}");
            }
            assert!(!app.device_gone(true, "“Speakers” is unavailable", THEN), "{boundary}: {}", app.ui.status);
        }
    }

    /// Stop in Record Ready only disarms: with Insertion Follows Playback on, the selection made
    /// while armed stays (the playhead last stopped elsewhere).
    #[test]
    fn stop_in_record_ready_keeps_the_selection_with_insertion_following_playback() {
        let mut app = armed("audio");
        app.engine.session_mut().edit.insertion_follows_playback = true;
        app.engine.transport.position = 48_000;
        let punch = Range { start: 96_000, end: 144_000 };
        app.engine.session_mut().edit.selection = punch;
        app.run("transport.record_ready", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert!(app.record_ready());
        app.run("transport.stop", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert!(!app.record_ready());
        assert_eq!(app.engine.session().edit.selection, punch);
    }

    /// Stop during the count-off of a Loop Record pass or a punch with pre-roll: a key held
    /// through the count-off (written down just before the start) makes no clip and no undo step,
    /// and nothing of the pass is left for the next one.
    #[test]
    fn stop_during_a_loop_or_punch_count_off_records_no_midi_and_leaves_no_undo_step() {
        use soundcraft_playback::midi::{MidiInputs, RecordedMidi};
        for (loop_record, pre_roll) in [(true, false), (false, true)] {
            let mut app = armed("instrument");
            app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
            app.run("options.countoff", json!({"value": true})).unwrap();
            app.run("edit.select", json!({"start": 96_000, "end": 192_000})).unwrap();
            app.run("options.loop_record", json!({"value": loop_record})).unwrap();
            app.run("options.pre_post_roll", json!({"value": pre_roll})).unwrap();
            let undo = app.engine.undo_label().map(str::to_owned);
            app.run("transport.record", json!({})).unwrap();
            app.handle_transport(1.0 / 60.0);
            assert!(app.engine.transport.recording && app.countoff_left() > 0, "loop {loop_record}: counting off");
            let start = app.record_start;
            app.midi_take.push(RecordedMidi { at: start - 1, port: 0, status: 0x90, data1: 60, data2: 100 });
            app.run("transport.stop", json!({})).unwrap();
            app.handle_transport(1.0 / 60.0);
            let case = format!("loop {loop_record}, pre-roll {pre_roll}: {}", app.ui.status);
            assert_eq!(app.engine.session().tracks[0].clips().len(), 0, "{case}");
            assert_eq!(app.engine.undo_label().map(str::to_owned), undo, "{case}");
            assert_eq!(app.ui.status, "Stopped during the count-off: nothing was recorded.", "{case}");
            assert!(app.midi_take.is_empty() && app.midi_take_inputs.is_empty(), "{case}");
        }
    }

    /// Stop during the count-off of an audio pass: the input was armed before the output started
    /// counting off, so its take can already hold audio. That take makes no clip and no undo step,
    /// its file goes, and the status line says nothing was recorded.
    #[test]
    fn stop_during_an_audio_count_off_places_no_take_and_removes_its_file() {
        let mut app = armed("audio");
        let track = app.engine.session().tracks[0].id;
        app.run("options.countoff", json!({"value": true})).unwrap();
        // What the input took in once past its skip, while the output still counted off.
        let take = std::env::temp_dir().join(format!("soundcraft-countoff-stop-take-{}.wav", std::process::id()));
        let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
        std::fs::write(
            &take,
            craft_audio::encode(&craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 4_800]] }, &opts).unwrap(),
        )
        .unwrap();
        let undo = app.engine.undo_label().map(str::to_owned);
        // The pass as `start_recording` sets it up with an input: no audio engine runs here.
        let countoff = app.countoff_for(0, true);
        assert!(countoff.is_some());
        app.engine.transport.recording = true;
        app.record_start = 0;
        app.start_play_counted(0, None, None, countoff);
        app.plan_recording(vec![soundcraft_engine::io::Take { track, path: take.clone(), channels: 1 }], None);
        assert!(app.countoff_left() > 0, "counting off");
        app.run("transport.stop", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        let placed = app.engine.session().track(track).unwrap().clips().len();
        let left = take.exists();
        let _ = std::fs::remove_file(&take);
        assert_eq!(placed, 0, "{}", app.ui.status);
        assert_eq!(app.engine.undo_label().map(str::to_owned), undo);
        assert!(!left, "the take file is removed");
        assert_eq!(app.ui.status, "Stopped during the count-off: nothing was recorded.");
        assert!(!app.engine.transport.recording && !app.is_playing() && app.take_plan.is_none());
    }

    /// An audio pass counting off as `start_recording` sets it up with an input (no audio engine
    /// runs here), its take already holding what the input took in once past its skip.
    fn audio_count_off_pass(app: &mut SoundApp, name: &str) -> (TrackId, std::path::PathBuf) {
        let track = app.engine.session().tracks[0].id;
        app.run("options.countoff", json!({"value": true})).unwrap();
        let take = std::env::temp_dir().join(format!("soundcraft-{name}-{}.wav", std::process::id()));
        let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
        std::fs::write(
            &take,
            craft_audio::encode(&craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 4_800]] }, &opts).unwrap(),
        )
        .unwrap();
        let countoff = app.countoff_for(0, true);
        assert!(countoff.is_some());
        app.engine.transport.recording = true;
        app.record_start = 0;
        app.start_play_counted(0, None, None, countoff);
        app.plan_recording(vec![soundcraft_engine::io::Take { track, path: take.clone(), channels: 1 }], None);
        app.handle_transport(1.0 / 60.0);
        (track, take)
    }

    /// Record pressed again during the count-off of an audio pass punches out of a pass that
    /// never rolled: like Stop, its take makes no clip and no undo step and its file goes, but
    /// the transport plays on and is out of record.
    #[test]
    fn record_again_during_an_audio_count_off_records_nothing_and_plays_on() {
        let mut app = armed("audio");
        let undo = app.engine.undo_label().map(str::to_owned);
        let (track, take) = audio_count_off_pass(&mut app, "countoff-punch-take");
        assert!(app.countoff_left() > 0, "counting off");
        app.run("transport.record", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        let placed = app.engine.session().track(track).unwrap().clips().len();
        let left = take.exists();
        let _ = std::fs::remove_file(&take);
        assert_eq!(placed, 0, "{}", app.ui.status);
        assert_eq!(app.engine.undo_label().map(str::to_owned), undo);
        assert!(!left, "the take file is removed");
        assert_eq!(app.ui.status, "Punched out during the count-off: nothing was recorded.");
        assert!(!app.engine.transport.recording && !app.record_ready() && app.take_plan.is_none());
        assert!(app.is_playing() && app.countoff_left() > 0, "the count-off and playback go on");
        // The count-off ends and the transport rolls as a play pass, recording nothing.
        app.handle_transport(5.0);
        assert!(app.is_playing() && app.countoff_left() == 0 && app.engine.transport.position > 0);
        assert!(!app.engine.transport.recording);
        assert_eq!(app.engine.session().track(track).unwrap().clips().len(), 0);
        assert_eq!(app.ui.status, "Punched out during the count-off: nothing was recorded.");
    }

    /// Record pressed again during the count-off of a MIDI pass, plain, Loop Record or a punch
    /// with pre-roll: a key held through the count-off (written down just before the start)
    /// makes no clip and no undo step, nothing of the pass is left, and playback goes on.
    #[test]
    fn record_again_during_a_midi_count_off_records_nothing_and_plays_on() {
        use soundcraft_playback::midi::{MidiInputs, RecordedMidi};
        for (loop_record, pre_roll) in [(true, false), (false, true), (false, false)] {
            let mut app = armed("instrument");
            app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
            app.run("options.countoff", json!({"value": true})).unwrap();
            if loop_record || pre_roll {
                app.run("edit.select", json!({"start": 96_000, "end": 192_000})).unwrap();
            }
            app.run("options.loop_record", json!({"value": loop_record})).unwrap();
            app.run("options.pre_post_roll", json!({"value": pre_roll})).unwrap();
            let undo = app.engine.undo_label().map(str::to_owned);
            app.run("transport.record", json!({})).unwrap();
            app.handle_transport(1.0 / 60.0);
            assert!(app.engine.transport.recording && app.countoff_left() > 0, "loop {loop_record}: counting off");
            let start = app.record_start;
            app.midi_take.push(RecordedMidi { at: start - 1, port: 0, status: 0x90, data1: 60, data2: 100 });
            app.run("transport.record", json!({})).unwrap();
            app.handle_transport(1.0 / 60.0);
            let case = format!("loop {loop_record}, pre-roll {pre_roll}: {}", app.ui.status);
            assert_eq!(app.engine.session().tracks[0].clips().len(), 0, "{case}");
            assert_eq!(app.engine.undo_label().map(str::to_owned), undo, "{case}");
            assert_eq!(app.ui.status, "Punched out during the count-off: nothing was recorded.", "{case}");
            assert!(app.midi_take.is_empty() && app.midi_take_inputs.is_empty(), "{case}");
            assert!(!app.engine.transport.recording && !app.record_ready(), "{case}");
            assert!(app.is_playing() && app.countoff_left() > 0, "{case}: the count-off and playback go on");
        }
    }

    /// Record pressed again once the count-off is over is an ordinary punch-out: the take is
    /// placed with its undo step and the transport plays on.
    #[test]
    fn record_again_after_the_count_off_punches_out_and_places_the_take() {
        let mut app = armed("audio");
        let (track, take) = audio_count_off_pass(&mut app, "countoff-after-punch-take");
        app.handle_transport(5.0);
        assert!(app.countoff_left() == 0 && app.engine.transport.recording && app.engine.transport.position > 0);
        app.run("transport.record", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        let clips = app.engine.session().track(track).unwrap().clips().len();
        let left = take.exists();
        let _ = std::fs::remove_file(&take);
        assert_eq!(clips, 1, "{}", app.ui.status);
        assert!(left, "the placed take keeps its file");
        assert_eq!(app.ui.status, "Recorded 1 clip(s)");
        assert!(app.engine.undo_label().is_some());
        assert!(!app.engine.transport.recording && app.is_playing());
    }

    /// A device lost during a count-off joins the other side's loss into one message only until
    /// the transport starts again or the devices reopen: a later pass's loss is its own.
    #[test]
    fn a_count_off_loss_is_forgotten_once_the_transport_starts_or_the_devices_reopen() {
        for boundary in ["transport.play", "reconnect"] {
            let mut app = armed("instrument");
            app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
            app.run("options.countoff", json!({"value": true})).unwrap();
            app.run("transport.record", json!({})).unwrap();
            app.handle_transport(1.0 / 60.0);
            assert!(app.countoff_loss(true, "“Speakers” is unavailable", THEN).is_some(), "{boundary}");
            app.stop_play();
            app.run("options.countoff", json!({"value": false})).unwrap();
            if boundary == "reconnect" {
                app.reconnect_audio();
            } else {
                app.run(boundary, json!({})).unwrap();
                app.handle_transport(1.0 / 60.0);
                assert!(app.is_playing(), "{boundary}");
            }
            assert_eq!(app.countoff_loss(false, "“Mic” is unavailable", THEN), None, "{boundary}");
        }
    }

    /// The input lost during a count-off before playback alone: playback goes on (it needs no
    /// input) and the status line says the input is gone, not that the count-off stopped.
    #[test]
    fn an_input_lost_during_a_play_count_off_does_not_say_the_count_off_stopped() {
        let mut app = armed("audio");
        app.run("mix.record_arm", json!({"value": false})).unwrap();
        app.run("options.countoff", json!({"value": true})).unwrap();
        app.run("setup.click_countoff", json!({"countoff_only_record": false})).unwrap();
        app.run("transport.play", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert!(app.countoff_left() > 0 && !app.engine.transport.recording);
        app.input_trouble(soundcraft_playback::record::Trouble::Device("“Mic” is unavailable".into()));
        assert!(app.is_playing() && app.countoff_left() > 0, "the count-off and playback go on");
        assert!(app.ui.status.starts_with("Audio input: “Mic” is unavailable"), "{}", app.ui.status);
    }

    /// An audio input lost while only MIDI or instrument tracks are armed (the input stayed open
    /// from an earlier audio pass or input monitoring): the MIDI pass does not need it, so Record
    /// Ready holds; the loss is kept for an audio pass. An output loss still cancels it.
    #[test]
    fn an_input_lost_in_record_ready_for_a_midi_pass_keeps_record_ready() {
        for (output, cancels) in [(false, false), (true, true)] {
            let mut app = armed("instrument");
            app.run("transport.record_ready", json!({})).unwrap();
            app.handle_transport(1.0 / 60.0);
            let ready = app.ui.status.clone();
            assert_eq!(app.device_gone(output, "“Mic” is unavailable", THEN), cancels, "output {output}");
            assert_eq!(app.record_ready(), !cancels, "output {output}");
            if !cancels {
                assert_eq!(app.ui.status, ready);
                assert!(app.lost_input.is_some(), "kept for an audio pass");
            }
        }
    }

    /// Record again and Stop end Record Ready with a message, never an empty status line.
    #[test]
    fn leaving_record_ready_by_a_gesture_says_so() {
        for (cmd, says) in [("transport.record_ready", "Record was pressed again"), ("transport.stop", "Stop was pressed")] {
            let mut app = armed("audio");
            app.run("transport.record_ready", json!({})).unwrap();
            app.handle_transport(1.0 / 60.0);
            assert!(app.record_ready());
            app.run(cmd, json!({})).unwrap();
            app.handle_transport(1.0 / 60.0);
            assert!(!app.record_ready());
            assert!(app.ui.status.starts_with("Record Ready off: ") && app.ui.status.contains(says), "{cmd}: {:?}", app.ui.status);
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

    /// A MIDI record pass counting off from 2 s (2 bars at 120 bpm: 4 s), a key held through the
    /// count-off, a memory location at 10 s, and the undo step before the pass. With `loop_record`
    /// it is a Loop Record pass round 2–6 s.
    fn counting_midi_pass(loop_record: bool) -> (SoundApp, Option<String>) {
        use soundcraft_playback::midi::{MidiInputs, RecordedMidi};
        let mut app = armed("instrument");
        app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
        app.run("options.countoff", json!({"value": true})).unwrap();
        app.run("markers.add", json!({"at": 480_000, "number": 1})).unwrap();
        if loop_record {
            app.run("edit.select", json!({"start": 96_000, "end": 288_000})).unwrap();
            app.run("options.loop_record", json!({"value": true})).unwrap();
        } else {
            app.run("transport.locate", json!({"at": 96_000})).unwrap();
        }
        app.handle_transport(1.0 / 60.0);
        let undo = app.engine.undo_label().map(str::to_owned);
        app.run("transport.record", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert!(app.engine.transport.recording && app.countoff_left() > 0, "counting off");
        assert_eq!(app.record_start, 96_000);
        app.midi_take.push(RecordedMidi { at: 95_999, port: 0, status: 0x90, data1: 60, data2: 100 });
        (app, undo)
    }

    /// Nothing of a pass cancelled during its count-off is kept: no clip, no undo step, no MIDI,
    /// and the transport is out of record.
    fn assert_nothing_recorded(app: &SoundApp, undo: &Option<String>, case: &str) {
        assert_eq!(app.engine.session().tracks[0].clips().len(), 0, "{case}: {}", app.ui.status);
        assert_eq!(&app.engine.undo_label().map(str::to_owned), undo, "{case}");
        assert!(app.midi_take.is_empty() && app.midi_take_inputs.is_empty(), "{case}");
        assert!(!app.engine.transport.recording && !app.record_ready() && app.take_plan.is_none(), "{case}");
    }

    /// A ruler click or `transport.locate` during the count-off of a record pass, after its start
    /// or before it, and during a Loop Record count-off: the pass is cancelled (nothing is kept)
    /// and the transport plays on from there at once, out of record and in a line. Before, the
    /// count-off went on from there while the take kept the old start.
    #[test]
    fn a_locate_during_a_record_count_off_cancels_the_pass_and_plays_on_from_there() {
        for (loop_record, at) in [(false, 432_000), (false, 48_000), (true, 432_000)] {
            let (mut app, undo) = counting_midi_pass(loop_record);
            let case = format!("loop {loop_record}, at {at}");
            app.run("transport.locate", json!({"at": at})).unwrap();
            app.handle_transport(0.0);
            assert_nothing_recorded(&app, &undo, &case);
            assert_eq!(app.ui.status, "Located during the count-off: nothing was recorded.", "{case}");
            assert!(app.is_playing() && app.countoff_left() == 0, "{case}: plays at once");
            app.handle_transport(1.0);
            assert_eq!(app.engine.transport.position, at + 48_000, "{case}: plays on from there in a line");
            assert!(!app.engine.transport.recording, "{case}");
            assert_nothing_recorded(&app, &undo, &case);
        }
    }

    /// The same for an audio pass: its take makes no clip and its file goes.
    #[test]
    fn a_locate_during_an_audio_count_off_places_no_take_and_removes_its_file() {
        let mut app = armed("audio");
        let undo = app.engine.undo_label().map(str::to_owned);
        let (track, take) = audio_count_off_pass(&mut app, "countoff-locate-take");
        assert!(app.countoff_left() > 0, "counting off");
        app.run("transport.locate", json!({"at": 432_000})).unwrap();
        app.handle_transport(0.0);
        let placed = app.engine.session().track(track).unwrap().clips().len();
        let left = take.exists();
        let _ = std::fs::remove_file(&take);
        assert_eq!(placed, 0, "{}", app.ui.status);
        assert_eq!(app.engine.undo_label().map(str::to_owned), undo);
        assert!(!left, "the take file is removed");
        assert!(app.is_playing() && app.countoff_left() == 0 && !app.engine.transport.recording);
        assert_eq!(app.engine.transport.position, 432_000);
    }

    /// `transport.play {from}` during the count-off of a record pass: as a locate, the pass is
    /// cancelled and the transport plays on from there, out of record.
    #[test]
    fn play_from_during_a_record_count_off_cancels_the_pass_and_plays_on_from_there() {
        let (mut app, undo) = counting_midi_pass(false);
        app.run("transport.play", json!({"from": 432_000})).unwrap();
        app.handle_transport(0.0);
        assert_nothing_recorded(&app, &undo, "play from");
        assert_eq!(app.ui.status, "Located during the count-off: nothing was recorded.");
        assert!(app.is_playing() && app.countoff_left() == 0);
        app.handle_transport(1.0);
        assert_eq!(app.engine.transport.position, 480_000, "plays on from there");
        assert_nothing_recorded(&app, &undo, "play from");
    }

    /// Play Edit during the count-off of a record pass: the pass is cancelled and the selection
    /// plays at once, without a count-off, out of record, and stops at its end.
    #[test]
    fn play_edit_during_a_record_count_off_cancels_the_pass_and_plays_the_selection() {
        let (mut app, undo) = counting_midi_pass(false);
        app.run("edit.select", json!({"start": 288_000, "end": 384_000})).unwrap();
        app.run("transport.play_selection", json!({})).unwrap();
        app.handle_transport(0.0);
        assert_nothing_recorded(&app, &undo, "play edit");
        assert_eq!(app.ui.status, "Restarted during the count-off: nothing was recorded.");
        assert!(app.is_playing() && app.countoff_left() == 0, "plays at once");
        assert_eq!(app.engine.transport.position, 288_000, "from the selection");
        app.handle_transport(1.0);
        assert!(app.is_playing() && !app.engine.transport.recording);
        app.handle_transport(1.5);
        assert!(!app.is_playing(), "stops at the end of the selection");
        assert_nothing_recorded(&app, &undo, "play edit");
    }

    /// Half-Speed Playback during the count-off of a record pass: the pass is cancelled and the
    /// transport stops at the start, as Stop does then; nothing plays.
    #[test]
    fn half_speed_during_a_record_count_off_cancels_the_pass_and_stops() {
        let (mut app, undo) = counting_midi_pass(false);
        app.run("edit.select", json!({"start": 288_000, "end": 384_000})).unwrap();
        app.run("transport.half_speed", json!({})).unwrap();
        app.handle_transport(0.0);
        assert_nothing_recorded(&app, &undo, "half speed");
        assert_eq!(app.ui.status, "Stopped during the count-off: nothing was recorded.");
        assert!(!app.is_playing() && app.countoff_left() == 0, "stops");
        assert_eq!(app.engine.transport.position, 96_000, "the counter stays at the start");
        app.handle_transport(1.0);
        assert!(!app.is_playing(), "nothing plays");
    }

    /// Rewind, Fast Forward, Return to Zero and Go to End during the count-off of a record pass:
    /// the pass is cancelled and the transport stops where they go.
    #[test]
    fn rewind_fast_forward_return_to_zero_and_go_to_end_during_a_record_count_off_cancel_the_pass_and_stop() {
        for (cmd, to) in
            [("transport.rewind", Some(48_000)), ("transport.fast_forward", Some(144_000)), ("transport.rtz", Some(0)), ("transport.go_to_end", None)]
        {
            let (mut app, undo) = counting_midi_pass(false);
            let to = to.unwrap_or_else(|| app.engine.session().content_end());
            app.run(cmd, json!({"seconds": 1.0})).unwrap();
            app.handle_transport(0.0);
            assert_nothing_recorded(&app, &undo, cmd);
            assert_eq!(app.ui.status, "Stopped during the count-off: nothing was recorded.", "{cmd}");
            assert!(!app.is_playing() && app.countoff_left() == 0, "{cmd}: stops");
            assert_eq!(app.position(), to, "{cmd}");
            assert_eq!(app.engine.transport.position, to, "{cmd}");
        }
    }

    /// A memory location recalled during the count-off of a record pass only moves the selection:
    /// the count-off goes on and the pass records from its own start.
    #[test]
    fn a_marker_recall_during_a_record_count_off_only_moves_the_selection() {
        let (mut app, _) = counting_midi_pass(false);
        app.midi_take.clear();
        app.run("markers.recall", json!({"number": 1})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert!(app.engine.transport.recording && app.is_playing() && app.countoff_left() > 0, "the count-off goes on");
        assert_eq!(app.engine.session().edit.selection, Range::point(480_000), "the selection moves");
        assert_eq!(app.engine.transport.position, 96_000, "the transport stays at the start");
        app.handle_transport(5.0);
        assert_eq!(app.countoff_left(), 0);
        assert!(app.engine.transport.recording, "records");
        assert_eq!(app.record_start, 96_000, "from its own start");
        let at = app.engine.transport.position;
        assert!((144_000..146_000).contains(&at), "rolled from its own start: {at}");
    }

    /// A count-off before playback alone is not a pass: a locate during it moves where the
    /// transport starts and the count-off goes on, as before.
    #[test]
    fn a_locate_during_a_play_count_off_moves_its_start_and_the_count_off_goes_on() {
        let mut app = armed("instrument");
        app.run("mix.record_arm", json!({"value": false})).unwrap();
        app.run("options.countoff", json!({"value": true})).unwrap();
        app.run("setup.click_countoff", json!({"countoff_only_record": false})).unwrap();
        app.run("transport.play", json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert!(app.countoff_left() > 0 && !app.engine.transport.recording);
        app.run("transport.locate", json!({"at": 432_000})).unwrap();
        app.handle_transport(0.0);
        assert!(app.is_playing() && app.countoff_left() > 0, "the count-off goes on");
        assert_eq!(app.engine.transport.position, 432_000);
        assert!(!app.ui.status.contains("nothing was recorded"), "{}", app.ui.status);
        app.handle_transport(5.0);
        let at = app.engine.transport.position;
        assert!((480_000..482_000).contains(&at), "rolls from there: {at}");
    }
}
