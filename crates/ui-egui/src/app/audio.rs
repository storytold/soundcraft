use super::{Engine, METER_BARS, MeterDisplay, OutputTrouble, Player, SoundApp, Trouble};

/// The state each plugin slot of a session holds (`None` for a slot with none).
type StoredStates = std::collections::BTreeMap<(soundcraft_model::TrackId, usize), Option<Vec<u8>>>;

pub(super) fn install_live_plugins(engine: &mut Engine, player: &Player) {
    engine.set_live_plugins(Some(player.live_plugins()));
}

impl SoundApp {
    /// How many channels the audio input has, for the input menus; 0 when that isn't known.
    pub(crate) fn available_input_channels(&self) -> usize {
        if let Some(recorder) = &self.recorder {
            return recorder.channels;
        }
        // Not while the output device has not answered: the audio system may be stuck, and this
        // asks it on the UI thread (#2222).
        self.player.as_ref().filter(|player| !player.output_pending()).map_or(0, |player| player.input_channels(&self.ui.audio))
    }

    /// Whether the meters are live: while playing, and while inputs are heard ([`soundcraft_mix::hears_audio_input`]).
    pub(crate) fn meters_live(&self) -> bool {
        self.engine.transport.playing
            || (self.recorder.is_some() && soundcraft_mix::hears_audio_input(self.engine.session()))
            || (self.midi_connected() && self.engine.session().tracks.iter().any(|t| t.kind.is_midi() && soundcraft_mix::midi_thru(t)))
    }

    /// Reopens the audio devices with `cfg` (Setup › Playback Engine › Apply), keeping the
    /// transport position, and keeps it as `ui.audio`. Plugin instances and their editors are
    /// recreated with the new player. Refused while recording, which would lose the take; `ui.audio`
    /// then stays the configuration of the open device.
    pub fn apply_audio_config(&mut self, cfg: soundcraft_playback::AudioConfig) -> Result<(), String> {
        if self.engine.transport.recording {
            return Err(crate::localization::text("stop recording before changing the audio device").into());
        }
        // The take still taking in its tail needs the input it records from.
        self.settle_take_tail();
        self.ui.audio = cfg;
        let at = self.position();
        // The input reopens with the new choice: first, with the output, on one device where the
        // audio system calls the callbacks in open order (see `Player::with_input`), else on the
        // next record or monitor.
        self.recorder = None;
        self.recorder_failed = false;
        self.signal_measured_anew();
        let player = self.reopen_player();
        player.locate(at);
        self.set_player(Some(player));
        self.output_wait_said = false;
        self.sync_live_audio();
        self.settle_lost_refusal();
        // A stall of the device chosen now is a first one.
        self.stall = None;
        Ok(())
    }

    /// Open the input device once (for recording, input monitoring and the tuner) and feed the player.
    pub(crate) fn ensure_input(&mut self) {
        // A test that stands in for the input opens no real one.
        #[cfg(test)]
        if self.arm_in_test.is_some() {
            return;
        }
        self.recheck_default_input();
        let wanted = wants_audio_input(self.engine.session());
        // A track or a take doesn't inherit what only the tuner met: it tries an input that did not open again, and
        // opens the devices anew instead of keeping a fallback microphone.
        if wanted && std::mem::take(&mut self.tuner_only_input) {
            self.recorder_failed = false;
            if self.recorder.as_ref().is_some_and(|r| r.fell_back) {
                self.recorder = None;
            }
        }
        if self.recorder.is_some() || self.recorder_failed || self.player.is_none() {
            return;
        }
        // With no track or take asking, it is the tuner that does.
        (self.tuner_opened_input, self.tuner_only_input) = (!wanted, !wanted);
        let output = self.player.as_ref().and_then(Player::output_device);
        match soundcraft_playback::record::Recorder::open_preferring(&self.ui.audio, output) {
            Ok(r) => {
                if let Some(p) = &self.player {
                    p.set_input(&r);
                }
                self.recorder = Some(r);
                self.signal_measured_anew();
                self.input_back();
            }
            Err(e) => {
                self.recorder_failed = true;
                self.say_audio_problem(crate::localized_format!("No audio input: {e}", e = e), false);
                self.input_problem = Some(self.ui.status.clone());
            }
        }
    }

    /// New, Open or Close Session: the old capture ends with its document. An input opened first
    /// with the output keeps its stream: reopened now it would open after the output and monitor a
    /// device cycle late (see `Player::with_input`). Any other input closes, and opens on the next
    /// record or monitor.
    pub(super) fn close_input_for_new_document(&mut self) {
        match &mut self.recorder {
            Some(r) if r.opened_first => r.discard_takes(),
            _ => {
                self.recorder = None;
                self.recorder_failed = false;
            }
        }
    }

    /// Take up the input the player opened first with the output (see `Player::with_input`).
    pub(super) fn adopt_input(&mut self, input: Option<soundcraft_playback::record::Recorder>) {
        self.default_input_unchecked = input.is_some();
        self.recorder = input;
        // What the tuner opened or met was the input this one replaces.
        (self.tuner_opened_input, self.tuner_only_input) = (false, false);
        let Some(r) = &self.recorder else { return };
        if let Some(p) = &self.player {
            p.set_input(r);
        }
        self.recorder_failed = false;
        self.signal_measured_anew();
        self.input_back();
    }

    /// An input opened: what the status line said for want of one ("No audio input", "Cannot
    /// record") is no longer true. Anything shown since stays.
    pub(super) fn input_back(&mut self) {
        if self.input_problem.take().is_some_and(|shown| shown == self.ui.status) {
            self.ui.status.clear();
            self.audio_problem = None;
        }
    }

    /// The first time the input opened first with the output is wanted (a record or monitor), with
    /// no input chosen: when the system default input is another device now (another microphone
    /// was chosen in the system settings since it opened), close it, so that [`Self::ensure_input`]
    /// opens the default as it is now. An input opened by a record or monitor is the default of
    /// that moment and is not checked again. An input writing a take stays; the check waits for the
    /// next record or monitor.
    pub(super) fn recheck_default_input(&mut self) {
        if !self.default_input_unchecked || self.recorder.as_ref().is_some_and(|r| r.holds_take()) || self.take_tail.is_some() {
            return;
        }
        self.default_input_unchecked = false;
        if let Some(r) = self.recorder.as_ref().filter(|r| r.default_input_moved(&self.ui.audio)) {
            log::info!("the system default input is no longer “{}”; opening the default input now", r.device_name);
            self.recorder = None;
        }
    }

    /// Whether the frame opens or checks the input ([`Self::ensure_input`]): tracks ask even with an input open or
    /// failed (one that only the tuner asked for may have to be opened anew); the tuner asks with no input open, and
    /// once for an input opened first with the output that is still to be checked against the system default (see
    /// [`Self::recheck_default_input`]), so it does not listen to another device than the next record would.
    pub(crate) fn input_wanted_now(&self) -> bool {
        wants_audio_input(self.engine.session()) || (self.ui.show_tuner && (self.recorder.is_none() || self.default_input_unchecked))
    }

    /// The tuner is closed: closes the input too, unless a track or a take uses it or it opened first with the
    /// output. One opened for the tuner closes once they are done with it.
    pub(crate) fn release_tuner_input(&mut self) {
        let Some(r) = &self.recorder else {
            self.tuner_opened_input = false;
            // A failure only the tuner met is forgotten with it.
            if std::mem::take(&mut self.tuner_only_input) {
                self.recorder_failed = false;
            }
            return;
        };
        // True only as it closes: an input that is open for another reason isn't the tuner's to close later.
        let listened = r.tune(None);
        // An input opened first with the output is not the tuner's either: it stays open as it was
        // before the tuner listened, or it would open again after the output on the next record or
        // monitor and monitor a device cycle late (see `Player::with_input`).
        if (listened || self.tuner_opened_input)
            && !r.opened_first
            && !self.recording_audio()
            && self.take_tail.is_none()
            && !wants_audio_input(self.engine.session())
        {
            self.recorder = None;
            (self.tuner_opened_input, self.tuner_only_input) = (false, false);
        }
    }

    /// Whether Low Latency Monitoring leaves the monitored inputs to the interface now. `None` while
    /// the option is off or no input is open.
    pub(super) fn low_latency_monitoring(&self) -> Option<bool> {
        let (player, recorder) = (self.player.as_ref()?, self.recorder.as_ref()?);
        self.engine.session().edit.flag(LOW_LATENCY_MONITORING).then(|| player.shares_interface(recorder))
    }

    /// Adds to the option's own answer whether the interface plays the monitored inputs now: not with two devices or
    /// without an input. The answer in the status line is then the option's alone, not one after what stood there.
    pub(super) fn answer_direct_monitoring(&mut self, id: &str, answer: &mut serde_json::Value) {
        if id == LOW_LATENCY_MONITORING {
            let direct = self.low_latency_monitoring();
            answer["direct_monitoring"] = direct.unwrap_or(false).into();
            if direct.is_some() && self.low_latency_said.is_none() {
                self.ui.status.clear();
            }
        }
    }

    /// Says who plays the monitored inputs when Low Latency Monitoring comes on, by the option, by undo,
    /// with a session or as the input opens, and takes that back once it no longer holds.
    pub(super) fn say_low_latency_monitoring(&mut self) {
        let now = self.low_latency_monitoring().zip(self.player.as_ref()).zip(self.recorder.as_ref());
        let now = now.map(|((direct, player), recorder)| (direct, player.device_name.as_str(), recorder.device_name.as_str()));
        if now == self.low_latency_said.as_ref().map(LowLatency::parts) {
            return;
        }
        self.show_low_latency_monitoring(now.map(|(direct, output, input)| LowLatency { direct, output: output.into(), input: input.into() }));
    }

    /// After what the status line says already: an input also opens as a take starts, a session is opened or a device
    /// answers, and what is said then (another microphone, lost settings, why a take ended) has to stay readable.
    fn show_low_latency_monitoring(&mut self, now: Option<LowLatency>) {
        let before = std::mem::replace(&mut self.low_latency_said, now).map(|b| b.note());
        let said = before.and_then(|b| self.ui.status.strip_suffix(&b).map(|rest| rest.trim_end().to_string()));
        match (&self.low_latency_said, said) {
            (Some(now), said) => {
                let first = said.unwrap_or_else(|| self.ui.status.clone());
                self.ui.say(if first.is_empty() { now.note() } else { format!("{first} {}", now.note()) });
            }
            (None, Some(first)) => self.ui.status = first,
            (None, None) => {}
        }
    }

    /// Says, as a take starts, which input it records from when that isn't the one expected: a take
    /// from another microphone is only noticed afterwards.
    pub(super) fn say_fallback_input(&mut self) {
        let Some(r) = self.recorder.as_ref().filter(|r| r.fell_back) else { return };
        self.ui.say(match &self.ui.audio.input {
            Some(chosen) => crate::localized_format!("Recording from “{name}”: “{chosen}” is not connected.", name = r.device_name, chosen = chosen),
            None => crate::localized_format!("Recording from “{name}”: the default audio input did not open.", name = r.device_name),
        });
    }

    /// Stop the transport, keeping a take in progress, when the audio output fails.
    pub(super) fn watch_output(&mut self) {
        let Some(p) = &self.player else { return };
        let Some(trouble) = p.trouble() else {
            // Once the main output is lost, that is what the status line says.
            if p.output_works()
                && let Some(silent) = crate::panels::more_outputs::trouble(&p.extra_trouble())
            {
                let said = self.after_take_notice(silent);
                self.ui.say(said);
            }
            return;
        };
        let name = p.device_name.clone();
        self.output_failed(trouble, &name);
    }

    /// What [`Self::watch_output`] does once the output, the device `name`, can't go on.
    pub(super) fn output_failed(&mut self, trouble: OutputTrouble, name: &str) {
        let (cause, then) = match trouble {
            OutputTrouble::Bug => (
                crate::localization::text("the audio engine hit an internal error (see the log)").to_string(),
                crate::localization::text("Use Reconnect audio device in Setup › Playback Engine, or restart SoundCraft."),
            ),
            OutputTrouble::Gone => (
                format!("“{}” {}.", name, crate::localization::text("is unavailable")),
                crate::localization::text("Check the audio device, then use Reconnect audio device in Setup › Playback Engine."),
            ),
            OutputTrouble::Stalled => {
                let said = stalled_text(name, self.stall, web_time::Instant::now());
                self.stall = Some(Stall::Reported);
                said
            }
        };
        let (recording, playing) = (self.engine.transport.recording, self.engine.transport.playing);
        if recording || playing {
            self.stop_play_unasked();
        }
        // The callback no longer renders or publishes, so a Stop (this one, or one pressed just
        // before the failure was seen) never comes back to the MIDI output worker as a stopped
        // block. The worker ends held notes on its own half a second after the audio stops
        // coming; All MIDI Notes Off goes to it directly as well, for a failure seen sooner.
        if let Some(p) = &self.player {
            p.midi_output_panic();
        }
        // What is said below goes by the take as it is placed, and stays: a punch's tail ends first.
        self.settle_take_tail();
        let said = if recording && self.take_unread {
            self.stopped_with_take_unread(&cause, Some(then))
        } else if recording {
            let stopped = crate::localized_format!("Recording stopped: {cause} The take is kept up to there. {then}", cause = cause, then = then);
            self.with_stop_note(stopped)
        } else if playing {
            self.with_shown_stop_note(crate::localized_format!("Playback stopped: {cause} {then}", cause = cause, then = then))
        } else {
            self.with_shown_stop_note(self.after_take_notice(crate::localized_format!("Audio output: {cause} {then}", cause = cause, then = then)))
        };
        self.say_audio_problem(said, recording);
    }

    /// Whether the pass being recorded takes in audio. A pass that records only MIDI doesn't need
    /// the audio input, which can still be open from an earlier take or for monitoring.
    fn recording_audio(&self) -> bool {
        self.engine.transport.recording && self.take_plan.as_ref().is_none_or(|plan| !plan.takes.is_empty())
    }

    /// Stop recording, keeping the take, when the input device, the disk or the take writer fails,
    /// and say as soon as a slow disk loses input.
    pub(super) fn watch_input(&mut self) {
        // What a recording that ended before this check left to report is reported by it; a fault
        // after that is no longer the recording's, and says what it is.
        let just_ended = self.take_just_ended;
        self.check_input();
        if just_ended {
            self.take_just_ended = false;
        }
    }

    fn check_input(&mut self) {
        let recording = self.recording_audio();
        let Some(r) = &mut self.recorder else { return };
        let Some(trouble) = r.trouble() else {
            let lost = r.lost_ms();
            if recording && lost > self.lost_shown {
                self.lost_shown = lost;
                self.ui.status = crate::localized_format!("The disk is too slow: this take has lost {lost} ms of input so far.", lost = lost);
            }
            return;
        };
        self.input_failed(trouble);
    }

    /// What [`Self::watch_input`] does once the input can't go on: ends a take whose input, disk or
    /// writer failed, keeping it, and says why. A pass that records only MIDI goes on: it loses
    /// nothing with the input.
    pub(super) fn input_failed(&mut self, trouble: Trouble) {
        let recording = self.recording_audio();
        if recording {
            self.stop_play_unasked();
            // What is said below goes by the take as it is placed, and a punch's tail would bring
            // it nothing more.
            self.end_take_tail();
        }
        // An input nobody uses (opened first with the output, writing no take, nothing armed or
        // monitored) that goes away is closed without a word: nothing was lost, and the next record
        // or monitor opens an input again, as when none opened with the output. Apply at another
        // rate, another app changing the device's rate, or a driver's reset can end it so. A
        // chosen input that is no longer there is said as before: the next open would take the
        // default in its place.
        if matches!(trouble, Trouble::Device(_)) && !recording && self.closes_quietly() {
            if let Some(r) = self.recorder.take() {
                if r.broke() {
                    log::warn!(
                        "audio input “{}” stopped on an internal error while unused; it opens again on the next record or monitor",
                        r.device_name
                    );
                } else {
                    log::info!("audio input “{}” went away while unused; it opens again on the next record or monitor", r.device_name);
                }
            }
            self.default_input_unchecked = false;
            return;
        }
        // An input opened first that only the tuner used: what it met is forgotten with the tuner,
        // as for an input the tuner opened (see `release_tuner_input`).
        let tuner_only = self.ui.show_tuner
            && !recording
            && self.take_tail.is_none()
            && !wants_audio_input(self.engine.session())
            && self.recorder.as_ref().is_some_and(|r| r.opened_first && !r.holds_take());
        let device = matches!(trouble, Trouble::Device(_));
        // How to get the device back: said after what Stop told about the take when quitting and
        // opening SoundCraft again, which reopens the devices too, isn't what recovers that take.
        let mut reconnect = None;
        let (what, then) = match trouble {
            Trouble::Device(what) => {
                // The input is gone: the take keeps what it took in, with no wait for the rest.
                self.end_take_tail();
                self.recorder = None;
                self.recorder_failed = true;
                self.tuner_only_input |= tuner_only;
                let then = crate::localization::text("Reconnect it, then use Reconnect audio device in Setup › Playback Engine.");
                reconnect = Some(then);
                (what, then)
            }
            Trouble::Disk(what) | Trouble::Bug(what) if !recording && self.take_unread && self.take_just_ended => {
                // Another fault of the recording that just ended with a take it couldn't read back:
                // its status says what becomes of the take, and "record again" would be refused.
                log::warn!("audio input: {what}");
                return;
            }
            Trouble::Disk(what) => (what, crate::localization::text("Check the disk, then record again.")),
            Trouble::Bug(what) => (what, crate::localization::text("Save the session, then record again.")),
        };
        let said = if recording && self.take_unread {
            self.stopped_with_take_unread(&what, reconnect)
        } else if recording {
            let stopped = crate::localized_format!("Recording stopped: {what} The take is kept up to there. {then}", what = what, then = then);
            self.with_stop_note(stopped)
        } else {
            self.after_take_notice(crate::localized_format!("Audio input: {what} {then}", what = what, then = then))
        };
        if device {
            self.say_audio_problem(said, recording);
        } else {
            // A disk or writer problem has nothing to do with the devices: it is said as any other line.
            self.ui.say(said);
        }
    }

    /// Whether a lost input is closed without a word (see [`Self::input_failed`]): it opened first
    /// with the output, writes no take and finishes none, no track needs it, the tuner is not shown, and the input the
    /// configuration chooses is still there (asked last: it lists the devices).
    fn closes_quietly(&self) -> bool {
        // Only the input opened first: one that a record or monitor opened was used, and one lost
        // again after it reopened is said, so there is no reopen loop.
        let Some(r) = self.recorder.as_ref().filter(|r| r.opened_first) else { return false };
        let taking = r.holds_take();
        // The tuner listening to it uses it: its loss is said as for any input in use.
        let wanted = wants_audio_input(self.engine.session()) || self.ui.show_tuner;
        quiet(taking, self.take_tail.is_some(), wanted, || {
            soundcraft_playback::record::input_listed(&self.ui.audio, self.player.as_ref().and_then(Player::output_device))
        })
    }

    /// Put on the status line that an audio device stopped, and what to do about it (`stopped_take`:
    /// the line says that a recording stopped), and hold it there against MIDI news (`audio_problem`).
    pub(super) fn say_audio_problem(&mut self, said: String, stopped_take: bool) {
        // A line that begins with the notice of a take Stop couldn't read back says already that the recording stopped.
        let noticed = self.take_notice.as_ref().is_some_and(|notice| said.starts_with(notice.as_str()));
        let shown = self.audio_problem.as_ref().filter(|(line, _)| !noticed && self.note_after(line).is_some());
        let (line, stopped_take) = audio_problem_line(shown, said, stopped_take);
        self.ui.say(line.clone());
        self.audio_problem = Some((line, stopped_take));
    }

    /// Whether the status line still shows what was said about an audio device problem.
    pub(super) fn shows_audio_problem(&self) -> bool {
        self.audio_problem.as_ref().is_some_and(|(line, _)| self.note_after(line).is_some())
    }

    /// Whether the status still shows what Stop said about the take it couldn't read back.
    pub(super) fn take_notice_shown(&self) -> bool {
        self.take_unread && self.ui.status.contains(super::playback::take_unread())
    }

    /// `said`, after that notice while it still shows. The notice is the one Stop left, not the
    /// status as it is: that already holds the line of an earlier fault, which `said` replaces.
    pub(super) fn after_take_notice(&self, said: String) -> String {
        match &self.take_notice {
            Some(notice) if self.take_notice_shown() => format!("{notice} {said}"),
            _ => said,
        }
    }

    /// Why a recording stopped, in front of what Stop said about the take it couldn't read back,
    /// which becomes the notice later faults follow. When the take isn't waiting in a saved plan (the
    /// session has no autosave folder, or the autosave couldn't be written), quitting and opening
    /// SoundCraft again isn't the way back for the device either: `reconnect`, how to get it back,
    /// follows then.
    fn stopped_with_take_unread(&mut self, cause: &str, reconnect: Option<&str>) -> String {
        // Some causes are whole sentences.
        let cause = cause.trim_end_matches('.');
        let notice = format!("{} {}", crate::localized_format!("Recording stopped: {cause}.", cause = cause), self.ui.status);
        self.take_notice = Some(notice.clone());
        let stopped = match reconnect {
            Some(how) if self.take_plan.is_none() || self.take_unsaved => format!("{notice} {how}"),
            _ => notice,
        };
        // As every stop the app makes on its own; what it would add is in the status of that Stop already.
        self.with_stop_note(stopped)
    }

    /// `stopped`, the status of a stop the app made on its own, with what that Stop found wrong with a take's files
    /// or met writing it, except what it says already. The notes stay, so a Play or Record refused right after it
    /// still names the take's file.
    pub(super) fn with_stop_note(&self, mut stopped: String) -> String {
        for (shown, said) in &self.stop_note {
            // (the cause of the stop is often the failure the writer met, which Stop reports too)
            if !stopped.contains(said.as_str()) {
                stopped = format!("{stopped} {shown}");
            }
        }
        stopped
    }

    /// `next`, a status about to replace the one shown, with what that one still says about a take's files or writing it:
    /// a start refused on a lost output, or the report of the loss, can follow right behind the end of a take.
    pub(super) fn with_shown_stop_note(&self, mut next: String) -> String {
        for (shown, said) in &self.stop_note {
            if self.ui.status.contains(said.as_str()) && !next.contains(said.as_str()) {
                next = format!("{next} {shown}");
            }
        }
        next
    }

    /// Reopen the audio devices, keeping a take in progress.
    pub fn reconnect_audio(&mut self) {
        if self.is_playing() || self.engine.transport.recording {
            self.stop_play_unasked();
        }
        self.settle_take_tail();
        self.recorder = None;
        self.recorder_failed = false;
        self.signal_measured_anew();
        let player = self.reopen_player();
        self.set_player(Some(player));
        self.output_wait_said = false;
        self.sync_live_audio();
        self.settle_lost_refusal();
        // Reconnecting an output that stopped asking for audio: if it stops again soon, the
        // status says Reconnect is not enough (see `stalled_text`).
        self.stall = reconnected(self.stall, web_time::Instant::now());
    }

    /// A player on the device of `ui.audio`, for [`Self::set_player`]. The old one is retired first:
    /// [`reopen`] may drop it before the new device opens (ASIO), and `set_player` then has no old
    /// player left to close the editors of.
    fn reopen_player(&mut self) -> Player {
        // A plugin can give a state that a new instance of it refuses: note what the session holds
        // before anything is read, the editors included.
        let before = self.stored_plugin_states();
        // The new player makes its plugins from the stored states and parameters.
        self.apply_last_editor_edits();
        let polled = self.stored_plugin_states();
        self.capture_plugin_states();
        let captured = self.stored_plugin_states();
        self.retire_player();
        let player = reopen(&mut self.player, &self.ui.audio, || {
            Player::with_input(self.engine.session_arc(), self.engine.state_generations(), &self.ui.audio)
        });
        self.restore_refused_plugin_states(&player, &before, &polled, &captured);
        self.attach_midi(&player);
        player
    }

    /// While the output device has not answered (the player then runs its silent clock instead of
    /// holding the window up, #2222), say so once; when it answers, take it up. A take in progress
    /// is finished first, a punch's tail included: the player it runs on goes away with its clock.
    pub(super) fn await_output(&mut self) {
        // Every frame comes here, so this is true on the first one only.
        let first_frame = std::mem::take(&mut self.before_first_frame);
        let Some(p) = &self.player else { return };
        if !p.output_pending() {
            return;
        }
        if !self.output_wait_said {
            self.output_wait_said = true;
            // On the first frame the status line may hold a notice from before it (the previous
            // session's unclean exit, a file that failed to open on the command line): it stays, and
            // this notice follows it. Later, as after Reconnect or Apply, this notice replaces what
            // the line says.
            let notice = crate::localization::text("Audio output: the device has not answered yet. There is no sound until it does.");
            let said = if first_frame && !self.ui.status.is_empty() { format!("{} {notice}", self.ui.status) } else { notice.to_owned() };
            self.ui.say(said);
        }
        if self.engine.transport.recording || self.take_tail.is_some() {
            return;
        }
        if !p.output_answered() {
            return;
        }
        // The new player is built from the session: what a plugin editor changed and only the old
        // player's instances hold yet goes into the session first. A plugin that cannot give its
        // state now keeps what the session last stored for it, and the user is told which. A state
        // that its new instance refuses is taken back, as in `reopen_player`.
        let before = self.stored_plugin_states();
        self.apply_last_editor_edits();
        let polled = self.stored_plugin_states();
        let unread = self.capture_plugin_states_checked();
        let captured = self.stored_plugin_states();
        let Some(p) = &self.player else { return };
        let Some(player) = p.late_output(self.engine.session_arc(), self.engine.state_generations()) else {
            if !p.output_pending() {
                self.ui.say(
                    crate::localization::text(
                        "Audio output: the device cannot be opened. Check it, then use Reconnect audio device in Setup › Playback Engine.",
                    )
                    .into(),
                );
            }
            return;
        };
        self.restore_refused_plugin_states(&player, &before, &polled, &captured);
        let at = self.position();
        if self.is_playing() {
            self.stop_play();
        }
        // The input feeds the player it was opened for. The late player brings the input it opened
        // first, if any (`set_player` takes it up); else it reopens on the next record or monitor.
        self.recorder = None;
        self.recorder_failed = false;
        self.attach_midi(&player);
        player.locate(at);
        let mut said = crate::localized_format!("Audio output: “{name}” has answered and is in use.", name = player.device_name);
        if let Some(lost) = unread_settings_status(self.engine.session(), &unread) {
            said = format!("{said} {lost}");
        }
        self.ui.say(said);
        // The old player's plugin editors close with it, here on the main thread, and the engine's
        // live plugins follow the new one.
        self.set_player(Some(player));
        self.sync_live_audio();
    }

    /// Says which plugins save command `id` wrote with older settings, because the current ones of those in `unread`
    /// could not be read: on the status line, where screen readers hear it, and in the command's `reply`
    /// (`unread_plugins`, and a sentence in `warning`). Does nothing for other commands.
    pub(crate) fn report_settings_not_saved(&mut self, id: &str, unread: &[(soundcraft_model::TrackId, usize)], reply: &mut serde_json::Value) {
        if !id.starts_with("session.save") {
            return;
        }
        // The note of a save before this one is out of date once the session file has the settings.
        if matches!(id, "session.save" | "session.save_as") && self.save_note.take().is_some_and(|note| note == self.ui.status) {
            self.ui.status.clear();
        }
        let session = self.engine.session();
        let Some(said) = unread_settings_status(session, unread) else { return };
        let plugins = plugins_in(session, unread).into_iter().map(|(plugin, track)| serde_json::json!({"plugin": plugin, "track": track}));
        reply["unread_plugins"] = plugins.collect();
        // What the save itself had to leave out comes first, there and on the status line.
        let before = reply["warning"].as_str().map(str::to_owned);
        let said = before.iter().map(|why| crate::localization::error_text(why)).chain([said]).collect::<Vec<_>>().join(" ");
        // Replies are in English whatever the interface's language.
        let english = {
            let _english = crate::localization::enter(crate::localization::Language::English);
            unread_settings_status(session, unread)
        };
        reply["warning"] = before.into_iter().chain(english).collect::<Vec<_>>().join("\n").into();
        self.save_note = Some(said.clone());
        self.ui.say(said);
    }

    /// The state each plugin slot of the session holds now.
    fn stored_plugin_states(&self) -> StoredStates {
        let mut out = StoredStates::new();
        for t in &self.engine.session().tracks {
            let inserts = t.mixer.inserts.iter().enumerate().filter_map(|(slot, i)| Some((slot, i.as_ref()?)));
            let instrument = t.instrument.as_ref().map(|i| (soundcraft_mix::INSTRUMENT_SLOT, i));
            out.extend(inserts.chain(instrument).map(|(slot, i)| ((t.id, slot), i.state_bytes())));
        }
        out
    }

    /// The state the session holds in each of `slots`.
    pub(super) fn plugin_states_in(&self, slots: &[(soundcraft_model::TrackId, usize)]) -> StoredStates {
        let held = |&(track, slot): &(soundcraft_model::TrackId, usize)| {
            let t = self.engine.session().track(track)?;
            let insert = if slot == soundcraft_mix::INSTRUMENT_SLOT { t.instrument.as_ref() } else { t.mixer.inserts.get(slot)?.as_ref() };
            Some(((track, slot), insert?.state_bytes()))
        };
        slots.iter().filter_map(held).collect()
    }

    /// Notes the states a width change just stored from live plugins, with what the session held there `before`.
    pub(super) fn keep_replaced_states(&mut self, before: StoredStates) {
        let slots: Vec<_> = before.keys().copied().collect();
        for (at, read) in self.plugin_states_in(&slots) {
            if let (Some(was), Some(read)) = (before.get(&at), read)
                && was.as_ref() != Some(&read)
            {
                // Each stays: Undo can go back past several width changes. The same settings read again go back to
                // what they replaced last.
                let kept = self.replaced_states.entry(at).or_default();
                kept.retain(|(earlier, _)| *earlier != read);
                kept.push((read, was.clone()));
                // No step further back can need one.
                let excess = kept.len().saturating_sub(self.engine.history_limit);
                kept.drain(..excess);
            }
        }
    }

    /// Hands the player the session. A plugin made for another width can refuse the state read from the one before it:
    /// it is made again from the state that one replaced, which the session then holds too. That one can be refused as
    /// well, when a change that was refused stored it before the change was tried again: then the one before it is next.
    /// Only while the player takes the session: after an output failure nothing is made again, and a refusal it still
    /// tells of is an older one.
    pub(super) fn update_player_session(&mut self) {
        let mut taken = self.give_player_session();
        let most = self.replaced_states.values().map(Vec::len).max().unwrap_or(0);
        for _ in 0..most {
            if !taken || !self.restore_refused_states() {
                break;
            }
            taken = self.give_player_session();
        }
    }

    /// Puts the state each refused one replaced back in the session. Says whether there was any.
    fn restore_refused_states(&mut self) -> bool {
        let Some(p) = &self.player else { return false };
        let refused: Vec<_> = self.replaced_states.keys().copied().filter(|&(t, slot)| p.state_refused(t, slot)).collect();
        let held = self.plugin_states_in(&refused);
        let mut restored = false;
        for (at, now) in held {
            // Noted for longer: Undo can bring the state read back to a plugin that refuses it at any width.
            let was = self.replaced_states.get(&at).and_then(|kept| kept.iter().find(|(read, _)| now.as_ref() == Some(read)));
            if let Some(was) = was.map(|(_, was)| was.clone()) {
                self.restore_plugin_state(at, was.as_deref());
                restored = true;
            }
        }
        restored
    }

    /// False when there is no player to take it, or its output is gone or failed.
    fn give_player_session(&mut self) -> bool {
        self.last_rev = self.engine.revision;
        self.last_gen_count = self.engine.state_generation_count();
        // Auditions that changed with the session (an insert moved while auditioned) go in the
        // same message, so playback never pairs the new session with the old slots.
        let auditions = self.audition_changes();
        if self.player.is_none() {
            return false;
        }
        let session = self.session_to_play();
        self.player.as_ref().is_some_and(|p| {
            // A command during playback can put audio not read from disk yet under the playhead: a
            // new render, one Redo or unmuting brings back, or the copies Save As plays from.
            if self.engine.transport.playing {
                soundcraft_mix::prime_streams(&session, self.engine.transport.position, self.play_loop.map(|l| l.start));
            }
            p.update_session_with(session, self.engine.state_generations(), auditions)
        })
    }

    /// Takes back the states read for the new device (`polled` from the editors, then `captured`,
    /// which the session holds now) in each slot whose instance in `player` refuses them: the
    /// session and its Undo and Redo snapshots hold the state from `before` again, or none where
    /// there was none, and the player makes the instance again from it on the next frame.
    fn restore_refused_plugin_states(&mut self, player: &Player, before: &StoredStates, polled: &StoredStates, captured: &StoredStates) {
        for (&(t, slot), was) in before {
            if !player.state_refused(t, slot) {
                continue;
            }
            for read in [polled, captured].into_iter().filter_map(|states| states.get(&(t, slot))?.as_deref()) {
                if was.as_deref() != Some(read) {
                    self.engine.replace_state_in_history(t, slot, read, was.as_deref());
                }
            }
            if captured.get(&(t, slot)) == Some(was) {
                continue;
            }
            self.restore_plugin_state((t, slot), was.as_deref());
        }
    }

    fn restore_plugin_state(&mut self, (t, slot): (soundcraft_model::TrackId, usize), was: Option<&[u8]>) {
        let slot = if slot == soundcraft_mix::INSTRUMENT_SLOT { serde_json::json!("instrument") } else { serde_json::json!(slot) };
        let params = serde_json::json!({"track": t.0, "slot": slot, "state": was.map(soundcraft_model::b64::encode)});
        if let Err(e) = self.engine.execute("mix.insert_state", &params) {
            log::warn!("restoring plugin state (mix.insert_state): {e}");
        }
    }
}

/// The status line for an audio device problem `said` (`stopped_take`: it says that a recording
/// stopped), given the problem line still shown, if any. When the input and the output fail
/// together, the first says that the recording stopped and the second comes when it already has:
/// it is added to the first, so the stopped recording and the kept take are still said.
fn audio_problem_line(shown: Option<&(String, bool)>, said: String, stopped_take: bool) -> (String, bool) {
    match shown {
        Some((line, true)) if !stopped_take => {
            if line.contains(&said) {
                (line.clone(), true)
            } else {
                (format!("{line} {said}"), true)
            }
        }
        _ => (said, stopped_take),
    }
}

/// The plugins in `slots`, each by name and the name of its track.
fn plugins_in<'a>(s: &'a soundcraft_model::Session, slots: &[(soundcraft_model::TrackId, usize)]) -> Vec<(&'a str, &'a str)> {
    let named = |&(track, slot): &(soundcraft_model::TrackId, usize)| {
        let t = s.track(track)?;
        let ins = if slot == soundcraft_mix::INSTRUMENT_SLOT { t.instrument.as_ref() } else { t.mixer.inserts.get(slot)?.as_ref() }?;
        Some((crate::mix_window::plugin_info(&ins.plugin).map_or(ins.plugin.as_str(), |p| p.name), t.name.as_str()))
    };
    slots.iter().filter_map(named).collect()
}

/// What to say about the plugins in `slots`, whose current settings could not be read before the
/// player they ran in was replaced, or for a save: each by name and track. `None` when there are none.
fn unread_settings_status(s: &soundcraft_model::Session, slots: &[(soundcraft_model::TrackId, usize)]) -> Option<String> {
    let named: Vec<String> =
        plugins_in(s, slots).into_iter().map(|(name, track)| crate::localized_format!("{name} on {track}", name = name, track = track)).collect();
    if named.is_empty() {
        return None;
    }
    Some(crate::localized_format!(
        "The latest settings of these plugins could not be read, so they are as last saved: {plugins}.",
        plugins = named.join(", ")
    ))
}

/// An input SoundCraft opened: its audio system, device and rate.
#[derive(Debug, Clone, PartialEq, Eq)]
struct OpenInput {
    system: Option<String>,
    device: String,
    rate: u32,
}

/// What SoundCraft measured about the open input's signal (see `SoundApp::watch_signal`).
#[derive(Debug, Default)]
pub(crate) struct SignalWatch {
    /// The last input that delivered a signal.
    heard: Option<OpenInput>,
    /// Whether the silence of the input open now was said, and whether while recording.
    said: Option<bool>,
    /// The silence status shown, to go once the signal comes back or the devices open again.
    shown: Option<String>,
    /// The status that said the last take is silent, to go once the devices open again.
    take_note: Option<String>,
    /// The recorded inputs (device channels) said to deliver only exact zeros now, while recording
    /// (see `SoundApp::watch_recorded_inputs`), and the status that said so.
    quiet: Vec<usize>,
    quiet_shown: Option<String>,
}

impl SignalWatch {
    /// The devices open again: a new stream, measured anew. The silence statuses shown (the open
    /// input's, the recorded inputs', and the last take's), which are old news now.
    fn opened(&mut self) -> [Option<String>; 3] {
        self.said = None;
        self.quiet.clear();
        [self.shown.take(), self.take_note.take(), self.quiet_shown.take()]
    }

    /// A recording starts: which of its inputs is silent is measured anew, and an open input that
    /// is silent as a whole is said again, also when a take before it said so.
    pub(super) fn new_take(&mut self) {
        self.quiet.clear();
        self.quiet_shown = None;
        self.said = self.said.map(|_| false);
    }
}

impl SoundApp {
    /// An input opens (with the devices, or on its own on the next record or monitor, as after an
    /// idle ASIO recovery): a new stream, measured anew. What was measured about the old input's
    /// signal is no longer news, and leaves the status line if it still shows it.
    fn signal_measured_anew(&mut self) {
        for shown in self.signal.opened().into_iter().flatten() {
            self.take_back(&shown);
        }
    }

    /// Takes `said` out of the status line, if it still shows it. What [`Self::note_after`] finds behind it stays: that is
    /// still so.
    fn take_back(&mut self, said: &str) {
        if let Some(note) = self.note_after(said) {
            self.ui.status = note.to_string();
        }
    }

    /// While the status line still shows `said`: what was put behind it, or nothing. That is what is said about the
    /// session's plugins, Low Latency Monitoring's own note, or both.
    pub(super) fn note_after(&self, said: &str) -> Option<&str> {
        let behind = self.ui.status.strip_prefix(said)?.trim_start_matches(['.', ' ']);
        let plugins = self.document_command_status.as_deref().and_then(|told| behind.strip_prefix(told));
        let note = plugins.unwrap_or(behind).trim_start();
        (note.is_empty() || self.low_latency_said.as_ref().is_some_and(|l| l.note() == note)).then_some(behind)
    }

    /// The status line without Low Latency Monitoring's own note at its end, and that note, empty if it isn't there.
    pub(super) fn before_note(&self) -> (&str, &str) {
        let note = self.low_latency_said.as_ref().map(LowLatency::note);
        let said = note.and_then(|note| self.ui.status.strip_suffix(note.as_str())).map_or(self.ui.status.len(), str::len);
        let (said, note) = self.ui.status.split_at(said);
        (said.trim_end(), note)
    }

    /// Say what the open input delivers, from what its stream measured
    /// ([`soundcraft_playback::record::InputSignal`]): exact zeros on every channel for a second
    /// after the stream opened mean the device sends no audio at this configuration (ASIO4ALL on
    /// a TASCAM Model 12 opened at 44.1 kHz while the interface runs at 48 kHz streams them with
    /// no error). The device rate is the user's choice, so the status line says what was measured and
    /// what to try (a rate the same input delivered a signal at, else the session's), until the
    /// signal comes or the devices open again.
    /// A recording is never stopped or refused for it: digital silence can be real (a digital
    /// source that isn't playing yet), so the take is kept and said to be silent.
    pub(super) fn watch_signal(&mut self) {
        use soundcraft_playback::record::InputSignal;
        let Some(r) = &self.recorder else { return };
        let here = OpenInput { system: self.ui.audio.system.clone(), device: r.device_name.clone(), rate: r.sample_rate };
        match r.signal() {
            InputSignal::Waiting => {}
            InputSignal::Heard => {
                if self.signal.heard.as_ref() != Some(&here) {
                    log::info!("audio input signal: “{}” delivers a signal at {} Hz", here.device, here.rate);
                    self.signal.heard = Some(here);
                }
                if let Some(shown) = self.signal.shown.take() {
                    self.take_back(&shown);
                }
            }
            InputSignal::Silent => {
                let channels = r.channels;
                self.input_silent(here, channels);
            }
        }
        self.watch_recorded_inputs();
    }

    /// While recording, say which recorded input delivers only exact zeros now, for a second or
    /// more, and say again when that changes; a log WARN once for each input that goes silent, an
    /// info line when its signal returns. Not sticky: it catches an input that dies mid-take while
    /// the stream runs on, which the device-wide check (`watch_signal`, from the stream's open)
    /// cannot: a cable pulled, or an interface unplugged under ASIO4ALL, which goes on calling back
    /// with zeros. Only the channels a take records are looked at
    /// ([`soundcraft_playback::record::Recorder::silent_inputs`]), so a Model 12's unused inputs,
    /// exact zeros by design, are never reported. When every input has been silent since the open,
    /// the device-wide status already says so: this one stays out of its way.
    fn watch_recorded_inputs(&mut self) {
        use soundcraft_playback::record::InputSignal;
        let (now, name) = match &self.recorder {
            Some(r) if self.engine.transport.recording && r.signal() == InputSignal::Heard => (r.silent_inputs(), r.device_name.clone()),
            Some(r) => (Vec::new(), r.device_name.clone()),
            None => (Vec::new(), String::new()),
        };
        if now == self.signal.quiet {
            return;
        }
        let recording = self.engine.transport.recording;
        for channel in now.iter().filter(|c| !self.signal.quiet.contains(c)) {
            log::warn!(
                "audio input silent: “{name}” In {} delivered only exact zeros for {:?} or more while recording",
                channel + 1,
                soundcraft_playback::record::SILENT_AFTER
            );
        }
        if recording {
            for channel in self.signal.quiet.iter().filter(|c| !now.contains(c)) {
                log::info!("audio input signal: “{name}” In {} delivers a signal again", channel + 1);
            }
        }
        self.signal.quiet = now;
        if self.signal.quiet.is_empty() {
            if let Some(shown) = self.signal.quiet_shown.take() {
                self.take_back(&shown);
            }
            return;
        }
        let inputs = input_names(&self.signal.quiet);
        let status = if self.signal.quiet.len() == 1 {
            crate::localized_format!(
                "Audio input “{name}”: {inputs} delivers only silence. Check the cable or the interface.",
                name = name,
                inputs = inputs
            )
        } else {
            crate::localized_format!(
                "Audio input “{name}”: {inputs} deliver only silence. Check the cable or the interface.",
                name = name,
                inputs = inputs
            )
        };
        self.signal.quiet_shown = Some(status.clone());
        self.ui.say(status);
    }

    /// Say that the inputs (device channels) `silent` recorded only exact zeros into the take just
    /// recorded (the status line says how it went), in all of it that was placed (see
    /// [`silent_where_kept`]).
    pub(super) fn say_silent_inputs(&mut self, silent: &[usize]) {
        let inputs = input_names(silent);
        log::warn!("recording: {inputs} recorded only exact zeros into the take");
        self.ui.status = crate::localized_format!(
            "{done}, but {inputs} recorded only silence (every sample exactly zero). Check the cable or the interface.",
            done = self.ui.status,
            inputs = inputs
        );
        self.signal.take_note = Some(self.ui.status.clone());
    }

    /// The open input `here` delivered only exact zeros on its `channels` (see `watch_signal`).
    fn input_silent(&mut self, here: OpenInput, channels: usize) {
        let recording = self.engine.transport.recording;
        let back = self.signal.heard.as_ref().filter(|h| h.system == here.system && h.device == here.device && h.rate != here.rate).map(|h| h.rate);
        if self.signal.said.is_none() {
            log::warn!(
                "audio input silent: “{}” delivered only exact zeros on all {channels} channel(s) for {:?} after it opened at {} Hz",
                here.device,
                soundcraft_playback::record::SILENT_AFTER,
                here.rate
            );
        }
        // Said once per open, and once more in each take recorded from it.
        if self.signal.said == Some(true) || (self.signal.said == Some(false) && !recording) {
            return;
        }
        self.signal.said = Some(recording);
        let session = self.engine.session().sample_rate.hz();
        let suggest = back.or_else(|| (session != here.rate).then_some(session));
        let what = crate::localized_format!(
            "“{name}” delivers only silence at {rate} (every input exactly zero).",
            name = here.device,
            rate = khz(here.rate)
        );
        let then = match suggest {
            Some(to) => crate::localized_format!(
                "The interface may be running at another rate: set it to {rate}, or choose {to} in Setup › Playback Engine.",
                rate = khz(here.rate),
                to = khz(to)
            ),
            None => crate::localization::text(
                "The interface may be running at another rate or clock: check its rate and clock source, or choose another rate in Setup › Playback Engine.",
            )
            .to_string(),
        };
        // macOS delivers silence while it doesn't let the app use the microphone.
        let then = if cfg!(target_os = "macos") {
            let mic = crate::localization::text(
                "Check that the microphone isn't muted and that SoundCraft may use it (System Settings › Privacy & Security › Microphone).",
            );
            format!("{mic} {then}")
        } else {
            then
        };
        let status = if recording {
            crate::localized_format!("Recording: {what} {then}", what = what, then = then)
        } else {
            crate::localized_format!("Audio input: {what} {then}", what = what, then = then)
        };
        self.signal.shown = Some(status.clone());
        self.ui.say(status);
    }

    /// Say that the audio take just recorded (the status line says how it went) is silent: the
    /// input `name` delivered only exact zeros at `rate` since it opened.
    pub(super) fn say_silent_take(&mut self, name: &str, rate: u32) {
        log::warn!("recording: the audio take is silent: “{name}” delivered only exact zeros at {rate} Hz");
        self.ui.status = crate::localized_format!(
            "{done}, but the audio is silent: “{name}” delivered only exact zeros at {rate} Hz. Check the interface's rate and clock.",
            done = self.ui.status,
            name = name,
            rate = rate
        );
        self.signal.take_note = Some(self.ui.status.clone());
    }

    /// The open input when it delivered only silence since it opened: its device and rate (see
    /// `watch_signal`). A take recorded from it is silent.
    pub(super) fn silent_input(&self) -> Option<(String, u32)> {
        let r = self.recorder.as_ref()?;
        (r.signal() == soundcraft_playback::record::InputSignal::Silent).then(|| (r.device_name.clone(), r.sample_rate))
    }
}

/// The inputs (device channels) that recorded only exact zeros into what the take keeps: those
/// `whole_take` names (exact zeros from the take's first frame to its last) unless a placed clip
/// holds a signal from that input, and those whose every sample in the placed clips `ids` is
/// exactly zero, though the take around them was not (a punch keeps its range, not the pre- and
/// post-roll). A loop recording keeps every pass, not just the clip on the playlist: a track with
/// numbered takes in `takes` (`PlacedRecording::take_sources`) is judged by all of them instead of
/// by its clips. An input with a clip that plays from its file is named only by `whole_take`, since
/// the session holds none of that clip's samples. `inputs` are each track's take's device
/// channels, file channel `k` being input `k` (see `Recorder::take_inputs`); channels past the
/// device's `channels` (a track with no input) are left out, as they record silence by design, and so
/// are inputs that no placed clip holds, as when their take couldn't be read.
pub(super) fn silent_where_kept(
    s: &soundcraft_model::Session,
    ids: &[soundcraft_model::ClipId],
    takes: &[(soundcraft_model::TrackId, soundcraft_model::SourceId)],
    inputs: &[(soundcraft_model::TrackId, Vec<usize>)],
    channels: usize,
    whole_take: Vec<usize>,
) -> Vec<usize> {
    // Each recorded input the kept clips hold: whether any of its kept samples in memory is not
    // zero, and whether some clip of it plays from its file, so that its samples are not known.
    let mut kept: Vec<(usize, bool, bool)> = Vec::new();
    // The placed clips, found in one pass over every track's playlists (loop recording puts the
    // passes on playlists of their own), not one search per clip: a loop take places up to 1000
    // passes on each armed track.
    let wanted: std::collections::HashSet<_> = ids.iter().copied().collect();
    let found = s.tracks.iter().flat_map(|t| t.playlists.iter().flat_map(|p| &p.clips).filter(|c| wanted.contains(&c.id)).map(move |c| (t.id, c)));
    let placed = found.filter(|(track, _)| !takes.iter().any(|(t, _)| t == track)).filter_map(|(track, clip)| match &clip.content {
        soundcraft_model::ClipContent::Audio { source, offset } => {
            let from = usize::try_from(*offset).unwrap_or(0);
            Some((track, *source, from, from.saturating_add(usize::try_from(clip.length).unwrap_or(0))))
        }
        _ => None,
    });
    // A numbered take's file holds just what the take keeps.
    let numbered = takes.iter().map(|&(track, source)| (track, source, 0, usize::MAX));
    for (track, source, from, to) in placed.chain(numbered) {
        let (Some(audio), Some((_, recorded))) = (s.pool.get(source), inputs.iter().find(|(t, _)| *t == track)) else { continue };
        for (samples, &input) in audio.buffer.channels.iter().zip(recorded).filter(|(_, input)| **input < channels) {
            // A long take plays from its file and the pool holds none of its samples, so there may be a signal in it: only
            // `whole_take`, from the take writer, can name its input, not another clip of the same take that is silent.
            let range = from.min(samples.len())..to.min(samples.len());
            let from_file = samples.is_empty();
            let heard = samples.get(range).unwrap_or_default().iter().any(|x| x.to_bits() << 1 != 0);
            match kept.iter_mut().find(|(c, _, _)| *c == input) {
                Some((_, any, file)) => {
                    *any |= heard;
                    *file |= from_file;
                }
                None => kept.push((input, heard, from_file)),
            }
        }
    }
    // A signal in a kept clip of an input (another track's, say, from the same channel) outweighs a
    // `whole_take` that names it; an input that plays from its file has no samples to say so.
    let mut silent = whole_take;
    silent.retain(|input| kept.iter().any(|(c, heard, _)| c == input && !heard));
    silent.extend(kept.into_iter().filter(|(_, heard, file)| !heard && !file).map(|(c, _, _)| c));
    silent.sort_unstable();
    silent.dedup();
    silent
}

/// Device channels as the user names the inputs: "In 5", "In 3, In 5".
fn input_names(channels: &[usize]) -> String {
    channels.iter().map(|c| format!("In {}", c + 1)).collect::<Vec<_>>().join(", ")
}

/// `rate` in kHz as a user reads it: "48 kHz", "44.1 kHz", "22.05 kHz".
fn khz(rate: u32) -> String {
    let k = format!("{:.2}", f64::from(rate) / 1000.0);
    format!("{} kHz", k.trim_end_matches('0').trim_end_matches('.'))
}

/// How long the meters keep the last readings while no audio block arrives. Longer than the
/// longest device buffer (8192 frames at 44.1 kHz, 186 ms) plus the slowest meter poll (50 ms), so
/// a large buffer never reads as silence between its callbacks; once it has passed, the device has
/// stopped calling back (switched off, unplugged, stalled) and the meters fall to silence.
pub(super) const METER_STALE_SECS: f64 = 0.5;

/// After a meter take that `fresh`ly brought new blocks or not, at `now` (uptime, seconds): note
/// when the last block came in `last_block`, and clear `snap`'s readings once none has come for
/// [`METER_STALE_SECS`]. Otherwise the last block's levels would be fed to the meters every frame
/// and never fall.
pub(super) fn age_meters(snap: &mut soundcraft_playback::MeterSnapshot, fresh: bool, now: f64, last_block: &mut f64) {
    if fresh {
        *last_block = now;
    } else if now - *last_block >= METER_STALE_SECS {
        snap.clear_levels();
    }
}

/// Whether an audio input that went away is closed without a word: it writes no take (`taking`)
/// and finishes none (`tail`), no track needs it (`wanted`), and the input the configuration
/// chooses is still `listed` (asked last: it lists the devices).
fn quiet(taking: bool, tail: bool, wanted: bool, listed: impl FnOnce() -> bool) -> bool {
    !taking && !tail && !wanted && listed()
}

/// Open the new device of `cfg` with `open` in place of the one in `slot`, and return it; the caller
/// stores it, which closes the old one if it is still there.
///
/// On ASIO the old device closes first: in cpal 0.18.2 a process holds one ASIO driver, and while
/// the old stream keeps it loaded the device list stops at the first other driver, so the new device
/// (even the same driver again) is often not found and the player falls back to the silent clock
/// (#1864). Elsewhere (Core Audio, WASAPI, ALSA, JACK) a device opens whatever else is open, and the
/// old one stays open until the new one is there, as before: closing first there would only make the
/// new device start cold, which on Core Audio holds Apply on the UI thread for about half a second.
fn reopen<T>(slot: &mut Option<T>, cfg: &soundcraft_playback::AudioConfig, open: impl FnOnce() -> T) -> T {
    if one_driver_per_process(cfg) {
        drop(slot.take());
    }
    open()
}

/// Whether `cfg`'s audio system opens one driver per process (ASIO in cpal 0.18.2), so the device in
/// use must close before another (or the same one again) can be found.
fn one_driver_per_process(cfg: &soundcraft_playback::AudioConfig) -> bool {
    cfg.system.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("ASIO"))
}

/// Fold one reading into a strip's meter. `peak` is the stereo pair (a mono strip repeats its one
/// channel), `peaks` every channel of the strip: channels from the third on read from `peaks`,
/// and the last bar takes the loudest of the channels that have none of their own.
pub(super) fn feed_meter(d: &mut MeterDisplay, peak: [f32; 2], peaks: &[f32], gr: f32, dt: f32) {
    // Instant attack, ~26 dB/s release, 2 s peak hold.
    let fall = 10f32.powf(-26.0 * dt / 20.0);
    // Each channel times its own hold, so activity on one channel cannot keep another's hold up.
    let channels = d.level.iter_mut().zip(&mut d.hold).zip(&mut d.hold_age).enumerate();
    for (c, ((lvl, hold), age)) in channels {
        let of = match c {
            0 | 1 => peak.get(c..=c),
            _ if c + 1 == METER_BARS => peaks.get(c..),
            _ => peaks.get(c..=c),
        };
        let v = of.unwrap_or_default().iter().copied().filter(|v| v.is_finite()).fold(0.0, f32::max);
        let nv = if v >= *lvl { v } else { (*lvl * fall).max(v) };
        *lvl = if nv < 1e-5 { 0.0 } else { nv };
        if v >= *hold {
            *hold = v;
            *age = 0.0;
        }
        *age += dt;
        if *age > 2.0 {
            *hold = *lvl;
        }
        if v >= 1.0 {
            d.clip = true;
        }
    }
    d.gr = if gr > d.gr { gr } else { d.gr * fall };
}

#[cfg(test)]
mod tests {
    use super::{LowLatency, MeterDisplay, OutputTrouble, Trouble, feed_meter};
    use soundcraft_model::{ChannelFormat, Insert, TrackKind};

    /// Puts a plugin that isn't installed on a track, with a player that can't start it.
    fn add_a_missing_plugin(app: &mut crate::SoundApp) {
        let track = app.engine.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vox"));
        app.engine.session_mut().track_mut(track).unwrap().mixer.inserts[0] = Some(Insert::new("clap:no.such.plugin"));
        app.player = Some(soundcraft_playback::Player::new(app.engine.session_arc()));
    }

    const NOT_LOADED: &str = "clap:no.such.plugin on Vox isn't installed or didn't load, so the session plays without it.";

    /// The frame in which a device fails as it did before may be the one that names the plugins of a session.
    #[test]
    fn a_device_that_fails_again_is_named_before_the_plugins_that_do_not_play() {
        let fails: [fn(&mut crate::SoundApp); 2] =
            [|app| app.input_failed(Trouble::Device("“Mic” is unavailable".into())), |app| app.output_failed(OutputTrouble::Gone, "Speakers")];
        for fail in fails {
            let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            fail(&mut app);
            app.tell_plugin_trouble();
            let warning = app.ui.status.clone();
            add_a_missing_plugin(&mut app);
            fail(&mut app);
            app.tell_plugin_trouble();
            let both = format!("{warning} {NOT_LOADED}");
            assert_eq!((app.ui.status.as_str(), app.ui.announcement.as_str()), (both.as_str(), both.as_str()));
        }
    }

    /// MIDI news still doesn't replace what is said about a device with the plugins named behind it, and they stay named
    /// once the device is back.
    #[test]
    fn what_is_said_about_a_device_holds_with_the_plugins_that_do_not_play_after_it() {
        for problem in ["The audio stopped.", "No audio input: busy"] {
            let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.say_audio_problem(problem.into(), false);
            add_a_missing_plugin(&mut app);
            app.tell_plugin_trouble();
            assert!(app.ui.status.ends_with(NOT_LOADED) && app.shows_audio_problem(), "{}", app.ui.status);
            let note = LowLatency { direct: true, output: "UFX".into(), input: "UFX".into() }.note();
            app.show_low_latency_monitoring(Some(LowLatency { direct: true, output: "UFX".into(), input: "UFX".into() }));
            assert!(app.ui.status.ends_with(&note) && app.shows_audio_problem(), "{}", app.ui.status);
            app.take_back(problem);
            assert_eq!(app.ui.status, format!("{NOT_LOADED} {note}"));
        }
    }

    /// Low Latency Monitoring's note stands behind them if it is said in the same frame.
    #[test]
    fn what_was_said_about_the_plugins_goes_with_their_session_from_in_front_of_the_low_latency_note() {
        for before in ["", "Opened Song."] {
            let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            add_a_missing_plugin(&mut app);
            app.ui.say(before.into());
            app.tell_plugin_trouble();
            app.show_low_latency_monitoring(Some(LowLatency { direct: false, output: "Speakers".into(), input: "UFX".into() }));
            let said = app.ui.status.clone();
            app.document_replaced();
            assert!(said.contains(NOT_LOADED), "{said}");
            assert_eq!(app.ui.status, said.replace(NOT_LOADED, "").replace("  ", " ").trim_start());
        }
    }

    /// A save can leave out something of its own too, such as an import whose file is gone.
    #[test]
    fn a_save_that_already_has_a_warning_keeps_it_beside_the_plugins() {
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", serde_json::json!({"name": "Vox"})).unwrap();
        let vox = app.engine.session().tracks.last().unwrap().id;
        app.run("mix.insert", serde_json::json!({"track": vox.0, "slot": 0, "plugin": "compressor"})).unwrap();
        let mut reply = serde_json::json!({"warning": "take.wav is gone"});
        app.report_settings_not_saved("session.save", &[(vox, 0)], &mut reply);
        for said in [&app.ui.status, reply["warning"].as_str().unwrap()] {
            assert!(said.starts_with("take.wav is gone") && said.contains("on Vox"), "{said}");
        }
    }

    #[test]
    fn surround_channels_get_levels_holds_and_clip_like_the_stereo_pair() {
        let mut d = MeterDisplay::default();
        // A 5.1 strip: L R C LFE Ls Rs; the surround right channel clips.
        let peaks = [0.5, 0.4, 0.3, 0.2, 0.1, 1.0];
        feed_meter(&mut d, [0.5, 0.4], &peaks, 0.0, 0.05);
        assert_eq!(d.level.get(..6), Some(&peaks[..]));
        assert_eq!(d.hold.get(..6), Some(&peaks[..]));
        assert!(d.clip, "a clip on any channel lights the clip light");
        assert!(d.level.get(6..).is_some_and(|rest| rest.iter().all(|v| *v == 0.0)));
        // Silence: every channel falls back smoothly, and its peak hold stays up for now.
        feed_meter(&mut d, [0.0, 0.0], &[], 0.0, 0.05);
        let c = d.level.get(2).copied().unwrap_or_default();
        assert!(c > 0.0 && c < 0.3, "C falls, not drops: {c}");
        assert_eq!(d.hold.get(2).copied(), Some(0.3));
    }

    #[test]
    fn a_strip_with_more_channels_than_bars_shows_the_rest_on_its_last_bar() {
        let mut d = MeterDisplay::default();
        let mut peaks = [0.1; 64];
        peaks[40] = 1.0;
        feed_meter(&mut d, [0.1, 0.1], &peaks, 0.0, 0.05);
        assert_eq!(d.level.last(), Some(&1.0));
        assert!(d.clip, "a clip on a channel without a bar lights the clip light");
        assert!(d.level.iter().rev().skip(1).all(|v| *v == 0.1));
    }

    #[test]
    fn peak_holds_expire_after_two_seconds_of_silence_on_a_strip_with_unused_channels() {
        let mut d = MeterDisplay::default();
        // A stereo strip: every channel past the pair is unused and reads 0.
        feed_meter(&mut d, [0.5, 0.4], &[0.5, 0.4], 0.0, 0.05);
        for _ in 0..50 {
            feed_meter(&mut d, [0.0, 0.0], &[], 0.0, 0.05);
        }
        let l = d.hold.first().copied().unwrap_or_default();
        assert!(l < 0.5, "the L hold drops back to the falling level: {l}");
        assert_eq!(d.hold, d.level);
    }

    #[test]
    fn a_busy_channel_does_not_keep_a_silent_channels_peak_hold_up() {
        let mut d = MeterDisplay::default();
        // A 5.1 strip: L peaks once, then only C carries a steady signal.
        feed_meter(&mut d, [0.5, 0.0], &[0.5, 0.0, 0.3], 0.0, 0.05);
        for _ in 0..50 {
            feed_meter(&mut d, [0.0, 0.0], &[0.0, 0.0, 0.3], 0.0, 0.05);
        }
        let l = d.hold.first().copied().unwrap_or_default();
        assert!(l < 0.5, "the L hold expires while C plays on: {l}");
        assert_eq!(d.hold.get(2).copied(), Some(0.3));
    }

    #[test]
    fn a_meter_moving_only_past_the_stereo_pair_still_needs_repaints() {
        let mut d = MeterDisplay::default();
        assert!(!d.is_moving());
        // A 5.1 strip with signal on C only.
        feed_meter(&mut d, [0.0, 0.0], &[0.0, 0.0, 0.3], 0.0, 0.05);
        assert!(d.is_moving());
        // Its level has fallen away but the C hold is still up.
        d.level = Default::default();
        assert!(d.is_moving(), "the hold has yet to expire");
        d.hold = Default::default();
        assert!(!d.is_moving());
    }

    #[test]
    fn a_misbehaving_plugin_cannot_stick_a_meter() {
        let mut d = MeterDisplay::default();
        // Non-finite readings on the stereo pair and past it read as silence, not as a clip.
        feed_meter(&mut d, [f32::NAN, f32::INFINITY], &[f32::NAN, f32::INFINITY, f32::NAN, f32::NEG_INFINITY], 0.0, 0.05);
        assert!(d.level.iter().chain(&d.hold).all(|v| *v == 0.0) && !d.clip, "{d:?}");
        // And the next good reading shows on every channel.
        feed_meter(&mut d, [0.5, 0.4], &[0.5, 0.4, 0.3, 0.2], 0.0, 0.05);
        assert_eq!(d.level.get(..4), Some(&[0.5, 0.4, 0.3, 0.2][..]));
        assert_eq!(d.hold.get(..4), Some(&[0.5, 0.4, 0.3, 0.2][..]));
    }
}

/// The session flag behind Options > Low Latency Monitoring.
const LOW_LATENCY_MONITORING: &str = "options.low_latency_monitoring";

/// What Low Latency Monitoring does with the open devices.
#[derive(Debug)]
pub(crate) struct LowLatency {
    /// The interface plays the monitored inputs, and SoundCraft doesn't.
    direct: bool,
    output: String,
    input: String,
}

impl LowLatency {
    fn parts(&self) -> (bool, &str, &str) {
        (self.direct, &self.output, &self.input)
    }

    /// The status line for it. An interface without a monitor mix of its own plays the inputs nowhere,
    /// and with two devices the option can do nothing: both have to be said.
    fn note(&self) -> String {
        if self.direct {
            crate::localized_format!(
                "Low Latency Monitoring: SoundCraft no longer plays monitored inputs on “{device}”; only the interface's own monitor mix does. An interface without one plays them nowhere.",
                device = self.input
            )
        } else if self.input == self.output {
            // The output has moved to another device since, or the name stands for more than one interface.
            crate::localized_format!(
                "Low Latency Monitoring has no effect: it isn't certain that you listen on “{device}” itself, so SoundCraft plays monitored inputs itself.",
                device = self.input
            )
        } else {
            crate::localized_format!(
                "Low Latency Monitoring has no effect: “{input}” and “{output}” are not known to be one interface, so SoundCraft plays monitored inputs itself.",
                input = self.input,
                output = self.output
            )
        }
    }
}

/// Whether a track needs the audio input opened: an audio track (or an aux) that is
/// record-enabled or input-monitored, or an aux or folder that plays a hardware input. A MIDI or
/// instrument track listens to MIDI devices, so arming one does not open an audio device or
/// complain that there is none. A basic folder has no audio path, so a Record or Input Monitor
/// flag a session file left on one opens nothing either.
pub(super) fn wants_audio_input(s: &soundcraft_model::Session) -> bool {
    let records = |t: &soundcraft_model::Track| !t.kind.is_midi() && t.kind != soundcraft_model::TrackKind::BasicFolder;
    s.tracks.iter().any(|t| records(t) && (t.mixer.input_monitor || t.mixer.record_arm) || soundcraft_mix::plays_live_input(t))
}

/// An output that stopped asking for audio, until a device choice: reported, then reopened by
/// the latest Reconnect at the instant held.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Stall {
    Reported,
    Reconnected(web_time::Instant),
}

/// The stall state after a Reconnect at `now`: no stall stays none; a stall, reported or
/// already reconnected, is reconnected at `now`, so "soon after Reconnect" counts from the latest.
fn reconnected(stall: Option<Stall>, now: web_time::Instant) -> Option<Stall> {
    stall.map(|_| Stall::Reconnected(now))
}

/// How soon after a Reconnect a stall counts as the same one coming back. Seen on Windows after
/// sleep and wake (Model 12, WASAPI): the reopened output stopped again within 2 s, twice; only
/// unplugging and replugging the interface brought it back, and a fresh SoundCraft stalled on it
/// too, so it was the driver's state, which Reconnect cannot reset.
const STALLED_AGAIN: std::time::Duration = std::time::Duration::from_secs(60);

/// What to say about the output `name` that stopped asking for audio at `now`, after `stall`:
/// first, use Reconnect; when it stops again soon after a Reconnect, that the interface itself
/// needs unplugging and plugging back in (or switching off and on) before Reconnect. Wording
/// only: Reconnect is offered either way. All audio systems.
fn stalled_text(name: &str, stall: Option<Stall>, now: web_time::Instant) -> (String, &'static str) {
    let again = matches!(stall, Some(Stall::Reconnected(at)) if now.saturating_duration_since(at) < STALLED_AGAIN);
    if again {
        (
            crate::localized_format!("“{name}” stopped asking for audio again after Reconnect.", name = name),
            crate::localization::text(
                "Unplug the interface and plug it back in (or switch it off and on), then use Reconnect audio device in Setup › Playback Engine.",
            ),
        )
    } else {
        (
            crate::localized_format!("“{name}” stopped asking for audio.", name = name),
            crate::localization::text("Use Reconnect audio device in Setup › Playback Engine."),
        )
    }
}

#[cfg(test)]
mod stall_tests {
    use super::{Stall, reconnected, stalled_text};
    use std::time::{Duration, Instant};

    /// Reconnect at 0 s, again at 55 s, stall at 65 s: the stall comes 10 s after the last
    /// Reconnect, so it is the same one coming back, not a new one.
    #[test]
    fn a_stall_soon_after_the_latest_of_two_reconnects_is_said_to_need_a_replug() {
        let name = "喇叭 (Model 12)";
        let t0 = Instant::now();
        assert_eq!(reconnected(None, t0), None);
        let first = reconnected(Some(Stall::Reported), t0);
        assert_eq!(first, Some(Stall::Reconnected(t0)));
        let second = reconnected(first, t0 + Duration::from_secs(55));
        assert_eq!(second, Some(Stall::Reconnected(t0 + Duration::from_secs(55))));
        let said = stalled_text(name, second, t0 + Duration::from_secs(65));
        assert_eq!(said.0, "“喇叭 (Model 12)” stopped asking for audio again after Reconnect.");
    }

    /// Seen on Windows after sleep and wake: a Model 12 that stopped asking for audio stopped
    /// again within 2 s of each Reconnect; only unplugging and replugging it brought it back.
    #[test]
    fn an_output_that_stalls_again_soon_after_reconnect_is_said_to_need_a_replug() {
        let name = "喇叭 (Model 12)";
        let t0 = Instant::now();
        let first = stalled_text(name, None, t0);
        assert_eq!(first.0, "“喇叭 (Model 12)” stopped asking for audio.");
        assert_eq!(first.1, "Use Reconnect audio device in Setup › Playback Engine.");
        // Stalled before, not reconnected since: Reconnect has not been tried yet.
        assert_eq!(stalled_text(name, Some(Stall::Reported), t0 + Duration::from_secs(5)), first);
        let again = stalled_text(name, Some(Stall::Reconnected(t0)), t0 + Duration::from_secs(5));
        assert_eq!(again.0, "“喇叭 (Model 12)” stopped asking for audio again after Reconnect.");
        assert_eq!(
            again.1,
            "Unplug the interface and plug it back in (or switch it off and on), then use Reconnect audio device in Setup › Playback Engine."
        );
        // Long after a Reconnect that worked, a stall is a new one.
        assert_eq!(stalled_text(name, Some(Stall::Reconnected(t0)), t0 + Duration::from_secs(600)), first);
    }
}

#[cfg(test)]
mod reopen_tests {
    use super::reopen;
    use soundcraft_playback::AudioConfig;
    use std::cell::Cell;
    use std::rc::Rc;

    /// A fake audio system. `one_driver` models ASIO in cpal 0.18.2: while a stream holds the
    /// driver, looking a device up by name finds nothing. Without it, any device opens.
    #[derive(Default)]
    struct FakeHost {
        one_driver: bool,
        open_streams: Rc<Cell<u32>>,
        opened_while_another_was_open: Cell<u32>,
    }

    /// An open stream; dropping it closes it (and releases an ASIO driver).
    struct Stream(Rc<Cell<u32>>);

    impl Drop for Stream {
        fn drop(&mut self) {
            self.0.set(self.0.get() - 1);
        }
    }

    /// A player: its stream when the device was found, else the silent clock (no stream).
    struct FakePlayer {
        stream: Option<Stream>,
    }

    impl FakeHost {
        fn open(&self) -> FakePlayer {
            if self.open_streams.get() > 0 {
                self.opened_while_another_was_open.set(self.opened_while_another_was_open.get() + 1);
                if self.one_driver {
                    return FakePlayer { stream: None };
                }
            }
            self.open_streams.set(self.open_streams.get() + 1);
            FakePlayer { stream: Some(Stream(Rc::clone(&self.open_streams))) }
        }
    }

    fn config(system: &str) -> AudioConfig {
        AudioConfig { system: Some(system.into()), output: Some("ASIO4ALL v2".into()), ..AudioConfig::default() }
    }

    /// Apply, Apply, Reconnect: each step opens the device of `cfg` in place of the open one, as
    /// `apply_audio_config` and `reconnect_audio` do. Returns whether each step found the device.
    fn apply_apply_reconnect(host: &FakeHost, cfg: &AudioConfig) -> Vec<bool> {
        let mut player = Some(host.open());
        assert!(player.as_ref().is_some_and(|p| p.stream.is_some()), "the first open finds the device");
        let mut found = Vec::new();
        for _ in ["first Apply", "second Apply", "Reconnect"] {
            let new = reopen(&mut player, cfg, || host.open());
            found.push(new.stream.is_some());
            player = Some(new);
        }
        found
    }

    #[test]
    fn on_asio_every_apply_and_reconnect_finds_the_device() {
        let host = FakeHost { one_driver: true, ..FakeHost::default() };
        assert_eq!(apply_apply_reconnect(&host, &config("ASIO")), [true, true, true], "no step falls back to the silent clock");
        assert_eq!(host.opened_while_another_was_open.get(), 0, "the old stream released the driver before each lookup");
    }

    #[test]
    fn elsewhere_the_old_device_stays_open_until_the_new_one_is_there() {
        for system in ["CoreAudio", "WASAPI"] {
            let host = FakeHost::default();
            assert_eq!(apply_apply_reconnect(&host, &config(system)), [true, true, true]);
            assert_eq!(host.opened_while_another_was_open.get(), 3, "{system}: each new device opened before the old one closed, as before");
        }
    }
}

#[cfg(test)]
mod unread_settings_tests {
    use super::unread_settings_status;
    use serde_json::json;

    #[test]
    fn plugins_whose_settings_could_not_be_read_are_named_with_their_tracks() {
        let mut e = soundcraft_engine::Engine::default();
        let t = e.execute("track.new", &json!({"name": "Voice"})).unwrap()["tracks"][0].as_u64().unwrap();
        let effect = soundcraft_dsp::plugins().iter().find(|p| !p.is_instrument).unwrap();
        e.execute("mix.insert", &json!({"track": t, "slot": 2, "plugin": effect.id})).unwrap();
        let track = soundcraft_model::TrackId(t);
        assert_eq!(unread_settings_status(e.session(), &[]), None);
        assert_eq!(unread_settings_status(e.session(), &[(track, 0)]), None, "an empty slot has nothing to name");
        let said = unread_settings_status(e.session(), &[(track, 2)]).unwrap();
        assert!(said.contains(&format!("{} on Voice", effect.name)), "{said}");
    }
}

#[cfg(test)]
mod audio_input_tests {
    use super::{LowLatency, quiet, wants_audio_input};
    use soundcraft_model::{ChannelFormat, Route, Session, TrackKind};
    use soundcraft_playback::record::Recorder;

    /// An input whose device went away, as an input opened first with the output.
    fn gone(name: &str) -> Recorder {
        let mut r = Recorder::detached(name, 48_000, 1);
        r.opened_first = true;
        r.lose_for_test();
        r
    }

    fn app() -> crate::SoundApp {
        crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default())
    }

    /// The input opened first with the output goes away (Apply at another rate, another app
    /// changing the rate, a driver's reset) while no track is armed or monitored: nobody used it,
    /// so it is closed without a word and nothing blocks the next record or monitor from opening an
    /// input (the open itself needs a player, which this test has none of).
    #[test]
    fn an_idle_input_that_goes_away_opens_again_on_the_next_record() {
        let mut app = app();
        app.adopt_input(Some(gone("Interface")));
        app.watch_input();
        assert!(app.recorder.is_none(), "the lost input is closed");
        assert!(!app.recorder_failed, "nobody used it: the next arm has to open an input");
        assert_eq!(app.ui.status, "", "nothing to act on: the next record opens an input");
    }

    /// The tuner listens to the input that opened first with the output and is closed again: the
    /// input stays open, as it was before the tuner, so the next record or monitor still uses an
    /// input that runs ahead of the output in each device cycle. An input the tuner opened itself
    /// closes with it, as before.
    #[test]
    fn closing_the_tuner_keeps_an_input_opened_first_with_the_output() {
        for first in [true, false] {
            let mut app = app();
            let mut r = Recorder::detached("Interface", 48_000, 2);
            r.opened_first = first;
            app.adopt_input(Some(r));
            // Opened: the tuner takes the input that is open, and opens none of its own.
            app.ui.show_tuner = true;
            app.ensure_input();
            assert!(!app.tuner_opened_input, "the tuner reuses the open input");
            assert!(app.recorder.as_ref().unwrap().tune(Some(0)), "the tuner listens to it");
            // Closed.
            app.ui.show_tuner = false;
            app.release_tuner_input();
            assert_eq!(app.recorder.is_some(), first, "opened first: {first}");
            if first {
                assert!(!app.recorder.as_ref().unwrap().tune(None), "the tuner no longer listens");
                assert!(!app.recorder_failed);
            }
        }
    }

    /// The input that opened first goes away while the tuner listens to it: it was in use, so its
    /// loss is said, as for an input a track uses, and not closed without a word.
    #[test]
    fn an_input_opened_first_that_goes_away_while_the_tuner_listens_is_said() {
        let mut app = app();
        app.adopt_input(Some(gone("Interface")));
        app.ui.show_tuner = true;
        app.watch_input();
        assert!(app.recorder.is_none());
        assert!(app.recorder_failed, "said, as for any input in use");
        assert_ne!(app.ui.status, "", "the loss is said");
        // Only the tuner used it: once the tuner is closed, the next record opens an input again.
        app.ui.show_tuner = false;
        app.release_tuner_input();
        assert!(!app.recorder_failed, "what only the tuner met is forgotten with it");
    }

    /// The tuner shown with an input that opened first with the output and is still to be checked
    /// against the system default input: the frame checks it, as a record would, so the tuner does
    /// not listen to another device than the next take records. Checked once.
    #[test]
    fn the_tuner_checks_an_input_opened_first_against_the_default_input() {
        let mut app = app();
        let mut r = Recorder::detached("Interface", 48_000, 2);
        r.opened_first = true;
        app.adopt_input(Some(r));
        assert!(!app.input_wanted_now(), "nothing asks");
        app.ui.show_tuner = true;
        assert!(app.input_wanted_now(), "the tuner asks for the check");
        app.ensure_input();
        assert!(!app.default_input_unchecked, "checked");
        assert!(!app.input_wanted_now(), "once");
    }

    /// An input taken up from the player replaces the one the tuner opened: closing the tuner then
    /// leaves it open.
    #[test]
    fn an_input_taken_up_from_the_player_is_not_the_tuners() {
        let mut app = app();
        (app.tuner_opened_input, app.tuner_only_input) = (true, true);
        let mut r = Recorder::detached("Interface", 48_000, 2);
        r.opened_first = true;
        app.adopt_input(Some(r));
        assert!(!app.tuner_opened_input && !app.tuner_only_input);
        app.release_tuner_input();
        assert!(app.recorder.is_some());
    }

    /// A MIDI-only pass records without the audio input: losing the unused input does not stop it.
    #[test]
    fn a_midi_only_pass_goes_on_when_the_unused_input_goes_away() {
        let mut app = app();
        let s = app.engine.session_mut();
        let keys = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
        s.track_mut(keys).unwrap().mixer.record_arm = true;
        app.adopt_input(Some(gone("Interface")));
        app.engine.transport.recording = true;
        app.engine.transport.playing = true;
        app.take_plan = Some(soundcraft_engine::io::Recording {
            start: 0,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: Vec::new(),
            new_playlists: false,
        });
        app.watch_input();
        assert!(app.engine.transport.recording, "the MIDI take goes on: {}", app.ui.status);
        assert!(app.recorder.is_none(), "the lost input is closed");
    }

    /// An input chosen by name that is no longer there (unplugged) while unused is said, as before:
    /// opened again on the next arm it would be the system default in its place.
    #[test]
    fn a_chosen_input_that_is_gone_while_unused_is_said() {
        let mut app = app();
        app.ui.audio.input = Some("No Such Mic (test)".into());
        app.adopt_input(Some(gone("No Such Mic (test)")));
        app.watch_input();
        assert!(app.recorder.is_none());
        assert!(app.recorder_failed, "the next arm must not open the default in its place");
        assert!(app.ui.status.starts_with("Audio input:"), "{}", app.ui.status);
    }

    /// An armed track did use the input: losing it is said, and waits for Reconnect, as before.
    #[test]
    fn a_used_input_that_goes_away_still_asks_for_reconnect() {
        let mut app = app();
        let s = app.engine.session_mut();
        let id = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        s.track_mut(id).unwrap().mixer.record_arm = true;
        app.adopt_input(Some(gone("Interface")));
        app.watch_input();
        assert!(app.recorder.is_none());
        assert!(app.recorder_failed, "an armed track's input waits for Reconnect");
        assert!(app.ui.status.starts_with("Audio input:"), "{}", app.ui.status);
    }

    /// An input a record or monitor opened (not opened first with the output) that goes away is
    /// said and waits for Reconnect, as before: an input lost again after it reopened does not
    /// reopen in a loop.
    #[test]
    fn an_input_opened_by_a_record_that_goes_away_is_said() {
        let mut app = app();
        let mut r = gone("Interface");
        r.opened_first = false;
        app.recorder = Some(r);
        app.watch_input();
        assert!(app.recorder.is_none());
        assert!(app.recorder_failed, "{}", app.ui.status);
        assert!(app.ui.status.starts_with("Audio input:"), "{}", app.ui.status);
    }

    #[test]
    fn only_an_input_nobody_uses_is_closed_without_a_word() {
        let listed = || true;
        assert!(quiet(false, false, false, listed));
        assert!(!quiet(true, false, false, listed), "it writes a take");
        assert!(!quiet(false, true, false, listed), "a punch's tail takes in");
        assert!(!quiet(false, false, true, listed), "a track is armed or monitored");
        assert!(!quiet(false, false, false, || false), "the chosen input is gone: the default would open in its place");
        assert!(!quiet(true, false, false, || panic!("devices listed although the input is in use")));
    }

    /// The input opened first is checked against the system default once, at the first record or
    /// monitor; an input of unknown identity is not taken for another device. (Whether it reopens
    /// is `Recorder::default_input_moved`'s.)
    #[test]
    fn the_default_input_is_checked_once_at_the_first_record_or_monitor() {
        let mut app = app();
        app.adopt_input(Some(Recorder::detached("Interface", 48_000, 1)));
        assert!(app.default_input_unchecked, "opened with the output");
        app.ensure_input();
        assert!(!app.default_input_unchecked, "checked at the first record or monitor");
        assert!(app.recorder.is_some(), "an input of unknown identity is not taken for another device");
        app.adopt_input(None);
        assert!(!app.default_input_unchecked, "nothing opened with the output");
    }

    /// Back at a rate the input had not opened at (Windows 11, RME native ASIO), the input recorded
    /// but the status line still said "Cannot record: no audio input device". An input that opens
    /// clears it; a newer status stays.
    #[test]
    fn an_input_that_opens_clears_the_cannot_record_it_caused() {
        let mut app = app();
        app.input_problem = Some("Cannot record: no audio input device".into());
        app.ui.status = "Cannot record: no audio input device".into();
        app.adopt_input(Some(Recorder::detached("Interface", 48_000, 1)));
        assert_eq!(app.ui.status, "", "the input is there now");
        app.input_problem = Some("Cannot record: no audio input device".into());
        app.ui.status = "Saved".into();
        app.input_back();
        assert_eq!(app.ui.status, "Saved", "a newer status stays");
    }

    /// Low Latency Monitoring can leave a monitored track silent, or do nothing at all: the status line says which, and
    /// stops saying it once the option is off, without wiping anything said since.
    #[test]
    fn low_latency_monitoring_says_who_plays_the_monitored_inputs() {
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        let with = |direct| Some(LowLatency { direct, output: "Speakers".into(), input: "Mic".into() });
        app.show_low_latency_monitoring(with(true));
        let direct = app.ui.status.clone();
        assert!(direct.contains("“Mic”"), "{direct}");
        app.show_low_latency_monitoring(with(false));
        assert!(app.ui.status != direct && app.ui.status.contains("“Mic”") && app.ui.status.contains("“Speakers”"), "{}", app.ui.status);
        // Core Audio has moved the output to another device: the interface is named once, not told apart from itself.
        app.show_low_latency_monitoring(Some(LowLatency { direct: false, output: "Mic".into(), input: "Mic".into() }));
        assert!(app.ui.status != direct && app.ui.status.matches("“Mic”").count() == 1, "{}", app.ui.status);
        app.show_low_latency_monitoring(None);
        assert_eq!(app.ui.status, "");
        app.show_low_latency_monitoring(with(true));
        app.ui.status = "Recording stopped".into();
        app.show_low_latency_monitoring(None);
        assert_eq!(app.ui.status, "Recording stopped");
        // The input opens with something to read already there: both can be read, and only ours goes again.
        app.show_low_latency_monitoring(with(false));
        app.show_low_latency_monitoring(with(true));
        assert_eq!(app.ui.status, format!("Recording stopped {direct}"));
        app.show_low_latency_monitoring(None);
        assert_eq!(app.ui.status, "Recording stopped");
        let on = app.run("options.low_latency_monitoring", serde_json::json!({"value": true})).unwrap();
        assert_eq!((&on["value"], &on["direct_monitoring"]), (&true.into(), &false.into()), "no input is open: {on}");
    }

    #[test]
    fn only_audio_tracks_ask_for_the_audio_input() {
        let mut s = Session::default();
        let synth = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
        let midi = s.add_track(TrackKind::Midi, ChannelFormat::Stereo, None);
        let vox = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        assert!(!wants_audio_input(&s));
        s.track_mut(synth).unwrap().mixer.record_arm = true;
        s.track_mut(midi).unwrap().mixer.input_monitor = true;
        assert!(!wants_audio_input(&s), "armed and monitored MIDI tracks listen to MIDI devices");
        s.track_mut(vox).unwrap().mixer.input_monitor = true;
        assert!(wants_audio_input(&s));
        s.track_mut(vox).unwrap().mixer.input_monitor = false;
        s.track_mut(vox).unwrap().mixer.record_arm = true;
        assert!(wants_audio_input(&s));
    }

    /// A basic folder has no audio path: Record or Input Monitor left on one (as a session file
    /// may) does not open the audio input, while its armed audio member still does.
    #[test]
    fn an_armed_or_monitored_basic_folder_does_not_ask_for_the_audio_input() {
        let mut s = Session::default();
        let drums = s.add_track(TrackKind::BasicFolder, ChannelFormat::Stereo, Some("Drums"));
        let kick = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Kick"));
        s.track_mut(kick).unwrap().folder = Some(drums);
        let folder = s.track_mut(drums).unwrap();
        folder.mixer.record_arm = true;
        folder.mixer.input_monitor = true;
        assert!(!wants_audio_input(&s), "an armed, monitored basic folder records and hears nothing");
        s.track_mut(kick).unwrap().mixer.record_arm = true;
        assert!(wants_audio_input(&s), "its armed audio member still opens the input");
    }

    #[test]
    fn an_aux_or_folder_on_a_hardware_input_asks_for_the_audio_input() {
        for kind in [TrackKind::Aux, TrackKind::Folder] {
            let mut s = Session::default();
            let bus = s.add_bus("Verb", ChannelFormat::Stereo);
            let t = s.add_track(kind, ChannelFormat::Stereo, None);
            for (input, wants) in [(Route::None, false), (Route::Bus(bus), false), (Route::Hardware("In 3".into()), true)] {
                s.track_mut(t).unwrap().mixer.input = input.clone();
                assert_eq!(wants_audio_input(&s), wants, "{kind:?} on {input:?}");
            }
            s.track_mut(t).unwrap().inactive = true;
            assert!(!wants_audio_input(&s), "an inactive {kind:?} plays nothing");
        }
    }
}

#[cfg(test)]
mod meter_tests {
    use super::{METER_STALE_SECS, MeterDisplay, age_meters, feed_meter};
    use soundcraft_mix::StripMeter;
    use soundcraft_model::TrackId;
    use soundcraft_playback::MeterSnapshot;

    /// Runs the UI's meter loop for `secs` at 60 frames a second, polling at 20 Hz as the Edit
    /// window does; `blocks(prev, now)` says whether a block (with `peak`) arrived since the
    /// previous poll.
    fn run(secs: f64, peak: [f32; 2], blocks: impl Fn(f64, f64) -> bool) -> (MeterDisplay, f32) {
        let t = TrackId(1);
        let mut snap = MeterSnapshot::default();
        let mut d = MeterDisplay::default();
        let (mut last_block, mut last_poll, mut lowest) = (f64::NEG_INFINITY, f64::NEG_INFINITY, f32::INFINITY);
        let dt = 1.0 / 60.0;
        let mut now = 0.0;
        while now < secs {
            if now - last_poll >= 1.0 / 20.0 {
                let fresh = blocks(last_poll.max(-1e-9), now);
                if fresh {
                    let m = snap.tracks.entry(t).or_insert_with(StripMeter::default);
                    m.peak = peak;
                    m.peaks = peak.to_vec();
                }
                age_meters(&mut snap, fresh, now, &mut last_block);
                last_poll = now;
            }
            let (peak, peaks) = snap.tracks.get(&t).map_or(([0.0; 2], Vec::new()), |m| (m.peak, m.peaks.clone()));
            feed_meter(&mut d, peak, &peaks, 0.0, dt as f32);
            if now > 0.0 {
                lowest = lowest.min(d.level[0]);
            }
            now += dt;
        }
        (d, lowest)
    }

    #[test]
    fn meters_fall_to_silence_when_the_device_stops_calling_back() {
        // Blocks come for a second, then the device is switched off: no callback ever again.
        let (d, _) = run(6.0, [0.4; 2], |_, now| now < 1.0);
        assert!(d.level.iter().chain(&d.hold).all(|v| *v == 0.0), "the meter still reads {d:?}");
    }

    /// A silent channel does not keep the other channel's peak hold up: 0.0 meets a hold of 0.0
    /// every frame, which must not restart the other channel's hold time.
    #[test]
    fn a_silent_channel_does_not_keep_the_other_channels_peak_hold() {
        let (d, _) = run(6.0, [0.4, 0.0], |_, now| now < 1.0);
        assert!(d.level.iter().chain(&d.hold).all(|v| *v == 0.0), "the meter still reads {d:?}");
    }

    #[test]
    fn a_large_device_buffer_keeps_the_meters_up_between_callbacks() {
        // 8192 frames at 44.1 kHz: one block every 186 ms, several polls without one.
        let period = 8192.0 / 44_100.0;
        assert!(period + 1.0 / 20.0 < METER_STALE_SECS);
        let (d, lowest) = run(3.0, [0.4; 2], |prev, now| (now / period).floor() > (prev / period).floor());
        assert!(lowest >= 0.4 && d.level[0] >= 0.4, "the meter dropped to {lowest} between callbacks");
    }
}

#[cfg(test)]
mod signal_tests {
    use super::{OpenInput, khz};
    use soundcraft_playback::record::{InputSignal, Recorder};

    const DEV: &str = "ASIO4ALL v2";

    fn app() -> super::SoundApp {
        super::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::services::Services::default())
    }

    /// A stream-less input at `rate` that delivered `seconds` of exact zeros on 12 channels.
    fn zeros(rate: u32, seconds: f64) -> Recorder {
        let r = Recorder::detached(DEV, rate, 12);
        let block = vec![0.0f32; 256 * 12];
        for _ in 0..(f64::from(rate) * seconds / 256.0).ceil() as usize {
            r.listen_for_test(&block);
        }
        r
    }

    fn noise(r: &Recorder) {
        let mut block = vec![0.0f32; 256 * 12];
        block[2] = 3e-6;
        r.listen_for_test(&block);
    }

    fn silence_status(rate: u32, to: u32) -> String {
        let mic = if cfg!(target_os = "macos") {
            "Check that the microphone isn't muted and that SoundCraft may use it (System Settings › Privacy & Security › Microphone). "
        } else {
            ""
        };
        format!(
            "Audio input: “{DEV}” delivers only silence at {} (every input exactly zero). {mic}The interface may be running at another rate: set it to {}, or choose {} in Setup › Playback Engine.",
            khz(rate),
            khz(rate),
            khz(to)
        )
    }

    #[test]
    fn rates_read_as_khz() {
        assert_eq!(khz(48_000), "48 kHz");
        assert_eq!(khz(44_100), "44.1 kHz");
        assert_eq!(khz(22_050), "22.05 kHz");
        assert_eq!(khz(192_000), "192 kHz");
    }

    /// Windows: ASIO4ALL opened at 44.1 kHz streams exact zeros on all 12 channels
    /// of a Model 12 whose clock runs at 48 kHz. With no rate known to deliver a signal, the status
    /// line says what was measured and what to try, until the signal comes; nothing before a second.
    #[test]
    fn an_input_of_exact_zeros_is_said_until_its_signal_comes() {
        let mut app = app();
        let session = app.engine.session().sample_rate.hz();
        let dead = if session == 44_100 { 48_000 } else { 44_100 };
        app.recorder = Some(zeros(dead, 0.9));
        app.watch_signal();
        assert_eq!(app.ui.status, "", "not before a second of zeros");
        app.recorder = Some(zeros(dead, 1.0));
        assert_eq!(app.silent_input(), Some((DEV.to_string(), dead)));
        app.watch_signal();
        assert_eq!(app.ui.status, silence_status(dead, session), "the session's rate is the one to try");
        assert_eq!(app.ui.announcement, app.ui.status, "a screen reader hears it too");
        assert_eq!(app.ui.audio.sample_rate, None, "no rate is known to work: the choice stays the user's");
        // Said once: news shown since stays.
        app.ui.status = "Saved".into();
        app.watch_signal();
        assert_eq!(app.ui.status, "Saved");
        // Once a recording starts on it, said again: the take will be silent.
        app.engine.transport.recording = true;
        app.watch_signal();
        assert!(app.ui.status.starts_with(&format!("Recording: “{DEV}” delivers only silence at {}", khz(dead))), "{}", app.ui.status);
        // And once more in the next take from the same open input.
        app.ui.status = "Recorded".into();
        app.watch_signal();
        assert_eq!(app.ui.status, "Recorded");
        app.signal.new_take();
        app.watch_signal();
        assert!(app.ui.status.starts_with("Recording: "), "{}", app.ui.status);
        app.engine.transport.recording = false;
        // The signal comes (the interface was set to the rate): the silence status goes.
        noise(app.recorder.as_ref().unwrap());
        assert_eq!(app.silent_input(), None);
        app.watch_signal();
        assert_eq!(app.ui.status, "");
        assert_eq!(app.signal.heard, Some(OpenInput { system: app.ui.audio.system.clone(), device: DEV.into(), rate: dead }));
    }

    /// Low Latency Monitoring can add its note after a silence status, as when the output moves to
    /// another device. The silence status still goes once the signal is back, and the note stays.
    #[test]
    fn a_silence_status_goes_from_before_the_low_latency_note() {
        let note = |direct| Some(super::LowLatency { direct, output: "Speakers".into(), input: DEV.into() });
        let mut app = app();
        app.show_low_latency_monitoring(note(false));
        let alone = app.ui.status.clone();
        app.recorder = Some(zeros(48_000, 1.0));
        app.watch_signal();
        let silent = app.ui.status.clone();
        assert!(silent.contains("delivers only silence"), "{silent}");
        app.show_low_latency_monitoring(note(true));
        app.show_low_latency_monitoring(note(false));
        assert_eq!(app.ui.status, format!("{silent} {alone}"));
        noise(app.recorder.as_ref().unwrap());
        app.watch_signal();
        assert_eq!(app.ui.status, alone);
        // The same for one recorded input, and for what was said about the last take once the devices open again.
        app.ui.status = format!("In 3 is quiet {alone}");
        (app.signal.quiet, app.signal.quiet_shown) = (vec![2], Some("In 3 is quiet".into()));
        app.watch_signal();
        assert_eq!(app.ui.status, alone);
        app.ui.status = "Recorded 1 clip(s)".into();
        app.say_silent_take(DEV, 48_000);
        app.ui.status = format!("{} {alone}", app.ui.status);
        app.signal_measured_anew();
        assert_eq!(app.ui.status, alone);
        // Something else said after it is not ours to wipe.
        (app.ui.status, app.signal.shown) = (format!("{silent} Saved"), Some(silent.clone()));
        app.watch_signal();
        assert_eq!(app.ui.status, format!("{silent} Saved"));
    }

    /// So does what is said about an audio device: MIDI news still doesn't replace it, and a refused Play
    /// still goes once the output runs again.
    #[test]
    fn what_is_said_about_a_device_holds_with_the_low_latency_note_after_it() {
        let note = |direct| Some(super::LowLatency { direct, output: "Speakers".into(), input: DEV.into() });
        let mut app = app();
        app.say_audio_problem("the audio stopped".into(), false);
        app.show_low_latency_monitoring(note(true));
        assert!(app.ui.status != "the audio stopped" && app.shows_audio_problem(), "{}", app.ui.status);
        app.refuse_lost_output("UFX", false);
        app.show_low_latency_monitoring(note(false));
        assert!(app.ui.status.starts_with("Cannot play") && app.shows_audio_problem(), "{}", app.ui.status);
        app.settle_lost_refusal();
        assert_eq!(app.ui.status, note(false).unwrap().note());
    }

    /// A long take plays from its file, so the session holds none of its samples. That says nothing about its signal, also
    /// next to a silent clip of the same take. What the take writer found silent is named when a clip of it was placed.
    #[test]
    fn a_take_that_plays_from_its_file_is_named_only_by_the_take_writer() {
        let (silent, from_file) = (vec![0.0; 100], Vec::new());
        for (clips, whole_take, named) in [
            (vec![&silent], vec![], vec![4]),
            (vec![&from_file], vec![], vec![]),
            (vec![&from_file, &silent], vec![], vec![]),
            (vec![&from_file], vec![4], vec![4]),
            (vec![&silent], vec![2, 4], vec![4]),
        ] {
            let mut s = soundcraft_model::Session::default();
            let track = s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, None);
            let mut ids = Vec::new();
            for (samples, id) in clips.into_iter().zip(902..) {
                let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![samples.clone()] };
                let source = soundcraft_model::SourceId(id);
                s.pool.insert(source, std::sync::Arc::new(soundcraft_model::SourceAudio::new(audio)));
                let clip = s.new_clip_id();
                let take = soundcraft_model::Clip::audio(clip, "Take", source, 0, 0, 100);
                s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(take);
                ids.push(clip);
            }
            assert_eq!(super::silent_where_kept(&s, &ids, &[], &[(track, vec![4])], 12, whole_take), named);
        }
    }

    /// A loop recording keeps every pass as a take, so a signal in an earlier one counts, though the
    /// clip on the playlist, the last pass, is silent. An input silent in every take is named.
    #[test]
    fn a_loop_recording_judges_an_input_by_all_its_takes() {
        for (first, named) in [(0.5, vec![]), (0.0, vec![4])] {
            let mut s = soundcraft_model::Session::default();
            let track = s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, None);
            let mut takes = Vec::new();
            for (value, id) in [(first, 902), (0.0, 903)] {
                let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![value; 100]] };
                let source = soundcraft_model::SourceId(id);
                s.pool.insert(source, std::sync::Arc::new(soundcraft_model::SourceAudio::new(audio)));
                takes.push((track, source));
            }
            let clip = s.new_clip_id();
            let last = soundcraft_model::Clip::audio(clip, "Take", soundcraft_model::SourceId(903), 0, 0, 100);
            s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(last);
            assert_eq!(super::silent_where_kept(&s, &[clip], &takes, &[(track, vec![4])], 12, Vec::new()), named);
        }
    }

    /// Silence after a signal on the same stream is real silence: never said.
    #[test]
    fn real_silence_after_a_signal_is_not_said() {
        let mut app = app();
        let r = Recorder::detached(DEV, 48_000, 12);
        noise(&r);
        for _ in 0..1_000 {
            r.listen_for_test(&[0.0; 256 * 12]);
        }
        assert_eq!(r.signal(), InputSignal::Heard);
        app.recorder = Some(r);
        app.watch_signal();
        assert_eq!(app.ui.status, "");
    }

    /// "…but the audio is silent…" tells about the take just recorded from a silent input: once
    /// the devices open again (Apply, Reconnect) it is old news and goes. A
    /// status that is not about silence stays.
    #[test]
    fn a_silent_take_message_goes_when_the_devices_open_again() {
        let mut app = app();
        let silent_take = |app: &mut super::SoundApp| {
            app.ui.status = "Recorded 1 clip(s)".into();
            app.say_silent_take(DEV, 44_100);
            assert!(app.ui.status.starts_with("Recorded 1 clip(s), but the audio is silent:"), "{}", app.ui.status);
        };
        silent_take(&mut app);
        app.apply_audio_config(app.ui.audio.clone()).unwrap();
        assert!(!app.ui.status.contains("but the audio is silent"), "after Apply: {}", app.ui.status);
        silent_take(&mut app);
        app.reconnect_audio();
        assert!(!app.ui.status.contains("but the audio is silent"), "after Reconnect: {}", app.ui.status);
        // Told once: a later device open does not clear news shown since.
        silent_take(&mut app);
        app.ui.status = "Saved".into();
        app.reconnect_audio();
        assert_eq!(app.ui.status, "Saved");
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }
}
