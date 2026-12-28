use super::{Engine, MeterDisplay, OutputTrouble, Player, SoundApp, Trouble};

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
        // The input reopens on the next record or monitor with the new choice.
        self.recorder = None;
        self.recorder_failed = false;
        self.input_error = None;
        self.record_loss = None;
        self.signal_measured_anew();
        self.open_output(true);
        // A stall of the device chosen now is a first one.
        self.stall = None;
        Ok(())
    }

    /// Open the output `ui.audio` chooses in place of the open one (located to the transport
    /// position when `locate`). A
    /// WASAPI Exclusive output opens on a thread of its own: it plays silence until its pace
    /// check says it keeps up and may reopen at a larger period, which takes from 0.5 s to
    /// several seconds with a driver that does not keep up (#1963). The UI keeps running
    /// meanwhile, the status says the device is opening, and [`SoundApp::poll_output_open`] takes
    /// the player once it is there. Every other output opens here, as before (after an exclusive
    /// one still opening, on the open thread too).
    fn open_output(&mut self, locate: bool) {
        let cfg = self.ui.audio.clone();
        let exclusive = (self.output_opener.off_thread)(&cfg);
        // While an exclusive output is still opening, any other open waits for it too: it holds
        // the device, and it must not arrive after (and replace) the newer output.
        let before = self.stored_plugin_states();
        self.apply_last_editor_edits();
        let polled = self.stored_plugin_states();
        self.capture_plugin_states();
        let captured = self.stored_plugin_states();
        if !exclusive && self.output_open.is_none() {
            let at = self.position();
            self.retire_player();
            // An exclusive stream holds its device: it closes before any other output opens, the
            // same device in Shared mode included (Windows refuses that open while it is held).
            if self.player.as_ref().is_some_and(|p| p.wasapi_mode == Some(soundcraft_playback::devices::WasapiMode::Exclusive)) {
                drop(self.player.take());
            }
            let open = std::sync::Arc::clone(&self.output_opener.open);
            let player = reopen(&mut self.player, &cfg, || open(self.engine.session_arc(), &cfg));
            self.output_opened(player, locate.then_some(at));
            if let Some(player) = self.player.take() {
                self.restore_refused_plugin_states(&player, &before, &polled, &captured);
                self.player = Some(player);
            }
            return;
        }
        // The exclusive device must be closed before it opens again: the open one now, and one
        // still opening (an Apply or Reconnect before it was done) on the new open's thread,
        // which waits for it and drops it before opening. Playback ends with the player: with
        // none, nothing would end it, and the transport would say it plays, with no sound and a
        // frozen playhead, until the new output arrives.
        if self.is_playing() {
            self.stop_play();
        }
        self.retire_player();
        drop(self.player.take());
        // An open still pending was read before this one, from the plugins that then ran: its
        // states are the earlier ones to take back. The reads above came after its player was
        // dropped, so they only show what the session holds now.
        let (earlier, states) = match self.output_open.take() {
            Some(o) => (Some(o.rx), o.states),
            None => (None, PluginStates { before, polled, captured }),
        };
        let (open, session) = (std::sync::Arc::clone(&self.output_opener.open), self.engine.session_arc());
        let (tx, rx) = std::sync::mpsc::channel();
        let work = move || {
            if let Some(earlier) = earlier {
                drop(earlier.recv());
            }
            // The app may be gone (or have asked for another open) by then: the player closes.
            let _ = tx.send(open(session, &cfg));
        };
        match std::thread::Builder::new().name("audio-output-open".into()).spawn(work) {
            Ok(_) => {
                self.output_open = Some(OutputOpen { rx, locate, states });
                if exclusive {
                    self.ui.status = crate::localization::text("Opening the audio device in Exclusive mode…").into();
                }
            }
            Err(e) => {
                // No thread to open it on: open it here, as before.
                log::warn!("cannot start the audio output open thread: {e}; opening on the UI thread");
                let at = self.position();
                let player = (self.output_opener.open)(self.engine.session_arc(), &self.ui.audio);
                self.output_opened(player, locate.then_some(at));
                if let Some(player) = self.player.take() {
                    self.restore_refused_plugin_states(&player, &states.before, &states.polled, &states.captured);
                    self.player = Some(player);
                }
            }
        }
    }

    /// Take the output opened off the UI thread once it is there (called every frame). It gets
    /// the session as it is now, the transport position when Apply opened it, the MIDI inputs,
    /// and says why it did not open or that it runs at a larger buffer.
    pub(crate) fn poll_output_open(&mut self) {
        let Some(o) = &self.output_open else { return };
        match o.rx.try_recv() {
            Ok(player) => {
                let locate = o.locate;
                let states = self.output_open.take().map(|o| o.states);
                // Playback started meanwhile ran on the silent clock: stop it rather than have
                // the transport say it plays while the new output does not.
                if self.is_playing() {
                    self.stop_play();
                }
                // The status that said it was opening is done with; another message stays.
                if self.ui.status == crate::localization::text("Opening the audio device in Exclusive mode…") {
                    self.ui.status.clear();
                }
                self.output_opened(player, locate.then(|| self.position()));
                // As the other opens do: a plugin whose new instance refuses its state gets the
                // earlier state back.
                if let (Some(states), Some(player)) = (states, self.player.take()) {
                    self.restore_refused_plugin_states(&player, &states.before, &states.polled, &states.captured);
                    self.player = Some(player);
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.output_open = None;
                log::warn!("audio output: the open thread ended without a player");
                self.ui.status = crate::localized_format!("No audio output: {e}", e = "the device did not open (see the log)");
            }
        }
    }

    /// Whether an output is opening off the UI thread.
    pub(crate) fn output_opening(&self) -> bool {
        self.output_open.is_some()
    }

    /// Keep `player` as the output: the session's plugins, MIDI inputs, the transport position
    /// (`locate`) and its status. Every open comes through here on the UI thread, so the plugins
    /// are created, restored and prepared on it, whichever thread opened the device.
    fn output_opened(&mut self, player: Player, locate_at: Option<soundcraft_time::Samples>) {
        player.update_session(self.engine.session_arc(), self.engine.state_generations());
        self.attach_midi(&player);
        if let Some(at) = locate_at {
            player.locate(at);
        }
        self.set_player(Some(player));
        self.output_wait_said = false;
        self.sync_live_audio();
        self.settle_lost_refusal();
        if let Some(player) = self.player.take() {
            self.note_open_error(&player);
            self.player = Some(player);
        }
    }

    /// Say why the chosen output did not open (an exclusive open the device refused), or that it
    /// runs at a larger buffer because it did not keep up at the one it first opened at (#1963).
    pub(super) fn note_open_error(&mut self, player: &Player) {
        if let Some(e) = &player.open_error {
            self.ui.status = crate::localized_format!("No audio output: {e}", e = e);
        } else if let Some(note) = &player.exclusive_pace {
            self.ui.status = pace_status(&player.device_name, note);
        }
    }

    /// Open the input device once (for recording and input monitoring) and feed the player.
    pub(super) fn ensure_input(&mut self) {
        // A test that stands in for the input opens no real one.
        #[cfg(test)]
        if self.arm_in_test.is_some() {
            return;
        }
        if self.recorder.is_some() || self.recorder_failed || self.input_error.is_some() || self.player.is_none() {
            return;
        }
        let output = self.player.as_ref().filter(|p| !p.silent).map(|p| (p.device_rate, p.device_buffer_running));
        let cfg = exclusive_input_config(&self.ui.audio, output);
        let opened = soundcraft_playback::record::Recorder::open_with(&cfg);
        if let (Ok(r), Some((_, Some(out)))) = (&opened, output)
            && r.input.wasapi_mode == Some(soundcraft_playback::devices::WasapiMode::Exclusive)
            && r.input.buffer.is_some_and(|n| n != out)
        {
            log::warn!(
                "audio input: WASAPI exclusive input runs at {} frames, the output at {out}: the driver did not take the same period for both",
                r.input.buffer.unwrap_or_default()
            );
        }
        self.input_opened(opened);
    }

    /// Keep the input that opened, or why it did not.
    pub(crate) fn input_opened(&mut self, opened: Result<soundcraft_playback::record::Recorder, String>) {
        match opened {
            Ok(r) => {
                if let Some(p) = &self.player {
                    p.set_input(&r);
                }
                self.recorder = Some(r);
                self.signal_measured_anew();
            }
            Err(e) => {
                // The host's reason (a device that refused exclusive mode, a missing device) is
                // logged, shown now, and given again when Record is refused for it.
                log::warn!("audio input: {e}");
                self.recorder_failed = true;
                self.input_error = Some(e.clone());
                self.say_audio_problem(crate::localized_format!("No audio input: {e}", e = e), false);
            }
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
        let Some(trouble) = p.trouble() else { return };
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

    /// Say that a device is lost, as `cause` says. A loss that stops a recording says the take is
    /// kept. The input and output of one interface go a moment apart, in either order: the side
    /// that follows within two seconds keeps that message and is named beside the first, rather
    /// than replacing it. Any other loss says `otherwise`.
    #[cfg(test)]
    pub(crate) fn device_lost(&mut self, cause: &str, then: &str, recording: bool, otherwise: String) {
        let earlier = self.record_loss.take().filter(|(at, _)| self.uptime - at < 2.0).map(|(_, lost)| lost);
        let lost = match (recording, earlier) {
            (false, None) => {
                self.ui.status = otherwise;
                return;
            }
            (_, Some(earlier)) if earlier != cause => format!("{earlier}; {cause}"),
            (_, Some(earlier)) => earlier,
            (true, None) => cause.to_owned(),
        };
        self.ui.status = crate::localized_format!("Recording stopped: {what} The take is kept up to there. {then}", what = lost, then = then);
        self.record_loss = Some((self.uptime, lost));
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
        let device = matches!(trouble, Trouble::Device(_));
        // How to get the device back: said after what Stop told about the take when quitting and
        // opening SoundCraft again, which reopens the devices too, isn't what recovers that take.
        let mut reconnect = None;
        let (what, then) = match trouble {
            Trouble::Device(what) => {
                // The input is gone: the take keeps what it took in, with no wait for the rest.
                self.end_take_tail();
                self.recorder = None;
                self.input_error = Some(what.clone());
                self.recorder_failed = true;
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
        self.input_error = None;
        self.record_loss = None;
        self.signal_measured_anew();
        self.open_output(false);
        // Reconnecting an output that stopped asking for audio: if it stops again soon, the
        // status says Reconnect is not enough (see `stalled_text`).
        self.stall = reconnected(self.stall, web_time::Instant::now());
    }
}

/// Opens the output device for a configuration: the real device, or a fake in tests. It runs on a
/// thread of its own for an exclusive output, so it only opens the device: the session's plugins
/// are handed over by `output_opened`, on the UI thread.
pub(crate) type OpenFn = dyn Fn(std::sync::Arc<soundcraft_model::Session>, &soundcraft_playback::AudioConfig) -> Player + Send + Sync;

/// How Apply and Reconnect open the output, and which configurations open off the UI thread.
#[derive(Clone)]
pub(crate) struct OutputOpener {
    pub(crate) open: std::sync::Arc<OpenFn>,
    /// Whether the open can take seconds and runs on a thread of its own: a WASAPI Exclusive
    /// output, which checks its pace before it plays (#1963).
    pub(crate) off_thread: std::sync::Arc<dyn Fn(&soundcraft_playback::AudioConfig) -> bool + Send + Sync>,
}

impl Default for OutputOpener {
    fn default() -> Self {
        OutputOpener {
            open: std::sync::Arc::new(Player::open_device),
            off_thread: std::sync::Arc::new(soundcraft_playback::devices::opens_exclusively),
        }
    }
}

/// An output opening on its own thread: the player arrives on `rx`; `locate` says whether it
/// takes the transport position (Apply does, Reconnect does not).
pub(crate) struct OutputOpen {
    rx: std::sync::mpsc::Receiver<Player>,
    locate: bool,
    /// The plugin states before the open, as polled from the editors and as captured from the
    /// live plugins: what [`SoundApp::restore_refused_plugin_states`] needs once the new player
    /// is there.
    states: PluginStates,
}

/// The plugin states of the session `before` an output opens, `polled` from the editors, and
/// `captured` from the live plugins.
struct PluginStates {
    before: StoredStates,
    polled: StoredStates,
    captured: StoredStates,
}

/// The status for a WASAPI Exclusive output that did not keep up at the buffer it first opened
/// at (#1963): the driver signalled only at its own, larger buffer, so the output did not play.
pub(crate) fn pace_status(device: &str, n: &soundcraft_playback::PaceNote) -> String {
    let (slow, running) = (n.slow_frames, n.running);
    let ms = format!("{:.1}", n.event_interval_ms());
    match (n.keeps_up, n.event_interval_hns > 0) {
        (true, true) => crate::localized_format!(
            "“{device}” plays only every {ms} ms in Exclusive mode, so {slow} samples could not keep up; it now runs at {running} samples. To use a smaller buffer, lower the interface's own buffer (its control panel).",
            device = device,
            ms = ms,
            slow = slow,
            running = running
        ),
        (true, false) => crate::localized_format!(
            "“{device}” did not play at {slow} samples in Exclusive mode; it now runs at {running} samples. To use a smaller buffer, lower the interface's own buffer (its control panel).",
            device = device,
            slow = slow,
            running = running
        ),
        (false, true) => crate::localized_format!(
            "“{device}” plays only every {ms} ms in Exclusive mode and does not keep up even at {running} samples: the output may not play. Lower the interface's own buffer (its control panel), or choose Shared mode.",
            device = device,
            ms = ms,
            running = running
        ),
        (false, false) => crate::localized_format!(
            "“{device}” does not play in Exclusive mode, even at {running} samples. Lower the interface's own buffer (its control panel), or choose Shared mode.",
            device = device,
            running = running
        ),
    }
}

/// Input channels (0-based) as the status names them: "In 1–12", "In 1, In 3–4".
pub(crate) fn inputs_label(inputs: &[usize]) -> String {
    let mut sorted: Vec<usize> = inputs.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for i in sorted {
        match runs.last_mut() {
            Some((_, end)) if *end + 1 == i => *end = i,
            _ => runs.push((i, i)),
        }
    }
    runs.iter()
        .map(
            |&(a, b)| {
                if a == b { crate::localized_format!("In {}", a + 1) } else { crate::localized_format!("In {}", format!("{}–{}", a + 1, b + 1)) }
            },
        )
        .collect::<Vec<_>>()
        .join(", ")
}

/// Why a record-enabled track can't record on the input `device`, opened as `input`: its input
/// names channels the input lacks.
pub(crate) fn missing_input_text(m: &soundcraft_engine::io::MissingInput, device: &str, input: &soundcraft_playback::record::InputInfo) -> String {
    let (track, inputs, n) = (&m.track, inputs_label(&m.missing), m.available);
    // On WASAPI in shared mode, Exclusive mode is the fix to offer.
    if input.wasapi_mode == Some(soundcraft_playback::devices::WasapiMode::Shared) {
        crate::localized_format!(
            "“{track}” records {inputs}, but “{device}” has {n} input channel(s) in Shared mode. Choose Exclusive mode in Setup › Playback Engine, or set the device's format in Windows sound settings.",
            track = track,
            inputs = inputs,
            device = device,
            n = n
        )
    } else {
        crate::localized_format!(
            "“{track}” records {inputs}, but “{device}” has {n} input channel(s).",
            track = track,
            inputs = inputs,
            device = device,
            n = n
        )
    }
}

/// The status after a pass on the input `device`, opened as `input`, that is not plain success
/// (`status` is what it says otherwise; `midi_clips` is how many MIDI clips the pass placed, which
/// the audio input's warning does not take back).
pub(crate) fn pass_warning_text(
    status: &str,
    midi_clips: usize,
    w: &soundcraft_playback::record::PassWarning,
    device: &str,
    input: &soundcraft_playback::record::InputInfo,
) -> String {
    use soundcraft_playback::record::PassWarning;
    match w {
        // No frames, so no take holds audio: the status says nothing was recorded, and why. MIDI
        // clips of the same pass were recorded, and stay in the status.
        PassWarning::NoFrames if midi_clips > 0 => crate::localized_format!(
            "{status}, but “{device}” delivered no audio input during the pass. Check the device, then use Reconnect audio device in Setup › Playback Engine.",
            status = status,
            device = device
        ),
        PassWarning::NoFrames => crate::localized_format!(
            "Nothing was recorded: “{device}” delivered no input during the pass. Check the device, then use Reconnect audio device in Setup › Playback Engine.",
            device = device
        ),
        PassWarning::DigitalSilence { inputs } => {
            let unknown = crate::localization::text("unknown").to_string();
            crate::localized_format!(
                "{status}, but {inputs} received only digital silence: Windows' shared format ({mix}) differs from the device format of “{device}” ({format}). Choose Exclusive mode in Setup › Playback Engine, or set the device's format in Windows sound settings.",
                status = status,
                inputs = inputs_label(inputs),
                mix = input.mix_format.clone().unwrap_or_else(|| unknown.clone()),
                device = device,
                format = input.device_format.clone().unwrap_or(unknown)
            )
        }
    }
}

impl SoundApp {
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
        // that its new instance refuses is taken back.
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
        // The input feeds the player it was opened for; it reopens on the next record or monitor.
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

    /// Takes `said` out of the status line, if it still shows it. Low Latency Monitoring's own note
    /// after it stays: that is still so.
    fn take_back(&mut self, said: &str) {
        if let Some(note) = self.note_after(said) {
            self.ui.status = note.to_string();
        }
    }

    /// While the status line still shows `said`: Low Latency Monitoring's own note after it, or nothing.
    pub(super) fn note_after(&self, said: &str) -> Option<&str> {
        let note = self.ui.status.strip_prefix(said)?.trim_start();
        (note.is_empty() || self.low_latency_said.as_ref().is_some_and(|l| l.note() == note)).then_some(note)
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
/// post-roll). An input with a clip that plays from its file is named only by `whole_take`, since
/// the session holds none of that clip's samples. `inputs` are each track's take's device
/// channels, file channel `k` being input `k` (see `Recorder::take_inputs`); channels past the
/// device's `channels` (a track with no input) are left out, as they record silence by design, and so
/// are inputs that no placed clip holds, as when their take couldn't be read.
pub(super) fn silent_where_kept(
    s: &soundcraft_model::Session,
    ids: &[soundcraft_model::ClipId],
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
    for (track, clip) in found {
        let soundcraft_model::ClipContent::Audio { source, offset } = &clip.content else { continue };
        let (Some(audio), Some((_, recorded))) = (s.pool.get(*source), inputs.iter().find(|(t, _)| *t == track)) else { continue };
        let from = usize::try_from(*offset).unwrap_or(0);
        let to = from.saturating_add(usize::try_from(clip.length).unwrap_or(0));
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

/// Whether `cfg` chooses WASAPI Exclusive mode for the audio system it opens: the chosen system
/// is WASAPI, or none is chosen and this is Windows (its default system). The mode stays in the
/// settings when another audio system is chosen, and that system ignores it.
fn exclusive_chosen(cfg: &soundcraft_playback::AudioConfig) -> bool {
    cfg.wasapi_mode == soundcraft_playback::devices::WasapiMode::Exclusive
        && cfg.system.as_deref().map_or(cfg!(windows), |s| soundcraft_playback::devices::exclusive_applies(cfg.wasapi_mode, s))
}

/// The settings the input opens with. In WASAPI Exclusive mode the input runs with the open
/// output (`output`: its rate and the buffer it runs at): at its rate when none is chosen, and at
/// the period it runs at, so a buffer the driver raised for the output is asked of the input too
/// and both sides run at the same period (an input and an output at different periods in shared
/// mode can cause errors). Other modes and systems are unchanged.
fn exclusive_input_config(cfg: &soundcraft_playback::AudioConfig, output: Option<(u32, Option<u32>)>) -> soundcraft_playback::AudioConfig {
    let mut cfg = cfg.clone();
    if exclusive_chosen(&cfg)
        && let Some((rate, running)) = output
    {
        cfg.sample_rate = cfg.sample_rate.or(Some(rate));
        if cfg.buffer_size.is_some() {
            cfg.buffer_size = running.or(cfg.buffer_size);
        }
    }
    cfg
}

/// Whether `cfg`'s audio system opens one driver per process (ASIO in cpal 0.18.2, and WASAPI in
/// exclusive mode, which holds the device it opens, when WASAPI is the system in use), so the device
/// in use must close before another (or the same one again) can be found.
fn one_driver_per_process(cfg: &soundcraft_playback::AudioConfig) -> bool {
    cfg.system.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("ASIO")) || exclusive_chosen(cfg)
}

/// Fold one reading into a strip's meter. `peak` is the stereo pair (a mono strip repeats its one
/// channel), `peaks` every channel of the strip: channels from the third on read from `peaks`.
pub(super) fn feed_meter(d: &mut MeterDisplay, peak: [f32; 2], peaks: &[f32], gr: f32, dt: f32) {
    // Instant attack, ~26 dB/s release, 2 s peak hold.
    let fall = 10f32.powf(-26.0 * dt / 20.0);
    // Each channel times its own hold, so activity on one channel cannot keep another's hold up.
    let channels = d.level.iter_mut().zip(&mut d.hold).zip(&mut d.hold_age).enumerate();
    for (c, ((lvl, hold), age)) in channels {
        let v = if c < 2 { peak.get(c) } else { peaks.get(c) }.copied().filter(|v| v.is_finite()).unwrap_or(0.0);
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
    use super::{MeterDisplay, feed_meter};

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
/// complain that there is none.
pub(super) fn wants_audio_input(s: &soundcraft_model::Session) -> bool {
    s.tracks.iter().any(|t| !t.kind.is_midi() && (t.mixer.input_monitor || t.mixer.record_arm) || soundcraft_mix::plays_live_input(t))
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

    /// An exclusive WASAPI stream holds its device like an ASIO driver: each new open must find
    /// it released.
    #[test]
    fn in_wasapi_exclusive_mode_every_apply_and_reconnect_finds_the_device() {
        let host = FakeHost { one_driver: true, ..FakeHost::default() };
        let cfg = AudioConfig { wasapi_mode: soundcraft_playback::devices::WasapiMode::Exclusive, ..config("WASAPI") };
        assert_eq!(apply_apply_reconnect(&host, &cfg), [true, true, true]);
        assert_eq!(host.opened_while_another_was_open.get(), 0);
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
    use super::{exclusive_input_config, inputs_label, missing_input_text, one_driver_per_process, pass_warning_text, wants_audio_input};
    use soundcraft_model::{ChannelFormat, Session, TrackKind};
    use soundcraft_playback::devices::WasapiMode;
    use soundcraft_playback::record::{InputInfo, PassWarning};

    fn wasapi(mode: WasapiMode) -> InputInfo {
        InputInfo {
            host: "WASAPI".into(),
            wasapi_mode: Some(mode),
            device_format: Some("12 ch, 48000 Hz, 24-bit integer".into()),
            mix_format: Some("2 ch, 48000 Hz, 32-bit float".into()),
            formats_differ: true,
            ..InputInfo::default()
        }
    }

    /// In Exclusive mode the input asks for the period the output runs at (the driver may have
    /// raised the chosen buffer) and its rate; with no buffer chosen both take the device default;
    /// Shared mode keeps the choice as it is.
    #[test]
    fn the_exclusive_input_follows_the_outputs_period() {
        let chosen = soundcraft_playback::AudioConfig {
            system: Some("WASAPI".into()),
            buffer_size: Some(64),
            wasapi_mode: WasapiMode::Exclusive,
            ..soundcraft_playback::AudioConfig::default()
        };
        let cfg = exclusive_input_config(&chosen, Some((48_000, Some(144))));
        assert_eq!((cfg.buffer_size, cfg.sample_rate), (Some(144), Some(48_000)), "the output's raised period and rate");
        let silent = exclusive_input_config(&chosen, None);
        assert_eq!(silent.buffer_size, Some(64), "no output open: the choice");
        let default = soundcraft_playback::AudioConfig { buffer_size: None, ..chosen.clone() };
        assert_eq!(exclusive_input_config(&default, Some((48_000, Some(480)))).buffer_size, None, "the device default on both sides");
        let shared = soundcraft_playback::AudioConfig { wasapi_mode: WasapiMode::Shared, ..chosen };
        assert_eq!(exclusive_input_config(&shared, Some((48_000, Some(480)))), shared, "Shared mode is unchanged");
    }

    /// The Exclusive mode stays in the settings when another audio system is chosen, and that
    /// system ignores it: an ASIO input keeps its own rate and buffer, and a Core Audio device
    /// opens before the old one closes.
    #[test]
    fn a_saved_exclusive_mode_does_not_change_other_audio_systems() {
        let chosen = |system: Option<&str>| soundcraft_playback::AudioConfig {
            system: system.map(Into::into),
            buffer_size: Some(64),
            wasapi_mode: WasapiMode::Exclusive,
            ..soundcraft_playback::AudioConfig::default()
        };
        for system in ["ASIO", "CoreAudio", "ALSA"] {
            let cfg = chosen(Some(system));
            assert_eq!(exclusive_input_config(&cfg, Some((48_000, Some(144)))), cfg, "{system}: the input opens as chosen");
        }
        assert!(!one_driver_per_process(&chosen(Some("CoreAudio"))), "Core Audio keeps the old device until the new one is there");
        assert!(one_driver_per_process(&chosen(Some("ASIO"))), "ASIO still closes first");
        assert!(one_driver_per_process(&chosen(Some("wasapi"))));
        assert_eq!(one_driver_per_process(&chosen(None)), cfg!(windows), "the default system is WASAPI on Windows only");
    }

    #[test]
    fn inputs_read_as_runs() {
        assert_eq!(inputs_label(&(0..12).collect::<Vec<_>>()), "In 1–12");
        assert_eq!(inputs_label(&[3, 0, 2, 2]), "In 1, In 3–4");
    }

    /// The pass that recorded digital silence names the inputs, both formats and the fix, after
    /// what it recorded; a pass with no frames says nothing was recorded, and why.
    #[test]
    fn a_silent_wasapi_pass_says_why_and_how_to_fix_it() {
        let device = "Microphone (Model 12)";
        let silence = PassWarning::DigitalSilence { inputs: (0..12).collect() };
        let status = pass_warning_text("Recorded 12 clip(s)", 0, &silence, device, &wasapi(WasapiMode::Shared));
        assert!(status.starts_with("Recorded 12 clip(s), but In 1–12 received only digital silence"), "{status}");
        for part in ["(2 ch, 48000 Hz, 32-bit float)", "“Microphone (Model 12)” (12 ch, 48000 Hz, 24-bit integer)", "Choose Exclusive mode"] {
            assert!(status.contains(part), "{part}: {status}");
        }
        let none = pass_warning_text("Recorded 1 clip(s)", 0, &PassWarning::NoFrames, device, &wasapi(WasapiMode::Exclusive));
        assert!(none.starts_with("Nothing was recorded: “Microphone (Model 12)” delivered no input"), "{none}");
        // MIDI clips of the same pass were recorded: the status keeps them and adds the audio's problem.
        let mixed = pass_warning_text("Recorded 2 clip(s)", 2, &PassWarning::NoFrames, device, &wasapi(WasapiMode::Exclusive));
        assert!(mixed.starts_with("Recorded 2 clip(s), but “Microphone (Model 12)” delivered no audio input"), "{mixed}");
    }

    /// A track on a channel the input lacks is refused with the reason; in WASAPI shared mode the
    /// reason offers Exclusive mode, elsewhere it does not.
    #[test]
    fn a_track_on_a_missing_channel_is_refused_with_the_reason() {
        let m = soundcraft_engine::io::MissingInput { track: "Gtr".into(), missing: vec![2, 3], available: 2 };
        let shared = missing_input_text(&m, "Microphone (Model 12)", &wasapi(WasapiMode::Shared));
        assert!(shared.starts_with("“Gtr” records In 3–4, but “Microphone (Model 12)” has 2 input channel(s) in Shared mode."), "{shared}");
        assert!(shared.contains("Choose Exclusive mode"), "{shared}");
        let core = missing_input_text(&m, "UFX", &InputInfo { host: "CoreAudio".into(), ..InputInfo::default() });
        assert_eq!(core, "“Gtr” records In 3–4, but “UFX” has 2 input channel(s).");
    }

    use super::LowLatency;
    use soundcraft_model::Route;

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
mod pace_tests {
    use super::pace_status;
    use soundcraft_playback::PaceNote;

    /// #1963, as measured on an RME Fireface UFX with its driver buffer at 256: the 144-sample
    /// exclusive output was signalled every 5.33 ms and reopened at 256. The status says what
    /// happened, with the numbers, and where the smaller buffer is set.
    #[test]
    fn the_status_says_the_output_runs_at_the_larger_buffer() {
        let n = PaceNote { slow_frames: 144, event_interval_hns: 53_333, ratio: 0.5625, running: 256, keeps_up: true };
        assert_eq!(
            pace_status("喇叭 (RME Fireface UFX)", &n),
            "“喇叭 (RME Fireface UFX)” plays only every 5.3 ms in Exclusive mode, so 144 samples could not keep up; it now runs at 256 samples. To use a smaller buffer, lower the interface's own buffer (its control panel)."
        );
        let none = PaceNote { event_interval_hns: 0, ..n };
        assert!(pace_status("UFX", &none).starts_with("“UFX” did not play at 144 samples in Exclusive mode; it now runs at 256 samples."));
    }

    /// No larger period left: the status does not claim it plays.
    #[test]
    fn the_status_says_when_even_the_default_does_not_keep_up() {
        let n = PaceNote { slow_frames: 144, event_interval_hns: 200_000, ratio: 0.4, running: 480, keeps_up: false };
        let s = pace_status("UFX", &n);
        assert!(s.contains("does not keep up even at 480 samples: the output may not play"), "{s}");
        assert!(pace_status("UFX", &PaceNote { event_interval_hns: 0, ..n }).contains("does not play in Exclusive mode, even at 480 samples"));
    }
}

#[cfg(test)]
mod open_tests {
    use super::OutputOpener;
    use crate::{Services, SoundApp};
    use soundcraft_playback::{AudioConfig, Player, devices::WasapiMode};
    use std::sync::mpsc::{Receiver, Sender, channel};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    /// An app whose output opens as a fake slow device: each open waits for a `()` on the
    /// returned sender (at most 3 s), as a WASAPI Exclusive output that does not keep up holds
    /// its open for seconds (#1963), then gives a player and reports the open on the receiver.
    fn app_with_slow_device() -> (SoundApp, Sender<()>, Receiver<(Instant, WasapiMode)>) {
        let engine = soundcraft_engine::Engine::default();
        let mut app = SoundApp::new(engine, None, Services::default());
        let (gate_tx, gate_rx) = channel::<()>();
        let (done_tx, done_rx) = channel::<(Instant, WasapiMode)>();
        let gate = Mutex::new(gate_rx);
        let done = Mutex::new(done_tx);
        app.output_opener = OutputOpener {
            open: Arc::new(move |session, cfg| {
                let _ = gate.lock().unwrap().recv_timeout(Duration::from_secs(3));
                let _ = done.lock().unwrap().send((Instant::now(), cfg.wasapi_mode));
                Player::open_device(session, cfg)
            }),
            off_thread: Arc::new(|cfg: &AudioConfig| cfg.wasapi_mode == WasapiMode::Exclusive),
        };
        (app, gate_tx, done_rx)
    }

    fn exclusive() -> AudioConfig {
        AudioConfig { wasapi_mode: WasapiMode::Exclusive, ..AudioConfig::default() }
    }

    /// Call `poll` until the player is there (at most 5 s).
    fn wait_for_player(app: &mut SoundApp) {
        let until = Instant::now() + Duration::from_secs(5);
        while app.player.is_none() && Instant::now() < until {
            app.poll_output_open();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// #1963: Apply in Exclusive mode must not hold the UI thread while the output
    /// opens (up to seconds, when it does not keep up). It returns at once, says the device is
    /// opening, and the player arrives on a later frame.
    #[test]
    fn apply_in_exclusive_mode_returns_before_the_output_has_opened() {
        let (mut app, gate, done) = app_with_slow_device();
        let t0 = Instant::now();
        app.apply_audio_config(exclusive()).unwrap();
        let returned = Instant::now();
        let _ = gate.send(());
        assert!(returned - t0 < Duration::from_secs(1), "Apply held the UI thread for {:?}", returned - t0);
        assert!(app.player.is_none(), "no player until the open is done");
        assert_eq!(app.ui.status, "Opening the audio device in Exclusive mode…");
        let reply = crate::windows::audio_device_command(&mut app, &serde_json::json!({})).unwrap();
        assert_eq!((reply["opening"].as_bool(), reply["device"].is_null()), (Some(true), true), "{reply}");
        wait_for_player(&mut app);
        assert!(app.player.is_some(), "the player arrives once the open is done");
        assert_eq!(app.ui.status, "", "the opening status goes once it is open");
        let reply = crate::windows::audio_device_command(&mut app, &serde_json::json!({})).unwrap();
        assert_eq!((reply["opening"].as_bool(), reply["device"].is_null()), (Some(false), false), "{reply}");
        assert!(done.try_recv().is_ok_and(|(opened, _)| opened >= returned));
        assert!(app.output_open.is_none());
    }

    /// `setup.playback_engine` says the output is still opening, so `applied: false` is not read
    /// as a refused change.
    #[test]
    fn the_setup_reply_says_while_the_output_is_opening() {
        let (mut app, gate, _done) = app_with_slow_device();
        app.apply_audio_config(exclusive()).unwrap();
        let reply = crate::windows::setup_audio_command(&mut app, "setup.playback_engine", &serde_json::json!({})).unwrap();
        assert_eq!((reply["applied"].as_bool(), reply["opening"].as_bool()), (Some(false), Some(true)), "{reply}");
        let _ = gate.send(());
        wait_for_player(&mut app);
        let reply = crate::windows::setup_audio_command(&mut app, "setup.playback_engine", &serde_json::json!({})).unwrap();
        assert_eq!(reply["opening"].as_bool(), Some(false), "{reply}");
    }

    /// Reconnect too.
    #[test]
    fn reconnect_in_exclusive_mode_returns_before_the_output_has_opened() {
        let (mut app, gate, _done) = app_with_slow_device();
        app.ui.audio = exclusive();
        let t0 = Instant::now();
        app.reconnect_audio();
        let took = t0.elapsed();
        let _ = gate.send(());
        assert!(took < Duration::from_secs(1), "Reconnect held the UI thread for {took:?}");
        wait_for_player(&mut app);
        assert!(app.player.is_some());
    }

    /// An exclusive device must close before it opens again: a second Apply while the first open
    /// is still running waits for it (on the open thread) and the newest open is the one kept.
    #[test]
    fn a_second_apply_while_opening_keeps_only_the_newest_output() {
        let (mut app, gate, done) = app_with_slow_device();
        app.apply_audio_config(exclusive()).unwrap();
        app.apply_audio_config(AudioConfig { buffer_size: Some(256), ..exclusive() }).unwrap();
        let _ = gate.send(());
        let _ = gate.send(());
        wait_for_player(&mut app);
        // Both opens ran, one after the other; only the second player is kept.
        let (first, _) = done.recv_timeout(Duration::from_secs(5)).unwrap();
        let (second, _) = done.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(second >= first);
        assert!(app.player.is_some() && app.output_open.is_none());
    }

    /// Shared mode chosen while an exclusive output is still opening: the shared open waits for
    /// it (the exclusive stream holds the device) and is the output kept; the exclusive one never
    /// arrives after it.
    #[test]
    fn shared_mode_chosen_while_exclusive_opens_waits_for_it_and_is_kept() {
        let (mut app, gate, done) = app_with_slow_device();
        app.apply_audio_config(exclusive()).unwrap();
        let t0 = Instant::now();
        app.apply_audio_config(AudioConfig::default()).unwrap();
        assert!(t0.elapsed() < Duration::from_secs(1), "the second Apply held the UI thread");
        let _ = gate.send(());
        let _ = gate.send(());
        wait_for_player(&mut app);
        let order: Vec<WasapiMode> = (0..2).map(|_| done.recv_timeout(Duration::from_secs(5)).unwrap().1).collect();
        assert_eq!(order, [WasapiMode::Exclusive, WasapiMode::Shared]);
        assert!(app.player.is_some() && app.output_open.is_none());
        assert_ne!(app.ui.status, "Opening the audio device in Exclusive mode…");
    }

    /// How many holders the session `Arc` has when the output opens on the spot over an old
    /// player in `old` mode: one fewer when the old player is already closed.
    fn session_holders_at_the_open(old: Option<WasapiMode>) -> usize {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let at_open = Arc::clone(&seen);
        app.output_opener = OutputOpener {
            open: Arc::new(move |session, cfg| {
                at_open.store(Arc::strong_count(&session), std::sync::atomic::Ordering::Relaxed);
                Player::open_device(session, cfg)
            }),
            off_thread: Arc::new(|cfg: &AudioConfig| cfg.wasapi_mode == WasapiMode::Exclusive),
        };
        let mut player = Player::open_device(app.engine.session_arc(), &AudioConfig::default());
        player.wasapi_mode = old;
        app.player = Some(player);
        app.apply_audio_config(AudioConfig::default()).unwrap();
        assert!(app.player.is_some() && app.output_open.is_none());
        seen.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Shared mode chosen after an Exclusive output opened: the exclusive stream holds the
    /// device, so that player closes before the shared output opens, not after.
    #[test]
    fn shared_mode_chosen_over_an_open_exclusive_output_closes_it_first() {
        let over_exclusive = session_holders_at_the_open(Some(WasapiMode::Exclusive));
        let over_shared = session_holders_at_the_open(Some(WasapiMode::Shared));
        assert!(over_exclusive < over_shared, "the exclusive player was still open at the shared open: {over_exclusive} vs {over_shared}");
    }

    /// A second Apply while the first open is pending keeps the plugin states read before the
    /// first: the new reads come after its player was dropped and only show what the session
    /// holds now, so a state the new instance refuses could not be taken back from them.
    #[test]
    fn a_second_apply_while_opening_keeps_the_plugin_states_read_before_the_first() {
        use soundcraft_model::{ChannelFormat, Insert, Session, TrackKind};
        let mut session = Session::default();
        let track = session.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let mut insert = Insert::new("clap:owned.export-state");
        insert.set_state_bytes(b"first state");
        session.track_mut(track).unwrap().mixer.inserts[0] = Some(insert);
        let mut app = SoundApp::new(soundcraft_engine::Engine::new(session), None, Services::default());
        let (gate_tx, gate_rx) = channel::<()>();
        let gate = Mutex::new(gate_rx);
        app.output_opener = OutputOpener {
            open: Arc::new(move |session, cfg| {
                let _ = gate.lock().unwrap().recv_timeout(Duration::from_secs(3));
                Player::open_device(session, cfg)
            }),
            off_thread: Arc::new(|cfg: &AudioConfig| cfg.wasapi_mode == WasapiMode::Exclusive),
        };
        let held = |app: &SoundApp| app.output_open.as_ref().map(|o| o.states.before.get(&(track, 0)).cloned());
        app.apply_audio_config(exclusive()).unwrap();
        assert_eq!(held(&app), Some(Some(Some(b"first state".to_vec()))));
        // The first open's capture stored what the old player held; the session now holds it.
        let state = soundcraft_model::b64::encode(b"read from the old player");
        app.engine.execute("mix.insert_state", &serde_json::json!({"track": track.0, "slot": 0, "state": state})).unwrap();
        app.apply_audio_config(AudioConfig { buffer_size: Some(256), ..exclusive() }).unwrap();
        assert_eq!(held(&app), Some(Some(Some(b"first state".to_vec()))), "the earlier read is the one to take back");
        let _ = gate_tx.send(());
        let _ = gate_tx.send(());
        wait_for_player(&mut app);
        assert!(app.player.is_some() && app.output_open.is_none());
    }

    /// Shared mode (and every other audio system) still opens on the spot, as before.
    #[test]
    fn shared_mode_opens_on_the_spot() {
        let (mut app, gate, _done) = app_with_slow_device();
        let _ = gate.send(());
        app.apply_audio_config(AudioConfig::default()).unwrap();
        assert!(app.player.is_some() && app.output_open.is_none());
    }

    /// Record waits for an output still opening, with the reason.
    #[test]
    fn record_is_refused_while_the_output_opens() {
        let (mut app, gate, _done) = app_with_slow_device();
        app.run("track.new", serde_json::json!({"count": 1, "format": "mono"})).unwrap();
        app.run("mix.record_arm", serde_json::json!({})).unwrap();
        app.apply_audio_config(exclusive()).unwrap();
        app.run("transport.record", serde_json::json!({})).unwrap();
        app.handle_transport(0.25);
        let _ = gate.send(());
        assert_eq!(app.ui.status, "Cannot record: the audio device is still opening.");
        assert!(!app.engine.transport.recording);
    }

    /// A MIDI-only pass is refused too: MIDI is written into a take only by the audio callback,
    /// which does not exist while the output opens, and the new player would end the pass with
    /// what was played lost.
    #[test]
    fn a_midi_only_pass_is_refused_while_the_output_opens() {
        let (mut app, gate, _done) = app_with_slow_device();
        app.run("track.new", serde_json::json!({"count": 1, "kind": "midi"})).unwrap();
        app.run("mix.record_arm", serde_json::json!({})).unwrap();
        assert!(soundcraft_engine::io::records_midi(&app.engine), "only a MIDI track is armed");
        app.apply_audio_config(exclusive()).unwrap();
        app.run("transport.record", serde_json::json!({})).unwrap();
        app.handle_transport(0.25);
        let _ = gate.send(());
        assert_eq!(app.ui.status, "Cannot record: the audio device is still opening.");
        assert!(!app.engine.transport.recording);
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
            assert_eq!(super::silent_where_kept(&s, &ids, &[(track, vec![4])], 12, whole_take), named);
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
