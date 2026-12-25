use super::audio::{age_meters, feed_meter};
use super::plugins::failed_plugin_status;
use super::{Gesture, MainWindow, MeterDisplay, Range, Samples, SoundApp, TrackId, TransportRequest, json};

/// How long Stop and Record wait for the autosave to write the plan of a take waiting to be placed.
const WAITING_TAKE_SAVE_LIMIT: std::time::Duration = std::time::Duration::from_secs(5);

/// What Stop's notice about a take it couldn't read back starts with.
pub(super) fn take_unread() -> &'static str {
    crate::localization::text("A take couldn't be read from its Media Folder.")
}

/// What the notice says next, once the plan of the take is on disk.
pub(super) fn take_waits() -> &'static str {
    crate::localization::text("It is waiting to be placed: reconnect the folder, then quit SoundCraft and open it again to recover the take.")
}

/// Whether another automation-write pass is due: the transport moved at least
/// `step` since `last` in either direction. `last == i64::MIN` marks "never
/// written", so the first pass after (re)start is always due. Saturating
/// arithmetic keeps restarts and loop wraps overflow-free: the previous
/// `(pos - last).abs()` panicked in debug builds on the first playing frame,
/// when `last` is still `i64::MIN`.
pub(crate) fn automation_step_due(pos: Samples, last: Samples, step: Samples) -> bool {
    last == i64::MIN || pos.saturating_sub(last) >= step || last.saturating_sub(pos) >= step
}

/// Hands the auditions among `reqs` to `push`, oldest first, and takes them out; the other
/// requests stay, in order. Stops at the first one `push` could not queue: the queue then flags
/// the loss and the audio thread releases every auditioned note, and a note sent after the
/// failure could get in after that release and never be released. The rest are dropped unsent.
/// False when one was dropped.
fn send_until_full(reqs: &mut Vec<TransportRequest>, mut push: impl FnMut(TrackId, Option<u8>, u8) -> bool) -> bool {
    let mut all = true;
    reqs.retain(|r| match *r {
        TransportRequest::Audition { track, note, velocity } => {
            all = all && push(track, note, velocity);
            false
        }
        _ => true,
    });
    all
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

/// The status line while a file is listened to.
fn previewing(path: &std::path::Path) -> String {
    crate::localized_format!("Previewing {name}", name = crate::panels::workspace::file_name(path))
}

/// Whether a request ends a preview asked for before it. Not Record, which may not start.
fn ends_preview(r: &TransportRequest) -> bool {
    use TransportRequest as R;
    matches!(
        r,
        R::PreviewStop
            | R::Stop
            | R::Pause
            | R::Play
            | R::TogglePlay
            | R::PlayRange(_)
            | R::PlayFrom(_)
            | R::PlaySelection
            | R::HalfSpeed
            | R::ResetSession
    )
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

    /// Notes that the record pass is at `at`: from the start of its punch or loop range on, it ran
    /// through that range (`punch_reached`).
    fn note_pass_at(&mut self, at: Samples) {
        if self.engine.transport.recording && self.punch.is_some_and(|p| at >= p.start) {
            self.punch_reached = true;
        }
    }

    /// Notes where the record pass is as the playhead is moved elsewhere: the audio engine may have
    /// got further than the position read back on the last frame.
    fn note_pass_leaving(&mut self) {
        if let Some(at) = self.player.as_ref().map(|p| p.position()) {
            self.note_pass_at(at);
        }
        self.note_pass_at(self.engine.transport.position);
    }

    fn start_play(&mut self, from: Samples, end: Option<Samples>, looped: Option<Range>) {
        // A manual value entered while stopped is the static fader level. Once playback starts,
        // Read automation takes control again.
        self.stopped_volume_overrides.clear();
        self.stopped_send_overrides.clear();
        // Started over while playing (Play Edit, Half-Speed): the pass leaves the playhead's place
        // as at a locate.
        if self.engine.transport.playing {
            self.note_pass_leaving();
            self.leave_pass(self.engine.transport.position);
        }
        // An insert moved while auditioned and played in the same tick: the session carries the
        // auditions' new slots, as the paired update in `logic` does.
        let auditions = self.audition_changes();
        if let Some(p) = &self.player {
            p.update_session_with(self.engine.session_arc(), self.engine.state_generations(), auditions);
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
        // Playing is acting on what the status line said about the audio devices: MIDI news may replace it again.
        self.audio_problem = None;
        self.engine.transport.position = from;
        self.last_write_at = i64::MIN;
        self.write_start = from;
        // A fresh start resumes the playhead follow: clear a manual hold and
        // re-sync the follow tracker so the current view is not mistaken for
        // an outside move on the first frame.
        self.edit_layout.follow_hold = false;
        self.edit_layout.last_scroll = self.engine.session().edit.zoom.scroll;
        self.edit_layout.last_follow_to = None;
    }

    /// Stop for a reason that is no transport request (playback ran to its end, the audio device
    /// went, a file action ended a recording). The player's Stop resets the instruments, so a note
    /// the editor shows as sounding is not heard any more: its key goes dark, as after a Stop
    /// request ([`crate::panels::midi_editor::audition_cancelled`]). A note-on still waiting among
    /// the transport requests goes out after the Stop, so that note stays held.
    pub(crate) fn stop_play_unasked(&mut self) {
        let cuts = self.audition_cuts();
        self.stop_play();
        if self.audition_cuts() != cuts {
            let waiting = std::mem::take(&mut self.engine.transport_requests);
            crate::panels::midi_editor::audition_cancelled(self, &waiting);
            self.engine.transport_requests = waiting;
        }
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
        // An automation pass ends here, not on the next frame: a Play queued after this Stop
        // starts a new pass instead of carrying this one on. It ends before the take is placed, so
        // the take is the newest step and one Undo removes it. The record pass stops taking in
        // first, so what is heard or played while the automation pass ends is not in the take.
        let recording = self.engine.transport.recording;
        let midi_pass = if recording { self.end_capture() } else { None };
        self.write_automation();
        if recording {
            self.finish_recording(midi_pass);
        }
        self.sim = None;
        self.play_loop = None;
        self.engine.transport.recording = false;
        // Snapshot the session flags first: `session_mut` below needs a
        // mutable borrow, so no session borrow may span it.
        let (follow_insertion, after_playback, scroll) = {
            let s = self.engine.session();
            (s.edit.insertion_follows_playback, s.edit.scrolling == "after_playback", s.edit.zoom.scroll)
        };
        // A selection moved or made during the record pass is where the transport goes after it.
        let cued = std::mem::take(&mut self.selection_cued);
        if follow_insertion && !cued {
            let pos = self.engine.transport.position;
            let edit = &mut self.engine.session_mut().edit;
            edit.selection = Range::point(pos);
            if edit.link_timeline_edit {
                edit.timeline_selection = edit.selection;
            }
        }
        self.edit_layout.stopped = after_playback.then_some((scroll, self.engine.transport.position));
        self.edit_layout.follow_hold = false;
    }

    /// Start a record pass, into `asked` when the Record was asked with another selection than
    /// the edit selection now (a Return to Zero after it moved that), else the edit selection.
    pub(crate) fn start_recording(&mut self, asked: Option<Range>) {
        // A take Stop couldn't read keeps its plan for recovery (`finish_recording`): a new pass
        // would replace that plan, and with it where the take goes. Refused before anything
        // starts: the recorder, MIDI, the transport, the autosave and the session stay as they are.
        if self.take_plan.is_some() {
            let why =
                crate::localization::text("Cannot record: the last take couldn't be read from its Media Folder and is still waiting to be placed.");
            // Quitting only helps once the plan is on disk: a save that failed at Stop is tried again here.
            let how = match self.take_unsaved.then(|| self.save_waiting_take_plan()) {
                Some(Err(fix)) => fix,
                _ => crate::localization::text(
                    "Reconnect the folder, then quit SoundCraft and open it again to recover that take before recording another.",
                )
                .into(),
            };
            self.ui.status = format!("{why} {how}");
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
        if audio_tracks && self.player.as_ref().is_some_and(soundcraft_playback::Player::output_pending) {
            // The input would be opened here, on the UI thread, through the audio system the
            // output is still waiting on (#2222).
            self.ui.say(crate::localization::text("Cannot record: the audio output device has not answered yet.").into());
            // This says that the device has not answered: the notice of it would only take this one's place.
            self.output_wait_said = true;
            return;
        }
        if audio_tracks {
            self.ensure_input();
            // The input can be open since long before this take (input monitoring).
            self.say_fallback_input();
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
        self.begin_recording(takes, asked);
    }

    /// Start the record pass that captures `takes` (none for a MIDI-only pass): punch in at the
    /// playhead while playing, or play from the pre-roll into the selection (looped when loop
    /// recording). `asked` is the selection the Record was asked with, when that is no longer the edit selection.
    fn begin_recording(&mut self, takes: Vec<soundcraft_engine::io::Take>, asked: Option<Range>) {
        self.lost_shown = 0;
        self.punch_reached = false;
        self.begin_midi_take();
        if let Some(p) = &self.player {
            p.set_recording(true);
        }
        let already_playing = self.is_playing();
        self.engine.transport.recording = true;
        // A pass started: an audio device problem said before it no longer holds the status line,
        // so a MIDI device lost during this pass is said.
        self.audio_problem = None;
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
        self.take_plan = Some(soundcraft_engine::io::Recording { start: self.record_start, pass, punch: self.punch, rate, takes });
        if let Some(root) = self.autosave_dir.clone() {
            self.queue_autosave(root);
        }
    }

    /// Arm the input for the record-enabled tracks. The takes go into the Media Folder set to
    /// record into when there is one (refused while it isn't connected); otherwise a session never
    /// saved records into its autosave folder. Returns the takes it records.
    fn arm_recorder(&mut self) -> Result<Vec<soundcraft_engine::io::Take>, String> {
        let media_folder = soundcraft_engine::io::record_folder(&self.engine).map_err(|e| e.to_string())?;
        // It is connected now: its drive is known from here on, also for a folder that was set up
        // while its drive was away.
        #[cfg(any(unix, windows))]
        if let Some(folder) = &media_folder {
            self.engine.media_catalog.remember_drive(folder);
            if self.ui.media_catalog != self.engine.media_catalog {
                self.ui.media_catalog = self.engine.media_catalog.clone();
                // Saved this frame: recovering the take after a crash needs to know its drive.
                self.recent_changed = true;
            }
        }
        // Takes recorded into a Media Folder don't need a folder for a session never saved, so
        // without an autosave folder no temporary one is made for them.
        let unsaved_dir = if media_folder.is_some() && self.autosave_dir.is_none() { std::path::PathBuf::new() } else { self.unsaved_media_dir()? };
        let Some(r) = &mut self.recorder else { return Err(crate::localization::text("no audio input device").into()) };
        // A replacement input is not what the tracks' input routes were set for: a track on a channel
        // it does not have would record another one, wrapped into its range, and the take could not be
        // put right afterwards. (An input the user chose, or the default, keeps that wrapping.)
        if r.fell_back
            && let Some((track, needed)) = soundcraft_engine::io::track_beyond_input(&self.engine, r.channels)
        {
            return Err(crate::localized_format!(
                "the replacement input “{name}” has too few channels for the track “{track}”: it needs {needed}",
                name = r.device_name,
                track = track,
                needed = needed
            ));
        }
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
        r.arm(plan, files)?;
        self.signal.new_take();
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

    /// Ends what the record pass takes in, MIDI and audio, without placing the takes: what is
    /// played or heard from now on is not part of them. No input device is open when the pass
    /// was MIDI only. Returns the MIDI pass for [`Self::finish_recording`] to wait for.
    fn end_capture(&mut self) -> Option<u64> {
        let midi_pass = self.end_midi_pass();
        if let Some(p) = &self.player {
            match midi_pass {
                Some(pass) => p.end_recording(pass),
                None => p.set_recording(false),
            }
        }
        if let Some(r) = &self.recorder {
            r.stop_capture();
        }
        midi_pass
    }

    /// Ends recording, clears the punch state and places the recorded takes (from the recorder
    /// or the take plan when the recorder is already gone). The caller has ended the capture
    /// ([`Self::end_capture`], which returned `midi_pass`).
    fn finish_recording(&mut self, midi_pass: Option<u64>) {
        self.end_record_pass(midi_pass, false);
    }

    /// Ends the record pass where the transport is now, as a locate ends it: the audio takes of a
    /// full-speed pass in a line are trimmed there too, so nothing the input took in after that
    /// point is kept. A half-speed pass keeps its whole audio takes, as at Stop.
    fn finish_recording_at_locate(&mut self, midi_pass: Option<u64>) {
        self.end_record_pass(midi_pass, true);
    }

    /// [`Self::finish_recording`], with the audio takes of a full-speed pass in a line cut at the
    /// pass's end when `cut`.
    fn end_record_pass(&mut self, midi_pass: Option<u64>, cut: bool) {
        // A locate ends the pass at the press. The player runs on while the takes are finished
        // below, so where it is now is the end, not where it is after that.
        let pressed_at = cut.then(|| super::midi::pass_stop(self.player.as_ref().map(|p| p.position()), self.engine.transport.position));
        self.engine.transport.recording = false;
        self.stop_note.clear();
        // A selection made during the pass (a drag in the track area) stays after Stop.
        if self.record_selection.take().is_some_and(|at_start| at_start != self.engine.session().edit.selection) {
            self.selection_cued = true;
        }
        let reached = std::mem::take(&mut self.punch_reached);
        self.take_unread = false;
        self.take_notice = None;
        self.take_just_ended = false;
        self.take_unsaved = false;
        // The audio thread writes down what was played up to the stop; the clips wait for that.
        let plan = self.take_plan.take();
        self.punch = None;
        self.autosaved_rev = 0;
        // The recorder can already be gone (tests run headless): the plan still names the takes,
        // so place what it holds; with neither, there is nothing to place.
        // An input that delivered only exact zeros since it opened recorded a silent take.
        let silent = self.silent_input();
        let mut silent_inputs = Vec::new();
        let mut take_inputs = Vec::new();
        let mut device_channels = 0;
        let (takes, problem) = match (&mut self.recorder, &plan) {
            (Some(r), _) => {
                let done = r.finish();
                // An input that went dead (or never came) for the whole take, on a device that
                // delivers elsewhere: the device-wide check above does not see it.
                silent_inputs = r.silent_in_take().to_vec();
                take_inputs = r.take_inputs().to_vec();
                device_channels = r.channels;
                done
            }
            (None, Some(plan)) => (plan.takes.iter().map(|t| (t.track, t.path.clone())).collect(), None),
            (None, None) => (Vec::new(), None),
        };
        let midi_confirmed = self.await_midi_capture(midi_pass);
        // Where the pass ended: the audio engine's own position is the freshest.
        let engine_at = self.player.as_ref().map(|p| p.position());
        let stopped_at = pressed_at.unwrap_or_else(|| super::midi::pass_stop(engine_at, self.engine.transport.position));
        let plan = plan.unwrap_or_else(|| soundcraft_engine::io::Recording {
            start: self.record_start,
            pass: None,
            punch: self.punch,
            rate: 0,
            takes: Vec::new(),
        });
        // A pass in a line that a locate ended keeps the record start to the press, inside the
        // punch range when there is one. An empty span keeps nothing: the pass ended before its
        // punch range began. A pass that went round a loop is laid out as Stop lays it out. So is
        // one at half speed: the input takes in more than the playhead moves, so a cut at the
        // playhead would leave out audio that was played.
        let full_speed = self.player.as_ref().is_none_or(|p| p.speed() >= 1.0);
        let cut_punch = (cut && full_speed && plan.pass.is_none() && self.play_loop.is_none()).then(|| {
            let kept = Range::new(plan.start, stopped_at.max(plan.start));
            plan.punch.map_or(kept, |p| p.intersect(&kept).unwrap_or(Range::point(kept.start)))
        });
        // A loop take stopped before the middle of its first pass is discarded.
        let loop_audio = plan.pass.is_some() && !takes.is_empty();
        // A take in a Media Folder that couldn't be read keeps its plan, for recovery to place it
        // once the folder is back: the autosaves after this Stop still hold it.
        let placing = match cut_punch {
            Some(punch) => soundcraft_engine::io::Recording { punch: Some(punch), ..plan.clone() },
            None => plan.clone(),
        };
        let (placed, kept) = soundcraft_engine::io::finish_recording_keeping(&mut self.engine, &placing, takes);
        // The takes are placed outside the command path, and can overwrite a clip an open dialog is for.
        self.dialogs.session_changed(self.engine.session());
        // A pass stopped before its range, a punch or a loop (still in the pre-roll), that never
        // reached it: its takes hold nothing to place, so an unreadable file there leaves no take
        // waiting. One moved back before the range after it got there did run through it.
        let before_range = !reached && plan.punch.is_some_and(|p| stopped_at < p.start);
        let before_punch = plan.pass.is_none() && before_range;
        self.take_plan = kept.filter(|_| !before_range);
        // How many passes of a loop were placed on each track: a playlist holds one, whole or in
        // the clips of several files.
        let placed_ids: std::collections::HashSet<_> = placed.clips.iter().copied().collect();
        let passes =
            self.engine.session().tracks.iter().map(|t| t.playlists.iter().filter(|p| p.clips.iter().any(|c| placed_ids.contains(&c.id))).count());
        let passes = passes.max().unwrap_or(0);
        let waiting = self.take_plan.is_some();
        self.take_unread = waiting;
        self.take_just_ended = waiting;
        // With no autosave folder the plan can't be kept past this Stop either.
        let unkept = self.drop_plan_without_autosave();
        let ids = placed.clips;
        // A punch keeps only its range: an input that went dead there recorded a silent clip,
        // whatever it delivered in the pre- and post-roll around it.
        let silent_inputs = super::audio::silent_where_kept(self.engine.session(), &ids, &take_inputs, device_channels, silent_inputs);
        // The audio engine may have confirmed the pass while the audio takes were finished: the
        // stop position and what the user is told go by one answer.
        let midi_confirmed = midi_confirmed || self.midi_pass_stopped_at(midi_pass).is_some();
        // MIDI goes where the audio of the pass goes: the loop, the punch range, or all of it. A
        // pass punched in while a loop was playing went on round that loop.
        let midi_loop = super::midi::recorded_loop(&plan).or(self.play_loop);
        // A loop pass stopped somewhere inside the loop: where, the audio engine said with its
        // confirmation, in step with the rounds it wrote into the take. Its position now may be
        // a round further on; without the confirmation there is no position to trust, and the
        // keys still down are held to the end of the loop (the take is reported as incomplete).
        // A pass in a line stopped while playback goes on (Record pressed again) ends there too,
        // not where the playhead has got to since.
        let midi_start = self.midi_record_start();
        self.record_heard_lag = 0;
        let (midi_range, midi_kind) =
            super::midi::midi_take_span(midi_loop, plan.punch, midi_start, stopped_at, self.midi_pass_stopped_at(midi_pass));
        let (midi_clips, midi_problem) = self.finish_midi_take(midi_range, plan.punch.map(|p| p.end), !ids.is_empty(), midi_confirmed, midi_kind);
        self.ui.status = if waiting && ids.is_empty() && midi_clips == 0 && !before_punch {
            crate::localization::text("Nothing could be placed in the session").to_string()
        } else if plan.pass.is_some() && midi_clips == 0 {
            if ids.is_empty() && loop_audio {
                // Every position after the pre-roll is inside the loop.
                loop_take_not_placed(&placed.load_errors, before_range)
            } else {
                crate::localized_format!("Loop-recorded {} take(s)", passes)
            }
        } else if ids.is_empty() && midi_clips == 0 && before_punch {
            crate::localization::text("Stopped before the punch-in point: nothing was recorded").to_string()
        } else if ids.is_empty() && midi_clips == 0 && placed.load_errors.is_empty() {
            crate::localization::text("Nothing was recorded: the record-enabled tracks received no input").to_string()
        } else {
            crate::localized_format!("Recorded {} clip(s)", ids.len() + midi_clips)
        };
        // A take that lost MIDI input, or whose end was not confirmed, is not reported as complete.
        if let Some(p) = midi_problem {
            self.ui.status = format!("{} ({p})", self.ui.status);
        }
        // Each with the words that tell it is in a status already.
        let unread = placed.load_errors.first().map(|err| (format!("({err})"), err.clone()));
        let failed = problem.as_ref().map(|p| (format!("({p})"), p.clone()));
        self.stop_note = unread.into_iter().chain(failed).chain(unkept.clone().map(|note| (note.clone(), note))).collect();
        // Nor is one that isn't in the session whole (a loop take that wasn't placed is named already).
        if let Some(err) = placed.load_errors.first().filter(|err| !self.ui.status.contains(err.as_str())) {
            self.ui.status = format!("{} ({err})", self.ui.status);
        }
        if let Some(p) = problem {
            log::warn!("recording: {p}");
            self.ui.status = format!("{} ({p})", self.ui.status);
        }
        if waiting {
            let recorded = std::mem::take(&mut self.ui.status);
            let unread = take_unread();
            let next = unkept.unwrap_or_else(|| match self.save_waiting_take_plan() {
                Ok(()) => take_waits().into(),
                Err(fix) => {
                    // The next frame's autosave tries it again.
                    self.autosaved_rev = 0;
                    fix
                }
            });
            self.ui.status = format!("{recorded}. {unread} {next}");
            self.take_notice = Some(self.ui.status.clone());
            self.ui.announce_status();
        }
        if let Some((name, rate)) = silent.filter(|_| !ids.is_empty()) {
            self.say_silent_take(&name, rate);
        } else if !silent_inputs.is_empty() && !ids.is_empty() {
            self.say_silent_inputs(&silent_inputs);
        }
    }

    /// Write the plan of the take waiting to be placed to the autosave now, since quitting only
    /// helps once it is on disk for the next launch. On failure, what to tell the user: to fix the
    /// autosave before quitting, and why it failed. A disk that stalls instead of failing is waited
    /// on for [`WAITING_TAKE_SAVE_LIMIT`] only: then it counts as a failure, so Stop and Record
    /// still answer, and the write goes on in the background.
    fn save_waiting_take_plan(&mut self) -> Result<(), String> {
        self.capture_plugin_states();
        if self.write_autosave_within(WAITING_TAKE_SAVE_LIMIT) { Ok(()) } else { Err(std::mem::take(&mut self.ui.status)) }
    }

    /// Cmd+. (Ctrl+. off macOS). While recording it stops and discards the take: its files leave
    /// the disk, no clip or playlist is added and nothing reaches the undo history; in Loop Record
    /// every pass of it goes. Destructive Record does not allow it. Otherwise it is Stop.
    fn cancel_take(&mut self) {
        if !self.engine.transport.recording {
            if self.is_playing() {
                self.stop_play();
            }
            return;
        }
        if self.engine.session().edit.record_mode == "destructive" {
            self.ui.status = crate::localization::text("Cannot cancel the take while Destructive Record is on").into();
            return;
        }
        let looped = self.take_plan.as_ref().is_some_and(|p| p.pass.is_some());
        let kept = self.discard_recording();
        self.stop_play();
        self.ui.status = if looped {
            crate::localization::text("Loop record cancelled: every take of the pass was discarded")
        } else {
            crate::localization::text("Record take cancelled: nothing was kept")
        }
        .to_string();
        if let Some(p) = kept {
            log::warn!("cancelled take: {p}");
            self.ui.status = format!("{} ({p})", self.ui.status);
        }
    }

    /// Ends recording without placing anything: the audio input and the MIDI pass stop as for
    /// [`Self::finish_recording`], then the take's files are deleted and its MIDI dropped. Returns
    /// the files that could not be deleted, if any.
    fn discard_recording(&mut self) -> Option<String> {
        let midi_pass = self.end_capture();
        self.engine.transport.recording = false;
        // Nothing said about an earlier take is about this one.
        self.stop_note.clear();
        (self.punch_reached, self.take_unread, self.take_just_ended, self.take_unsaved) = (false, false, false, false);
        self.take_notice = None;
        // A selection made during the pass stays, as after Stop.
        if self.record_selection.take().is_some_and(|at_start| at_start != self.engine.session().edit.selection) {
            self.selection_cued = true;
        }
        // The autosave goes on without the plan, so crash recovery has no take to bring back.
        let plan = self.take_plan.take();
        self.punch = None;
        self.autosaved_rev = 0;
        // The recorder names every file of a long take, but not one it got no input for.
        let mut files: Vec<std::path::PathBuf> = plan.iter().flat_map(|p| &p.takes).map(|t| t.path.clone()).collect();
        let recorded = self.recorder.as_mut().map(|r| r.finish().0).unwrap_or_default();
        files.extend(recorded.into_iter().map(|(_, path)| path));
        files.sort();
        files.dedup();
        // The audio engine still answers for the pass, so the next one does not wait on it.
        let _ = self.await_midi_capture(midi_pass);
        self.discard_midi_take();
        // Before a file goes: a crash with the plan still on disk would place the cancelled take, or
        // give its plan to the next take that is recorded under the same name.
        let plan_cleared = self.clear_plan_from_autosave();
        let left = soundcraft_engine::io::delete_takes(&self.engine, &files);
        let mut problems = Vec::new();
        if !left.is_empty() {
            problems.push(crate::localized_format!("could not delete {files}", files = left.join("; ")));
        }
        if !plan_cleared {
            problems.push(crate::localization::text("the autosave could not be updated, so the take may come back after a crash").into());
        }
        (!problems.is_empty()).then(|| problems.join("; "))
    }

    /// Writes the autosave without the plan of the take and waits for it (for [`WAITING_TAKE_SAVE_LIMIT`] at most), so the
    /// plan is off the disk when this returns. A session with nothing unsaved keeps no autosave folder, as
    /// [`Self::autosave_changes`] has it. False when that failed or took longer, and the plan may still be on disk.
    fn clear_plan_from_autosave(&mut self) -> bool {
        if self.autosave_dir.is_none() || self.autosaver.is_none() {
            return true;
        }
        if self.engine.is_dirty() {
            return self.write_autosave_within(WAITING_TAKE_SAVE_LIMIT);
        }
        self.release_autosave(false);
        self.autosaver.as_ref().is_some_and(|w| w.flush_within(WAITING_TAKE_SAVE_LIMIT).is_ok())
    }

    /// While playing, record volume automation from fader positions for tracks in Write mode, and
    /// for Touch/Latch tracks whose fader is (or, for Latch, was) being moved. Send levels follow the
    /// same rules, per send, from its slot or its floating send window. Each point replaces the
    /// automation since the previous one, and Stop writes a last point. A pass and whatever is
    /// dragged during it, its fader included, are one undo step; a locate while playing ends that
    /// step, so a pass with a locate is one step each side of it. The points that close the ride
    /// where the playhead leaves are in the step before the locate.
    ///
    /// Behind plugins that make the sound late, all of this happens where that sound is on the
    /// timeline, not where the playhead is (see [`Self::heard`]).
    ///
    /// How writing ends: a lane let go of in Touch returns to the curve it had before the pass over
    /// [`TOUCH_RETURN`]; at Stop a Touch or Latch lane steps straight back to that curve just after
    /// the stop point (a glide back still running is cut there too); a Write track switches to
    /// Latch. At a loop wrap each Touch or Latch lane ends with that step at the loop end and the
    /// next round writes only where it is touched again (a fader still held over the wrap counts
    /// once it is let go and grabbed again). Where a locate leaves from, each Touch or Latch lane
    /// ends with the same step, and one written again after landing steps back to the curve as it
    /// was there, this pass's ride included (see [`Self::leave_pass`]). Before its first written
    /// point a lane keeps the curve, or for a lane with no points the level, it had before the pass.
    pub(crate) fn write_automation(&mut self) {
        use soundcraft_model::AutomationMode as M;
        let playing = self.is_playing();
        let may_write =
            playing && self.engine.session().tracks.iter().any(|t| matches!(t.mixer.automation_mode, M::Write | M::Touch | M::Latch | M::TouchLatch));
        self.engine.hold_merge(may_write.then_some(PASS));
        if !self.pointer_down {
            self.write_pass.held_over_wrap = false;
        }
        if !playing && !self.write_pass.wrote {
            self.last_write_at = i64::MIN;
            if self.write_pass.levels.is_empty() {
                self.write_pass = crate::WritePass::default();
            } else {
                // Every parameter was switched off, so the pass has its starting levels and nothing more: a Write
                // track goes to Latch all the same.
                self.finish_pass(&[], self.engine.transport.position, i64::MIN);
            }
            return;
        }
        self.forget_replaced_sends();
        if may_write && self.write_pass.levels.is_empty() {
            self.remember_levels();
        }
        // After the levels of the pass's start, which it leaves as they are.
        if may_write {
            self.remember_new_send_levels();
        }
        let pos = self.engine.transport.position;
        let step = self.engine.session().sample_rate.samples(0.02);
        if playing && !automation_step_due(pos, self.last_write_at, step) {
            return;
        }
        let mut from = std::mem::replace(&mut self.last_write_at, if playing { pos } else { i64::MIN });
        if let Some(round) = self.play_loop.filter(|_| playing && from != i64::MIN && pos < from) {
            self.end_round(round, from);
            from = i64::MIN;
        }
        let points = self.pass_points();
        self.write_pass.wrote |= !points.is_empty();
        if playing {
            self.release_lanes(&points, pos, from);
        }
        for (t, param, v, _) in &points {
            let at = self.heard(*t, param, pos);
            // A lane that starts here has nothing of this pass to erase before its first point.
            let since = if self.begin_lane(*t, param, at) { i64::MIN } else { self.heard(*t, param, from) };
            self.put_point(*t, param, at, *v, since);
        }
        if !playing {
            self.finish_pass(&points, pos, from);
        }
    }

    /// A gesture's undo merge ends, unless a running automation pass has written, which keeps
    /// itself and what is dragged during it one step until Stop.
    pub(crate) fn end_idle_merge(&mut self) {
        if self.touched.is_empty()
            && self.touched_sends.is_empty()
            && !self.write_pass.wrote
            // A gesture in the separate Mix window has a pointer of its own; once that window
            // is gone, nothing else will end its merge.
            && !(self.ui.mix_separate && crate::mix_window::gesture_holds_merge(&self.engine))
        {
            self.engine.end_merge();
        }
    }

    /// A send that took the slot of one the pass knew (the engine's [`soundcraft_engine::Engine::send_generation`] of the
    /// slot changed: the send was removed, replaced by a move or copy onto it, or went with a deleted bus) is another
    /// send: what the pass holds for the old one (the lane it wrote, its Touch glide back, its starting level, its
    /// Latch touch) is set aside, and the new one starts as one nobody has touched, not on the old one's curve or
    /// level. What is set aside comes back when the slot's generation does: Undo or Redo brings that send back, and the
    /// pass goes on with it, whatever took the slot in between. The slot being empty changes nothing: nothing is
    /// written for an empty slot.
    fn forget_replaced_sends(&mut self) {
        let mut changed: Vec<(TrackId, usize, u64, u64)> = Vec::new();
        for t in &self.engine.session().tracks {
            for (slot, send) in t.mixer.sends.iter().enumerate() {
                if send.is_none() {
                    continue;
                }
                let now = self.engine.send_generation(t.id, slot);
                if let Some(seen) = self.write_pass.send_gens.insert((t.id, slot), now).filter(|seen| *seen != now) {
                    changed.push((t.id, slot, seen, now));
                }
            }
        }
        for (t, slot, seen, now) in changed {
            let held = self.take_send_pass(t, slot);
            if !held.is_empty() {
                self.write_pass.parked.insert((t, slot, seen), held);
            }
            if let Some(back) = self.write_pass.parked.remove(&(t, slot, now)) {
                self.put_send_pass(t, slot, back);
            }
        }
    }

    /// A level for each send the pass has none for yet (one put into a slot during the pass, or into the slot of one
    /// that was replaced), as it is before it is ridden: what its lane with no points plays, and what a Touch lane
    /// returns to. Those already remembered are left as they are.
    fn remember_new_send_levels(&mut self) {
        for t in &self.engine.session().tracks {
            for (slot, send) in t.mixer.sends.iter().enumerate() {
                if let Some(send) = send {
                    self.write_pass.levels.entry((t.id, send_lane(slot))).or_insert(send.level_db);
                }
            }
        }
    }

    /// Takes what the pass holds for the send in a slot out of it.
    fn take_send_pass(&mut self, t: TrackId, slot: usize) -> crate::SendPass {
        let key = (t, send_lane(slot));
        let pass = &mut self.write_pass;
        let mut held = crate::SendPass {
            writing: pass.writing.remove(&key),
            level: pass.levels.remove(&key),
            began: pass.began.remove(&key),
            returning: Vec::new(),
            touched: self.touched_sends.remove(&(t, slot)),
        };
        let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut pass.returning).into_iter().partition(|r| r.0 == key);
        pass.returning = rest;
        held.returning = mine.into_iter().map(|(_, lane, back)| (lane, back)).collect();
        held
    }

    /// Gives what [`Self::take_send_pass`] took back to the pass.
    fn put_send_pass(&mut self, t: TrackId, slot: usize, held: crate::SendPass) {
        let key = (t, send_lane(slot));
        let pass = &mut self.write_pass;
        if let Some(lane) = held.writing {
            pass.writing.insert(key.clone(), lane);
        }
        if let Some(level) = held.level {
            pass.levels.insert(key.clone(), level);
        }
        if let Some(at) = held.began {
            pass.began.insert(key.clone(), at);
        }
        pass.returning.extend(held.returning.into_iter().map(|(lane, back)| (key.clone(), lane, back)));
        if held.touched {
            self.touched_sends.insert((t, slot));
        }
    }

    /// Each track's fader and send levels as the pass starts: what its lanes with no points play.
    fn remember_levels(&mut self) {
        let levels = &mut self.write_pass.levels;
        for t in &self.engine.session().tracks {
            levels.insert((t.id, "volume".to_string()), t.mixer.volume_db);
            for (slot, s) in t.mixer.sends.iter().enumerate() {
                if let Some(s) = s {
                    levels.insert((t.id, send_lane(slot)), s.level_db);
                }
            }
        }
    }

    /// The lanes this pass writes now, each with its track's level and mode, by the rules of
    /// [`Self::write_automation`]. Marks them touched, so Latch keeps writing them. Volume or send
    /// levels switched off in the Automation window are not written.
    fn pass_points(&mut self) -> Vec<(TrackId, String, f32, soundcraft_model::AutomationMode)> {
        use soundcraft_model::{AutomationKind, AutomationMode as M};
        // The gesture state cached from the known UI phase, never hidden-tick stale input.
        let dragging = self.pointer_down && !self.write_pass.held_over_wrap;
        let fader_track = match &self.gesture {
            Some(Gesture::Fader { track, .. }) => Some(*track),
            _ => None,
        };
        let send_fader = match &self.gesture {
            Some(Gesture::SendFader { track, slot }) => Some((*track, *slot)),
            _ => None,
        };
        // A group rides as one: the members the held control's moves carry along are held with it.
        let members = |t: Option<TrackId>, send| {
            t.map_or_else(Vec::new, |t| crate::mix_window::carried_members(self, t, send).map(|m| m.id).collect::<Vec<_>>())
        };
        let fader_group = members(fader_track, None);
        let send_group = members(send_fader.map(|(t, _)| t), send_fader.map(|(_, slot)| slot));
        // One that stopped following (left the group, set to Read, its send replaced) needs a new move to follow again.
        if fader_track.is_some() || send_fader.is_some() {
            let send_lead = send_fader.map(|(t, _)| t);
            self.carried.retain(|t, _| fader_group.contains(t) || send_group.contains(t) || send_lead == Some(*t));
        }
        let edit = &self.engine.session().edit;
        let (volume_on, send_level_on) = (AutomationKind::Volume.enabled(edit), AutomationKind::SendLevel.enabled(edit));
        let writes = |m: M, touched_now: bool, touched: bool| match m {
            M::Write => true,
            M::Touch => touched_now,
            M::Latch | M::TouchLatch => touched_now || touched,
            _ => false,
        };
        let mut points = Vec::new();
        for t in &self.engine.session().tracks {
            let m = t.mixer.automation_mode;
            if volume_on && writes(m, dragging && (fader_track == Some(t.id) || fader_group.contains(&t.id)), self.touched.contains(&t.id)) {
                points.push((t.id, "volume".to_string(), t.mixer.volume_db, m));
                self.touched.insert(t.id);
            }
            for (slot, s) in t.mixer.sends.iter().enumerate() {
                let Some(s) = s else { continue };
                let held = send_fader.is_some_and(|(track, held)| held == slot && (track == t.id || send_group.contains(&t.id)));
                if send_level_on && writes(m, dragging && held, self.touched_sends.contains(&(t.id, slot))) {
                    points.push((t.id, send_lane(slot), s.level_db, m));
                    self.touched_sends.insert((t.id, slot));
                }
            }
        }
        points
    }

    /// Where on the timeline the sound is that a lane's control acts on while the playhead is at
    /// `at` (`soundcraft_mix::Late`). What is still on its way after a start or a jump was played
    /// before that, so nothing before it is written.
    fn heard(&self, t: TrackId, param: &str, at: Samples) -> Samples {
        let late = match soundcraft_model::AutoParam::parse(param) {
            Some(soundcraft_model::AutoParam::Volume) => self.fader_late(t),
            Some(soundcraft_model::AutoParam::SendLevel(slot)) => self.send_late(t, slot.into()),
            _ => 0,
        };
        if at == i64::MIN { at } else { at.saturating_sub(late).max(self.write_start.min(at)) }
    }

    fn late(&self, track: TrackId) -> soundcraft_mix::Late {
        self.meter_snapshot.tracks.get(&track).map(|m| m.late).unwrap_or_default()
    }

    /// How late the sound is at a track's fader. A VCA Master's acts on its members' sound: on the earliest where they
    /// differ, as one curve can't be right for all of them then.
    fn fader_late(&self, track: TrackId) -> Samples {
        let members = self.engine.session().tracks.iter().filter(|t| t.mixer.vca == Some(track.0) && !t.inactive);
        // A member the meters don't know yet (added since the last poll) counts as not late, as `late` has it.
        let theirs = members.map(|t| self.late(t.id).fader);
        theirs.min().unwrap_or_else(|| self.late(track).fader)
    }

    fn send_late(&self, track: TrackId, slot: usize) -> Samples {
        let late = self.late(track);
        let pre_fader = self.engine.session().track(track).and_then(|t| t.mixer.sends.get(slot)?.as_ref()).is_some_and(|s| s.pre_fader);
        if pre_fader { late.pre_fader_sends } else { late.post_fader_sends }
    }

    /// Starts writing a lane at `at`: keeps the curve it has now (or, grabbed again after a Touch
    /// release this round, the one it had before that), to step or glide back to, and pins that
    /// curve just before `at`, so what plays before the first written point stays as it was. A lane
    /// with no points is pinned at the level it played. Grabbed again while its glide back is still
    /// running, the glide is cut at `at` as Stop cuts it: it keeps the value it reached just before
    /// `at`, and the old curve's points it cleared after `at` come back for the new ride to replace
    /// as it goes. Returns whether the lane starts here.
    fn begin_lane(&mut self, t: TrackId, param: &str, at: Samples) -> bool {
        let key = (t, param.to_string());
        if self.write_pass.writing.contains_key(&key) {
            return false;
        }
        let Some(p) = soundcraft_model::AutoParam::parse(param) else { return false };
        let (lane, cut) = match self.write_pass.returning.iter().position(|r| r.0 == key) {
            Some(i) => {
                let (_, lane, back) = self.write_pass.returning.remove(i);
                let cut = self.cut_glide(t, param, &lane, back, at);
                (lane, cut)
            }
            None => (
                self.engine.session().track(t).and_then(|tr| tr.lane(&p)).cloned().unwrap_or_else(|| soundcraft_model::AutomationLane::new(p)),
                false,
            ),
        };
        self.write_pass.began.insert(key.clone(), at);
        self.write_pass.writing.insert(key, (lane, at));
        if !cut
            && at > 0
            && let Some(curve) = self.curve_before(t, param, at - 1)
        {
            self.put_point(t, param, at - 1, curve, i64::MIN);
        }
        true
    }

    /// The value a lane had at `at` before this pass wrote it.
    fn curve_before(&self, t: TrackId, param: &str, at: Samples) -> Option<f32> {
        let key = (t, param.to_string());
        let (lane, _) = self.write_pass.writing.get(&key)?;
        // A send taken out during the pass has no level now, and nothing of this pass is written for it: its lane went
        // with it, and a point would make a curve for whatever send comes into the slot next.
        let now = self.level_now(t, param)?;
        let level = self.write_pass.levels.get(&key).copied().unwrap_or(now);
        Some(lane.value_at(at, level))
    }

    /// A track's fader or send level now.
    fn level_now(&self, t: TrackId, param: &str) -> Option<f32> {
        let mixer = &self.engine.session().track(t)?.mixer;
        match soundcraft_model::AutoParam::parse(param)? {
            soundcraft_model::AutoParam::Volume => Some(mixer.volume_db),
            soundcraft_model::AutoParam::SendLevel(i) => mixer.sends.get(usize::from(i))?.as_ref().map(|s| s.level_db),
            _ => None,
        }
    }

    /// Writes one point of the pass; with `from`, the points after `from` up to it go first.
    fn put_point(&mut self, t: TrackId, param: &str, at: Samples, value: f32, from: Samples) {
        let mut point = serde_json::json!({"track": t.0, "param": param, "at": at, "value": value});
        if from != i64::MIN {
            point["from"] = from.into();
        }
        if self.engine.execute_merged("automation.set_point", &point, PASS).is_ok()
            && let Some((_, last)) = self.write_pass.writing.get_mut(&(t, param.to_string()))
        {
            *last = at;
        }
    }

    /// Lanes no longer written while playing (a Touch fader let go): back to the curve they had
    /// before the pass, over [`TOUCH_RETURN`], and nothing after.
    fn release_lanes(&mut self, points: &[(TrackId, String, f32, soundcraft_model::AutomationMode)], pos: Samples, from: Samples) {
        let released: Vec<(TrackId, String)> =
            self.write_pass.writing.keys().filter(|(t, param)| !points.iter().any(|p| p.0 == *t && p.1 == *param)).cloned().collect();
        let glide = self.engine.session().sample_rate.samples(TOUCH_RETURN);
        for (t, param) in released {
            let at = self.heard(t, &param, pos);
            let back = at.saturating_add(glide);
            if let (Some(held), Some(curve)) = (self.level_now(t, &param), self.curve_before(t, &param, back)) {
                self.put_point(t, &param, at, held, self.heard(t, &param, from));
                self.put_point(t, &param, back, curve, at);
            }
            let key = (t, param);
            if let Some((lane, _)) = self.write_pass.writing.remove(&key) {
                self.write_pass.returning.push((key, lane, back));
            }
        }
    }

    /// A locate while playing or the loop end at `step` cuts the Touch glides still running
    /// there: each holds the value it reached on the sample before `step` and steps back to the
    /// curve from before the pass at `step`, with that curve's points restored up to where the
    /// glide would have ended. Stop does so in [`Self::finish_pass`].
    fn cut_glides(&mut self, step: Samples) {
        for ((t, param), lane, back) in std::mem::take(&mut self.write_pass.returning) {
            self.cut_glide(t, &param, &lane, back, self.heard(t, &param, step));
        }
    }

    /// Cuts one Touch glide back to `lane` (the curve from before the pass) that would end at
    /// `back`, at `step`: see [`Self::cut_glides`]. Returns false if the glide had already ended.
    fn cut_glide(&mut self, t: TrackId, param: &str, lane: &soundcraft_model::AutomationLane, back: Samples, step: Samples) -> bool {
        let last = step.saturating_sub(1);
        let Some(p) = soundcraft_model::AutoParam::parse(param).filter(|_| back >= step) else { return false };
        // Nothing is written for a send that was taken out during the pass: see [`Self::curve_before`].
        let Some(now) = self.level_now(t, param) else { return false };
        let level = self.write_pass.levels.get(&(t, param.to_string())).copied().unwrap_or(now);
        let reached = self.engine.session().track(t).and_then(|tr| tr.lane(&p)).map_or(level, |l| l.value_at(last, level));
        let clear = serde_json::json!({"track": t.0, "param": param, "start": step, "end": back.saturating_add(1)});
        let _ = self.engine.execute_merged("automation.clear", &clear, PASS);
        self.put_point(t, param, last, reached, i64::MIN);
        self.put_point(t, param, step, lane.value_at(step, level), i64::MIN);
        for pt in lane.points.iter().filter(|pt| pt.at > step && pt.at <= back) {
            self.put_point(t, param, pt.at, pt.value, i64::MIN);
        }
        true
    }

    /// A jump or Stop can come before the next writing frame sees a switch go off. Keep the last
    /// point the pass wrote and step back to the old curve without reading the fader again.
    fn close_switched_off_lanes(&mut self, from: Samples) {
        let edit = &self.engine.session().edit;
        let off: Vec<_> = self
            .write_pass
            .writing
            .iter()
            .filter(|(_, (lane, _))| !soundcraft_model::AutomationKind::of(&lane.param).enabled(edit))
            .map(|(key, (_, last))| (key.clone(), *last))
            .collect();
        for ((t, param), last) in off {
            // Not from the playhead: the sound can be later now than when that point was written.
            let after = last.saturating_add(1);
            if from != i64::MIN
                && let Some(curve) = self.curve_before(t, &param, after)
            {
                self.put_point(t, &param, after, curve, i64::MIN);
            }
            self.write_pass.writing.remove(&(t, param));
        }
    }

    /// Stop at `pos`: a lane let go of since the last write (still being written, but no longer
    /// touched) holds its value to `pos`, from `from`, so it then steps back like a Latch lane.
    fn release_at_stop(&mut self, points: &[(TrackId, String, f32, soundcraft_model::AutomationMode)], pos: Samples, from: Samples) {
        let released: Vec<(TrackId, String)> =
            self.write_pass.writing.keys().filter(|(t, param)| !points.iter().any(|p| p.0 == *t && p.1 == *param)).cloned().collect();
        for (t, param) in released {
            let at = self.heard(t, &param, pos);
            let after = at.saturating_add(1);
            if let Some(held) = self.level_now(t, &param) {
                self.put_point(t, &param, at, held, self.heard(t, &param, from));
            }
            if let Some(curve) = self.curve_before(t, &param, after) {
                self.put_point(t, &param, after, curve, i64::MIN);
            }
            self.write_pass.writing.remove(&(t, param));
        }
    }

    /// The loop wrapped: every lane being written holds its value to the loop's end; Touch and
    /// Latch lanes then step back to the curve they had there, and stop being written until touched
    /// again. A fader still held writes nothing more until it is let go. A Write lane starts afresh
    /// in the next round, so what plays before the loop stays as it was.
    fn end_round(&mut self, round: Range, from: Samples) {
        use soundcraft_model::AutomationMode as M;
        let mode = |s: &soundcraft_model::Session, t: TrackId| s.track(t).map(|tr| tr.mixer.automation_mode);
        self.forget_replaced_sends();
        self.close_switched_off_lanes(from);
        let keys: Vec<(TrackId, String, Samples)> =
            self.write_pass.writing.keys().map(|(t, param)| (*t, param.clone(), self.heard(*t, param, from))).collect();
        let end = round.end;
        // What was still on its way to a fader at the wrap is heard after it, so this round goes on
        // to the loop's end, and the next one begins at its start.
        self.write_start = end;
        self.cut_glides(end);
        self.write_start = round.start;
        for (t, param, from) in keys {
            if let Some(held) = self.level_now(t, &param) {
                self.put_point(t, &param, end.saturating_sub(1).max(from), held, from);
            }
            if mode(self.engine.session(), t) != Some(M::Write)
                && let Some(curve) = self.curve_before(t, &param, end)
            {
                self.put_point(t, &param, end, curve, i64::MIN);
            }
            self.write_pass.writing.remove(&(t, param));
        }
        let s = self.engine.session();
        self.touched.retain(|t| mode(s, *t) == Some(M::Write));
        self.touched_sends.retain(|(t, _)| mode(s, *t) == Some(M::Write));
        self.write_pass.held_over_wrap = self.pointer_down && matches!(self.gesture, Some(Gesture::Fader { .. } | Gesture::SendFader { .. }));
    }

    /// The playhead leaves `at` while playing (a locate, Play From, or Play Edit or Half-Speed
    /// starting over): every lane being written holds its value to `at`, and Touch and Latch lanes
    /// step back there to the curve they had, as at a loop end; a Touch glide still running is cut
    /// there. Latch lanes stay latched: one written again after landing starts afresh from the
    /// curve as it is then, this pass's ride included, so Stop or a release later steps back to
    /// that ride instead of over it, and a span the locate skipped keeps the curve it had. Write
    /// lanes start afresh there too, so what plays before the landing point stays as it was.
    fn leave_pass(&mut self, at: Samples) {
        use soundcraft_model::AutomationMode as M;
        let mut from = std::mem::replace(&mut self.last_write_at, i64::MIN);
        // The loop wrapped since the last write: that round ends at the loop end first.
        if let Some(round) = self.play_loop.filter(|_| from != i64::MIN && at < from) {
            self.end_round(round, from);
            from = i64::MIN;
        }
        self.forget_replaced_sends();
        self.close_switched_off_lanes(from);
        self.cut_glides(at);
        let mode = |s: &soundcraft_model::Session, t: TrackId| s.track(t).map(|tr| tr.mixer.automation_mode);
        let keys: Vec<(TrackId, String)> = self.write_pass.writing.keys().cloned().collect();
        for (t, param) in keys {
            let (at, from) = (self.heard(t, &param, at), self.heard(t, &param, from));
            if let Some(held) = self.level_now(t, &param) {
                let last = at.saturating_sub(1);
                let writes_on = mode(self.engine.session(), t) == Some(M::Write);
                if writes_on || self.write_pass.began.get(&(t, param.clone())) == Some(&at) {
                    // A Write lane doesn't step back here; one that started on this very write has the
                    // sample before as its pin to the old curve.
                    self.put_point(t, &param, last.max(from), held, from);
                } else {
                    // The held value goes in the sample before `at`, which the step back keeps; a
                    // last write at `at` or `last` leaves nothing before it to erase.
                    self.put_point(t, &param, last, held, if from < last { from } else { i64::MIN });
                }
            }
            if mode(self.engine.session(), t) != Some(M::Write)
                && let Some(curve) = self.curve_before(t, &param, at)
            {
                self.put_point(t, &param, at, curve, i64::MIN);
            }
            self.write_pass.writing.remove(&(t, param));
        }
    }

    /// Stop ended the pass at `pos`: Touch and Latch lanes step back to the curve they had just
    /// after it (a lane let go of since the last write too, and a Touch glide still running is cut
    /// there), and Write tracks switch to Latch so the next pass doesn't write over everything.
    fn finish_pass(&mut self, points: &[(TrackId, String, f32, soundcraft_model::AutomationMode)], pos: Samples, from: Samples) {
        use soundcraft_model::AutomationMode as M;
        self.close_switched_off_lanes(from);
        self.release_at_stop(points, pos, from);
        // The sample after the one heard last, as for the lanes still written: soon after a start, `heard(pos + 1)`
        // can be that one still.
        for ((t, param), lane, back) in std::mem::take(&mut self.write_pass.returning) {
            let step = self.heard(t, &param, pos).saturating_add(1);
            self.cut_glide(t, &param, &lane, back, step);
        }
        for (t, param, _, m) in points {
            let after = self.heard(*t, param, pos).saturating_add(1);
            if *m != M::Write
                && let Some(curve) = self.curve_before(*t, param, after)
            {
                self.put_point(*t, param, after, curve, i64::MIN);
            }
        }
        // Not only those in `points`: what a track wrote can have been switched off since.
        let write_tracks: Vec<TrackId> = self.engine.session().tracks.iter().filter(|t| t.mixer.automation_mode == M::Write).map(|t| t.id).collect();
        for t in write_tracks {
            let _ = self.engine.execute_merged("mix.automation_mode", &serde_json::json!({"track": t.0, "mode": "latch"}), PASS);
        }
        self.touched.clear();
        self.touched_sends.clear();
        self.write_pass = crate::WritePass::default();
        self.engine.end_merge();
    }

    /// Play from the selection, honouring loop playback and selection end.
    pub fn play_from_selection(&mut self) {
        self.play_range(self.engine.session().edit.selection);
    }

    /// Play `sel` in a loop or to its end, or on from an insertion point.
    fn play_range(&mut self, sel: Range) {
        let s = self.engine.session();
        let preroll = if s.edit.pre_post_roll { s.edit.pre_roll } else { 0 };
        let postroll = if s.edit.pre_post_roll { s.edit.post_roll } else { 0 };
        if s.edit.loop_playback && !sel.is_empty() {
            // The pre-roll plays once, before the first round; each round goes from the selection
            // start to its end, without post-roll.
            self.start_play((sel.start - preroll).max(0), None, Some(sel));
        } else if !sel.is_empty() {
            self.start_play((sel.start - preroll).max(0), Some(sel.end + postroll), None);
        } else {
            self.start_play((sel.start - preroll).max(0), None, None);
        }
    }

    /// Move the transport to `at`. During a record pass, a loop pass too, this ends the pass
    /// here: the takes are what Stop here would leave (a full-speed pass in a line runs from the
    /// record start to this moment), and the transport plays on from `at` in a line, without the end or the
    /// loop the pass would have kept. Returns `Some` when it ended a pass: whether the transport
    /// was going round a loop.
    fn locate(&mut self, at: Samples) -> Option<bool> {
        let ended = self.engine.transport.recording.then_some(self.play_loop.is_some());
        if self.is_playing() {
            // The automation pass's lanes end where the playhead leaves (see `leave_pass`).
            self.leave_pass(self.engine.transport.position);
            // The locate command left a running pass's undo step open (see `Engine::execute`) for
            // `leave_pass` to close the departed ride in it; the pass goes on in a step of its own.
            self.engine.end_merge();
        }
        if ended.is_some() {
            let midi_pass = self.end_capture();
            self.finish_recording_at_locate(midi_pass);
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
            self.write_start = at;
        }
        if ended.is_some() {
            self.play_loop = None;
        }
        self.engine.transport.position = at;
        ended
    }

    /// End a running record pass before the transport starts over from another place (Play Edit,
    /// Half-Speed, Play from a position), as at a locate: the takes run to this moment, and what
    /// plays next is not recorded.
    fn end_pass_before_starting_over(&mut self) {
        if !self.engine.transport.recording {
            return;
        }
        // The automation pass's lanes end here, in an undo step of their own.
        self.leave_pass(self.engine.transport.position);
        self.engine.end_merge();
        let midi_pass = self.end_capture();
        self.finish_recording_at_locate(midi_pass);
        // A selection made during the pass is where the transport may go now, not after Stop.
        self.selection_cued = false;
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
        // An automation pass ends here too, before the position moves on to `at`. The record pass
        // stops taking in first, as on Stop.
        let midi_pass = self.end_capture();
        self.write_automation();
        self.finish_recording_at_locate(midi_pass);
        self.locate(at);
        self.selection_cued = cue_after;
        self.stop_play();
    }

    /// Locate to zero, stopping there when that ended a record pass.
    fn return_to_zero(&mut self, cue_after: bool) {
        self.locate_then_stop(0, false, cue_after);
        // Decided here, after the earlier requests of this pass: only a stopped Return to Zero
        // brings the session start into view; playback keeps its view and follow.
        if !self.is_playing() && self.engine.session().edit.zoom.scroll > 0 {
            let _ = self.engine.execute("view.scroll", &json!({"to": 0}));
        }
    }

    /// `midi.audition` and `file.preview_audio` tell their callers whether anything can be heard: not
    /// with the silent clock, nor once the output has stopped. A preview isn't sent to a stalled
    /// output either; a note still is, so that its release arrives when the output asks again.
    pub(crate) fn sync_live_audio(&mut self) {
        self.engine.live_audio = self.player.as_ref().is_some_and(|p| !p.silent && !p.output_stopped());
        self.engine.output_stalled = self.player.as_ref().is_some_and(soundcraft_playback::Player::output_stalled);
    }

    /// Send the auditions `midi.audition` queued to the player now, without waiting for the next
    /// frame: the editor's piano keys and frets sound as they are pressed. Not while the player
    /// has an older session than the engine (a command just added the track, say): the audition
    /// would reach the audio thread before the session that has its track, so it waits for the
    /// frame's session update ([`Self::logic`]) to go after it.
    ///
    /// False when one of them did not fit in the player's audition queue and was dropped (the
    /// engine then releases every auditioned note); true when all went out, or they wait.
    pub(crate) fn forward_auditions(&mut self) -> bool {
        if self.engine.revision != self.last_rev {
            return true;
        }
        self.send_auditions()
    }

    /// Whether an audition queued now would go straight to the player: the player has the
    /// engine's session and no other transport request waits before it (a Stop asked for first
    /// has to reach the player first, or it would cancel the note).
    pub(crate) fn auditions_can_go_now(&self) -> bool {
        self.engine.revision == self.last_rev && self.engine.transport_requests.iter().all(|r| matches!(r, TransportRequest::Audition { .. }))
    }

    /// The frame's forward, after the transport and the session update: a note dropped here was
    /// told to its caller as pending, so the editor's lit key goes dark and the status says why.
    pub(crate) fn forward_auditions_in_frame(&mut self) {
        if !self.forward_auditions() {
            crate::panels::midi_editor::audition_dropped(self);
        }
    }

    fn send_auditions(&mut self) -> bool {
        let mut reqs = std::mem::take(&mut self.engine.transport_requests);
        let all = send_until_full(&mut reqs, |track, note, velocity| self.send_audition(track, note, velocity));
        // Nothing else adds requests meanwhile; keep any that came before, in order.
        reqs.append(&mut self.engine.transport_requests);
        self.engine.transport_requests = reqs;
        all
    }

    /// How many times the player has cancelled the auditions sent before a Play, Stop or Locate.
    fn audition_cuts(&self) -> Option<u64> {
        self.player.as_ref().map(soundcraft_playback::Player::audition_cuts)
    }

    /// The player cancelled the auditions sent before a Play, Stop or Locate since it had `cuts`, and
    /// reset the instruments: the ones still waiting (asked for before that command) go too, and
    /// the note the editor shows as sounding, sent or pending, is not heard any more, unless its
    /// note-on is among the `later` requests, asked for after that command: that one still
    /// reaches the player and has to be released.
    fn drop_cut_auditions(&mut self, cuts: Option<u64>, waiting: &mut Vec<TransportRequest>, later: &[TransportRequest]) {
        if self.audition_cuts() != cuts {
            waiting.clear();
            crate::panels::midi_editor::audition_cancelled(self, later);
        }
    }

    /// One audition to the player: `velocity` 0 releases `note`, no `note` releases them all.
    /// False when the player's queue was full and dropped it.
    fn send_audition(&self, track: soundcraft_model::TrackId, note: Option<u8>, velocity: u8) -> bool {
        use soundcraft_mix::AuditionEvent;
        let Some(p) = &self.player else { return true };
        let event = match note {
            Some(note) if velocity > 0 => AuditionEvent::On { note, velocity },
            Some(note) => AuditionEvent::Off { note },
            None => AuditionEvent::AllOff,
        };
        // A full queue makes the engine release every auditioned note: none is left sounding.
        p.audition(track, event)
    }

    /// Plays the file `file.preview_audio` opened, unless playback began meanwhile.
    #[cfg(not(target_arch = "wasm32"))]
    fn start_preview(&mut self, at: f64) {
        let Some(source) = self.engine.take_preview() else { return };
        let (path, downloads) = (source.path().to_owned(), source.downloads());
        let Some(p) = self.player.as_ref().filter(|p| !p.is_playing()) else {
            return self.ui.say(crate::localization::text("Stop playback to listen to a file.").to_owned());
        };
        // The output may have stopped since the command took the file, which is then not opened.
        if p.output_stopped() || p.output_stalled() {
            let stopped = "The audio output stopped. Use Reconnect audio device in Setup › Playback Engine.";
            return self.ui.say(crate::localization::text(stopped).to_owned());
        }
        // Before the first of it is heard.
        self.set_preview_sound(p);
        match p.preview(at, move |wanted| source.decoder(wanted)) {
            Ok(()) => {
                self.ui.say(previewing(&path));
                self.workspace.previewing = Some(path);
                self.workspace.downloading = downloads;
            }
            Err(e) => self.ui.say(crate::localized_format!("Preview failed: {error}", error = e)),
        }
    }

    /// The browser opens no files in place: `file.preview_audio` refuses before this.
    #[cfg(target_arch = "wasm32")]
    fn start_preview(&mut self, _: f64) {}

    pub(crate) fn stop_preview(&mut self) {
        if let Some(p) = &self.player {
            p.stop_preview();
        }
        if let Some(path) = self.workspace.previewing.take() {
            self.say_after_preview(&path, crate::localization::text("Preview stopped"));
        }
    }

    /// The Workspace window's level and Loop, for the preview under way and the next.
    fn set_preview_sound(&self, p: &soundcraft_playback::Player) {
        p.set_preview(crate::panels::workspace::gain(self.ui.workspace_volume), self.ui.workspace_loop);
    }

    /// Notices that the preview ended by itself: it played to its end, failed, or playback began.
    fn follow_preview(&mut self) {
        if let Some(p) = &self.player {
            self.set_preview_sound(p);
        }
        if self.player.as_ref().is_some_and(|p| p.preview_status().is_some()) {
            return;
        }
        let Some(path) = self.workspace.previewing.take() else { return };
        if let Some(e) = self.player.as_ref().and_then(soundcraft_playback::Player::take_preview_error) {
            // Auto Play passing over a file is no failure.
            #[cfg(not(target_arch = "wasm32"))]
            if soundcraft_engine::io::PreviewSource::left_online(&e) {
                let skipped = "Skipped: this file is kept online. Preview or import it to download it.";
                return self.ui.say(crate::localization::text(skipped).to_owned());
            }
            self.ui.say(crate::localized_format!("Preview failed: {error}", error = e));
        } else {
            self.say_after_preview(&path, crate::localization::text("Preview ended"));
        }
    }

    /// Says `message` in place of the line about the preview of `path`; a newer line stays.
    fn say_after_preview(&mut self, path: &std::path::Path, message: &str) {
        if self.ui.status == previewing(path) {
            self.ui.say(message.to_owned());
        }
    }

    /// Apply engine transport requests to the player and recorder, read back the position and refresh meters. A reset
    /// request also clears per-document capture, edit-gesture and meter state.
    pub(crate) fn handle_transport(&mut self, dt: f32) {
        self.sync_live_audio();
        // A preview among the requests is for the folder a command turned to before it.
        crate::panels::workspace::follow_folder(self);
        let mut reqs = std::mem::take(&mut self.engine.transport_requests).into_iter();
        // Auditions go after the session update that follows ([`Self::forward_auditions`]): the
        // track they sound on may be new in it. A Play, Stop or Locate the player gets meanwhile
        // cancels those asked for before it, as it would have had they gone out first.
        let mut auditions = Vec::new();
        while let Some(r) = reqs.next() {
            let cuts = self.audition_cuts();
            let moved_stopped = r.moves_playhead() && !self.is_playing();
            // A command queued after this one in the same batch already set the selection.
            let cue_after = reqs.as_slice().iter().any(|q| matches!(q, TransportRequest::Cue(_)));
            match r {
                TransportRequest::ResetSession => {
                    if let Some(p) = &self.player {
                        p.stop();
                        p.set_recording(false);
                        p.set_speed(1.0);
                        p.locate(self.engine.transport.position);
                        // Another document is another programme.
                        p.reset_loudness();
                    }
                    self.meter_snapshot.loudness = soundcraft_mix::Loudness::default();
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
                    self.editor_instrument_params.clear();
                    self.export_edits.clear();
                    self.write_pass = crate::WritePass::default();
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
                // Also while playing: the range's end or loop replaces the earlier one, as a restart from it does.
                TransportRequest::PlayRange(range) => {
                    self.end_pass_before_starting_over();
                    self.play_range(range);
                }
                TransportRequest::PlayFrom(at) => {
                    self.end_pass_before_starting_over();
                    if self.is_playing() {
                        self.note_pass_leaving();
                        // The pass's lanes end where the playhead leaves, as at a locate.
                        self.leave_pass(self.engine.transport.position);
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
                        self.write_start = at;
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
                            let midi_pass = self.end_capture();
                            self.finish_recording(midi_pass);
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
                TransportRequest::CancelTake => self.cancel_take(),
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
                TransportRequest::ReturnToZero => self.return_to_zero(cue_after),
                TransportRequest::PlaySelection => {
                    self.end_pass_before_starting_over();
                    // A range plays once and stops at its end; an insertion point plays on from
                    // there, as Play does.
                    let sel = self.engine.session().edit.selection;
                    let end = (!sel.is_empty()).then_some(sel.end);
                    self.start_play(sel.start, end, None);
                }
                TransportRequest::HalfSpeed => {
                    // The take ends before the speed changes: it was played at the earlier one.
                    self.end_pass_before_starting_over();
                    if let Some(p) = &self.player {
                        p.set_speed(0.5);
                    }
                    self.play_from_selection();
                }
                TransportRequest::Scrub(at) => self.engine.transport.position = at,
                TransportRequest::AllNotesOff => {}
                TransportRequest::Audition { track, note, velocity } => auditions.push(TransportRequest::Audition { track, note, velocity }),
                // One that a later request of this batch ends anyway opens no file.
                TransportRequest::Preview { .. } if reqs.as_slice().iter().any(ends_preview) => {
                    #[cfg(not(target_arch = "wasm32"))]
                    drop(self.engine.take_preview());
                }
                TransportRequest::Preview { at, .. } => self.start_preview(at),
                TransportRequest::PreviewStop => self.stop_preview(),
            }
            self.drop_cut_auditions(cuts, &mut auditions, reqs.as_slice());
            if moved_stopped {
                crate::panels::midi_editor::audition_located(self, &mut auditions, reqs.as_slice());
            }
        }
        auditions.append(&mut self.engine.transport_requests);
        self.engine.transport_requests = auditions;
        self.follow_preview();
        // Read back the position.
        if let Some(p) = &self.player {
            let playing = p.is_playing();
            let ended = self.engine.transport.playing && !playing;
            if ended {
                p.set_speed(1.0);
            }
            if self.engine.transport.playing {
                self.engine.transport.position = p.position();
                // As `note_pass_at`, which can't be called while the player is borrowed.
                let at = self.engine.transport.position;
                self.punch_reached |= self.engine.transport.recording && self.punch.is_some_and(|r| at >= r.start);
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
                self.stop_play_unasked();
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
            self.note_pass_at(self.engine.transport.position);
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

/// The merge key that makes an automation pass, and what is dragged during it, one undo step.
const PASS: &str = "automation_pass";

/// Seconds a lane let go of in Touch takes to glide back to the curve it had before the pass.
const TOUCH_RETURN: f64 = 0.25;

/// The id of the automation lane of send `slot`'s level.
fn send_lane(slot: usize) -> String {
    let letter = u8::try_from(slot).ok().and_then(|s| b'a'.checked_add(s)).map_or('?', char::from);
    format!("send_{letter}_level")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Play and a record pass that starts act on what the status line said about the audio
    /// devices: neither writes a line of its own, and the hold on MIDI news ends with them.
    #[test]
    fn play_and_record_end_the_hold_of_an_audio_device_problem() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.say_audio_problem("Audio input: the input is unavailable".into(), false);
        app.start_play(0, None, None);
        assert!(app.audio_problem.is_none(), "Play");
        app.stop_play();
        app.say_audio_problem("Audio input: the input is unavailable".into(), false);
        app.begin_recording(Vec::new(), None);
        assert!(app.audio_problem.is_none(), "Record");
    }

    /// The Model 12 at 1 kHz, 100 frames a block, 12 channels: In 1 exact zeros (unused, as the
    /// Model 12 delivers them), In 3 a noise floor, In 5 `in5`.
    fn model12(r: &soundcraft_playback::record::Recorder, in5: f32, blocks: usize) {
        let mut block = vec![0.0f32; 100 * 12];
        for frame in block.as_chunks_mut::<12>().0 {
            frame[2] = 3e-5;
            frame[4] = in5;
        }
        for _ in 0..blocks {
            r.listen_for_test(&block);
        }
    }

    /// An armed input that goes dead mid-take while the device runs on (a cable pulled, the
    /// interface unplugged under ASIO4ALL) is said within a second or so, not after the take; the
    /// status goes when its signal returns; a take it recorded only exact zeros into is named when
    /// the take ends; and In 1, exact zeros but recorded by no track, is never named.
    #[test]
    fn an_armed_input_that_goes_silent_is_said_while_recording_and_named_after_the_take() {
        use soundcraft_model::{ChannelFormat, Route, TrackKind};
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::services::Services::default());
        let s = app.engine.session_mut();
        for input in ["In 5", "In 3"] {
            let id = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
            let t = s.track_mut(id).unwrap();
            t.mixer.input = Route::Hardware(input.into());
            t.mixer.record_arm = true;
        }
        app.recorder = Some(soundcraft_playback::record::Recorder::detached("Model 12", 1_000, 12));
        app.start_recording(None);
        assert!(app.engine.transport.recording, "{}", app.ui.status);
        let said = "Audio input “Model 12”: In 5 delivers only silence. Check the cable or the interface.";
        model12(app.recorder.as_ref().unwrap(), 0.5, 5);
        app.watch_signal();
        assert_ne!(app.ui.status, said);
        model12(app.recorder.as_ref().unwrap(), 0.0, 9);
        app.watch_signal();
        assert_ne!(app.ui.status, said, "900 ms is not yet a second");
        model12(app.recorder.as_ref().unwrap(), 0.0, 1);
        app.watch_signal();
        assert_eq!(app.ui.status, said);
        assert_eq!(app.ui.announcement, said, "a screen reader hears it too");
        model12(app.recorder.as_ref().unwrap(), 0.25, 1);
        app.watch_signal();
        assert_eq!(app.ui.status, "", "the signal returned");
        model12(app.recorder.as_ref().unwrap(), 0.0, 10);
        app.watch_signal();
        assert_eq!(app.ui.status, said, "not sticky: said again");
        app.finish_recording(None);
        assert!(app.ui.status.starts_with("Recorded 2 clip(s)"), "{}", app.ui.status);
        assert!(!app.ui.status.contains("only silence"), "In 5 delivered into the take: {}", app.ui.status);
        // A take In 5 delivered only exact zeros into, from its first frame to its last.
        app.start_recording(None);
        assert!(app.engine.transport.recording, "{}", app.ui.status);
        model12(app.recorder.as_ref().unwrap(), 0.0, 12);
        app.watch_signal();
        assert_eq!(app.ui.status, said);
        app.finish_recording(None);
        assert_eq!(
            app.ui.status,
            "Recorded 2 clip(s), but In 5 recorded only silence (every sample exactly zero). Check the cable or the interface."
        );
        assert!(!app.ui.status.contains("In 1"));
    }

    /// A punch keeps only its punch range: an input that delivered a signal in the pre-roll and
    /// only exact zeros through the punch recorded a silent clip, and the take's notice names it.
    /// One with a signal in the punch is not named, however silent its pre-roll.
    #[test]
    fn a_punch_names_an_input_silent_in_what_the_take_keeps() {
        use soundcraft_model::{ChannelFormat, Route, TrackKind};
        for (pre_roll, punch, named) in [(0.5, 0.0, true), (0.0, 0.5, false)] {
            // Each case from stop, so each records the punch it describes.
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::services::Services::default());
            let rate = app.engine.session().sample_rate.hz();
            let s = app.engine.session_mut();
            for input in ["In 5", "In 3"] {
                let id = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
                let t = s.track_mut(id).unwrap();
                t.mixer.input = Route::Hardware(input.into());
                t.mixer.record_arm = true;
            }
            // A punch of 1000 samples at 2000 with 1000 samples of pre-roll: recording starts at 1000.
            s.edit.selection = Range::new(2_000, 3_000);
            s.edit.pre_post_roll = true;
            s.edit.pre_roll = 1_000;
            s.edit.post_roll = 0;
            app.recorder = Some(soundcraft_playback::record::Recorder::detached("Model 12", rate, 12));
            app.start_recording(None);
            assert!(app.engine.transport.recording, "{}", app.ui.status);
            assert_eq!(app.punch, Some(Range::new(2_000, 3_000)), "a punch, pre-roll {pre_roll}");
            model12(app.recorder.as_ref().unwrap(), pre_roll, 10);
            model12(app.recorder.as_ref().unwrap(), punch, 11);
            app.finish_recording(None);
            assert!(app.ui.status.starts_with("Recorded 2 clip(s)"), "{}", app.ui.status);
            let said = app.ui.status.ends_with(", but In 5 recorded only silence (every sample exactly zero). Check the cable or the interface.");
            assert_eq!(said, named, "In 5 {pre_roll} in the pre-roll, {punch} in the punch: {}", app.ui.status);
            assert!(!app.ui.status.contains("In 3"), "In 3 has its floor: {}", app.ui.status);
        }
    }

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
        app.run("session.new", json!({"replace": true})).unwrap();
        assert!(app.take_plan.is_none());
    }

    /// Stop says that a take in a Media Folder is there but couldn't be read, not that nothing came
    /// in, whatever else the pass recorded.
    #[test]
    fn stop_says_a_take_it_cant_read_is_waiting() {
        use soundcraft_engine::io::{Recording, Take};
        let punch = Some(Range::new(5_000, 6_000));
        for (case, (pass, punch, other, autosaves, placed)) in [
            (None, None, false, true, "Nothing could be placed"),
            (Some(500), None, false, true, "Nothing could be placed"),
            (None, None, true, true, "Recorded 1 clip"),
            (Some(500), None, true, true, "Loop-recorded 2 take(s)"),
            (None, punch, false, true, "Stopped before the punch-in point"),
            (Some(500), punch, false, true, "Loop take"),
            (None, None, false, false, "Nothing could be placed"),
        ]
        .into_iter()
        .enumerate()
        {
            let dir = std::env::temp_dir().join(format!("soundcraft-stop-status-{case}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let media = dir.join("Stage");
            std::fs::create_dir_all(&media).unwrap();
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.autosave_dir = Some(dir.join("Autosave"));
            if !autosaves {
                std::fs::write(dir.join("Autosave"), b"a file where the folder goes").unwrap();
            }
            // The second take, when there is one, is in a Media Folder of its own: the first one's
            // stays empty, like the mount point of a drive that is away. A file missing from a
            // connected folder that holds others was deleted, which Stop gives up.
            let elsewhere = dir.join("Elsewhere");
            std::fs::create_dir_all(&elsewhere).unwrap();
            app.run("media.configure", json!({"enabled": true, "folders": [media, elsewhere], "record_to": media})).unwrap();
            app.run("track.new", json!({"count": 2, "format": "mono"})).unwrap();
            // The first track's file isn't there to be read; the second's is, when there is one.
            let takes: Vec<Take> = app.engine.session().tracks[..1 + usize::from(other)]
                .iter()
                .enumerate()
                .map(|(n, t)| {
                    let folder = if n == 0 { &media } else { &elsewhere };
                    Take { track: t.id, path: soundcraft_engine::io::take_into(folder, std::path::Path::new("Vox_01.wav")), channels: 1 }
                })
                .collect();
            for take in &takes[1..] {
                let header = soundcraft_engine::io::take_header(&take.path, 48_000, 1, 1_000).unwrap();
                std::fs::write(&take.path, [header, vec![0; 4_000]].concat()).unwrap();
            }
            app.take_plan = Some(Recording { start: 0, pass, punch, rate: 48_000, takes });
            app.start_play(0, None, None);
            app.engine.transport.recording = true;
            app.stop_play();
            let status = app.ui.status.clone();
            // A pass stopped before its punch range or in a loop's pre-roll reached nothing to place: no take waits for it.
            let waits = punch.is_none();
            let plan_kept = app.take_plan.is_some();
            app.close_autosave();
            let _ = std::fs::remove_dir_all(&dir);
            assert!(status.starts_with(placed), "{status}");
            assert_eq!(plan_kept, waits, "{status}");
            assert_eq!(status.contains("A take couldn't be read"), waits, "{status}");
            assert_eq!(
                status.contains("open it again to recover the take"),
                autosaves && waits,
                "quitting is only advised once the plan is saved: {status}"
            );
            assert_eq!(status.contains("before you quit"), !autosaves && waits, "{status}");
            assert_eq!(status.contains("Autosave failed"), !autosaves && waits, "{status}");
        }
    }

    /// A take whose file is gone while another take of the recording is in the same Media Folder was
    /// deleted: Stop keeps no plan for it, doesn't say it is waiting or tell to quit and open
    /// SoundCraft again. Any other file in the folder doesn't show that: it can be what a drive that
    /// is away left at its path, so the plan stays.
    #[test]
    fn stop_gives_up_a_missing_take_only_beside_another_take_of_the_recording() {
        use soundcraft_engine::io::{Recording, Take, take_header, take_into};
        for beside in [false, true] {
            let dir = std::env::temp_dir().join(format!("soundcraft-stop-deleted-take-{beside}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let media = dir.join("Stage");
            std::fs::create_dir_all(&media).unwrap();
            std::fs::write(media.join("Other.wav"), b"another file in the folder").unwrap();
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.autosave_dir = Some(dir.join("Autosave"));
            app.run("media.configure", json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
            app.run("track.new", json!({"count": 2, "format": "mono"})).unwrap();
            let takes: Vec<Take> = app.engine.session().tracks[..1 + usize::from(beside)]
                .iter()
                .zip(["Vox_01.wav", "Guitar_01.wav"])
                .map(|(t, name)| Take { track: t.id, path: take_into(&media, std::path::Path::new(name)), channels: 1 })
                .collect();
            for take in &takes[1..] {
                let header = take_header(&take.path, 48_000, 1, 1_000).unwrap();
                std::fs::write(&take.path, [header, vec![0; 4_000]].concat()).unwrap();
            }
            app.take_plan = Some(Recording { start: 0, pass: None, punch: None, rate: 48_000, takes });
            app.start_play(0, None, None);
            app.engine.transport.recording = true;
            app.stop_play();
            let (status, plan_kept, unread) = (app.ui.status.clone(), app.take_plan.is_some(), app.take_unread);
            app.close_autosave();
            let _ = std::fs::remove_dir_all(&dir);
            assert_eq!((plan_kept, unread), (!beside, !beside), "{status}");
            for promise in ["waiting", "couldn't be read from its Media Folder", "open it again"] {
                assert_eq!(status.contains(promise), !beside, "{status}");
            }
        }
    }

    /// A punch or loop pass that got to its range and was moved back before it still ran through
    /// that range: Stop there keeps the plan of a take it couldn't read, with the recovery advice.
    /// Only a pass that never got there leaves nothing waiting.
    #[test]
    fn a_pass_moved_back_before_its_range_keeps_the_take_it_cant_read() {
        use soundcraft_engine::io::{Recording, Take};
        let range = Range::new(5_000, 6_000);
        for (case, (pass, reached)) in [(None, true), (Some(1_000), true), (None, false), (Some(1_000), false)].into_iter().enumerate() {
            let dir = std::env::temp_dir().join(format!("soundcraft-moved-back-{case}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let media = dir.join("Stage");
            std::fs::create_dir_all(&media).unwrap();
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.autosave_dir = Some(dir.join("Autosave"));
            app.run("media.configure", json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
            app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
            // The take's file isn't there to be read.
            let track = app.engine.session().tracks[0].id;
            let take = Take { track, path: soundcraft_engine::io::take_into(&media, std::path::Path::new("Vox_01.wav")), channels: 1 };
            app.take_plan = Some(Recording { start: 0, pass, punch: Some(range), rate: 48_000, takes: vec![take] });
            app.punch = Some(range);
            app.start_play(0, None, pass.map(|_| range));
            app.engine.transport.recording = true;
            // Half a second plays past the range start (and round the loop), or none of it.
            app.handle_transport(if reached { 0.5 } else { 0.0 });
            let got_there = app.engine.transport.position >= range.start;
            app.engine.transport_requests.push(TransportRequest::Locate(0));
            app.handle_transport(0.0);
            let moved_back = app.engine.transport.position;
            app.stop_play();
            let status = app.ui.status.clone();
            let plan_kept = app.take_plan.is_some();
            app.close_autosave();
            let _ = std::fs::remove_dir_all(&dir);
            assert_eq!(got_there, reached, "case {case}");
            assert_eq!(moved_back, 0, "case {case}: stopped before the range");
            assert_eq!(plan_kept, reached, "case {case}: {status}");
            assert_eq!(status.contains("A take couldn't be read"), reached, "case {case}: {status}");
            assert_eq!(status.contains("open it again to recover the take"), reached, "case {case}: {status}");
            if reached {
                assert!(status.starts_with("Nothing could be placed"), "case {case}: {status}");
            }
        }
    }

    /// The status that a waiting take won't be placed can still be read once another session is open, however it is opened.
    #[test]
    fn opening_a_session_keeps_the_note_that_a_waiting_take_is_not_placed() {
        use soundcraft_engine::io::{Recording, Take};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Song.scraft");
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.autosave_dir = None;
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        app.run("session.save_as", json!({"path": path})).unwrap();
        let bytes = app.engine.session().to_json().unwrap().into_bytes();
        let mut said = Vec::new();
        for how in ["session.open", "session.revert", "in the browser"] {
            let track = app.engine.session().tracks[0].id;
            let take = Take { track, path: std::path::PathBuf::from("Vox_01.wav"), channels: 1 };
            app.take_plan = Some(Recording { start: 0, pass: None, punch: None, rate: 48_000, takes: vec![take] });
            let before = app.ui.announcements;
            match how {
                "in the browser" => crate::dialogs::open_session_bytes(&mut app, "Song".into(), bytes.clone()),
                "session.open" => drop(app.run(how, json!({"path": path})).unwrap()),
                _ => drop(app.run(how, json!({})).unwrap()),
            }
            said.push((how, app.ui.status.clone(), app.ui.announcements > before && app.ui.announcement == app.ui.status));
        }
        for (how, status, heard) in said {
            assert!(status.starts_with("Opened Song. ") && status.contains("won't be placed"), "{how}: {status}");
            assert!(heard, "{how}: heard as well as seen");
        }
    }

    /// A session that isn't opened leaves a waiting take waiting: the open session still has the track it goes on.
    #[test]
    fn a_waiting_take_stays_when_another_session_is_not_opened() {
        use soundcraft_engine::io::{Recording, Take};
        let dir = tempfile::tempdir().unwrap();
        let (song, missing) = (dir.path().join("Song.scraft"), dir.path().join("Missing.scraft"));
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("session.save_as", json!({"path": song})).unwrap();
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        let take = Take { track, path: std::path::PathBuf::from("Vox_01.wav"), channels: 1 };
        app.take_plan = Some(Recording { start: 0, pass: None, punch: None, rate: 48_000, takes: vec![take] });
        let waiting = app.take_plan.clone();

        assert!(app.run("session.open", json!({"path": song})).unwrap_err().contains("unsaved changes"));
        assert_eq!(app.take_plan, waiting, "refused for the unsaved changes");
        assert!(!app.ui.status.contains("won't be placed"), "{}", app.ui.status);
        app.run("session.open", json!({"path": missing, "replace": true})).unwrap_err();
        assert_eq!(app.take_plan, waiting, "no such file");
        app.run("session.save", json!({})).unwrap();
        crate::dialogs::open_session_bytes(&mut app, "Broken".into(), b"not a session".to_vec());
        assert!(app.engine.session().track(track).is_some());
        assert_eq!(app.take_plan, waiting, "not a session");

        app.run("session.open", json!({"path": song})).unwrap();
        assert!(app.take_plan.is_none(), "given up once the other session is open");
        assert!(app.ui.status.contains("won't be placed"), "{}", app.ui.status);
    }

    /// Recovering other work says that a take of the session left behind won't be placed, after its own text, also when
    /// the recovery fails.
    #[test]
    fn recovering_keeps_the_note_that_a_waiting_take_is_not_placed() {
        use soundcraft_engine::io::{Recording, Take};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Autosave");
        let mut earlier = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        earlier.autosave_dir = Some(root.clone());
        earlier.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        earlier.autosave_changes();
        earlier.autosaver.as_ref().unwrap().flush().unwrap();
        earlier.close_autosave();
        let left = soundcraft_engine::autosave::leftovers(&root);
        assert_eq!(left.len(), 1, "{left:?}");
        let gone = soundcraft_engine::autosave::Leftover { dir: dir.path().join("Gone"), ..left[0].clone() };
        for (what, leftover, own) in [("recovered", &left[0], "Recovered "), ("failed", &gone, "Couldn't recover ")] {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.autosave_dir = None;
            app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
            let track = app.engine.session().tracks[0].id;
            let take = Take { track, path: std::path::PathBuf::from("Vox_01.wav"), channels: 1 };
            app.take_plan = Some(Recording { start: 0, pass: None, punch: None, rate: 48_000, takes: vec![take] });
            app.recover(leftover);
            assert!(app.ui.status.starts_with(own) && app.ui.status.contains("won't be placed"), "{what}: {}", app.ui.status);
        }
    }

    /// When the drive or the audio device goes away while it records, the status says why the
    /// recording ended and, for a take that can't be read back, what becomes of it: not that it is
    /// kept, nor to record again, which is refused while the take waits.
    #[test]
    fn a_recording_that_fails_says_what_becomes_of_its_take() {
        use soundcraft_engine::io::{Recording, Take, take_header, take_into};
        use soundcraft_playback::record::Trouble;
        for (case, (trouble, readable, autosaves, says)) in [
            (Trouble::Disk("Vox_01.wav: Input/output error".into()), false, true, "open it again to recover the take"),
            (Trouble::Device("“Mic In” is unavailable".into()), false, true, "open it again to recover the take"),
            (Trouble::Disk("Vox_01.wav: Input/output error".into()), false, false, "no autosave folder"),
            (Trouble::Disk("Vox_01.wav: Input/output error".into()), true, true, "The take is kept up to there"),
        ]
        .into_iter()
        .enumerate()
        {
            let dir = std::env::temp_dir().join(format!("soundcraft-recording-fails-{case}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let media = dir.join("Stage");
            std::fs::create_dir_all(&media).unwrap();
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.autosave_dir = autosaves.then(|| dir.join("Autosave"));
            app.run("media.configure", json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
            app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
            let track = app.engine.session().tracks[0].id;
            let path = take_into(&media, std::path::Path::new("Vox_01.wav"));
            if readable {
                std::fs::write(&path, [take_header(&path, 48_000, 1, 1_000).unwrap(), vec![0; 4_000]].concat()).unwrap();
            }
            app.take_plan = Some(Recording { start: 0, pass: None, punch: None, rate: 48_000, takes: vec![Take { track, path, channels: 1 }] });
            app.start_play(0, None, None);
            app.engine.transport.recording = true;
            let (Trouble::Disk(what) | Trouble::Device(what) | Trouble::Bug(what)) = trouble.clone();
            app.input_failed(trouble);
            let status = app.ui.status.clone();
            app.close_autosave();
            let _ = std::fs::remove_dir_all(&dir);
            assert!(status.starts_with("Recording stopped: ") && status.contains(&what), "{status}");
            assert!(status.contains(says), "{status}");
            assert_eq!(status.contains("record again") || status.contains("The take is kept"), readable, "{status}");
        }
    }

    /// A device lost while recording a take Stop couldn't read says how to get the device back
    /// when quitting and opening SoundCraft again, which reopens the devices as well, isn't what
    /// recovers the take: with no autosave folder, or an autosave that can't be written.
    #[test]
    fn a_device_lost_while_recording_says_how_to_reconnect_it_unless_a_relaunch_recovers_the_take() {
        use soundcraft_engine::io::{Recording, Take, take_into};
        use soundcraft_playback::record::Trouble;
        for (case, (autosave, output, reconnect)) in [
            ("saved", false, false),
            ("none", false, true),
            ("unwritable", false, true),
            ("saved", true, false),
            ("none", true, true),
            ("unwritable", true, true),
        ]
        .into_iter()
        .enumerate()
        {
            let dir = std::env::temp_dir().join(format!("soundcraft-device-lost-recording-{case}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let (media, root) = (dir.join("Stage"), dir.join("Autosave"));
            std::fs::create_dir_all(&media).unwrap();
            if autosave == "unwritable" {
                std::fs::write(&root, b"a file where the folder goes").unwrap();
            }
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.autosave_dir = (autosave != "none").then_some(root);
            app.run("media.configure", json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
            app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
            let track = app.engine.session().tracks[0].id;
            let path = take_into(&media, std::path::Path::new("Vox_01.wav"));
            app.take_plan = Some(Recording { start: 0, pass: None, punch: None, rate: 48_000, takes: vec![Take { track, path, channels: 1 }] });
            app.start_play(0, None, None);
            app.engine.transport.recording = true;
            if output {
                app.output_failed(crate::app::OutputTrouble::Gone, "Interface");
            } else {
                app.input_failed(Trouble::Device("“Interface” is unavailable".into()));
            }
            let status = app.ui.status.clone();
            app.close_autosave();
            let _ = std::fs::remove_dir_all(&dir);
            assert!(status.starts_with("Recording stopped: ") && status.contains("“Interface” is unavailable"), "case {case}: {status}");
            assert!(status.contains("A take couldn't be read"), "case {case}: {status}");
            assert_eq!(status.contains("open it again to recover the take"), autosave == "saved", "case {case}: {status}");
            assert_eq!(status.contains("use Reconnect audio device"), reconnect, "case {case}: {status}");
        }
    }

    /// A fault after the one that ended the recording, in the same frame or the next, doesn't replace
    /// what the status says of the take: why it ended, and what becomes of the take.
    #[test]
    fn a_second_fault_keeps_the_notice_of_the_take_the_recording_ended_with() {
        use soundcraft_engine::io::{Recording, Take, take_into};
        use soundcraft_playback::record::Trouble;
        let dir = std::env::temp_dir().join(format!("soundcraft-second-fault-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let media = dir.join("Stage");
        std::fs::create_dir_all(&media).unwrap();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.autosave_dir = Some(dir.join("Autosave"));
        app.run("media.configure", json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        let path = take_into(&media, std::path::Path::new("Vox_01.wav"));
        app.take_plan = Some(Recording { start: 0, pass: None, punch: None, rate: 48_000, takes: vec![Take { track, path, channels: 1 }] });
        app.start_play(0, None, None);
        app.engine.transport.recording = true;
        app.input_failed(Trouble::Disk("Vox_01.wav: Input/output error".into()));
        let first = app.ui.status.clone();
        app.input_failed(Trouble::Device("“Mic In” is unavailable".into()));
        let second = app.ui.status.clone();
        app.input_failed(Trouble::Disk("another write failed".into()));
        let third = app.ui.status.clone();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(first.starts_with("Recording stopped: ") && first.contains("open it again to recover the take"), "{first}");
        assert!(second.starts_with(&first) && second.contains("Reconnect audio device"), "the device's line comes after the notice: {second}");
        assert_eq!(third, second, "nothing to record again");
    }

    /// An app that stopped recording with a take it can't read back, and its folder. Without `autosaves`, every
    /// autosave fails.
    fn app_whose_take_waits(name: &str, autosaves: bool) -> (SoundApp, std::path::PathBuf) {
        use soundcraft_engine::io::{Recording, Take, take_into};
        let dir = std::env::temp_dir().join(format!("soundcraft-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (media, root) = (dir.join("Stage"), dir.join("Autosave"));
        std::fs::create_dir_all(&media).unwrap();
        if !autosaves {
            std::fs::write(&root, b"a file where the folder goes").unwrap();
        }
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.autosave_dir = Some(root);
        app.run("media.configure", json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        let path = take_into(&media, std::path::Path::new("Vox_01.wav"));
        app.take_plan = Some(Recording { start: 0, pass: None, punch: None, rate: 48_000, takes: vec![Take { track, path, channels: 1 }] });
        app.start_play(0, None, None);
        app.engine.transport.recording = true;
        app.stop_play();
        assert!(app.ui.status.contains("A take couldn't be read"), "{}", app.ui.status);
        (app, dir)
    }

    /// A device that goes away while a take waits is named, with what to do: alone once the status has moved on
    /// from the take, and after Stop's notice while that still shows.
    #[test]
    fn a_lost_device_is_said_while_a_take_waits() {
        use soundcraft_playback::record::Trouble;
        for output in [true, false] {
            let (mut app, dir) = app_whose_take_waits(if output { "output-while-waiting" } else { "input-while-waiting" }, true);
            let lose = |app: &mut SoundApp| {
                if output {
                    app.output_failed(crate::app::OutputTrouble::Gone, "Interface");
                } else {
                    app.input_failed(Trouble::Device("“Interface” is unavailable".into()));
                }
                app.ui.status.clone()
            };
            let notice = app.ui.status.clone();
            let after_notice = lose(&mut app);
            app.ui.status = "Something else.".into();
            let later = lose(&mut app);
            app.close_autosave();
            let _ = std::fs::remove_dir_all(&dir);
            for said in [&after_notice, &later] {
                assert!(said.contains("“Interface” is unavailable") && said.contains("Reconnect audio device"), "{said}");
            }
            assert!(after_notice.starts_with(&notice), "{after_notice}");
            assert!(!later.contains("take") && !later.contains("Something else"), "{later}");
        }
    }

    /// A device lost again while the notice shows replaces the line of the one lost before: the status doesn't
    /// grow by a line for each.
    #[test]
    fn a_device_lost_again_replaces_its_earlier_line_after_the_notice() {
        use soundcraft_playback::record::Trouble;
        for output in [true, false] {
            let (mut app, dir) = app_whose_take_waits(if output { "output-lost-twice" } else { "input-lost-twice" }, true);
            let notice = app.ui.status.clone();
            let mut said = Vec::new();
            for _ in 0..3 {
                if output {
                    app.output_failed(crate::app::OutputTrouble::Gone, "Interface");
                } else {
                    app.input_failed(Trouble::Device("“Interface” is unavailable".into()));
                }
                said.push(app.ui.status.clone());
            }
            app.close_autosave();
            let _ = std::fs::remove_dir_all(&dir);
            assert!(said[0].starts_with(&notice) && said[0].contains("“Interface” is unavailable"), "{}", said[0]);
            assert_eq!(said[0], said[1], "{}", said[1]);
            assert_eq!(said[1], said[2], "{}", said[2]);
        }
    }

    /// Only the disk fault of the recording that just ended is left out of the status: once the input has been
    /// checked since that Stop, a later one is said, though a take still waits.
    #[test]
    fn a_disk_fault_after_the_stop_is_said_once_the_input_was_checked() {
        use soundcraft_playback::record::Trouble;
        let (mut app, dir) = app_whose_take_waits("disk-fault-after-stop", true);
        let notice = app.ui.status.clone();
        app.input_failed(Trouble::Disk("a write of the ended recording failed".into()));
        let same_stop = app.ui.status.clone();
        app.watch_input();
        app.input_failed(Trouble::Disk("Vox_02.wav: Input/output error".into()));
        let later = app.ui.status.clone();
        app.close_autosave();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(same_stop, notice, "the fault of the recording that just ended leaves the notice alone");
        assert!(later.contains("Audio input: ") && later.contains("Vox_02.wav"), "{later}");
    }

    /// An autosave tried again after the one at Stop failed fails too, a moment later or with the one every two
    /// minutes, due at once after a long take: the status still says that a take couldn't be read.
    #[test]
    fn stops_notice_outlives_an_autosave_that_fails_again() {
        let (mut app, dir) = app_whose_take_waits("retry-while-waiting", false);
        let notice = app.ui.status.clone();
        // Frames for longer than the autosaver waits between two writes.
        for _ in 0..100 {
            app.autosave_changes();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let retried = std::mem::replace(&mut app.ui.status, notice.clone());
        app.last_autosave = std::time::Instant::now().checked_sub(std::time::Duration::from_secs(121));
        app.autosave();
        // (written in the background: a later frame hears that it failed)
        for _ in 0..10 {
            app.autosave_changes();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let timed = app.ui.status.clone();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!((&retried, &timed), (&notice, &notice));
    }

    /// The autosave that failed at Stop works a moment later: the notice says that the take waits, no longer to fix
    /// the autosave before quitting, and a device lost since keeps its line.
    #[test]
    fn stops_notice_says_that_the_take_waits_once_a_later_autosave_works() {
        let (mut app, dir) = app_whose_take_waits("saved-after-stop", false);
        let before = app.ui.status.clone();
        app.ui.status = format!("{before} Audio output: gone.");
        std::fs::remove_file(app.autosave_dir.as_ref().unwrap()).unwrap();
        for _ in 0..300 {
            app.autosave_changes();
            if !app.take_unsaved {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let (after, announced) = (app.ui.status.clone(), app.ui.announcement.clone());
        app.close_autosave();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(before.contains("before you quit") && before.contains("Autosave failed"), "{before}");
        assert!(after.contains(take_unread()) && after.contains("open it again to recover the take."), "{after}");
        assert!(!after.contains("before you quit") && !after.contains("Autosave failed"), "{after}");
        assert!(after.ends_with(" Audio output: gone."), "{after}");
        assert_eq!(announced, after);
    }

    /// An older autosave that works while the one with the take's plan is still to come leaves the notice alone: quitting
    /// isn't safe before the plan is on disk.
    #[test]
    fn stops_notice_waits_for_the_autosave_that_holds_the_take() {
        let (mut app, dir) = app_whose_take_waits("older-save-after-stop", false);
        let before = app.ui.status.clone();
        let root = app.autosave_dir.clone().unwrap();
        std::fs::remove_file(&root).unwrap();
        app.queue_autosave(root.clone());
        app.autosaver.as_ref().unwrap().flush().unwrap();
        // (right after a write, so this one has to wait a second for its turn)
        app.queue_autosave(root);
        app.autosave_changes();
        let older = (app.ui.status.clone(), app.take_unsaved);
        app.autosaver.as_ref().unwrap().flush().unwrap();
        app.autosave_changes();
        let newest = (app.ui.status.clone(), app.take_unsaved);
        app.close_autosave();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(older, (before, true));
        assert!(newest.0.contains("open it again to recover the take.") && !newest.1, "{}", newest.0);
    }

    /// Stop's notice already said that the autosave failed: the same trouble a moment later, after another message, is
    /// shown but not read out again.
    #[test]
    fn a_failure_stops_notice_said_is_not_announced_again() {
        let (mut app, dir) = app_whose_take_waits("said-at-stop", false);
        let before = app.ui.announcements;
        app.ui.status = "Something else".into();
        for _ in 0..300 {
            app.autosave_changes();
            if app.ui.status != "Something else" {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let (status, announced) = (app.ui.status.clone(), app.ui.announcements);
        app.close_autosave();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(status.contains("Autosave failed"), "{status}");
        assert_eq!(announced, before);
    }

    /// Stop whose autosave fails says to fix that before quitting, and the autosave is tried again
    /// with the next frame; Record, refused while the take waits, says the same until it is written, and
    /// retries the write itself.
    #[test]
    fn a_failed_autosave_at_stop_is_tried_again_and_record_agrees_with_stop() {
        use soundcraft_engine::io::{Recording, Take, take_into};
        let dir = std::env::temp_dir().join(format!("soundcraft-stop-autosave-retry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (media, root) = (dir.join("Stage"), dir.join("Autosave"));
        std::fs::create_dir_all(&media).unwrap();
        std::fs::write(&root, b"a file where the folder goes").unwrap();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.autosave_dir = Some(root.clone());
        app.run("media.configure", json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        let path = take_into(&media, std::path::Path::new("Vox_01.wav"));
        app.take_plan = Some(Recording { start: 0, pass: None, punch: None, rate: 48_000, takes: vec![Take { track, path, channels: 1 }] });
        app.start_play(0, None, None);
        app.engine.transport.recording = true;
        app.write_autosave();
        let while_recording = app.ui.status.clone();
        app.stop_play();
        let stopped = (app.ui.status.clone(), app.autosaved_rev != app.engine.revision);
        app.start_recording(None);
        let refused = app.ui.status.clone();
        // The folder is fixed: Record's retry writes the plan.
        std::fs::remove_file(&root).unwrap();
        app.start_recording(None);
        let again = app.ui.status.clone();
        let saved = std::fs::read_dir(&root).map(|d| d.flatten().any(|d| d.path().join("recording.json").is_file())).unwrap_or(false);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(while_recording.contains("Autosave failed") && !while_recording.contains("take"), "{while_recording}");
        assert!(stopped.0.contains("before you quit") && stopped.0.contains("Autosave failed"), "{}", stopped.0);
        assert!(stopped.1, "the revision isn't marked as written");
        assert!(refused.starts_with("Cannot record:") && refused.contains("fix that before you quit"), "{refused}");
        assert!(!refused.contains("open it again"), "{refused}");
        assert!(again.starts_with("Cannot record:") && again.contains("open it again to recover that take"), "{again}");
        assert!(!again.contains("fix that"), "{again}");
        assert!(saved, "the plan is in the autosave now");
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
        assert!(status.contains("no autosave folder") && !status.contains("waiting"), "{status}");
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
    fn auditions_stop_at_the_first_that_does_not_fit() {
        let note = |n| TransportRequest::Audition { track: TrackId(1), note: Some(n), velocity: 100 };
        let mut reqs = vec![note(60), TransportRequest::Stop, note(62), note(64)];
        // The queue is full for the first push; the audio thread frees room right after.
        let mut pushed = Vec::new();
        let all = send_until_full(&mut reqs, |_, n, _| {
            pushed.push(n);
            pushed.len() > 1
        });
        assert!(!all, "a dropped note is reported");
        assert_eq!(pushed, [Some(60)], "nothing is sent after the failed push, so nothing gets in after the release");
        assert_eq!(reqs, [TransportRequest::Stop], "the dropped auditions are gone, the other requests stay");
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
    /// is not kept. At half speed the input takes in more than the playhead moves, so that take
    /// stays whole.
    #[test]
    fn an_audio_take_ended_by_a_locate_is_trimmed_there() {
        for half_speed in [false, true] {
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
            if half_speed {
                app.player = Some(soundcraft_playback::Player::new(app.engine.session_arc()));
                app.run("transport.half_speed", json!({})).unwrap();
                app.handle_transport(0.0);
            } else {
                app.start_play(0, None, None);
            }
            app.engine.transport.recording = true;
            app.handle_transport(0.5);
            let pressed = app.engine.transport.position;
            app.run("transport.locate", json!({"at": 0})).unwrap();
            app.handle_transport(1.0 / 60.0);
            assert!(!app.engine.transport.recording && app.is_playing(), "the pass ends and the transport plays on");
            let clips = app.engine.session().track(track).unwrap().clips().to_vec();
            let end = if half_speed { 96_000 } else { pressed };
            assert_eq!(clips.iter().map(|c| (c.start, c.end())).collect::<Vec<_>>(), [(0, end)], "half speed: {half_speed}");
            let _ = std::fs::remove_file(&take);
        }
    }

    /// The requests that start playback over from another place while it plays.
    /// Their commands wait for Stop while a take runs, so the tests push the requests themselves.
    fn starting_over() -> [TransportRequest; 4] {
        let range = soundcraft_time::Range::new(48_000, 96_000);
        [TransportRequest::PlaySelection, TransportRequest::PlayRange(range), TransportRequest::HalfSpeed, TransportRequest::PlayFrom(48_000)]
    }

    /// Should one of these requests still reach the transport during a record
    /// pass (in a line, into a selection, round a loop) each ends the take at the press, with
    /// every note played up to there, and plays on without recording. A locate after it leaves
    /// that take alone.
    #[test]
    fn starting_playback_over_during_a_record_pass_ends_the_take_there() {
        for request in starting_over() {
            for pass in ["line", "punch", "loop"] {
                let mut app = match pass {
                    "line" => midi_pass(),
                    "punch" => midi_punch_pass(),
                    _ => midi_loop_pass(),
                };
                let pressed = app.engine.transport.position;
                play_note(&mut app, pressed - 4_800);
                app.engine.transport_requests.push(request.clone());
                app.handle_transport(1.0 / 60.0);
                assert!(!app.engine.transport.recording && app.is_playing(), "{request:?}, {pass}: the pass ends and the transport plays on");
                assert!(app.engine.transport.position < pressed, "{request:?}, {pass}: from its own place");
                // (a loop take covers its loop, as at Stop)
                let end = if pass == "loop" { 384_000 } else { pressed };
                assert_eq!(takes(&app), [(192_000, end, 2)], "{request:?}, {pass}: one take, with both notes");
                app.run("transport.locate", json!({"at": 480_000})).unwrap();
                app.handle_transport(0.1);
                app.run("transport.stop", json!({})).unwrap();
                app.handle_transport(1.0 / 60.0);
                assert_eq!(takes(&app), [(192_000, end, 2)], "{request:?}, {pass}: and it stays as it is");
            }
        }
    }

    /// The same for an audio take: it is placed to the press and its file stays, also when
    /// playback starts over from before the recording began and a locate follows.
    #[test]
    fn starting_playback_over_during_a_record_pass_keeps_the_audio_take() {
        for request in starting_over() {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
            let track = app.engine.session().tracks[0].id;
            app.run("transport.locate", json!({"at": 96_000})).unwrap();
            app.handle_transport(0.0);
            let take = std::env::temp_dir().join(format!("soundcraft-started-over-take-{}.wav", std::process::id()));
            let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
            let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1; 62_400]] };
            std::fs::write(&take, craft_audio::encode(&audio, &opts).unwrap()).unwrap();
            app.record_start = 96_000;
            app.take_plan = Some(soundcraft_engine::io::Recording {
                start: 96_000,
                pass: None,
                punch: None,
                rate: 48_000,
                takes: vec![soundcraft_engine::io::Take { track, path: take.clone(), channels: 1 }],
            });
            app.start_play(96_000, None, None);
            app.engine.transport.recording = true;
            app.handle_transport(1.0);
            let pressed = app.engine.transport.position;
            app.engine.transport_requests.push(request.clone());
            app.handle_transport(0.3);
            app.run("transport.locate", json!({"at": 480_000})).unwrap();
            app.handle_transport(0.0);
            let kept = take.exists();
            let _ = std::fs::remove_file(&take);
            let clips = app.engine.session().track(track).unwrap().clips();
            assert_eq!(clips.iter().map(|c| (c.start, c.end())).collect::<Vec<_>>(), [(96_000, pressed)], "{request:?}: the take to the press");
            assert!(kept, "{request:?}: its file stays");
        }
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

    /// Stop, or a Return to Zero, ends a take recorded while a fader was ridden: one Undo removes
    /// the take and leaves the ride whole, the next one removes the ride.
    #[test]
    fn one_undo_after_stop_removes_the_take_recorded_during_a_ride() {
        use soundcraft_model::AutoParam;
        for (mode, end) in ["touch", "latch", "write"].into_iter().flat_map(|m| [(m, "transport.stop"), (m, "transport.rtz")]) {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.run("track.new", json!({"count": 2, "format": "mono"})).unwrap();
            let (vox, ride) = (app.engine.session().tracks[0].id, app.engine.session().tracks[1].id);
            app.run("automation.set_point", json!({"track": ride.0, "param": "volume", "at": 0, "value": -3.0})).unwrap();
            app.run("mix.automation_mode", json!({"tracks": [ride.0], "mode": mode})).unwrap();
            let take = std::env::temp_dir().join(format!("soundcraft-undo-after-stop-{mode}-{}.wav", std::process::id()));
            let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
            let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1; 48_000]] };
            std::fs::write(&take, craft_audio::encode(&audio, &opts).unwrap()).unwrap();
            app.record_start = 0;
            app.take_plan = Some(soundcraft_engine::io::Recording {
                start: 0,
                pass: None,
                punch: None,
                rate: 48_000,
                takes: vec![soundcraft_engine::io::Take { track: vox, path: take.clone(), channels: 1 }],
            });
            let clips = |app: &SoundApp| app.engine.session().track(vox).unwrap().clips().len();
            let lane = |app: &SoundApp| app.engine.session().track(ride).unwrap().lane(&AutoParam::Volume).map(|l| l.points.clone());
            let before = lane(&app);
            app.start_play(0, None, None);
            app.engine.transport.recording = true;
            app.pointer_down = true;
            app.gesture = Some(crate::Gesture::Fader { track: ride, start_db: 0.0 });
            for frame in 0..10 {
                app.handle_transport(0.1);
                let db = -10.0 + frame as f32;
                app.engine.execute_merged("mix.volume", &json!({"track": ride.0, "db": db}), &format!("fader:{}", ride.0)).unwrap();
                app.write_automation();
            }
            app.run(end, json!({})).unwrap();
            app.handle_transport(0.0);
            app.write_automation();
            let _ = std::fs::remove_file(&take);
            let ridden = lane(&app);
            assert_eq!(clips(&app), 1, "{mode}, {end}: Stop places the take");
            assert_ne!(ridden, before, "{mode}, {end}: the ride is written");
            let steps = app.engine.undo_history();
            app.engine.undo();
            assert_eq!(clips(&app), 0, "{mode}, {end}: one Undo removes the take; the steps were {steps:?}");
            assert_eq!(lane(&app), ridden, "{mode}, {end}: and leaves the ride whole");
            app.engine.undo();
            assert_eq!(lane(&app), before, "{mode}, {end}: the next one removes the ride");
        }
    }

    /// Play Edit, Play Timeline and Half-Speed Playback give playback an end, and Play with a position moves it. A take goes
    /// on to Stop all the same. Right behind Stop, they play.
    #[test]
    fn a_take_goes_on_past_the_commands_that_start_playback_over() {
        use soundcraft_playback::midi::{MidiInputs, RecordedMidi};
        let commands = [
            ("transport.play_selection", json!({})),
            ("edit.play_timeline", json!({})),
            ("transport.half_speed", json!({})),
            ("transport.play", json!({"from": 57_600})),
        ];
        for (id, params) in commands {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.run("track.new", json!({"name": "Keys", "kind": "instrument", "format": "mono"})).unwrap();
            let keys = app.engine.session().tracks[0].id;
            app.run("mix.record_arm", json!({"tracks": [keys.0], "value": true})).unwrap();
            app.midi_inputs = Some(MidiInputs::with_port_names(Vec::new(), vec!["Keys".into()]));
            app.run("transport.record", json!({})).unwrap();
            app.handle_transport(0.0);
            app.midi_take.push(RecordedMidi { at: 2_400, port: 0, status: 0x90, data1: 60, data2: 100 });
            app.midi_take.push(RecordedMidi { at: 4_800, port: 0, status: 0x80, data1: 60, data2: 0 });
            app.run("edit.select", json!({"start": 48_000, "end": 96_000})).unwrap();
            app.handle_transport(0.5);
            let answer = app.run(id, params.clone());
            for _ in 0..4 {
                app.handle_transport(0.5);
            }
            assert!(app.engine.transport.recording, "{id}: past the end of the selection");
            assert!(answer.is_err_and(|why| why.contains("stop recording first")), "{id}");
            app.run("transport.stop", json!({})).unwrap();
            app.run(id, params).unwrap();
            app.handle_transport(0.0);
            let clips: Vec<_> = app.engine.session().track(keys).unwrap().clips().iter().map(|c| c.range()).collect();
            assert_eq!(clips, [Range::new(0, 120_000)], "{id}");
            assert!(app.is_playing() && !app.engine.transport.recording, "{id}: right behind Stop");
        }
    }

    /// Right behind Cancel Record Take, what starts playback over plays, as right behind Stop. Destructive Record refuses to
    /// cancel, so there the take goes on and they still wait.
    #[test]
    fn play_edit_right_behind_a_cancelled_take_plays() {
        for destructive in [false, true] {
            let mut app = midi_pass();
            app.run("options.destructive_record", json!({"value": destructive})).unwrap();
            app.run("transport.cancel_take", json!({})).unwrap();
            assert_eq!(app.run("transport.play_selection", json!({})).is_err(), destructive);
            app.handle_transport(1.0 / 60.0);
            assert_eq!((app.engine.transport.recording, app.is_playing()), (destructive, true));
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

    /// A take file of `frames` samples of silence, mono at 48 kHz, in a folder of its own.
    fn take_file(name: &str, frames: usize) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("soundcraft-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let take = dir.join("take.wav");
        let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav);
        let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; frames]] };
        std::fs::write(&take, craft_audio::encode(&audio, &opts).unwrap()).unwrap();
        take
    }

    /// An app recording onto one mono track into `take`, from 0 (in passes of `pass` when loop
    /// recording), with the transport playing.
    fn recording_into(take: &std::path::Path, pass: Option<Samples>) -> (SoundApp, TrackId) {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        app.run("mix.record_arm", json!({"value": true})).unwrap();
        app.record_start = 0;
        app.take_plan = Some(soundcraft_engine::io::Recording {
            start: 0,
            pass,
            punch: None,
            rate: 48_000,
            takes: vec![soundcraft_engine::io::Take { track, path: take.to_path_buf(), channels: 1 }],
        });
        app.start_play(0, None, pass.map(|len| Range::new(0, len)));
        app.engine.transport.recording = true;
        app.engine.transport.position = 120_000;
        (app, track)
    }

    /// Cmd+. on macOS, Ctrl+. elsewhere, pressed on the keyboard; then the frame's transport pass.
    fn press_cmd_period(app: &mut SoundApp, os: egui::os::OperatingSystem) {
        let ctx = egui::Context::default();
        ctx.set_os(os);
        let held = if os == egui::os::OperatingSystem::Mac {
            egui::Modifiers { mac_cmd: true, command: true, ..egui::Modifiers::NONE }
        } else {
            egui::Modifiers { ctrl: true, command: true, ..egui::Modifiers::NONE }
        };
        let key =
            |pressed| egui::Event::Key { key: egui::Key::Period, physical_key: Some(egui::Key::Period), pressed, repeat: false, modifiers: held };
        let events = vec![egui::Event::ModifiersChanged(held), key(true), key(false)];
        ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| crate::shortcuts::handle(app, ui.ctx())).textures_delta.clear();
        app.handle_transport(1.0 / 60.0);
    }

    const OSES: [egui::os::OperatingSystem; 2] = [egui::os::OperatingSystem::Mac, egui::os::OperatingSystem::Windows];

    /// Cmd+. (Ctrl+. on Windows) while recording discards the take: its audio
    /// leaves the disk, no clip reaches the playlist, and there is nothing to undo.
    #[test]
    fn cmd_period_while_recording_stops_and_discards_the_take() {
        for os in OSES {
            let take = take_file(&format!("cancel-take-{os:?}"), 96_000);
            let (mut app, track) = recording_into(&take, None);
            let history = app.engine.undo_history();
            press_cmd_period(&mut app, os);
            assert!(!app.engine.transport.recording && !app.is_playing(), "{os:?}: the transport stops");
            assert!(app.engine.session().track(track).unwrap().clips().is_empty(), "{os:?}: no clip is placed");
            assert!(!take.exists(), "{os:?}: the take's audio is removed from the disk");
            assert_eq!(app.engine.undo_history(), history, "{os:?}: the cancelled take leaves no undo step");
            assert!(app.take_plan.is_none(), "{os:?}: crash recovery has no take to bring back");
            let _ = std::fs::remove_dir_all(take.parent().unwrap());
        }
    }

    /// In Loop Record, Cmd+. cancels every take of the pass, so no
    /// playlist is added for them either.
    #[test]
    fn cmd_period_in_loop_record_discards_every_pass() {
        for os in OSES {
            // Two and a half passes of 48 000 recorded: stopped, two takes would be kept.
            let take = take_file(&format!("cancel-loop-{os:?}"), 120_000);
            let (mut app, track) = recording_into(&take, Some(48_000));
            let (playlists, history) = (app.engine.session().track(track).unwrap().playlists.len(), app.engine.undo_history());
            press_cmd_period(&mut app, os);
            let t = app.engine.session().track(track).unwrap();
            assert!(!app.engine.transport.recording && !app.is_playing(), "{os:?}");
            assert_eq!(t.playlists.len(), playlists, "{os:?}: no playlist for the cancelled takes");
            assert!(t.playlists.iter().all(|p| p.clips.is_empty()), "{os:?}: no take is kept");
            assert!(!take.exists(), "{os:?}");
            assert_eq!(app.engine.undo_history(), history, "{os:?}");
            let _ = std::fs::remove_dir_all(take.parent().unwrap());
        }
    }

    /// Without a take under way Cmd+. is Stop.
    #[test]
    fn cmd_period_while_only_playing_stops() {
        for os in OSES {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.start_play(48_000, None, None);
            press_cmd_period(&mut app, os);
            assert!(!app.is_playing(), "{os:?}");
        }
    }

    /// Canceling is not allowed in Destructive Record mode. The take goes on, and
    /// the status line says why.
    #[test]
    fn cmd_period_in_destructive_record_keeps_recording_and_says_why() {
        let take = take_file("cancel-destructive", 48_000);
        let (mut app, _) = recording_into(&take, None);
        app.run("options.destructive_record", json!({"value": true})).unwrap();
        press_cmd_period(&mut app, egui::os::OperatingSystem::Mac);
        assert!(app.engine.transport.recording && app.is_playing(), "the take goes on");
        assert!(take.exists());
        assert!(app.ui.status.contains("Destructive Record"), "{}", app.ui.status);
        let _ = std::fs::remove_dir_all(take.parent().unwrap());
    }

    /// The finished first file of a long take can be linked into the session while the take goes on.
    #[test]
    fn a_cancelled_take_leaves_a_file_the_session_links() {
        let take = take_file("cancel-linked", 48_000);
        let (mut app, _) = recording_into(&take, None);
        app.run("file.import_audio", json!({"path": take, "link": true})).unwrap();
        press_cmd_period(&mut app, egui::os::OperatingSystem::Mac);
        assert!(!app.engine.transport.recording);
        assert!(take.exists(), "a clip plays this file");
        let _ = std::fs::remove_dir_all(take.parent().unwrap());
    }

    /// While stopped Cmd+. changes nothing, also with Insertion Follows Playback on.
    #[test]
    fn cmd_period_while_stopped_keeps_the_selection() {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        app.run("options.insertion_follows_playback", json!({"value": true})).unwrap();
        app.run("edit.select", json!({"tracks": ["Kick"], "start": 48_000, "end": 96_000})).unwrap();
        press_cmd_period(&mut app, egui::os::OperatingSystem::Mac);
        assert_eq!(app.engine.session().edit.selection, Range::new(48_000, 96_000));
    }

    /// A take file that cannot be removed is reported, not passed over: the take is still not
    /// placed, and the status line names the file.
    #[cfg(unix)]
    #[test]
    fn a_cancelled_take_that_cannot_be_removed_is_reported() {
        let take = take_file("cancel-locked", 48_000);
        let dir = take.parent().unwrap().to_path_buf();
        // A folder with a file in it where the take is: removing it as a file fails for every user, root too.
        std::fs::remove_file(&take).unwrap();
        std::fs::create_dir(&take).unwrap();
        std::fs::write(take.join("held"), "x").unwrap();
        let (mut app, track) = recording_into(&take, None);
        press_cmd_period(&mut app, egui::os::OperatingSystem::Mac);
        assert!(app.engine.session().track(track).unwrap().clips().is_empty());
        assert!(take.exists(), "it could not be removed");
        assert!(app.ui.status.contains("take.wav"), "{}", app.ui.status);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The plan is off the disk when Cmd+. returns, not up to a second later: a crash right after it
    /// has no take to place.
    #[test]
    fn a_cancelled_take_is_off_the_autosave_when_the_key_returns() {
        let take = take_file("cancel-autosave", 48_000);
        let root = take.parent().unwrap().join("Autosave");
        let (mut app, _) = recording_into(&take, None);
        app.autosave_dir = Some(root.clone());
        assert!(app.engine.is_dirty(), "the new track is unsaved");
        app.queue_autosave(root.clone());
        app.autosaver.as_ref().unwrap().flush().unwrap();
        let plans = || std::fs::read_dir(&root).unwrap().flatten().filter(|d| d.path().join("recording.json").is_file()).count();
        assert_eq!(plans(), 1, "the autosave holds the plan while it records");
        press_cmd_period(&mut app, egui::os::OperatingSystem::Mac);
        assert_eq!(plans(), 0, "no plan is left for recovery");
        assert!(!take.exists());
        let _ = std::fs::remove_dir_all(take.parent().unwrap());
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
        });
        app.engine.transport.recording = true;
        app.finish_recording(None);
        assert_eq!(app.engine.session().track(track).unwrap().clips().len(), 1, "the earlier take is placed");
        // Loop 3 s..4 s after 2 s of pre-roll, with the track armed and no input open.
        app.run("mix.record_arm", json!({"tracks": [track], "value": true})).unwrap();
        app.run("edit.select", json!({"start": 144_000, "end": 192_000})).unwrap();
        app.run("options.loop_record", json!({"value": true})).unwrap();
        app.run("options.pre_post_roll", json!({"value": true})).unwrap();
        app.engine.session_mut().edit.pre_roll = 96_000;
        app.player = Some(soundcraft_playback::Player::new(app.engine.session_arc()));
        app.begin_recording(Vec::new(), None);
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
            });
            app.engine.transport.recording = true;
            app.engine.transport.position = stopped_at;
            app.finish_recording(None);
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

    /// A punch take whose old header Stop can't bring up to date: the status names the file, which stays, and doesn't
    /// say that the track received no input. It names it as well when the take ended because its writer failed.
    #[test]
    fn a_punch_take_whose_header_stays_old_is_named_in_the_status() {
        let dir = std::env::temp_dir().join(format!("soundcraft-old-header-status-{}", std::process::id()));
        let stopped = |writer_failed: bool| {
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("Vox_01.wav");
            // 1 s in a header that isn't quite the recorder's, 1.9 s in the file.
            let mut header = soundcraft_engine::io::take_header(&path, 48_000, 1, 48_000).unwrap();
            header[20] = 1;
            std::fs::write(&path, [header, vec![0; 4 * 91_200]].concat()).unwrap();
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
            let track = app.engine.session().tracks[0].id;
            app.take_plan = Some(soundcraft_engine::io::Recording {
                start: 0,
                pass: None,
                punch: Some(Range { start: 72_000, end: 120_000 }),
                rate: 48_000,
                takes: vec![soundcraft_engine::io::Take { track, path: path.clone(), channels: 1 }],
            });
            app.engine.transport.recording = true;
            app.engine.transport.position = 91_200;
            if writer_failed {
                app.input_failed(crate::app::Trouble::Bug("writing the take hit an internal error".into()));
            } else {
                app.finish_recording(None);
            }
            let there = path.exists();
            let _ = std::fs::remove_dir_all(&dir);
            assert!(there, "the file is kept");
            assert!(!app.engine.transport.recording);
            app.ui.status.clone()
        };
        let status = stopped(false);
        assert!(status.contains("Vox_01.wav") && !status.contains("received no input"), "{status}");
        let status = stopped(true);
        assert!(status.starts_with("Recording stopped: writing the take hit an internal error"), "{status}");
        assert!(status.contains("Vox_01.wav"), "{status}");
    }

    /// An audio input that goes away, still open from an earlier take, doesn't end a pass that
    /// records only MIDI. One that records audio ends there, as before.
    #[test]
    fn a_lost_audio_input_ends_only_a_pass_that_records_audio() {
        let lost = |audio: bool| {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
            let track = app.engine.session().tracks[0].id;
            let take = soundcraft_engine::io::Take { track, path: "missing.wav".into(), channels: 1 };
            app.take_plan = Some(soundcraft_engine::io::Recording {
                start: 0,
                pass: None,
                punch: None,
                rate: 48_000,
                takes: if audio { vec![take] } else { Vec::new() },
            });
            app.engine.transport.recording = true;
            app.input_failed(crate::app::Trouble::Device("“USB mic” is unavailable".into()));
            assert!(app.ui.status.contains("“USB mic” is unavailable"), "{}", app.ui.status);
            (app.engine.transport.recording, app.ui.status.contains("Recording stopped"))
        };
        assert_eq!(lost(false), (true, false), "a MIDI pass goes on, and the status doesn't say it stopped");
        assert_eq!(lost(true), (false, true));
    }

    /// A stop the app makes on its own (the output device failed) says what Stop found wrong, once: also a failure the
    /// writer met that wasn't reported yet.
    #[test]
    fn an_automatic_stop_says_what_stop_found_once() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.stop_note = vec![("(a.wav: unreadable)".into(), "a.wav: unreadable".into()), ("(disk full)".into(), "disk full".into())];
        let status = app.with_stop_note("Recording stopped: the device is gone. The take is kept up to there.".into());
        assert_eq!(status, "Recording stopped: the device is gone. The take is kept up to there. (a.wav: unreadable) (disk full)");
        app.stop_note = vec![("(disk full)".into(), "disk full".into())];
        assert_eq!(app.with_stop_note("Recording stopped: disk full The take is kept.".into()), "Recording stopped: disk full The take is kept.");
        assert!(app.stop_note.is_empty());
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

    /// Record Safe takes the track out of record at once, but an audio take under way is placed whole.
    #[test]
    fn an_audio_take_is_placed_whole_when_its_track_goes_into_record_safe_midway() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"count": 1, "format": "mono"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        app.run("mix.record_arm", json!({"tracks": [track], "value": true})).unwrap();
        // What the recorder has written by the Stop.
        let heard: Vec<f32> = (0..48_000u16).map(|n| f32::from(n) / 96_000.0).collect();
        let take = std::env::temp_dir().join(format!("soundcraft-record-safe-take-{}.wav", std::process::id()));
        let opts = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(craft_audio::BitDepth::Float32);
        let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![heard.clone()] };
        std::fs::write(&take, craft_audio::encode(&audio, &opts).unwrap()).unwrap();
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
        app.engine.transport.position = 24_000;
        app.run("mix.record_safe", json!({"track": track})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert!(app.engine.transport.recording, "the pass goes on");
        assert!(app.take_plan.as_ref().is_some_and(|plan| plan.takes.iter().any(|t| t.track == track)), "its take is still being recorded");
        app.engine.transport.position = 48_000;
        app.stop_play();

        let s = app.engine.session();
        assert!(!s.track(track).unwrap().mixer.record_arm);
        let clips = s.track(track).unwrap().clips();
        assert_eq!(clips.iter().map(|c| (c.start, c.length)).collect::<Vec<_>>(), [(0, 48_000)], "{}", app.ui.status);
        let placed = soundcraft_mix::whole(s.pool.get(s.sources[0].id).unwrap()).unwrap();
        assert!(placed.buffer.channels[0] == heard, "every sample is there");
        let _ = std::fs::remove_file(&take);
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
