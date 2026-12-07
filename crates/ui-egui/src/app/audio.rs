use super::{MeterDisplay, OutputTrouble, Player, SoundApp, Trouble};
use crate::DeviceSide as Side;

impl SoundApp {
    /// Whether the meters are live: while playing, and while armed or input-monitored tracks are heard.
    pub(crate) fn meters_live(&self) -> bool {
        self.engine.transport.playing
            || (self.recorder.is_some() && self.engine.session().tracks.iter().any(|t| t.mixer.input_monitor || t.mixer.record_arm))
            || (self.midi_connected() && self.engine.session().tracks.iter().any(|t| t.kind.is_midi() && soundcraft_mix::midi_thru(t)))
    }

    /// Reopens the audio devices with `cfg` (Setup › Playback Engine › Apply), keeping the
    /// transport position, and keeps it as `ui.audio`. Plugin instances and their editors are
    /// recreated with the new player. Refused while recording, which would lose the take; `ui.audio`
    /// then stays the configuration of the open device. Like Reconnect, a user's open ends the
    /// guard against a device that keeps resetting (`reopen_after_reset`).
    pub fn apply_audio_config(&mut self, cfg: soundcraft_playback::AudioConfig) -> Result<(), String> {
        if self.engine.transport.recording {
            return Err(crate::localization::text("stop recording before changing the audio device").into());
        }
        // The take still taking in its tail needs the input it records from.
        self.settle_take_tail();
        // A signal the old input delivered since the last frame's look counts, by its own system.
        self.note_heard();
        self.signal.user_open(&cfg);
        // The device that opens now is not the one an endpoint arrival reopened.
        self.iface.arrival_reopen = None;
        // A device the user chooses now: a silence from here on is not the lost one's.
        self.signal.lost = None;
        self.ui.audio = cfg;
        self.auto_reopens.clear();
        // The new player starts stopped: so does the transport, as with Reconnect.
        if self.is_playing() {
            self.stop_play();
        }
        self.reopen_audio(false);
        Ok(())
    }

    /// Open the audio devices of `audio` for `session`. Where the audio system calls a device's
    /// callbacks in the order its streams opened (ASIO, Core Audio) and the input is the output's
    /// device, the input opens first, as Pro Tools' Playback Engine opens both: the output callback
    /// then mixes the input of the same device cycle, and input monitoring adds no device buffer of
    /// its own. Elsewhere, on two devices, or without an input, the player opens alone and the
    /// input opens on the next record or monitor. See [`Player::with_input`].
    pub fn open_audio_devices(
        session: std::sync::Arc<soundcraft_model::Session>,
        audio: &soundcraft_playback::AudioConfig,
    ) -> (Player, Option<soundcraft_playback::record::Recorder>) {
        Player::with_input(session, audio)
    }

    /// Open the audio devices of `ui.audio` at launch, input first where it can (see
    /// [`Self::open_audio_devices`]). A device or audio system the user chose that is not there is
    /// not replaced: Pro Tools, when "the previously selected Playback Engine is unavailable",
    /// prompts the user "to select a new Playback Engine the next time you launch" (Reference Guide
    /// p. 107) rather than choosing one. SoundCraft keeps the choice, runs the silent clock, says on
    /// the status line that the device is not connected and where to choose another, and opens it by
    /// itself once it is connected (`watch_device_return`), with no step for the user. Without this, on
    /// Windows with the UFX unplugged before launch, the launch opened ASIO4ALL in its place and stayed
    /// there until a reset of ASIO4ALL happened to bring the reopen that waits for the UFX.
    ///
    /// The lookup and the open each find the device: one unplugged between them opens the default
    /// device in its place. A device that opened under another name is closed again and the
    /// chosen one waited for, as if the lookup had missed it.
    pub fn open_audio_at_launch(&mut self) {
        if let Some(missing) = (self.find_missing)(&self.ui.audio) {
            self.wait_at_launch(missing);
            return;
        }
        let (player, input) = (self.open_devices)(self.engine.session_arc(), &self.ui.audio);
        let other = self.ui.audio.output.clone().filter(|want| !player.silent && *want != player.device_name);
        // Listed, but no output started: waited for and tried again, as after a reset.
        let unstarted = self.ui.audio.output.clone().filter(|_| player.silent);
        self.opened_at = Some(self.clock_now());
        self.player = Some(player);
        self.recorder = input;
        if let Some(name) = unstarted {
            log::warn!("audio device “{name}” is listed but did not start at launch: SoundCraft keeps it chosen and tries again");
            let cause = format!("“{name}” {}", crate::localization::text("is unavailable"));
            let status = output_status(false, false, &cause, crate::localization::text(BACK_WHEN_BACK));
            let mut s = StoppedDevice::new(cause, status);
            s.reopens = 1;
            let since = self.clock_now();
            self.not_running_yet(name, since, s);
            return;
        }
        if let Some(want) = other {
            let opened = self.player.as_ref().map(|p| p.device_name.clone()).unwrap_or_default();
            log::warn!("audio device “{want}” went away as it opened at launch: “{opened}” opened in its place and is closed again");
            self.close_audio();
            self.wait_at_launch(want);
        }
    }

    /// The device `missing` the user chose is not there at launch: wait for it on the silent
    /// clock, and say where to choose another (see `open_audio_at_launch`).
    fn wait_at_launch(&mut self, missing: String) {
        self.wait_for_device(missing.clone(), 0, true);
        self.show_device_problem(
            crate::localized_format!(
                "Audio device “{name}” is not connected. SoundCraft opens it when it is back; to use another device, choose it in Setup › Playback Engine.",
                name = missing
            ),
            Side::Output,
        );
    }

    /// Adopt an input opened with the output at startup (see [`Self::open_audio_devices`]).
    pub fn set_audio_input(&mut self, input: Option<soundcraft_playback::record::Recorder>) {
        self.recorder = input;
    }

    /// Open the input device once (for recording and input monitoring) and feed the player. When a
    /// shared ASIO capture fails and takes the output down with it, reopen the output so playback
    /// goes on.
    pub(super) fn ensure_input(&mut self) {
        if self.recorder.is_some() || self.recorder_failed {
            return;
        }
        let Some(player) = &self.player else { return };
        // While the chosen device is waited for, the silent clock runs and no other device's input
        // opens in its place: a session opened meanwhile clears `recorder_failed` (it has no
        // recorder to finish), and an armed track then asks here. A reopen being checked is the
        // device itself, whose input may open.
        if self.awaiting.is_some() && player.silent {
            return;
        }
        // After an idle ASIO recovery, wait for the output to reopen before attaching the input.
        if player.awaiting_asio_output() {
            return;
        }
        match player.open_input(&self.ui.audio) {
            // The chosen input went away while the device is waited for: the default one that
            // opened in its place is not the device back, and records nothing.
            Ok(r) if self.awaiting.is_some() && self.ui.audio.input.as_ref().is_some_and(|want| *want != r.device_name) => {
                log::warn!(
                    "audio input “{}” is not there while “{}” is waited for: “{}” opened in its place and is closed again",
                    self.ui.audio.input.as_deref().unwrap_or_default(),
                    self.awaiting.as_ref().map(|a| a.name.as_str()).unwrap_or_default(),
                    r.device_name
                );
                drop(r);
                self.recorder_failed = true;
            }
            Ok(r) => {
                player.set_input(std::sync::Arc::clone(&r.monitor));
                self.recorder = Some(r);
                self.signal_measured_anew();
                self.device_back(Side::Input);
                self.input_back();
            }
            Err(e) => {
                if e.rebuild_output {
                    let at = self.position();
                    self.capture_plugin_states();
                    if self.is_playing() {
                        self.stop_play();
                    }
                    if let Some(player) = self.player.take() {
                        player.close_editors();
                        // The old ASIO callback must be dropped before reopening the device.
                    }
                    let restored = Player::with_config(self.engine.session_arc(), &self.ui.audio);
                    self.attach_midi(&restored);
                    restored.locate(at);
                    self.player = Some(restored);
                }
                self.recorder_failed = true;
                self.show_device_problem(crate::localized_format!("No audio input: {e}", e = e.message), Side::Input);
            }
        }
    }

    /// Stop the transport, keeping a take in progress, when the audio output fails. An output that
    /// asked for its stream to be rebuilt is reopened on the next frame unless it kept asking after
    /// the automatic reopens `reopen_after_reset` allows, and an idle ASIO output whose clock ran
    /// too slow is rebuilt (`Player::recover_idle_asio`), with the status line saying what
    /// happened.
    pub(super) fn watch_output(&mut self) {
        self.retire_recovered_notice();
        if self.reopen_if_pending() {
            return;
        }
        let arrival = self.watch_interface();
        self.watch_device_return(arrival);
        let takes_input = self.takes_input();
        if let Some(p) = &mut self.player {
            let outcome = p.recover_idle_asio(
                self.engine.transport.playing,
                // A punch's tail still records: its input must stay open.
                takes_input,
                !self.engine.transport_requests.is_empty(),
                || {
                    self.recorder = None;
                    self.recorder_failed = false;
                },
            );
            // Without this the status line keeps the last advice (to reconnect by hand) after the
            // device came back on its own, and says nothing while it is away.
            if let Some(status) = idle_recovery_status(outcome, &p.device_name) {
                if outcome == soundcraft_playback::IdleRecovery::Waiting {
                    self.show_device_problem(status, Side::Output);
                } else {
                    self.device_problem.take_if(|(_, side)| *side == Side::Output);
                    self.show_recovered(status);
                }
            }
        }
        let Some(p) = &self.player else { return };
        // While the device is away there is no output stream to run the transport: a Play (or a
        // record) started meanwhile stops at once, and the idle recovery keeps trying.
        let (recording, playing) = (self.engine.transport.recording, self.engine.transport.playing);
        if p.awaiting_asio_output() && (recording || playing) {
            let cause = format!("“{}” {}", p.device_name, crate::localization::text("is unavailable"));
            log::warn!("{}", unavailable_warning(&p.device_name, p.device_rate, recording, playing));
            self.stop_play();
            self.show_device_problem(
                output_status(recording, playing, &cause, crate::localization::text("SoundCraft reopens it when it is back.")),
                Side::Output,
            );
            return;
        }
        let Some(trouble) = p.trouble() else { return };
        let (name, rate) = (p.device_name.clone(), p.device_rate);
        self.output_trouble(trouble, name, rate);
    }

    /// Act on the output's `trouble` on device `name` (at `rate`), reported once (see
    /// `watch_output`), and say so on the status line. A device that stopped providing audio (its
    /// callbacks stopped or ran far too slow, or it went away, whatever the transport did) is kept
    /// and reopened when it runs again (`stop_and_watch`); a take in progress is kept up to there.
    /// Only an internal error is left to the user.
    fn output_trouble(&mut self, trouble: OutputTrouble, name: String, rate: u32) {
        let (cause, then) = match trouble {
            OutputTrouble::Bug => (
                crate::localization::text("the audio engine hit an internal error (see the log)").to_string(),
                "Use Reconnect audio device in Setup › Playback Engine, or restart SoundCraft.",
            ),
            // While stopped too: the idle ASIO recovery (`recover_idle_asio`) acts only on an
            // output still calling back too slowly, and a Gone is reported once, so no later
            // stall would bring the wait either.
            OutputTrouble::Gone => (format!("“{}” {}", name, crate::localization::text("is unavailable")), BACK_WHEN_BACK),
            OutputTrouble::Stalled => (format!("“{}” {}", name, crate::localization::text("stopped asking for audio")), BACK_WHEN_BACK),
            OutputTrouble::ClockTooSlow => {
                (format!("“{}” {}", name, crate::localization::text("stopped providing audio at its configured rate")), BACK_WHEN_BACK)
            }
            OutputTrouble::Reset => {
                let cause = format!("“{}” {}", name, crate::localization::text("asked to be reopened"));
                let (recording, playing) = (self.engine.transport.recording, self.engine.transport.playing);
                // The input of the same device can have asked in this frame too, before
                // `watch_input` looks.
                let input_asked = self.recorder.as_ref().is_some_and(soundcraft_playback::record::Recorder::reset_requested);
                self.output_reset(&cause, recording, playing, input_asked);
                self.keep_fallback_news();
                return;
            }
        };
        let (recording, playing) = (self.engine.transport.recording, self.engine.transport.playing);
        let watched = then == BACK_WHEN_BACK;
        // Reported once per event (`Player::trouble`), so this is no spam.
        log::warn!(
            "audio output trouble: {trouble:?} on “{name}” at {rate} Hz while {}: {cause}{}",
            doing(recording, playing),
            if trouble == OutputTrouble::ClockTooSlow { " (under half the device rate's frames in 2 s)" } else { "" }
        );
        if recording || playing {
            self.stop_play();
        }
        let status = output_status(recording, playing, &cause, crate::localization::text(then));
        if watched {
            // The input shares the failed device (ASIO: its driver): both close, the choice stays,
            // and the device is tried again until it runs.
            self.stop_and_watch(name, cause, status, recording, true);
        } else {
            self.show_device_problem(status, Side::Output);
        }
    }

    /// Whether a take still records from the input: while recording, and through a punch's tail
    /// after the transport stopped (see `poll_take_tail`).
    pub(super) fn takes_input(&self) -> bool {
        self.engine.transport.recording || self.take_tail.is_some()
    }

    /// Do a reopen pending after a device reset (see `reopen_after_reset`) now, and say how it
    /// went. Whether there was one. An input that asked is opened again here when it did not open
    /// with the output (WASAPI, or input and output on two devices): it was open before the reset.
    pub(super) fn reopen_if_pending(&mut self) -> bool {
        let Some((cause, input)) = self.reopen_pending.take() else { return false };
        let name = self.player.as_ref().filter(|p| !p.silent).map(|p| p.device_name.clone());
        self.reopen_devices(true);
        // The chosen device is gone: the status line already says it is waited for.
        if self.awaiting.is_some() {
            return true;
        }
        let silent = self.player.as_ref().is_none_or(|p| p.silent);
        // Listed, but no output started (a driver still restarting after its reset): waited for
        // as a reopen that did not run, and tried again with the backoff, as the devices that went
        // away are (`not_running_yet`).
        if silent {
            let name = self.ui.audio.output.clone().or(name).unwrap_or_else(|| cause.clone());
            log::warn!("audio device “{name}” is listed but did not start after its reset: SoundCraft keeps it chosen and tries again");
            let status = reset_reopen_status(&cause, input, true, false);
            let mut s = StoppedDevice::new(cause, status);
            s.reopens = 1;
            let since = self.clock_now();
            self.not_running_yet(name, since, s);
            return true;
        }
        if input && !silent && self.recorder.is_none() {
            self.ensure_input();
            if self.recorder_failed {
                // `ensure_input` said why the input did not open.
                return true;
            }
        }
        let input_open = self.recorder.is_some();
        let status = reset_reopen_status(&cause, input, silent, input_open);
        if silent {
            self.show_device_problem(status, Side::Output);
        } else if input && !input_open {
            self.show_device_problem(status, Side::Input);
        } else if let Some(note) = self.signal.recent_note(self.clock_now()) {
            // The reset that answers the reopen of a rate fallback is part of it: its news stays.
            self.device_problem = None;
            self.ui.status = note;
        } else {
            self.say_reset_reopened(status);
        }
        true
    }

    /// Say that the reopen after a reset went well (`status`): at once when no input opened with
    /// it (the output's open is all there is to tell) or the input delivers a signal already;
    /// otherwise once the input delivers (`watch_signal`), and not at all when it is not to be
    /// said (`reset_news_due`). Windows, ASIO4ALL launched with the TASCAM Model 12 unplugged: the
    /// driver asked for a reset 95 ms after the open, and "asked to be reopened. SoundCraft
    /// reopened it." showed at 0.65 s, read as the device working, before the status said the
    /// interface was not connected.
    fn say_reset_reopened(&mut self, status: String) {
        if self.recorder.as_ref().is_none_or(|r| r.signal() == soundcraft_playback::record::InputSignal::Heard) {
            self.device_problem = None;
            self.show_recovered(status);
            return;
        }
        if self.device_problem.take().is_some_and(|(shown, _)| shown == self.ui.status) {
            self.ui.status.clear();
        }
        self.signal.reset_news = self.reset_news_due().then_some(status);
    }

    /// Whether the news that a reopen after a reset went well is still to be said once the input
    /// delivers: not when the interface known to be behind the device is away (its silence names
    /// it, `input_silent`), nor after the reopen an endpoint arrival made (that one says the
    /// device is back, `watch_interface`).
    fn reset_news_due(&self) -> bool {
        let name = self.player.as_ref().map(|p| p.device_name.clone()).unwrap_or_default();
        self.iface.arrival_reopen.is_none() && !(self.on_asio() && self.interface_absent(&name).is_some())
    }

    /// A device reset read in this frame reopens the devices on the next one (see
    /// `reopen_after_reset`). A queued request (`reqs`) that starts the transport would start the
    /// player that reopen replaces, and the reopen would stop it: reopen first, as a Record press
    /// does (`start_recording`).
    pub(super) fn reopen_before_start(&mut self, reqs: &[soundcraft_engine::TransportRequest]) {
        use soundcraft_engine::TransportRequest::{HalfSpeed, Play, PlayFrom, PlaySelection, Record, TogglePlay};
        if self.reopen_pending.is_some() && reqs.iter().any(|r| matches!(r, Play | PlayFrom(_) | TogglePlay | PlaySelection | HalfSpeed | Record)) {
            self.reopen_if_pending();
        }
    }

    /// Show that SoundCraft got a device back by itself (`status`), to leave the status line after
    /// [`RECOVERED_NOTICE_TIME`] (`retire_recovered_notice`).
    fn show_recovered(&mut self, status: String) {
        self.recovered_notice = Some((status.clone(), self.clock_now()));
        self.ui.status = status;
    }

    /// A notice that SoundCraft got a device back by itself is news for a moment: after
    /// [`RECOVERED_NOTICE_TIME`] it leaves the status line, if the line still shows it. Pro Tools
    /// speaks up about its Playback Engine only when it is unavailable (Reference Guide p. 107),
    /// and a device that runs again is no longer a problem to show (see `device_back`).
    fn retire_recovered_notice(&mut self) {
        let Some((_, shown_at)) = &self.recovered_notice else { return };
        if self.clock_now().saturating_duration_since(*shown_at) < RECOVERED_NOTICE_TIME {
            return;
        }
        if self.recovered_notice.take().is_some_and(|(shown, _)| shown == self.ui.status) {
            self.ui.status.clear();
        }
    }

    /// Show a device problem of the input or the output `side` on the status line, to go once
    /// that side opens again.
    fn show_device_problem(&mut self, status: String, side: Side) {
        self.device_problem = Some((status.clone(), side));
        self.ui.status = status;
    }

    /// The `side` (input or output) opened again: a device problem of that side the status line
    /// still shows is no longer true. A problem of the other side, and anything shown since, stay.
    fn device_back(&mut self, side: Side) {
        if self.device_problem.take_if(|(_, of)| *of == side).is_some_and(|(shown, _)| shown == self.ui.status) {
            self.ui.status.clear();
        }
    }

    /// An input opened: a "Cannot record" for want of one that the status line still shows is no
    /// longer true (Windows 11, RME native ASIO: back at 48 kHz from a rate the input had not
    /// opened at, the input recorded but the status line kept "Cannot record: no audio input
    /// device"). Anything shown since stays.
    fn input_back(&mut self) {
        if self.input_problem.take().is_some_and(|shown| shown == self.ui.status) {
            self.ui.status.clear();
        }
    }

    /// The device asked for its stream to be rebuilt (cpal's `StreamInvalidated` on any audio
    /// system, for example an ASIO driver's reset request after its buffer size changed in the
    /// driver's own settings); the `input` stream reported it, or the output. Stop the transport,
    /// keeping a take in progress up to here, and reopen the device on the next frame, as
    /// Reconnect audio device does, so that the other stream of the same device, reporting its
    /// reset in this frame, joins the one reopen. Says what happens next. `input` is also given
    /// for an output reset when the input asked in the same frame (see `output_reset`).
    ///
    /// The reopen itself can make the device ask again: ASIO4ALL asks about 95 ms after an open
    /// (on the input stream when the input opened first), and Core Audio asked 1.1 s after a
    /// reopen that changed the rate. That reset is reopened too. A device that asks again after
    /// [`AUTO_REOPEN_LIMIT`] automatic reopens within [`AUTO_REOPEN_GAP`] is left to the user, so a
    /// driver that keeps resetting cannot keep the app reopening it. A user's open (Apply,
    /// Reconnect) starts the count again.
    fn reopen_after_reset(&mut self, cause: &str, input: bool) -> String {
        let now = self.clock_now();
        let after_own_open = follows_own_open(self.opened_at, self.reset_since_open, now);
        self.reset_since_open = true;
        // Only the reset that answers the fallback's own reopen is part of the fallback's news
        // (`keep_fallback_news`); a later one is the device's own, and what it stopped is said.
        // So is a recording it stops, even inside that window: the take was cut, which the
        // fallback's news does not say.
        if !after_own_open || self.engine.transport.recording {
            self.signal.note = None;
        }
        let (recording, playing) = (self.engine.transport.recording, self.is_playing());
        if recording || playing {
            // Said again if the reopen finds the device gone (`wait_for_device`).
            self.reset_stopped = Some((recording, playing));
            self.stop_play();
        }
        // The take still taking in its tail keeps what the input gave it before the reset. An
        // input that reset gives it nothing more: no wait then.
        if input {
            self.end_take_tail();
        } else {
            self.settle_take_tail();
        }
        // The input of a resetting device is gone too; it opens again, first, with the reopened
        // devices (`reopen_audio`).
        self.recorder = None;
        self.recorder_failed = true;
        if self.reopen_pending.is_some() {
            return crate::localization::text("SoundCraft reopens it in a moment.").to_string();
        }
        self.auto_reopens.retain(|t| now.saturating_duration_since(*t) < AUTO_REOPEN_GAP);
        let since_open = self.opened_at.map_or(String::from("never opened"), |t| {
            format!("{} ms after SoundCraft opened the devices", now.saturating_duration_since(t).as_millis())
        });
        let stream = if input { "input" } else { "output" };
        if may_reopen(&self.auto_reopens, now) {
            self.auto_reopens.push(now);
            log::info!(
                "audio device reset: {cause} (on the {stream}, {since_open}{}); reopening the devices on the next frame (automatic reopen {} of at most {AUTO_REOPEN_LIMIT} within {AUTO_REOPEN_GAP:?})",
                if after_own_open { ", the driver answering that open" } else { "" },
                self.auto_reopens.len()
            );
            self.reopen_pending = Some((cause.to_string(), input));
            crate::localization::text("SoundCraft reopens it in a moment.").to_string()
        } else {
            log::warn!(
                "audio device reset: {cause} (on the {stream}, {since_open}); left to the user (it asked again after {AUTO_REOPEN_LIMIT} automatic reopens within {AUTO_REOPEN_GAP:?})"
            );
            crate::localized_format!(
                "It kept asking after SoundCraft reopened it {n} times. Use Reconnect audio device in Setup › Playback Engine.",
                n = AUTO_REOPEN_LIMIT
            )
        }
    }

    /// The output asked to be reopened (`cause`), while `recording` and `playing` were as given;
    /// `input_asked`: the open input asked in the same frame, before `watch_input` read it. That
    /// input gives a take in its tail nothing more, so the reset is acted on as the input's
    /// (`reopen_after_reset`): the tail is not waited out, and the reopen opens the input again.
    fn output_reset(&mut self, cause: &str, recording: bool, playing: bool, input_asked: bool) {
        let then = self.reopen_after_reset(cause, input_asked);
        self.show_device_problem(output_status(recording, playing, cause, &then), Side::Output);
    }

    /// Stop recording, keeping the take, when the input device or the disk fails, and say as soon
    /// as a slow disk loses input. An input that asked for its stream to be rebuilt is reopened
    /// with the output (`reopen_after_reset`).
    pub(super) fn watch_input(&mut self) {
        let recording = self.engine.transport.recording;
        let Some(r) = &mut self.recorder else { return };
        while let Some(trim) = r.monitor.take_trim() {
            log_monitor_trim(trim);
        }
        let Some(trouble) = r.trouble() else {
            let lost = r.lost_ms();
            if recording && lost > self.lost_shown {
                self.lost_shown = lost;
                self.ui.status = crate::localized_format!("The disk is too slow: this take has lost {lost} ms of input so far.", lost = lost);
            }
            return;
        };
        self.input_trouble(trouble, recording);
    }

    /// Act on the input's `trouble` and say so on the status line (see `watch_input`). An input
    /// stream's reset (an ASIO driver's reset request lands there when the input opened first)
    /// reopens the devices on the next frame, as one on the output does.
    fn input_trouble(&mut self, trouble: Trouble, recording: bool) {
        // Read before the input closes: the WARNs name it, its rate, and what the transport did.
        let (name, rate) = self.recorder.as_ref().map(|r| (r.device_name.clone(), r.sample_rate)).unwrap_or_default();
        let playing = self.is_playing();
        // Stop first in every case: stopping finishes the take with the recorder still open.
        let then = match &trouble {
            Trouble::Reset(what) => self.reopen_after_reset(what, true),
            Trouble::Device(what) => {
                // Reported once: the input closes here until Reconnect.
                log::warn!("{}", input_device_warning(what, &name, rate, recording, playing));
                if recording {
                    self.stop_play();
                }
                // The input is gone: the take keeps what it took in, with no wait for the rest.
                self.end_take_tail();
                self.recorder = None;
                self.recorder_failed = true;
                crate::localization::text("Reconnect it, then use Reconnect audio device in Setup › Playback Engine.").to_string()
            }
            Trouble::Disk(what) => {
                log::warn!("{}", input_disk_warning(what, &name, rate, recording, playing));
                if recording {
                    self.stop_play();
                }
                self.ui.status = input_status(recording, what, crate::localization::text("Check the disk, then record again."));
                return;
            }
        };
        let reset = matches!(trouble, Trouble::Reset(_));
        let (Trouble::Reset(what) | Trouble::Device(what) | Trouble::Disk(what)) = trouble;
        self.show_device_problem(input_status(recording, &what, &then), Side::Input);
        if reset {
            self.keep_fallback_news();
        }
    }

    /// A reset that the reopen of a rate fallback brings, reopened on the next frame, is part of
    /// that fallback: the status line keeps saying why the rate changed rather than flashing the
    /// reset for a frame (see `SignalWatch::recent_note`).
    fn keep_fallback_news(&mut self) {
        if self.reopen_pending.is_some()
            && let Some(note) = self.signal.recent_note(self.clock_now())
        {
            self.device_problem = None;
            self.ui.status = note;
        }
    }

    /// Reopen the audio devices, keeping a take in progress (Setup › Playback Engine › Reconnect
    /// audio device). A user's reopen ends the guard against a device that keeps resetting
    /// (`reopen_after_reset`).
    pub fn reconnect_audio(&mut self) {
        let cfg = self.ui.audio.clone();
        self.signal.user_open(&cfg);
        // The device that opens now is not the one an endpoint arrival reopened.
        self.iface.arrival_reopen = None;
        self.auto_reopens.clear();
        self.reopen_devices(false);
    }

    /// Reopen the audio devices, keeping a take in progress: Reconnect, and (`automatic`) the
    /// reopen after a device reset, a rate fallback, or a chosen device's return.
    fn reopen_devices(&mut self, automatic: bool) {
        // A reopen pending after a device reset is done now.
        self.reopen_pending = None;
        if self.is_playing() || self.engine.transport.recording {
            self.stop_play();
        }
        self.settle_take_tail();
        self.note_heard();
        self.reopen_audio(automatic);
    }

    /// Close the open audio devices and open those of `ui.audio`, input first (see
    /// [`Self::open_audio_devices`]), keeping the transport position: Apply, Reconnect, and the
    /// automatic reopens all come here.
    ///
    /// An `automatic` reopen never puts another device in place of the one the user chose: when
    /// that device (or its audio system) is missing, as when an interface is unplugged and its
    /// driver asks for a reset, SoundCraft keeps the choice, runs the silent clock, says so, and
    /// reopens the device when it is back (`watch_device_return`). Pro Tools keeps unavailable
    /// hardware as inactive rather than replacing it (Reference Guide p. 58) and leaves the choice
    /// of another Playback Engine to the user (p. 107). A user's open (Apply, Reconnect) still
    /// falls back to the default device, and says which device opened.
    fn reopen_audio(&mut self, automatic: bool) {
        let at = self.close_audio();
        self.signal_measured_anew();
        // A probe for a device that went away must be done before the devices open: on ASIO the
        // driver it loads would keep the chosen one from loading.
        let away = self.awaiting.take();
        let mut stopped = None;
        if let Some(mut away) = away {
            if let Some(probe) = away.probe.take() {
                let _ = probe.join();
            }
            // Whether it went away or stopped providing audio, a device waited for is back only
            // once its reopen proves it (`watch_device_return`).
            if automatic {
                let status = self.device_problem.as_ref().map_or_else(|| disconnected_status(&away.name, None), |(shown, _)| shown.clone());
                let cause = format!("“{}” {}", away.name, crate::localization::text("is disconnected"));
                let mut s = away.stopped.take().unwrap_or_else(|| StoppedDevice::new(cause, status));
                s.cut |= away.cut;
                stopped = Some((away.name, away.since, s));
            }
        }
        if automatic && let Some(missing) = (self.find_missing)(&self.ui.audio) {
            // Already waited for: the wait goes on, said once (`wait_for_device` says it first).
            self.wait_for_device(missing, at, stopped.is_none());
            // A device that stopped providing audio and is now not even listed: still waited for
            // as one that stopped, with its status.
            if let Some((_, since, mut s)) = stopped {
                // Not listed now: the next reopen waits for a lookup that finds it.
                s.listed = false;
                self.show_device_problem(s.shown(), Side::Output);
                let now = self.clock_now();
                if let Some(away) = &mut self.awaiting {
                    away.next = now + retry_delay(s.tries);
                    away.since = since;
                    away.stopped = Some(s);
                }
            }
            return;
        }
        // The reset that stopped the transport is answered: the device opens again.
        self.reset_stopped = None;
        let (player, input) = (self.open_devices)(self.engine.session_arc(), &self.ui.audio);
        let other = self.ui.audio.output.clone().filter(|want| !player.silent && *want != player.device_name);
        self.attach_midi(&player);
        player.locate(at);
        let input_opened = input.is_some();
        self.recorder = input;
        self.opened_at = Some(self.clock_now());
        self.reset_since_open = false;
        let started = !player.silent;
        let opened = player.device_name.clone();
        let callbacks = player.callback_count();
        self.player = Some(player);
        if started {
            self.device_back(Side::Output);
        }
        if input_opened {
            self.device_back(Side::Input);
            self.input_back();
        }
        // A device waited for is back only once its reopen runs, and its input, when it delivered
        // a signal before, delivers one again: ASIO4ALL stays listed, opens, and calls back with
        // exact zeros while the interface behind it is unplugged.
        if let Some((name, since, mut s)) = stopped {
            if started && other.is_none() {
                let now = self.clock_now();
                s.check = Some((now, callbacks));
                self.show_device_problem(s.shown(), Side::Output);
                self.awaiting = Some(AwaitDevice { name, next: now, since, probe: None, rerun: false, stopped: Some(s), cut: false });
            } else {
                self.not_running_yet(name, since, s);
            }
            return;
        }
        // The lookup above and the open each find the device: one unplugged between them opens the
        // default device in its place. An automatic reopen puts none in its place: closed again,
        // the chosen one is waited for, as if the lookup had missed it.
        if automatic && let Some(want) = other {
            log::warn!("audio device “{want}” went away as it reopened: “{opened}” opened in its place and is closed again");
            let at = self.close_audio();
            self.wait_for_device(want, at, true);
            return;
        }
        // A user's open that could not have the chosen device says which one it opened instead.
        if let Some(want) = other {
            log::warn!("audio device “{want}” is not available; “{opened}” opened instead");
            self.ui.status = crate::localized_format!(
                "Audio device “{want}” is not available: SoundCraft opened “{opened}” instead. Choose the device again in Setup › Playback Engine once it is connected.",
                want = want,
                opened = opened
            );
        }
    }

    /// Close the open player and input with all their streams, keeping what open plugin editors
    /// changed, and return the transport position. The old streams must be gone before devices
    /// open again: the new input is then the first stream the driver calls back, and an ASIO driver
    /// is loaded once per process, so dropping an old stream after the new ones opened would stop
    /// them too (or reuse a disconnected driver instance). Its plugin editors go with it and are
    /// closed here, on the main thread, or they would stay on screen orphaned.
    fn close_audio(&mut self) -> super::Samples {
        let at = self.position();
        // Keep what open plugin editors changed: the plugins go with the old player.
        self.capture_plugin_states();
        // The device opened next replaces one a device reset would have reopened.
        self.reopen_pending = None;
        if let Some(p) = self.player.take() {
            p.stop();
            p.close_editors();
            drop(p);
        }
        self.recorder = None;
        self.recorder_failed = false;
        // The streams that went silent when an endpoint left are gone (see `watch_interface`).
        self.iface.departure = None;
        at
    }

    /// The chosen device `missing` was not there at an automatic reopen: run the silent clock from
    /// position `at`, keep the choice, open no other device's input either, say so, and look for
    /// the device every [`DEVICE_POLL`] (see `watch_device_return`). The log says it as a WARN once
    /// per device event (`first`): a reopen that finds the device gone again goes on waiting.
    fn wait_for_device(&mut self, missing: String, at: super::Samples, first: bool) {
        let line = format!(
            "audio device “{missing}” is disconnected: SoundCraft keeps it chosen, runs without audio, and looks for it every {DEVICE_POLL:?} to reopen it"
        );
        if first {
            log::warn!("{line}");
        } else {
            log::info!("{line}");
        }
        self.run_without_device(at);
        self.signal.lost = Some(missing.clone());
        let now = self.clock_now();
        let stopped = self.reset_stopped.take();
        let cut = stopped.is_some_and(|(recording, _)| recording);
        self.awaiting =
            Some(AwaitDevice { name: missing.clone(), next: now + DEVICE_POLL, since: now, probe: None, rerun: false, stopped: None, cut });
        self.show_device_problem(disconnected_status(&missing, stopped), Side::Output);
        // What left the endpoint list with it was its interface.
        self.learn_interface(&missing, false, now, LEARN_WINDOW);
    }

    /// The silent clock from position `at` in place of a device that is away, with no input:
    /// `ensure_input` would open the default device's input in its place.
    fn run_without_device(&mut self, at: super::Samples) {
        let player = Player::without_device(self.engine.session_arc());
        self.attach_midi(&player);
        player.locate(at);
        self.player = Some(player);
        self.recorder = None;
        self.recorder_failed = true;
    }

    /// The output device `name` stopped providing audio (its callbacks stopped or ran far too
    /// slow, or it went away), and the transport stopped, keeping a take in progress: close it and
    /// its input, keep the choice, run the silent clock, say so (`status`), and reopen it once it
    /// runs again (`watch_device_return`). Under ASIO4ALL an unplugged interface leaves the driver
    /// listed and the driver stops calling back; the user had to press Reconnect after plugging it
    /// back in. Like a chosen device that went away (`wait_for_device`), it is kept rather than
    /// replaced (Pro Tools Reference Guide p. 58).
    ///
    /// `cause` says what happened ("“ASIO4ALL v2” stopped asking for audio"), `status` all of it;
    /// `cut`: it stopped a recording, which the status says again when the device is back. What
    /// left the endpoint list with it is `learn`ed as its interface (see `learn_interface`).
    /// The caller logs the event's one WARN; this logs what follows.
    fn stop_and_watch(&mut self, name: String, cause: String, status: String, cut: bool, learn: bool) {
        // The take still taking in its tail keeps what the input gave it; the device gives it
        // nothing more, so there is no wait.
        self.end_take_tail();
        let at = self.close_audio();
        let now = self.clock_now();
        if learn {
            self.learn_interface(&name, false, now, LEARN_WINDOW);
        }
        // Say what the wait does as it does it: no reopen while the interface known to be behind
        // it is away (`watch_device_return`).
        match self.interface_absent(&name) {
            Some(interface) => log::info!(
                "audio device “{name}” stopped providing audio: SoundCraft keeps it chosen, runs without audio, and reopens it when an endpoint of its interface “{interface}” is back (no reopen while none is listed)"
            ),
            None => log::info!(
                "audio device “{name}” stopped providing audio: SoundCraft keeps it chosen, runs without audio, and tries to reopen it while the transport is stopped (first in {DEVICE_POLL:?})"
            ),
        }
        self.run_without_device(at);
        self.signal.lost = Some(name.clone());
        let mut stopped = StoppedDevice::new(cause, status.clone());
        stopped.cut = cut;
        self.awaiting =
            Some(AwaitDevice { name, next: now + DEVICE_POLL, since: now, probe: None, rerun: false, stopped: Some(stopped), cut: false });
        self.show_device_problem(status, Side::Output);
    }

    /// A reopen of the device `name` waited for did not prove it back (`s`: its output did not
    /// run, or its input delivered no signal; see [`reopened`]): close it again, run the silent
    /// clock, and try again, each time a little later ([`retry_delay`]).
    ///
    /// After an audio endpoint arrived, the next reopens come soon ([`ARRIVAL_RETRIES`]: at once,
    /// then 1 s, then 2 s on) before the backoff resumes: on Windows, while the first reopen came
    /// 0.2 s, 2.3 s or 3.9 s after the TASCAM Model 12's endpoints came back, ASIO4ALL never drove
    /// it at that reopen, and always at the next. A Record pressed for this reopen (see
    /// `reopen_before_record`) waits through those quick reopens, and is dropped once the backoff
    /// resumes: the device is not back.
    ///
    /// The device opened for this reopen: the next one needs no lookup (`listed`), so it comes
    /// when it is said to.
    fn not_running_yet(&mut self, name: String, since: web_time::Instant, mut s: StoppedDevice) {
        s.check = None;
        s.look = None;
        s.advanced = None;
        s.unknown_from = None;
        s.listed = true;
        let quick = s.quick > 0;
        let delay = s.next_delay();
        if delay.is_zero() {
            log::info!("audio device “{name}” does not run yet after reopen {}; trying again at once", s.reopens);
        } else {
            log::info!("audio device “{name}” does not run yet after reopen {}; trying again in {delay:?}", s.reopens);
        }
        if quick && s.record {
            log::info!("recording: “{name}” does not run yet; the record pass waits for the next reopen");
        } else if std::mem::take(&mut s.record) {
            log::info!("recording: “{name}” does not run yet; the record pass waiting for it does not start");
        }
        if self.is_playing() || self.engine.transport.recording {
            self.stop_play();
        }
        self.settle_take_tail();
        let at = self.close_audio();
        self.run_without_device(at);
        // A Record press still waiting keeps saying so.
        self.show_device_problem(s.shown(), Side::Output);
        let next = self.clock_now() + delay;
        self.awaiting = Some(AwaitDevice { name, next, since, probe: None, rerun: false, stopped: Some(s), cut: false });
    }

    /// While a chosen device is away (`wait_for_device`, `stop_and_watch`), look for it every
    /// [`DEVICE_POLL`] on a thread of its own (a lookup lists the audio system's devices, and on
    /// ASIO loads drivers), and reopen it once it is listed and the transport is stopped. An audio
    /// endpoint that arrived meanwhile (`arrival`, see `watch_interface`) has it looked for at
    /// once: waiting did not help the first reopen after a replug (Windows, ASIO4ALL with a
    /// TASCAM Model 12: it did not run 0.2 s, 2.3 s or 3.9 s after the arrival alike; reopened at
    /// once, it ran, back 0.6 to 1.2 s after the replug), and the quick reopens after it
    /// ([`ARRIVAL_RETRIES`]) are there for one that does not run. After a reopen that did not
    /// run, the next one opens the device without a lookup: it was listed a moment ago, and a
    /// lookup (on ASIO it loads drivers) only put off the reopen said to come "in 1s" to 2.2 s.
    /// While the interface known to be behind it (see `learn_interface`) has no endpoint listed,
    /// it is not reopened: it would open without it. `SoundApp::device_wake` has the frames come
    /// when this is due.
    ///
    /// A reopen is the device back only once it proves it ([`reopened`]): its input delivers a
    /// signal, or its output calls back ([`callbacks_run`] by [`RUN_EARLY`]) and its input,
    /// if it delivered a signal before the device went away, delivers one again; with the
    /// interface known to be behind it away, only its input's signal does. Otherwise it is
    /// closed again and tried again later ([`retry_delay`]), and the status line keeps naming the
    /// device that went away. Windows, ASIO4ALL with a TASCAM Model 12 unplugged while recording:
    /// the driver stayed listed, its reopen called back with exact zeros, and the status said "is
    /// back"; plugging the Model 12 back in then reached nothing. Pro Tools keeps unavailable
    /// hardware as inactive (Reference Guide p. 58) and shows unavailable hardware inputs and
    /// outputs as such (p. 97): a device whose interface is away is not shown as back.
    pub(super) fn watch_device_return(&mut self, arrival: bool) {
        let busy = self.engine.transport.recording || self.is_playing();
        let now = self.clock_now();
        let Some(away) = &self.awaiting else { return };
        let absent = self.interface_absent(&away.name);
        let check = away.stopped.as_ref().and_then(|s| s.check);
        let Some(away) = &mut self.awaiting else { return };
        if arrival {
            log::info!("audio endpoint arrived while “{}” is away: looking for it now", away.name);
            if let Some(s) = &mut away.stopped {
                s.quick = ARRIVAL_RETRIES.len();
            }
            away.next = now;
            // A lookup running across it may not see the device just plugged in: one that does
            // not find it is run again at once, not after the backoff.
            away.rerun |= away.probe.is_some();
        }
        if let Some((since, base)) = check {
            let elapsed = now.saturating_duration_since(since);
            let open = self.player.as_ref().filter(|p| !p.silent);
            // Counted apart from `health`, which a diagnostics reset (`audio.health`) starts afresh.
            let callbacks = open.map_or(0, |p| p.callback_count().saturating_sub(base));
            // The callbacks counted since the open do not say when they came: a burst that
            // stopped counts as many as an output that runs. The output runs only if it also
            // called back within a callback window of now ([`fresh_window`]: two of its buffer
            // periods and a look tick), as seen by a look that followed a recent one
            // ([`RECENT_LOOK`]). A look later than that (a frame held up) cannot tell when the
            // callbacks it sees came: the window then runs from it.
            let window = fresh_window(open.and_then(|p| p.device_buffer_running.or(p.device_buffer)), open.map_or(0, |p| p.device_rate));
            let mut fresh = Fresh::default();
            if let Some(s) = &mut away.stopped {
                let (seen_at, seen) = s.look.unwrap_or((since, 0));
                let recent = now.saturating_duration_since(seen_at) <= RECENT_LOOK;
                if !recent {
                    s.advanced = None;
                    s.unknown_from = Some(now);
                } else if callbacks > seen {
                    s.advanced = Some(now);
                }
                s.look = Some((now, callbacks));
                let within = |t: Option<web_time::Instant>| t.is_some_and(|t| now.saturating_duration_since(t) <= window);
                fresh = Fresh { lately: within(s.advanced), pending: within(s.unknown_from.or(Some(since))) };
            }
            let runs = open.is_some_and(|p| callbacks_run(callbacks, p.device_buffer_running.or(p.device_buffer), p.device_rate, elapsed));
            let starting = open.is_some_and(|p| callbacks_start(callbacks, p.device_buffer_running.or(p.device_buffer), p.device_rate, elapsed));
            let input = self.recorder.as_ref().map(|r| r.signal());
            let system = self.ui.audio.system.clone();
            let heard_before =
                self.recorder.as_ref().is_some_and(|r| self.signal.heard.as_ref().is_some_and(|h| h.system == system && h.device == r.device_name));
            let record = away.stopped.as_ref().is_some_and(|s| s.record);
            // A reopen for a Record press needs no signal (the source may be digital silence),
            // unless the interface behind the device is known to be away.
            let expected = absent.is_some() || (heard_before && !record);
            let verdict = match reopened(elapsed, runs, starting, input, expected) {
                // The interface known to be behind it is away, and no input opened to show
                // otherwise: its output calling back is the driver alone (ASIO4ALL runs without
                // it), not the device back.
                Reopened::Back if input.is_none() && absent.is_some() => Reopened::SilentInput,
                // Back by its output alone: only with a callback within the window. Without one,
                // the window since a look that could not tell is waited out; then the output
                // stopped.
                Reopened::Back if input != Some(soundcraft_playback::record::InputSignal::Heard) && !fresh.lately => {
                    if fresh.pending {
                        Reopened::Checking
                    } else {
                        reopened(elapsed, false, starting, input, expected)
                    }
                }
                verdict => verdict,
            };
            if verdict == Reopened::Checking {
                return;
            }
            let (name, since) = (away.name.clone(), away.since);
            let Some(mut s) = self.awaiting.take().and_then(|a| a.stopped) else { return };
            s.reopens += 1;
            match verdict {
                Reopened::Back => {
                    log::info!("audio device “{name}” runs again after reopen {}: {callbacks} callbacks in {elapsed:?}, input {input:?}", s.reopens);
                    self.device_problem = None;
                    // A recording it cut stays said: "is back" alone would read as nothing lost.
                    // "Is back" alone is news for a moment (`show_recovered`).
                    if s.cut {
                        self.ui.status = crate::localized_format!(
                            "Audio device “{name}” is back. SoundCraft reopened it. The recording stopped when it went away; the take is kept up to there.",
                            name = name
                        );
                    } else {
                        self.show_recovered(crate::localized_format!("Audio device “{name}” is back. SoundCraft reopened it.", name = name));
                    }
                    // What arrived just before it ran again is its interface.
                    self.learn_interface(&name, true, now, LEARN_WINDOW);
                    if s.record {
                        use soundcraft_engine::TransportRequest::{Pause, ResetSession, Stop};
                        // A Stop (or a new session) queued since is the user's last word.
                        if self.engine.transport_requests.iter().any(|r| matches!(r, Stop | Pause | ResetSession)) {
                            log::info!("recording: “{name}” runs again; the record pass waiting for it does not start (stopped since)");
                        } else if self.engine.transport_requests.contains(&soundcraft_engine::TransportRequest::Record) {
                            // Pressed again while the reopen was checked: that press is this one,
                            // and a second Record would punch the pass out in the same frame.
                            log::info!("recording: “{name}” runs again; the record pass waiting for it starts (already asked)");
                        } else {
                            log::info!("recording: “{name}” runs again; the record pass waiting for it starts");
                            self.engine.transport_requests.push(soundcraft_engine::TransportRequest::Record);
                        }
                    }
                }
                Reopened::SilentInput => {
                    // Once per away period: the reopens after it say only that it does not run yet.
                    if !s.warned {
                        s.warned = true;
                        log::warn!(
                            "audio device “{name}” opens again, but its input delivers no signal ({input:?} after {elapsed:?}; {}): the interface behind the driver is still away",
                            match &absent {
                                Some(interface) => format!("the endpoints of its interface “{interface}” are not listed"),
                                None => "it delivered one before the device went away".to_string(),
                            }
                        );
                    }
                    self.not_running_yet(name, since, s);
                }
                Reopened::NotRunning | Reopened::Checking => {
                    log::info!("audio device “{name}” reopen {}: {callbacks} callbacks in {elapsed:?}, input {input:?}", s.reopens);
                    self.not_running_yet(name, since, s);
                }
            }
            return;
        }
        if let Some(probe) = away.probe.take_if(|p| p.is_finished()) {
            let listed = probe.join().unwrap_or(false);
            let rerun = std::mem::take(&mut away.rerun);
            if listed && !busy && absent.is_none() {
                log::info!("audio device “{}” is listed: reopening it", away.name);
                self.reopen_devices(true);
                return;
            }
            away.next = if rerun { now } else { now + away.stopped.as_ref().map_or(DEVICE_POLL, |s| retry_delay(s.tries)) };
        }
        // Its interface away: no lookup until an endpoint of it comes back (an arrival) or the
        // endpoint list cannot tell.
        if away.probe.is_none() && now >= away.next && !busy && absent.is_none() {
            if away.stopped.as_ref().is_some_and(|s| s.listed) {
                log::info!("audio device “{}” was listed at the last reopen: reopening it again", away.name);
                self.reopen_devices(true);
                return;
            }
            let (cfg, find) = (self.ui.audio.clone(), self.find_missing);
            away.probe = std::thread::Builder::new().name("audio device probe".into()).spawn(move || find(&cfg).is_none()).ok();
        }
    }
}

impl SoundApp {
    /// How soon the next frame is due for a device waited for (see `watch_device_return`), which
    /// only acts on frames: every [`DEVICE_TICK`] while a reopen is checked or a lookup runs, else
    /// when the next lookup or reopen is due. `None` when nothing is due: no device is waited
    /// for, the transport runs, or the interface known to be behind it is away (an arrival, read
    /// on the idle repaint, comes first). Windows, ASIO4ALL with a TASCAM Model 12: on the idle
    /// repaint, once a second, a reopen that did not run was told 1.5 s after it, and the next
    /// reopen, said to come "in 1s", came 2.2 s after that.
    pub(super) fn device_wake(&self) -> Option<std::time::Duration> {
        let away = self.awaiting.as_ref()?;
        if away.probe.is_some() || away.stopped.as_ref().is_some_and(|s| s.check.is_some()) {
            return Some(DEVICE_TICK);
        }
        if self.engine.transport.recording || self.is_playing() || self.interface_absent(&away.name).is_some() {
            return None;
        }
        Some(away.next.saturating_duration_since(self.clock_now()).max(DEVICE_TICK))
    }

    /// Whether the chosen audio system is ASIO, where a driver can wrap other interfaces and stay
    /// open while the one behind it is unplugged (ASIO4ALL).
    fn on_asio(&self) -> bool {
        self.ui.audio.system.as_deref() == Some("ASIO")
    }

    /// The interfaces learned to be behind the device `name` (see `learn_interface`).
    fn interfaces_of(&self, name: &str) -> Option<&[String]> {
        self.ui.audio_interface.as_ref().filter(|i| i.device == name && !i.interfaces.is_empty()).map(|i| i.interfaces.as_slice())
    }

    /// The interface behind the device `name`, by name, when it is known and none of its endpoints
    /// is listed now. `None` when it is listed, not known, or the endpoint list cannot be read.
    fn interface_absent(&self, name: &str) -> Option<String> {
        let known = self.interfaces_of(name)?;
        let list = self.endpoints.as_ref()?.list()?;
        let listed = list.iter().any(|e| known.contains(&soundcraft_playback::endpoints::interface_name(e)));
        (!listed).then(|| known.join(", "))
    }

    /// The interfaces whose endpoints left (or `arrived`) within `within` of `at`, when the device
    /// `name` went away (or ran again), are the interface behind it: kept with the
    /// preferences, per machine, so a later launch without it can say so (`input_silent`). ASIO
    /// only: there a driver can wrap other interfaces (ASIO4ALL), whose endpoints are the only
    /// sign of them. Nothing is learned when nothing changed around then.
    ///
    /// The heuristic: ASIO4ALL's own choice of devices is in its panel and the registry, which
    /// SoundCraft does not read; the endpoint list is public and changes when an interface is
    /// plugged or unplugged. An unrelated device plugged or unplugged within the same seconds is
    /// learned too: then the interface is taken to be away only once none of them is listed.
    ///
    /// `within` is how close: [`LEARN_WINDOW`] around a loss or a return told otherwise; nothing
    /// (`Duration::ZERO`) for the departure the input went silent with, which is known exactly.
    /// Whether it learned something new.
    fn learn_interface(&mut self, name: &str, arrived: bool, at: web_time::Instant, within: std::time::Duration) -> bool {
        if !self.on_asio() {
            return false;
        }
        let seen = if arrived { &self.iface.arrived } else { &self.iface.left };
        let near = |t: &web_time::Instant| t.saturating_duration_since(at).max(at.saturating_duration_since(*t)) <= within;
        let mut found: Vec<String> = seen.iter().filter(|(_, t)| near(t)).map(|(i, _)| i.clone()).collect();
        found.sort();
        found.dedup();
        // What is known and changed with it again stays: a wider look also takes in a device
        // plugged or unplugged nearby.
        let agrees = self.interfaces_of(name).is_some_and(|known| known.iter().all(|i| found.contains(i)) && (!within.is_zero() || known == found));
        if found.is_empty() || agrees {
            return false;
        }
        log::info!(
            "audio device “{name}”: its interface is “{}” (its endpoints {} the system's list with it)",
            found.join(", "),
            if arrived { "came back to" } else { "left" }
        );
        self.ui.audio_interface = Some(crate::AudioInterface { device: name.to_string(), interfaces: found });
        true
    }

    /// Read the system's audio endpoints (on ASIO, and while a device is waited for) and act on
    /// what changed, whatever the transport does. Whether an endpoint arrived.
    ///
    /// Windows, ASIO4ALL with a TASCAM Model 12: unplugged while stopped, or right after launch
    /// with nothing armed, the driver stopped calling back or called back with exact zeros, and
    /// nothing noticed; plugged back in, nothing reopened it; the first Record recorded zeros.
    /// The endpoints of the Model 12 leave the list and come back with it. So, while the device is
    /// open:
    /// - An endpoint of the interface known to be behind it (`learn_interface`) leaves, and none of
    ///   that interface's is listed: the device is kept, closed and waited for as one that stopped
    ///   (`interface_lost`).
    /// - An endpoint of an interface not known (or one of the known interface's while another of
    ///   it stays listed) leaves, and the input, which delivered a signal just before
    ///   ([`LIVE_BEFORE`]), delivers only exact zeros for a second within [`CONFIRM`]: the same,
    ///   and that interface is learned. Otherwise it is remembered until the input delivers a
    ///   signal more than [`CONFIRM`] of its frames after it (frames, so an input that stopped
    ///   calling back is no signal), so a Record press reopens first (`reopen_before_record`).
    /// - Such an endpoint comes back while that is remembered: the device stayed open through an
    ///   unplug and replug nothing else told (Windows hands-on S2b: 1.8 s, while stopped), and
    ///   is not trusted to run; the next Record reopens it first.
    /// - An endpoint arrives while the transport is stopped and the input delivers nothing (only
    ///   exact zeros, or no signal since it opened): the devices are reopened, so a driver that
    ///   opened without its interface (a launch with it unplugged) gets it; once the input
    ///   delivers, the device is said to be back and what arrived is learned.
    ///
    /// A device that stops calling back is told by the output itself (`Player::trouble`).
    fn watch_interface(&mut self) -> bool {
        use soundcraft_playback::endpoints::{EndpointChange, interface_name};
        if self.awaiting.is_none() && !self.on_asio() {
            self.endpoints = None;
            self.iface = InterfaceWatch::default();
            return false;
        }
        if self.endpoints.is_none() {
            self.endpoints = (self.watch_endpoints)();
        }
        let now = self.clock_now();
        let Some(watch) = &mut self.endpoints else { return false };
        let (mut left, mut arrived) = (Vec::new(), Vec::new());
        for change in watch.changes() {
            match change {
                EndpointChange::Left(e) => left.push(interface_name(&e)),
                EndpointChange::Arrived(e) => arrived.push(interface_name(&e)),
            }
        }
        let recent = |t: &web_time::Instant| now.saturating_duration_since(*t) <= LEARN_WINDOW;
        self.iface.left.retain(|(_, t)| recent(t));
        self.iface.arrived.retain(|(_, t)| recent(t));
        self.iface.left.extend(left.iter().map(|i| (i.clone(), now)));
        self.iface.arrived.extend(arrived.iter().map(|i| (i.clone(), now)));
        if !left.is_empty() {
            log::info!("audio endpoints left: {}", left.join(", "));
        }
        if !arrived.is_empty() {
            log::info!("audio endpoints arrived: {}", arrived.join(", "));
        }
        if let Some(away) = &self.awaiting {
            // Its interface left the list just after the device went away.
            if !left.is_empty() && now.saturating_duration_since(away.since) <= LEARN_WINDOW {
                let (name, since) = (away.name.clone(), away.since);
                if self.learn_interface(&name, false, since, LEARN_WINDOW)
                    && let Some(interface) = self.interface_absent(&name)
                {
                    log::info!(
                        "audio device “{name}”: no reopen while its interface “{interface}” is away; it is reopened when an endpoint of it is back"
                    );
                }
            }
            // Its interface left while a reopen is checked: an input signal seen so far may be
            // from before, and is not the device back. The reopen is closed, and the next comes
            // when the interface is back.
            if !left.is_empty()
                && self.awaiting.as_ref().and_then(|a| a.stopped.as_ref()).is_some_and(|s| s.check.is_some())
                && let Some(name) = self.awaiting.as_ref().map(|a| a.name.clone())
                && let Some(interface) = self.interface_absent(&name)
                && let Some(away) = self.awaiting.take()
                && let Some(mut s) = away.stopped
            {
                s.reopens += 1;
                log::info!("audio device “{name}”: its interface “{interface}” left while reopen {} was checked; not back", s.reopens);
                self.not_running_yet(name, away.since, s);
            }
            return !arrived.is_empty();
        }
        if !self.on_asio() {
            return false;
        }
        let Some(p) = self.player.as_ref().filter(|p| !p.silent && !p.awaiting_asio_output()) else { return false };
        let name = p.device_name.clone();
        let quiet = self.recorder.as_ref().and_then(|r| r.quiet_for());
        // An arrival reopened the devices: once the input delivers, the device is back, and what
        // arrived is the interface.
        if let Some(at) = self.iface.arrival_reopen {
            let since = now.saturating_duration_since(at);
            if quiet.is_some_and(|q| q < soundcraft_playback::record::SILENT_AFTER) {
                self.iface.arrival_reopen = None;
                log::info!("audio device “{name}” delivers a signal {since:?} after the reopen for an endpoint arrival: it is back");
                self.signal.reset_news = None;
                self.device_problem = None;
                self.show_recovered(crate::localized_format!("Audio device “{name}” is back. SoundCraft reopened it.", name = name));
                if since <= LEARN_WINDOW {
                    self.learn_interface(&name, true, at, LEARN_WINDOW);
                }
            } else if since > ARRIVAL_BACK {
                self.iface.arrival_reopen = None;
            }
        }
        let known = self.interfaces_of(&name).map(<[String]>::to_vec);
        if let Some(known) = &known
            && left.iter().any(|i| known.contains(i))
            && let Some(interface) = self.interface_absent(&name)
        {
            self.interface_lost(name, interface);
            return false;
        }
        // Not known: any endpoint may be the device's. Known: only its own.
        let its = |list: &[String]| known.as_ref().map_or(!list.is_empty(), |k| list.iter().any(|i| k.contains(i)));
        if its(&left) {
            let frames = self.recorder.as_ref().map(soundcraft_playback::record::Recorder::input_frames);
            self.iface.departure = Some(Departure { at: now, frames, arrived: None });
        }
        if its(&arrived)
            && let Some(d) = &mut self.iface.departure
            && d.arrived.is_none()
        {
            d.arrived = Some(now);
            log::info!(
                "audio endpoints came back after one left while “{name}” was open: not trusted to run until its input delivers a signal; a Record press reopens it first"
            );
        }
        if let Some(d) = self.iface.departure {
            let at = d.at;
            // When the input last delivered a signal, if it ever did.
            let last = quiet.map(|q| now.checked_sub(q).unwrap_or(now));
            let went_with_it = last.is_some_and(|l| l + LIVE_BEFORE >= at && l <= at + CONFIRM)
                && quiet.is_some_and(|q| q >= soundcraft_playback::record::SILENT_AFTER);
            if went_with_it {
                self.iface.departure = None;
                self.learn_interface(&name, false, at, std::time::Duration::ZERO);
                let interface = self.interfaces_of(&name).map_or_else(String::new, |i| i.join(", "));
                self.interface_lost(name, interface);
                return false;
            }
            // A signal more than CONFIRM of input after it: whatever left was not this device's,
            // or it is back. Counted in the input's frames, so an input that stopped calling back
            // (its last signal standing still) does not pass for one that delivers.
            let after = self.recorder.as_ref().and_then(|r| {
                let confirm = u64::from(r.sample_rate) * CONFIRM.as_secs();
                r.signal_frames().zip(d.frames).map(|(signal, then)| signal > then + confirm)
            });
            if after == Some(true) {
                self.iface.departure = None;
            }
        }
        let busy = self.engine.transport.recording || self.is_playing();
        let ours = known.as_ref().is_none_or(|k| arrived.iter().any(|i| k.contains(i)));
        let nothing = self.recorder.as_ref().is_some_and(|_| quiet.is_none_or(|q| q >= soundcraft_playback::record::SILENT_AFTER));
        let settled = self.opened_at.is_none_or(|t| now.saturating_duration_since(t) >= FRESH_OPEN);
        if !arrived.is_empty() && ours && nothing && settled && !busy {
            log::info!("audio endpoint arrived while the input of “{name}” delivers no signal: reopening the devices");
            self.reopen_devices(true);
            self.iface.arrival_reopen = Some(now);
        }
        false
    }

    /// The interface `interface` behind the open device `name` left the endpoint list (see
    /// `watch_interface`): stop the transport, keeping a take in progress, and keep the device,
    /// closed and waited for as one that stopped providing audio (`stop_and_watch`). An empty
    /// `interface` is one not known by name.
    fn interface_lost(&mut self, name: String, interface: String) {
        let (recording, playing) = (self.engine.transport.recording, self.is_playing());
        log::warn!(
            "audio device “{name}”: the endpoints of its interface “{interface}” left the system's list while {}; SoundCraft keeps it chosen and reopens it when they are back",
            doing(recording, playing)
        );
        if recording || playing {
            self.stop_play();
        }
        let cause = interface_cause(&name, &interface);
        let status = interface_status(&name, &interface, recording, playing);
        self.stop_and_watch(name, cause, status, recording, true);
    }

    /// Drop a Record press waiting for the device's reopen (see `reopen_before_record`): the user
    /// pressed Stop or Pause, or the document it was pressed in is gone. The status line no longer
    /// says that recording starts.
    pub(super) fn drop_waiting_record(&mut self) {
        let Some(away) = &mut self.awaiting else { return };
        let Some(s) = &mut away.stopped else { return };
        if !std::mem::take(&mut s.record) {
            return;
        }
        log::info!("recording: the record pass waiting for “{}” is dropped (stopped, or the session was replaced)", away.name);
        let shown = s.shown();
        if self.device_problem.as_ref().is_some_and(|(status, _)| *status == self.ui.status) {
            self.show_device_problem(shown, Side::Output);
        }
    }

    /// Record pressed with audio tracks armed (see `start_recording`): whether the pass waits for
    /// the device to be reopened first. A pass started on a device that does not run records
    /// exact zeros: on Windows, ASIO4ALL with a TASCAM Model 12 unplugged and plugged back in while
    /// stopped recorded 6 s of zeros on the first Record. Pro Tools stops on errors of its audio
    /// engine during playback and recording unless told to ignore them (Reference Guide p. 118):
    /// SoundCraft does not start a pass on a device that has not shown it runs.
    ///
    /// - A device waited for, or open, whose interface is known to be away: the press says so and
    ///   records nothing.
    /// - A device waited for as one that stopped: it is reopened now, and the pass starts once
    ///   the reopen proves it (`watch_device_return`), unless Stop, Pause or a new session
    ///   dropped the press since (`drop_waiting_record`).
    /// - An open output that has not called back for [`DEAD_AT_RECORD`], an input that went to
    ///   exact zeros after an endpoint left, or a device whose endpoint left and came back while
    ///   it stayed open with no signal since (`watch_interface`): closed, reopened, and the pass
    ///   starts once it runs. Windows hands-on (S2b): the Model 12 unplugged and plugged back in
    ///   within 1.8 s while stopped; Record pressed just after started on the dying stream with
    ///   the status empty, and the output's clock check cut the take at 0.877 s.
    ///
    /// Not while playing (a punch in on the fly): the output runs, its own watch tells a stop.
    pub(super) fn reopen_before_record(&mut self) -> bool {
        // A punch in on the fly, on an open device whose known interface is away (ASIO4ALL plays
        // on without it): nothing to record from, as from stop. The checks that reopen first
        // stay for a stopped transport, so a device that runs punches in without a reopen.
        if self.is_playing() {
            if let Some(p) = self.player.as_ref().filter(|p| !p.silent && self.on_asio()) {
                let name = p.device_name.clone();
                if let Some(interface) = self.interface_absent(&name) {
                    log::info!("recording: the interface “{interface}” behind “{name}” is away; nothing to record from");
                    self.ui.status = crate::localized_format!("Cannot record: {err}", err = interface_cause(&name, &interface));
                    return true;
                }
            }
            return false;
        }
        let now = self.clock_now();
        if let Some(away) = &self.awaiting {
            let name = away.name.clone();
            if let Some(interface) = self.interface_absent(&name) {
                log::info!("recording: the interface “{interface}” behind “{name}” is away; nothing to record from");
                self.ui.status = crate::localized_format!("Cannot record: {err}", err = interface_cause(&name, &interface));
                return true;
            }
            let Some(away) = &mut self.awaiting else { return false };
            let Some(s) = &mut away.stopped else { return false };
            s.record = true;
            if s.check.is_none() {
                away.next = now;
            }
            let shown = s.shown();
            self.show_device_problem(shown, Side::Output);
            return true;
        }
        let Some(p) = self.player.as_ref().filter(|p| !p.silent) else { return false };
        let name = p.device_name.clone();
        // Open, but the interface known to be behind it is away (ASIO4ALL opened at launch without
        // it, before its input has shown a second of zeros): nothing to record from, as while it
        // is waited for.
        if self.on_asio()
            && let Some(interface) = self.interface_absent(&name)
        {
            log::info!("recording: the interface “{interface}” behind “{name}” is away; nothing to record from");
            self.ui.status = crate::localized_format!("Cannot record: {err}", err = interface_cause(&name, &interface));
            return true;
        }
        // The web has no device stream to watch.
        #[cfg(not(target_arch = "wasm32"))]
        let dead = p.no_callbacks_for(now).filter(|q| *q >= DEAD_AT_RECORD);
        #[cfg(target_arch = "wasm32")]
        let dead: Option<std::time::Duration> = None;
        let quiet = self.recorder.as_ref().and_then(|r| r.quiet_for()).filter(|q| *q >= soundcraft_playback::record::SILENT_AFTER);
        let went_silent = self.iface.departure.is_some() && quiet.is_some();
        let replugged = self.iface.departure.and_then(|d| d.arrived);
        if dead.is_none() && !went_silent && replugged.is_none() {
            return false;
        }
        let interface = self.interfaces_of(&name).map(|i| i.join(", "));
        let cause = if dead.is_some() {
            format!("“{name}” {}", crate::localization::text("stopped asking for audio"))
        } else if went_silent {
            format!("“{name}” {}", crate::localization::text("went silent"))
        } else {
            replugged_cause(&name, interface.as_deref())
        };
        log::warn!(
            "recording: “{name}” {}; reopening it before the record pass starts",
            match (dead, went_silent) {
                (Some(d), _) => format!("has not called back for {d:?}"),
                (None, true) => format!("delivered only exact zeros for {quiet:?} after an audio endpoint left"),
                (None, false) => "stayed open while an audio endpoint left and came back, with no signal since".to_string(),
            }
        );
        let status = output_status(false, false, &cause, crate::localization::text(REOPEN_THEN_RECORD));
        // Only what was seen to stop tells what its interface is: a replug may be another device's.
        self.stop_and_watch(name, cause, status, false, dead.is_some() || went_silent);
        if let Some(away) = &mut self.awaiting {
            away.next = now;
            if let Some(s) = &mut away.stopped {
                s.record = true;
                // The first reopen after a replug may not run under ASIO4ALL: the quick reopens
                // after it ([`ARRIVAL_RETRIES`]) keep the press waiting.
                if replugged.is_some() {
                    s.quick = ARRIVAL_RETRIES.len();
                }
            }
        }
        true
    }
}

/// What happened when the interface `interface` behind the device `name` went away; `interface`
/// empty when it is not known by name.
fn interface_cause(name: &str, interface: &str) -> String {
    if interface.is_empty() {
        format!("“{name}” {}", crate::localization::text("lost the interface behind it"))
    } else {
        crate::localized_format!("the interface “{interface}” behind “{name}” is not connected", interface = interface, name = name)
    }
}

/// What happened when an endpoint left and came back while the device `name` stayed open (see
/// `SoundApp::reopen_before_record`): its `interface` when it is known.
fn replugged_cause(name: &str, interface: Option<&str>) -> String {
    match interface {
        Some(interface) => crate::localized_format!(
            "the interface “{interface}” behind “{name}” was unplugged and plugged back in",
            interface = interface,
            name = name
        ),
        None => crate::localized_format!("an audio interface was unplugged and plugged back in while “{name}” was open", name = name),
    }
}

/// The status line when the interface behind the device `name` is away (see
/// `SoundApp::interface_lost`), by what the transport was doing.
fn interface_status(name: &str, interface: &str, recording: bool, playing: bool) -> String {
    if !(recording || playing) && !interface.is_empty() {
        return crate::localized_format!(
            "Audio device “{name}”: its interface “{interface}” is not connected. SoundCraft reopens it when it is back.",
            name = name,
            interface = interface
        );
    }
    output_status(recording, playing, &interface_cause(name, interface), crate::localization::text(BACK_WHEN_BACK))
}

/// How a reopen of a device that went away shows so far (see `SoundApp::watch_device_return`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reopened {
    /// Not told yet.
    Checking,
    Back,
    /// The output does not call back.
    NotRunning,
    /// The output calls back, but the input, which delivered a signal before the device went
    /// away, delivers none.
    SilentInput,
}

/// How a reopen shows `elapsed` after it: whether its output `runs` ([`callbacks_run`]) or is
/// at least `starting` to ([`callbacks_start`]), the signal of its input if one opened, and
/// whether that input delivered a signal before the device went away (`expected`). A signal is
/// the device back at once. Exact zeros from an input that delivered a signal before are a
/// driver that opens with its interface away (ASIO4ALL), and so is such an input that calls back
/// nothing for [`SIGNAL_CHECK`]. An input that never delivered a signal tells nothing either way:
/// the output decides, from [`RUN_EARLY`] on: an output that runs then is back, one not even
/// starting to does not run; one in between has until [`RUN_CHECK`].
fn reopened(
    elapsed: std::time::Duration,
    runs: bool,
    starting: bool,
    input: Option<soundcraft_playback::record::InputSignal>,
    expected: bool,
) -> Reopened {
    use soundcraft_playback::record::InputSignal;
    match input {
        Some(InputSignal::Heard) => return Reopened::Back,
        Some(InputSignal::Silent) if expected => return Reopened::SilentInput,
        _ => {}
    }
    if elapsed < RUN_EARLY {
        return Reopened::Checking;
    }
    if !runs {
        return if starting && elapsed < RUN_CHECK { Reopened::Checking } else { Reopened::NotRunning };
    }
    match input {
        Some(InputSignal::Waiting) if expected && elapsed < SIGNAL_CHECK => Reopened::Checking,
        Some(InputSignal::Waiting) if expected => Reopened::SilentInput,
        _ => Reopened::Back,
    }
}

/// The status line when the chosen device `name` is not there at an automatic reopen, by what
/// the device reset before it stopped (`stopped`: recording, playing). Without it, on Windows
/// the UFX unplugged while recording went straight to "is disconnected", never saying that the recording
/// stopped and the take was kept up to there.
fn disconnected_status(name: &str, stopped: Option<(bool, bool)>) -> String {
    match stopped {
        Some((recording, playing)) if recording || playing => output_status(
            recording,
            playing,
            &format!("“{name}” {}", crate::localization::text("is disconnected")),
            crate::localization::text("SoundCraft reopens it when it is back."),
        ),
        _ => crate::localized_format!("Audio device “{name}” is disconnected. SoundCraft reopens it when it is back.", name = name),
    }
}

/// What the status line says next of a device problem when SoundCraft reopens the device by itself.
const BACK_WHEN_BACK: &str = "SoundCraft reopens it when it is back.";

/// How often a chosen device that went away is looked for (see `SoundApp::watch_device_return`).
const DEVICE_POLL: std::time::Duration = std::time::Duration::from_secs(2);

/// How long a reopen of a device that went away has to show that it calls back, when it started
/// to by [`RUN_EARLY`].
const RUN_CHECK: std::time::Duration = std::time::Duration::from_secs(1);

/// How soon a reopen of a device that went away is told (see [`reopened`]): an output that runs
/// by then is back, one that has not delivered a quarter of its frames ([`callbacks_start`]) does
/// not run. Windows, ASIO4ALL with a TASCAM Model 12: a reopen that ran showed its callbacks and
/// the input's signal 220 to 270 ms after the open; one that did not run was told only after
/// 1.5 s (a whole [`RUN_CHECK`], then the next frame), before the reopen after it.
const RUN_EARLY: std::time::Duration = std::time::Duration::from_millis(500);

/// A look at a reopen's output tells when its new callbacks came only if the look before it was
/// at most this long before (see `SoundApp::watch_device_return`): the looks come every
/// [`DEVICE_TICK`] while a reopen is checked, and a later one is a frame held up.
const RECENT_LOOK: std::time::Duration = RUN_CHECK;

/// How recently a reopen's output must have called back to run: two of its buffer periods
/// (`buffer` frames at `rate`; [`DEVICE_TICK`] when unknown) and a look tick. A device with
/// 4800-frame buffers at 48 kHz calls back every 100 ms, in every other look.
fn fresh_window(buffer: Option<u32>, rate: u32) -> std::time::Duration {
    let period = buffer.filter(|b| *b > 0 && rate > 0).map_or(DEVICE_TICK, |b| std::time::Duration::from_secs_f64(f64::from(b) / f64::from(rate)));
    period * 2 + DEVICE_TICK
}

/// Whether a reopen's output called back within its window (`lately`), and whether a look
/// that could not tell, or the open, is still within it (`pending`).
#[derive(Default)]
struct Fresh {
    lately: bool,
    pending: bool,
}

/// How often the frames come while a reopen is checked or a lookup runs (see
/// `SoundApp::device_wake`): the idle repaint, once a second, put a reopen said to come "in 1s"
/// 2.2 s after the one before it.
const DEVICE_TICK: std::time::Duration = std::time::Duration::from_millis(50);

/// How long after the devices opened an audio endpoint that arrives does not reopen them (see
/// `SoundApp::watch_interface`): the endpoints of an interface plugged in arrive over up to two
/// reads of the list ([`soundcraft_playback::endpoints::POLL`]), and the devices just opened for
/// the first are not reopened for the second.
const FRESH_OPEN: std::time::Duration = std::time::Duration::from_secs(2);

/// How long the input of such a reopen has to call back at all, when it delivered a signal before
/// the device went away: a second of exact zeros is told by the input itself
/// ([`soundcraft_playback::record::SILENT_AFTER`]); this is for an input that does not call back.
const SIGNAL_CHECK: std::time::Duration = std::time::Duration::from_secs(3);

/// How long after the devices were reopened for an endpoint arrival a first signal of the input is
/// still the device back (see `SoundApp::watch_interface`): after it, a signal is the user's
/// source, not news.
const ARRIVAL_BACK: std::time::Duration = std::time::Duration::from_secs(10);

/// The waits before the next reopens after an audio endpoint arrived, before the backoff
/// ([`retry_delay`]) resumes: the first at once (on the next frame), since ASIO4ALL, while the
/// first reopen came 0.2 s to 3.9 s after a TASCAM Model 12 was plugged back in, never drove it at
/// that reopen, and always at the next; then 1 s and 2 s on, for a slower interface.
const ARRIVAL_RETRIES: [std::time::Duration; 3] = [std::time::Duration::ZERO, std::time::Duration::from_secs(1), std::time::Duration::from_secs(2)];

/// How close to a device's loss (or return) an endpoint has to leave (or arrive) to be taken for
/// the interface behind it (see `SoundApp::learn_interface`): the endpoint list is read every
/// second, and a stalled output is told after a few.
const LEARN_WINDOW: std::time::Duration = std::time::Duration::from_secs(5);

/// An input that delivered a signal this long before an endpoint left, and only exact zeros since
/// (for [`soundcraft_playback::record::SILENT_AFTER`]), went silent with it (see
/// `SoundApp::watch_interface`).
const LIVE_BEFORE: std::time::Duration = std::time::Duration::from_secs(2);

/// How long after an endpoint left the input may go silent and still be taken to have gone with
/// it.
const CONFIRM: std::time::Duration = std::time::Duration::from_secs(3);

/// An output that has not called back for this long when Record is pressed is not running: its
/// longest buffer is far shorter (8192 frames at 44.1 kHz, 186 ms).
#[cfg(not(target_arch = "wasm32"))]
const DEAD_AT_RECORD: std::time::Duration = std::time::Duration::from_millis(500);

/// The wait before the next reopen of a device waited for, after `tries` reopens that did not
/// prove it back: [`DEVICE_POLL`], doubling to at most 8 s, so a device that stays away is not
/// reopened (on the UI thread) every 2 s for good, and one plugged back in runs again within about
/// 9 s (sooner when an audio endpoint arrives).
fn retry_delay(tries: u32) -> std::time::Duration {
    DEVICE_POLL * 2u32.pow(tries.min(2))
}

/// Whether an output that called back `callbacks` times within `elapsed` of its open runs: at
/// least half the frames its `rate` asks for in that time, with each callback taken as one
/// `buffer` (when the stream reports none, 2 callbacks). Some ASIO drivers call back now and then
/// after a USB removal (see `callback::asio_clock_slow`): a few callbacks are not a device that runs.
fn callbacks_run(callbacks: u64, buffer: Option<u32>, rate: u32, elapsed: std::time::Duration) -> bool {
    match buffer.filter(|b| *b > 0) {
        Some(b) => callbacks as f64 * f64::from(b) >= f64::from(rate) * elapsed.as_secs_f64() * 0.5 && callbacks >= 2,
        None => callbacks >= 2,
    }
}

/// Whether an output that called back `callbacks` times within `elapsed` of its open is at least
/// starting to run (see [`reopened`]): a quarter of the frames its `rate` asks for in that time
/// (a stream that starts calling back up to three quarters of [`RUN_EARLY`] late still passes), or,
/// when the stream reports no buffer, any callback.
fn callbacks_start(callbacks: u64, buffer: Option<u32>, rate: u32, elapsed: std::time::Duration) -> bool {
    match buffer.filter(|b| *b > 0) {
        Some(b) => callbacks > 0 && callbacks as f64 * f64::from(b) >= f64::from(rate) * elapsed.as_secs_f64() * 0.25,
        None => callbacks > 0,
    }
}

/// A chosen device that went away (see `SoundApp::wait_for_device`) or stopped providing audio
/// (`SoundApp::stop_and_watch`): its name, when to look for it next, the lookup running now, which
/// says whether it is listed, and, once a reopen of it was tried or for one that stopped, how its
/// reopens went.
pub(crate) struct AwaitDevice {
    name: String,
    next: web_time::Instant,
    /// When it went away: what left the endpoint list around then was its interface.
    since: web_time::Instant,
    probe: Option<std::thread::JoinHandle<bool>>,
    /// An audio endpoint arrived while the lookup ran: if it does not find the device, it is run
    /// again at once.
    rerun: bool,
    stopped: Option<StoppedDevice>,
    /// It went away while recording (see `SoundApp::wait_for_device`): said again when it is back.
    cut: bool,
}

/// A device waited for once a reopen of it is tried: one that stopped providing audio
/// (`SoundApp::stop_and_watch`), or one that went away and is listed again. What happened to it
/// (`cause`) and the status that says so, the reopens tried and the backoff they reached
/// (`tries`), the quick reopens still due after an endpoint arrived, and the reopen being checked
/// now (when it opened, and the output's callbacks then); whether its silent input was logged as
/// a WARN (once per away period), whether a Record press waits for it, whether it stopped a
/// recording (`cut`), and whether it opened at the last reopen (`listed`: the next needs no
/// lookup).
pub(crate) struct StoppedDevice {
    cause: String,
    status: String,
    reopens: u32,
    tries: u32,
    quick: usize,
    check: Option<(web_time::Instant, u64)>,
    /// The last look at the reopen being checked: when, and the output's callbacks since its
    /// open then (see `SoundApp::watch_device_return`).
    look: Option<(web_time::Instant, u64)>,
    /// The last look that saw a new callback after a recent look, and the last look that could
    /// not tell when the callbacks it saw came (one after a frame held up).
    advanced: Option<web_time::Instant>,
    unknown_from: Option<web_time::Instant>,
    warned: bool,
    record: bool,
    cut: bool,
    listed: bool,
}

impl StoppedDevice {
    fn new(cause: String, status: String) -> StoppedDevice {
        StoppedDevice {
            cause,
            status,
            reopens: 0,
            tries: 0,
            quick: 0,
            check: None,
            look: None,
            advanced: None,
            unknown_from: None,
            warned: false,
            record: false,
            cut: false,
            listed: false,
        }
    }

    /// The wait before the next reopen: the quick ones after an arrival ([`ARRIVAL_RETRIES`]),
    /// then the backoff ([`retry_delay`]) from where it was.
    fn next_delay(&mut self) -> std::time::Duration {
        if self.quick > 0 {
            let delay = ARRIVAL_RETRIES[ARRIVAL_RETRIES.len() - self.quick];
            self.quick -= 1;
            return delay;
        }
        self.tries += 1;
        retry_delay(self.tries)
    }

    /// The status line while its reopen is checked: with a Record press waiting, that it records
    /// once it runs.
    fn shown(&self) -> String {
        if self.record { output_status(false, false, &self.cause, crate::localization::text(REOPEN_THEN_RECORD)) } else { self.status.clone() }
    }
}

/// What the status line says next of a device that SoundCraft reopens for a Record press.
const REOPEN_THEN_RECORD: &str = "SoundCraft reopens it, then starts recording.";

/// What SoundCraft saw of the system's audio endpoints lately (Windows: WASAPI), to tell when the
/// interface behind an ASIO driver that wraps others (ASIO4ALL) goes away or comes back (see
/// `SoundApp::watch_interface`).
#[derive(Default)]
pub(crate) struct InterfaceWatch {
    /// The interfaces (see [`soundcraft_playback::endpoints::interface_name`]) whose endpoints
    /// left, or arrived, within [`LEARN_WINDOW`], and when.
    left: Vec<(String, web_time::Instant)>,
    arrived: Vec<(String, web_time::Instant)>,
    /// An endpoint the open device may depend on left (see `SoundApp::watch_interface`): it is
    /// the device's if the input, delivering a signal just before, goes silent; once an endpoint
    /// comes back after it, the device is not trusted to run until a signal shows it. It stays
    /// until a signal comes after it or the devices open again.
    departure: Option<Departure>,
    /// When the devices were reopened for an endpoint arrival while the input delivered nothing:
    /// what arrived is the interface once the input delivers a signal, and the device is said to
    /// be back.
    arrival_reopen: Option<web_time::Instant>,
}

/// An endpoint left the list while the device was open (see `SoundApp::watch_interface`).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Departure {
    /// When it was seen.
    at: web_time::Instant,
    /// The input frames delivered then ([`soundcraft_playback::record::Recorder::input_frames`]):
    /// a signal past them is the device running after it. Frames, not time: an input that stopped
    /// calling back delivers none, and so no signal after it.
    frames: Option<u64>,
    /// When an endpoint came back after it: from then on a Record press reopens the device first.
    arrived: Option<web_time::Instant>,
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
    /// The inputs SoundCraft left, each at the rate it delivered only silence at, for the rate it
    /// last delivered a signal at. Each is left once: when it opens there again (a reopen that
    /// lands on that rate, the user's choice of it or of Device default), its silence is only
    /// said. One goes once it delivers a signal.
    left: Vec<OpenInput>,
    /// The status of the last rate fallback and when it was, kept over a reset its reopen brings.
    note: Option<(String, web_time::Instant)>,
    /// The device that last went away or stopped providing audio (`SoundApp::wait_for_device`,
    /// `SoundApp::stop_and_watch`), until an input delivers a signal again: a silence that follows
    /// it is that device's, not a rate's or a clock's.
    lost: Option<String>,
    /// The status that said the last take is silent, to go once the devices open again.
    take_note: Option<String>,
    /// That the reopen after a device reset went well, to be said once the input delivers a
    /// signal (see `SoundApp::reopen_if_pending`); gone when it delivers only silence or the
    /// devices open again.
    reset_news: Option<String>,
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
        self.reset_news = None;
        [self.shown.take(), self.take_note.take(), self.quiet_shown.take()]
    }

    /// A recording starts: which of its inputs is silent is measured anew.
    pub(super) fn new_take(&mut self) {
        self.quiet.clear();
        self.quiet_shown = None;
    }

    /// The user opens the devices with `cfg` (Apply, Reconnect): choosing again a rate SoundCraft
    /// left is the user's to make, and its silence is only said (see `left`).
    fn user_open(&mut self, cfg: &soundcraft_playback::AudioConfig) {
        self.note = None;
        if let Some(left) = self.left.iter().find(|l| cfg.sample_rate == Some(l.rate) && cfg.system == l.system) {
            log::info!("audio input silent: {} Hz chosen again after SoundCraft left it; its silence is only reported", left.rate);
        }
    }

    /// The status of a rate fallback made within the last [`AUTO_REOPEN_GAP`].
    fn recent_note(&self, now: web_time::Instant) -> Option<String> {
        self.note.as_ref().filter(|(_, at)| now.saturating_duration_since(*at) < AUTO_REOPEN_GAP).map(|(note, _)| note.clone())
    }
}

impl SoundApp {
    /// An input opens (with the devices, or on its own on the next record or monitor, as after an
    /// idle ASIO recovery): a new stream, measured anew. What was measured about the old input's
    /// signal is no longer news, and leaves the status line if it still shows it.
    fn signal_measured_anew(&mut self) {
        if self.signal.opened().contains(&Some(self.ui.status.clone())) {
            self.ui.status.clear();
        }
    }

    /// Say what the open input delivers, from what its stream measured
    /// ([`soundcraft_playback::record::InputSignal`]): exact zeros on every channel for a second
    /// after the stream opened mean the device sends no audio at this configuration (ASIO4ALL on
    /// a TASCAM Model 12 opened at 44.1 kHz while the interface runs at 48 kHz streams them with
    /// no error). Pro Tools runs the interface at the session's rate (Reference Guide p. 117);
    /// here the device rate is the user's choice. So when the same input delivered a signal at
    /// another rate, SoundCraft goes back to that rate once, while the transport is stopped, and
    /// says why: a user who chooses the silent rate again is told only. Otherwise the status line
    /// says what was measured and what to try, until the signal comes or the devices open again.
    /// A recording is never stopped or refused for it: digital silence can be real (Pro Tools'
    /// digital transfer arms Record before the source plays, p. 807), so the take is kept and said
    /// to be silent.
    pub(super) fn watch_signal(&mut self) {
        use soundcraft_playback::record::InputSignal;
        let Some(r) = &self.recorder else { return };
        let here = OpenInput { system: self.ui.audio.system.clone(), device: r.device_name.clone(), rate: r.sample_rate };
        match r.signal() {
            InputSignal::Waiting => {}
            InputSignal::Heard => {
                self.signal.lost = None;
                // The reopen after a reset is said to have gone well now that the input delivers,
                // unless something else was said since.
                if let Some(news) = self.signal.reset_news.take()
                    && self.ui.status.is_empty()
                {
                    self.show_recovered(news);
                }
                self.note_heard();
                if let Some(shown) = self.signal.shown.take()
                    && shown == self.ui.status
                {
                    self.ui.status.clear();
                }
            }
            // A device being reopened after it went away: its check says how it is
            // (`watch_device_return`).
            InputSignal::Silent if self.awaiting.is_some() => {}
            InputSignal::Silent => {
                let channels = r.channels;
                self.signal.reset_news = None;
                self.input_silent(here, channels);
            }
        }
        self.watch_recorded_inputs();
    }

    /// The open input delivered a signal: it is the last input heard, and a rate left at it is
    /// not left any more. Also read just before the input closes (Apply, Reconnect, a reopen), so
    /// a signal that came after the last frame's look still counts. Whether it did.
    fn note_heard(&mut self) -> bool {
        let Some(r) = &self.recorder else { return false };
        if r.signal() != soundcraft_playback::record::InputSignal::Heard {
            return false;
        }
        let here = OpenInput { system: self.ui.audio.system.clone(), device: r.device_name.clone(), rate: r.sample_rate };
        if self.signal.heard.as_ref() != Some(&here) {
            log::info!("audio input signal: “{}” delivers a signal at {} Hz", here.device, here.rate);
            self.signal.left.retain(|l| *l != here);
            self.signal.heard = Some(here);
        }
        true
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
            if let Some(shown) = self.signal.quiet_shown.take()
                && shown == self.ui.status
            {
                self.ui.status.clear();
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
        self.ui.status = status;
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
    ///
    /// On ASIO, when the interface known to be behind the device (see `learn_interface`) has no
    /// endpoint listed, the silence is that interface's absence, not a rate's or a clock's: the
    /// device is kept, closed and waited for, and the status line names the interface (Windows:
    /// launched with the TASCAM Model 12 unplugged, ASIO4ALL opened without it and the status
    /// blamed the rate or the clock; plugged in, nothing reopened it). Pro Tools shows unavailable
    /// hardware inputs as such (Reference Guide p. 97). With the interface listed, the rate or
    /// clock advice stays.
    fn input_silent(&mut self, here: OpenInput, channels: usize) {
        let recording = self.engine.transport.recording;
        let busy = recording || self.is_playing();
        if self.on_asio()
            && let Some(interface) = self.interface_absent(&here.device)
        {
            let playing = self.is_playing();
            log::warn!(
                "audio input silent: “{}” delivered only exact zeros for {:?} after it opened at {} Hz, and no endpoint of its interface “{interface}” is listed: the interface is not connected",
                here.device,
                soundcraft_playback::record::SILENT_AFTER,
                here.rate
            );
            if busy {
                self.stop_play();
            }
            let cause = interface_cause(&here.device, &interface);
            let status = interface_status(&here.device, &interface, recording, playing);
            self.stop_and_watch(here.device, cause, status, recording, true);
            return;
        }
        let back = self.signal.heard.as_ref().filter(|h| h.system == here.system && h.device == here.device && h.rate != here.rate).map(|h| h.rate);
        let left_before = self.signal.left.contains(&here);
        if self.signal.said.is_none() {
            log::warn!(
                "audio input silent: “{}” delivered only exact zeros on all {channels} channel(s) for {:?} after it opened at {} Hz",
                here.device,
                soundcraft_playback::record::SILENT_AFTER,
                here.rate
            );
        }
        // After a device went away, the silence is that device's: no rate to go back to.
        if let Some(to) = back.filter(|_| !left_before && !busy && self.signal.lost.is_none()) {
            log::info!("audio input silent: going back to {to} Hz, where “{}” last delivered a signal", here.device);
            let (name, rate) = (here.device.clone(), here.rate);
            self.signal.left.push(here);
            self.ui.audio.sample_rate = Some(to);
            self.reopen_devices(true);
            self.say_fallback(&name, rate, to);
            return;
        }
        // Said once per open, and once more when a recording starts on it.
        if self.signal.said == Some(true) || (self.signal.said == Some(false) && !recording) {
            return;
        }
        self.signal.said = Some(recording);
        let session = self.engine.session().sample_rate.hz();
        let suggest = back.or_else(|| (session != here.rate).then_some(session));
        let what = crate::localized_format!(
            "“{name}” delivers only silence at {rate} (every input exactly zero)",
            name = here.device,
            rate = khz(here.rate)
        );
        let then = match (&self.signal.lost, suggest) {
            (Some(lost), _) => crate::localized_format!(
                "“{lost}” went away or stopped providing audio before: check that the interface is connected and switched on, then use Reconnect audio device in Setup › Playback Engine.",
                lost = lost
            ),
            (None, Some(to)) => crate::localized_format!(
                "The interface may be running at another rate: set it to {rate}, or choose {to} in Setup › Playback Engine.",
                rate = khz(here.rate),
                to = khz(to)
            ),
            (None, None) => crate::localization::text(
                "The interface may be running at another rate or clock: check its rate and clock source, or choose another rate in Setup › Playback Engine.",
            )
            .to_string(),
        };
        // On ASIO, an input that never delivered a signal, behind a driver whose interface is not
        // known yet, may be a driver that opened without it (ASIO4ALL launched with the TASCAM
        // Model 12 unplugged: exact zeros, and the rate advice first misled). The likelier cause
        // comes first; the rate or clock advice stays after it.
        let never = self.signal.heard.as_ref().is_none_or(|h| h.system != here.system || h.device != here.device);
        let then = if self.on_asio() && self.signal.lost.is_none() && never && self.interfaces_of(&here.device).is_none() {
            crate::localized_format!(
                "The interface behind it may be unplugged or switched off: check that it is connected and switched on. {then}",
                then = then
            )
        } else {
            then
        };
        let status = if recording {
            crate::localized_format!("Recording: {what}. {then}", what = what, then = then)
        } else {
            input_status(false, &what, &then)
        };
        self.signal.shown = Some(status.clone());
        self.ui.status = status;
    }

    /// Say how the rate fallback of the input `name` from `rate` back to `to` went, once the
    /// devices reopened: that it went back only when the input runs at `to` again. The input that
    /// asked is opened again when it did not open with the output (WASAPI, or two devices): it
    /// was open, and only it tells whether the rate came back. An output that did not start, or
    /// an input that did not open (`ensure_input` says why) or opened at another rate, is said as
    /// such.
    fn say_fallback(&mut self, name: &str, rate: u32, to: u32) {
        // The chosen device is gone: the status line already says it is waited for.
        if self.awaiting.is_some() {
            return;
        }
        let silent = self.player.as_ref().is_none_or(|p| p.silent);
        if !silent && self.recorder.is_none() {
            self.ensure_input();
        }
        let running = self.recorder.as_ref().map(|r| r.sample_rate);
        if silent {
            log::warn!("audio input silent: going back to {to} Hz did not start the output; the silent clock runs");
            let device = self.ui.audio.output.clone().unwrap_or_else(|| name.to_string());
            let cause = format!("“{device}” {}", crate::localization::text("is unavailable"));
            let status = output_status(false, false, &cause, crate::localization::text("Use Reconnect audio device in Setup › Playback Engine."));
            self.show_device_problem(status, Side::Output);
            return;
        }
        let Some(now) = running else {
            log::warn!("audio input silent: going back to {to} Hz, the input did not open again");
            return;
        };
        if now != to {
            log::warn!("audio input silent: going back to {to} Hz, “{name}” opened at {now} Hz");
            self.device_problem = None;
            self.ui.status = crate::localized_format!(
                "Audio input: “{name}” delivered only silence at {rate} (every input exactly zero). SoundCraft reopened the devices at {to}, where it delivered audio, but the input opened at {now}.",
                name = name,
                rate = khz(rate),
                to = khz(to),
                now = khz(now)
            );
            return;
        }
        let note = crate::localized_format!(
            "Audio input: “{name}” delivered only silence at {rate} (every input exactly zero), so SoundCraft went back to {to}, where it delivered audio. To record at {rate}, set the interface to {rate} first, then choose {rate} again in Setup › Playback Engine.",
            name = name,
            rate = khz(rate),
            to = khz(to)
        );
        self.signal.note = Some((note.clone(), self.clock_now()));
        self.device_problem = None;
        self.ui.status = note;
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
/// `whole_take` names (exact zeros from the take's first frame to its last), and those whose every
/// sample in the placed clips `ids` is exactly zero, though the take around them was not (a
/// punch keeps its range, not the pre- and post-roll). `inputs` are each track's take's device
/// channels, file channel `k` being input `k` (see `Recorder::take_inputs`); channels past the
/// device's `channels` (a track with no input) are left out, as they record silence by design.
pub(super) fn silent_where_kept(
    s: &soundcraft_model::Session,
    ids: &[soundcraft_model::ClipId],
    inputs: &[(soundcraft_model::TrackId, Vec<usize>)],
    channels: usize,
    whole_take: Vec<usize>,
) -> Vec<usize> {
    // Each recorded input the kept clips hold, and whether any of its kept samples is not zero.
    let mut kept: Vec<(usize, bool)> = Vec::new();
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
            let heard = samples.get(from.min(samples.len())..to.min(samples.len())).unwrap_or_default().iter().any(|x| x.to_bits() << 1 != 0);
            match kept.iter_mut().find(|(c, _)| *c == input) {
                Some((_, any)) => *any |= heard,
                None => kept.push((input, heard)),
            }
        }
    }
    let mut silent = whole_take;
    silent.extend(kept.into_iter().filter(|(_, heard)| !heard).map(|(c, _)| c));
    silent.sort_unstable();
    silent.dedup();
    silent
}

/// Device channels as the user names the inputs: "In 5", "In 3, In 5".
fn input_names(channels: &[usize]) -> String {
    channels.iter().map(|c| format!("In {}", c + 1)).collect::<Vec<_>>().join(", ")
}

/// What the transport was doing, for a log line.
fn doing(recording: bool, playing: bool) -> &'static str {
    if recording {
        "recording"
    } else if playing {
        "playing"
    } else {
        "stopped"
    }
}

/// The WARN for an output that is away while the transport runs (see `SoundApp::watch_output`).
/// `rate` is the configured one: the device does not run at it now.
fn unavailable_warning(name: &str, rate: u32, recording: bool, playing: bool) -> String {
    format!("audio output trouble: “{name}” (configured at {rate} Hz) is unavailable while {}; stopping the transport", doing(recording, playing))
}

/// The WARN for an input `name` at `rate` that went away or broke (`what`).
fn input_device_warning(what: &str, name: &str, rate: u32, recording: bool, playing: bool) -> String {
    format!("audio input trouble: “{name}” at {rate} Hz: {what} while {}; the input closes until Reconnect", doing(recording, playing))
}

/// The WARN for a take from the input `name` at `rate` whose writing failed (`what`).
fn input_disk_warning(what: &str, name: &str, rate: u32, recording: bool, playing: bool) -> String {
    format!("audio input trouble: writing the take from “{name}” at {rate} Hz failed while {}: {what}", doing(recording, playing))
}

/// `rate` in kHz as a user reads it: "48 kHz", "44.1 kHz", "22.05 kHz".
fn khz(rate: u32) -> String {
    let k = format!("{:.2}", f64::from(rate) / 1000.0);
    format!("{} kHz", k.trim_end_matches('0').trim_end_matches('.'))
}

/// How long a notice that SoundCraft got a device back by itself stays on the status line (see
/// `SoundApp::retire_recovered_notice`).
const RECOVERED_NOTICE_TIME: std::time::Duration = std::time::Duration::from_secs(5);

/// The span within which automatic reopens after device resets are counted (see
/// `SoundApp::reopen_after_reset`).
const AUTO_REOPEN_GAP: std::time::Duration = std::time::Duration::from_secs(10);

/// The most automatic reopens within [`AUTO_REOPEN_GAP`]: a device that asks again after these is
/// left to the user. The reopens the driver asks for in answer to our own opens (one after an
/// Apply, one after the reopen that follows it) stay well inside it.
const AUTO_REOPEN_LIMIT: usize = 3;

/// A device's first reset within this time of an open SoundCraft made answers that open (about
/// 95 ms on ASIO4ALL, 1.1 s on Core Audio after a rate change); a later one is the device's own.
const OWN_OPEN_WINDOW: std::time::Duration = std::time::Duration::from_secs(2);

/// Whether a device reset at `now` may be answered by reopening the device automatically, given
/// the automatic reopens since the last user's open (`recent`).
fn may_reopen(recent: &[web_time::Instant], now: web_time::Instant) -> bool {
    recent.iter().filter(|t| now.saturating_duration_since(**t) < AUTO_REOPEN_GAP).count() < AUTO_REOPEN_LIMIT
}

/// Whether a device reset at `now` is the first since SoundCraft opened the devices at `opened`
/// (`reset_seen`: one came already) and soon after it: the driver answering that open.
fn follows_own_open(opened: Option<web_time::Instant>, reset_seen: bool, now: web_time::Instant) -> bool {
    !reset_seen && opened.is_some_and(|t| now.saturating_duration_since(t) < OWN_OPEN_WINDOW)
}

/// The status line for an output problem `cause`, with what to do about it (`then`), by what
/// the transport was doing.
fn output_status(recording: bool, playing: bool, cause: &str, then: &str) -> String {
    if recording {
        crate::localized_format!("Recording stopped: {cause}. The take is kept up to there. {then}", cause = cause, then = then)
    } else if playing {
        crate::localized_format!("Playback stopped: {cause}. {then}", cause = cause, then = then)
    } else {
        crate::localized_format!("Audio output: {cause}. {then}", cause = cause, then = then)
    }
}

/// The status line after the automatic reopen that followed a device reset (`cause`, reported by
/// the `input` stream or the output), with the input open again or not (`input_open`). A reopen
/// that could not start an output stream falls back to the silent clock, which has no recovery of
/// its own: the user must reconnect. So must they when the input that asked did not open again.
fn reset_reopen_status(cause: &str, input: bool, silent: bool, input_open: bool) -> String {
    if silent {
        output_status(false, false, cause, crate::localization::text(BACK_WHEN_BACK))
    } else if input && !input_open {
        input_status(false, cause, crate::localization::text("Use Reconnect audio device in Setup › Playback Engine."))
    } else if input {
        input_status(false, cause, crate::localization::text("SoundCraft reopened it."))
    } else {
        output_status(false, false, cause, crate::localization::text("SoundCraft reopened it."))
    }
}

/// The status line for an idle ASIO recovery attempt on device `name`, if it did anything.
fn idle_recovery_status(outcome: soundcraft_playback::IdleRecovery, name: &str) -> Option<String> {
    use soundcraft_playback::IdleRecovery;
    let (cause, then) = match outcome {
        IdleRecovery::None => return None,
        IdleRecovery::Reopened => (crate::localization::text("is available again"), crate::localization::text("SoundCraft reopened it.")),
        IdleRecovery::Waiting => (crate::localization::text("is unavailable"), crate::localization::text("SoundCraft reopens it when it is back.")),
    };
    Some(output_status(false, false, &format!("“{name}” {cause}"), then))
}

/// The status line for an input problem `what`, with what to do about it (`then`).
fn input_status(recording: bool, what: &str, then: &str) -> String {
    if recording {
        crate::localized_format!("Recording stopped: {what}. The take is kept up to there. {then}", what = what, then = then)
    } else {
        crate::localized_format!("Audio input: {what}. {then}", what = what, then = then)
    }
}

/// Log a trim of the monitor input (see `InputRing::settle`). The one when the output starts
/// reading is expected where the input opens first (it runs while the output opens), so it is
/// information; one while monitoring ran means the input got ahead of the output.
fn log_monitor_trim(trim: soundcraft_playback::record::MonitorTrim) {
    let ms = |frames: usize| if trim.rate == 0 { 0.0 } else { frames as f64 * 1000.0 / f64::from(trim.rate) };
    let (n, t) = (trim.frames, trim.target);
    if trim.running {
        log::warn!("monitor input was {n} frames behind ({:.1} ms); dropped to keep monitoring latency at {t} frames ({:.1} ms)", ms(n), ms(t));
    } else {
        log::info!(
            "monitor input was {n} frames behind when the output started ({:.1} ms); dropped to keep monitoring latency at {t} frames ({:.1} ms)",
            ms(n),
            ms(t)
        );
    }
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

pub(super) fn feed_meter(d: &mut MeterDisplay, peak: [f32; 2], gr: f32, dt: f32) {
    // Instant attack, ~26 dB/s release, 2 s peak hold.
    let fall = 10f32.powf(-26.0 * dt / 20.0);
    for c in 0..2 {
        let v = peak.get(c).copied().unwrap_or(0.0);
        let lvl = d.level.get(c).copied().unwrap_or(0.0);
        let nv = if v >= lvl { v } else { (lvl * fall).max(v) };
        if let Some(x) = d.level.get_mut(c) {
            *x = if nv < 1e-5 { 0.0 } else { nv };
        }
        // Only a signal holds: silence meeting a hold of 0 would restart the shared hold time
        // every frame and keep the other channel's hold up for good.
        if v > 0.0 && v >= d.hold.get(c).copied().unwrap_or(0.0) {
            if let Some(h) = d.hold.get_mut(c) {
                *h = v;
            }
            d.hold_age = 0.0;
        }
        if v >= 1.0 {
            d.clip = true;
        }
    }
    d.hold_age += dt;
    if d.hold_age > 2.0 {
        d.hold = d.level;
    }
    d.gr = if gr > d.gr { gr } else { d.gr * fall };
}

/// Whether a track needs the audio input opened: an audio track (or an aux) that is
/// record-enabled or input-monitored. A MIDI or instrument track listens to MIDI devices, so
/// arming one does not open an audio device or complain that there is none.
pub(super) fn wants_audio_input(s: &soundcraft_model::Session) -> bool {
    s.tracks.iter().any(|t| !t.kind.is_midi() && (t.mixer.input_monitor || t.mixer.record_arm))
}

#[cfg(test)]
mod reset_tests {
    /// Each trouble's WARN names the device, its rate, and what the transport was doing: an
    /// input that goes away while only playing (a monitored input) was logged as "stopped", and
    /// neither input WARN said the device or its rate.
    #[test]
    fn device_trouble_warnings_name_the_device_its_rate_and_the_transport() {
        let line = super::unavailable_warning("ASIO4ALL v2", 48_000, false, true);
        assert!(line.contains("“ASIO4ALL v2”") && line.contains("48000 Hz") && line.contains("while playing"), "{line}");
        let line = super::input_device_warning("the device is no longer available", "USB Mic", 44_100, false, true);
        assert!(line.contains("“USB Mic”") && line.contains("44100 Hz") && line.contains("while playing"), "{line}");
        let line = super::input_device_warning("broken", "USB Mic", 44_100, true, true);
        assert!(line.contains("while recording"), "recording comes first: {line}");
        let line = super::input_disk_warning("disk full", "USB Mic", 44_100, false, true);
        assert!(line.contains("“USB Mic”") && line.contains("44100 Hz") && line.contains("while playing"), "{line}");
    }

    use super::{
        AUTO_REOPEN_GAP, AUTO_REOPEN_LIMIT, OWN_OPEN_WINDOW, RECOVERED_NOTICE_TIME, Side, follows_own_open, idle_recovery_status, input_status,
        may_reopen, output_status, reset_reopen_status,
    };
    use soundcraft_playback::IdleRecovery;
    use std::time::{Duration, Instant};

    #[test]
    fn a_reset_reopen_that_found_no_output_says_it_is_tried_again() {
        // The reopen falls back to the silent clock when no output stream starts: then nothing
        // plays, and the status line says SoundCraft tries again (`reopen_if_pending`) instead
        // of "SoundCraft reopened it.".
        let cause = "“Model Mixer ASIO” asked to be reopened";
        assert_eq!(reset_reopen_status(cause, false, false, true), "Audio output: “Model Mixer ASIO” asked to be reopened. SoundCraft reopened it.");
        assert_eq!(reset_reopen_status(cause, true, false, true), "Audio input: “Model Mixer ASIO” asked to be reopened. SoundCraft reopened it.");
        assert_eq!(
            reset_reopen_status(cause, false, true, true),
            "Audio output: “Model Mixer ASIO” asked to be reopened. SoundCraft reopens it when it is back."
        );
        assert_eq!(
            reset_reopen_status(cause, true, true, false),
            "Audio output: “Model Mixer ASIO” asked to be reopened. SoundCraft reopens it when it is back.",
            "no output started: the output is what is waited for"
        );
        // Input and output on two devices (or WASAPI): the output reopened but the input that
        // asked did not open again. That is not told as reopened.
        assert_eq!(
            reset_reopen_status(cause, true, false, false),
            "Audio input: “Model Mixer ASIO” asked to be reopened. Use Reconnect audio device in Setup › Playback Engine."
        );
    }

    #[test]
    fn an_idle_recovery_says_whether_the_device_is_back() {
        // A device that goes away while idle (a Model 12 switched to its USB storage mode, or
        // unplugged) and comes back is reopened by SoundCraft on its own: the status line says
        // whether it is back instead of keeping the advice to reconnect.
        assert_eq!(idle_recovery_status(IdleRecovery::None, "Model Mixer ASIO"), None, "a quiet frame keeps the status");
        assert_eq!(
            idle_recovery_status(IdleRecovery::Waiting, "Model Mixer ASIO").as_deref(),
            Some("Audio output: “Model Mixer ASIO” is unavailable. SoundCraft reopens it when it is back.")
        );
        assert_eq!(
            idle_recovery_status(IdleRecovery::Reopened, "Model Mixer ASIO").as_deref(),
            Some("Audio output: “Model Mixer ASIO” is available again. SoundCraft reopened it.")
        );
    }

    #[test]
    fn a_reset_is_reopened_automatically_until_the_device_kept_resetting() {
        let now = Instant::now();
        let ms = Duration::from_millis;
        assert!(may_reopen(&[], now), "the first reset reopens the device");
        // The reset our own reopen brings (1.1 s later on Core Audio after a rate change, about
        // 95 ms on ASIO4ALL) is reopened too: one automatic reopen just before does not stop it.
        assert!(may_reopen(&[now], now + ms(95)));
        assert!(may_reopen(&[now, now + ms(100)], now + ms(1_100)));
        // A driver that keeps resetting is left to the user after AUTO_REOPEN_LIMIT reopens
        // within AUTO_REOPEN_GAP.
        let three = [now, now + ms(100), now + ms(200)];
        assert_eq!(three.len(), AUTO_REOPEN_LIMIT);
        assert!(!may_reopen(&three, now + ms(300)));
        assert!(!may_reopen(&three, now + AUTO_REOPEN_GAP - ms(1)));
        assert!(may_reopen(&three, now + AUTO_REOPEN_GAP), "the oldest reopen is no longer recent");
    }

    #[test]
    fn a_reset_soon_after_an_open_of_ours_is_told_apart() {
        let now = Instant::now();
        let ms = Duration::from_millis;
        assert!(follows_own_open(Some(now), false, now + ms(95)), "ASIO4ALL: about 95 ms after the open");
        assert!(follows_own_open(Some(now), false, now + ms(1_100)), "Mac rate change: 1.1 s after the reopen");
        assert!(!follows_own_open(Some(now), true, now + ms(200)), "only the first reset after an open");
        assert!(!follows_own_open(Some(now), false, now + OWN_OPEN_WINDOW), "later, the device reset on its own");
        assert!(!follows_own_open(None, false, now));
    }

    /// An app with its clock frozen: the reset limit counts the time the test says, not how long
    /// the device opens in the test take.
    fn frozen_app() -> super::SoundApp {
        let mut app = super::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::services::Services::default());
        app.advance_test_clock(Duration::ZERO);
        app
    }

    const REOPENS: &str = "SoundCraft reopens it in a moment.";
    const LEFT_TO_USER: &str = "Use Reconnect audio device in Setup › Playback Engine.";
    const CAUSE: &str = "“ASIO4ALL v2” asked to be reopened";

    /// An app whose device reset was just reopened automatically, as `watch_output` does on the
    /// next frame.
    fn app_after_an_automatic_reopen() -> super::SoundApp {
        let mut app = frozen_app();
        assert_eq!(app.reopen_after_reset(CAUSE, false), REOPENS);
        app.watch_output();
        assert!(app.reopen_pending.is_none(), "the pending reopen is done");
        app
    }

    fn close(app: &mut super::SoundApp) {
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    /// The automatic reopen itself makes the device ask again: on Core Audio 1.1 s after the
    /// reopen that followed another app's change of the device's rate, on ASIO4ALL about 95 ms
    /// after it. That reset is reopened too, without the user; a guard of one automatic reopen
    /// per 10 s left it to Reconnect.
    #[test]
    fn a_reset_that_follows_our_own_reopen_is_reopened_too() {
        let mut app = app_after_an_automatic_reopen();
        assert_eq!(app.reopen_after_reset(CAUSE, false), REOPENS);
        assert!(app.reopen_pending.is_some());
        app.watch_output();
        assert!(app.reopen_pending.is_none());
        let silent = app.player.as_ref().is_none_or(|p| p.silent);
        assert_eq!(app.ui.status, reset_reopen_status(CAUSE, false, silent, true));
        close(&mut app);
    }

    #[test]
    fn a_driver_that_keeps_resetting_is_left_to_the_user() {
        let mut app = frozen_app();
        for n in 1..=AUTO_REOPEN_LIMIT {
            assert_eq!(app.reopen_after_reset(CAUSE, false), REOPENS, "automatic reopen {n}");
            app.watch_output();
        }
        assert_eq!(app.reopen_after_reset(CAUSE, false), kept_asking());
        assert!(app.reopen_pending.is_none(), "no further automatic reopen within the gap");
        close(&mut app);
    }

    /// A reset reopen whose open took longer than the gap still counts its reopens by the time
    /// they were admitted: the test clock, frozen, says no time passed.
    #[test]
    fn the_reset_limit_counts_by_the_app_clock() {
        let mut app = frozen_app();
        for _ in 0..AUTO_REOPEN_LIMIT {
            assert_eq!(app.reopen_after_reset(CAUSE, false), REOPENS);
            app.watch_output();
        }
        assert_eq!(app.reopen_after_reset(CAUSE, false), kept_asking());
        app.advance_test_clock(AUTO_REOPEN_GAP);
        assert_eq!(app.reopen_after_reset(CAUSE, false), REOPENS, "the first reopens are no longer recent");
        app.watch_output();
        close(&mut app);
    }

    /// A device problem goes when the side it is about opens again, not the other one: an output
    /// that opened does not clear an input that is still away, nor the reverse.
    #[test]
    fn a_device_problem_goes_only_when_its_side_opens_again() {
        let mut app = frozen_app();
        let input_away = "Audio input: “USB Mic” is unavailable. Reconnect it, then use Reconnect audio device in Setup › Playback Engine.";
        app.show_device_problem(input_away.into(), Side::Input);
        app.device_back(Side::Output);
        assert_eq!(app.ui.status, input_away, "the output opening says nothing of the input");
        app.device_back(Side::Input);
        assert_eq!(app.ui.status, "");
        let output_away =
            "Audio output: “Speakers” is unavailable. Check the audio device, then use Reconnect audio device in Setup › Playback Engine.";
        app.show_device_problem(output_away.into(), Side::Output);
        app.device_back(Side::Input);
        assert_eq!(app.ui.status, output_away, "the input opening says nothing of the output");
        app.device_back(Side::Output);
        assert_eq!(app.ui.status, "");
    }

    /// Windows (ASIO4ALL, Model 12, #2025 540e4904): the driver's reset about 100 ms after an open
    /// was reopened, and "Audio input: “ASIO4ALL v2” asked to be reopened. SoundCraft reopened
    /// it." stayed on the status line for good, as if the device were still in trouble. A device
    /// SoundCraft got back by itself is news for a moment only: the notice leaves after
    /// [`RECOVERED_NOTICE_TIME`]. A status shown since stays.
    #[test]
    fn a_reopened_notice_leaves_the_status_line_after_a_few_seconds() {
        let mut app = frozen_app();
        let reopened = format!("Audio input: {CAUSE}. SoundCraft reopened it.");
        app.show_recovered(reopened.clone());
        app.advance_test_clock(RECOVERED_NOTICE_TIME - Duration::from_millis(1));
        app.watch_output();
        assert_eq!(app.ui.status, reopened, "still news");
        app.advance_test_clock(Duration::from_millis(1));
        app.watch_output();
        assert_eq!(app.ui.status, "", "the device is back: nothing to say any more");

        app.show_recovered(reopened);
        app.ui.status = "Saved “Song”.".into();
        app.advance_test_clock(RECOVERED_NOTICE_TIME);
        app.watch_output();
        assert_eq!(app.ui.status, "Saved “Song”.", "a status shown since stays");

        // The automatic reopen after a reset shows its notice this way.
        let mut app = app_after_an_automatic_reopen();
        if app.player.as_ref().is_some_and(|p| !p.silent) {
            assert_eq!(app.ui.status, reset_reopen_status(CAUSE, false, false, true));
            app.advance_test_clock(RECOVERED_NOTICE_TIME);
            app.watch_output();
            assert_eq!(app.ui.status, "");
        }
        close(&mut app);
    }

    /// A punch whose transport stopped and that still takes in its tail, at the longest tail there
    /// is (a record offset of -96000: 2 s at 48 kHz).
    fn app_in_a_long_tail() -> super::SoundApp {
        let mut app = frozen_app();
        app.ui.record_offset = -96_000;
        app.engine.transport.playing = true;
        app.engine.transport.recording = true;
        app.punch = Some(super::super::Range::new(48_000, 96_000));
        let take = soundcraft_engine::io::Take { track: super::super::TrackId(1), path: "take.wav".into(), channels: 1 };
        app.take_plan = Some(soundcraft_engine::io::Recording {
            start: 0,
            pass: None,
            punch: app.punch,
            placement_offset: 96_000,
            rate: 48_000,
            takes: vec![take],
        });
        app.stop_play();
        assert!(app.take_tail.is_some());
        app
    }

    /// An input that reset, or a driver whose clock ran too slow, gives a take in its tail nothing
    /// more: the take is finished at once, not after holding the frame for the rest of the tail.
    #[test]
    fn a_reset_of_the_input_during_a_tail_does_not_wait_for_it() {
        use soundcraft_playback::record::Trouble;
        let mut app = app_in_a_long_tail();
        let began = std::time::Instant::now();
        app.input_trouble(Trouble::Reset(CAUSE.into()), false);
        assert!(began.elapsed() < Duration::from_millis(500), "took {:?}", began.elapsed());
        assert!(app.take_tail.is_none() && app.take_plan.is_none(), "the take is finished");
        let mut app = app_in_a_long_tail();
        let began = std::time::Instant::now();
        app.input_trouble(Trouble::Device("“USB Mic” is unavailable".into()), false);
        assert!(began.elapsed() < Duration::from_millis(500), "took {:?}", began.elapsed());
        assert!(app.take_tail.is_none() && app.take_plan.is_none(), "the take is finished");
    }

    /// The output and the input of a device both ask to be reopened in one frame: the output's
    /// reset is acted on first (`watch_output` before `watch_input`), and the input, which gives
    /// the take in its tail nothing more, is taken as having asked too. The tail is not waited
    /// out, and the reopen opens the input again.
    #[test]
    fn an_output_reset_with_the_input_asking_too_does_not_wait_for_the_tail() {
        let mut app = app_in_a_long_tail();
        let began = std::time::Instant::now();
        app.output_reset(CAUSE, false, false, true);
        assert!(began.elapsed() < Duration::from_millis(500), "took {:?}", began.elapsed());
        assert!(app.take_tail.is_none() && app.take_plan.is_none(), "the take is finished");
        assert_eq!(app.reopen_pending, Some((CAUSE.to_string(), true)), "the reopen opens the input again");
    }

    /// The idle ASIO recovery drops the input to rebuild the output: a punch's tail still records
    /// into it, so it counts as recording there.
    #[test]
    fn a_punch_tail_counts_as_recording_for_the_idle_recovery() {
        let app = app_in_a_long_tail();
        assert!(!app.engine.transport.recording);
        assert!(app.takes_input());
    }

    fn kept_asking() -> String {
        format!("It kept asking after SoundCraft reopened it {AUTO_REOPEN_LIMIT} times. {LEFT_TO_USER}")
    }

    #[test]
    fn a_reset_after_a_user_open_is_reopened_automatically() {
        // ASIO4ALL asks for a reset shortly after an Apply: a user's open (Apply, Reconnect, a
        // device change) ends the guard, so that reset is reopened automatically even after the
        // automatic reopens within `AUTO_REOPEN_GAP` reached `AUTO_REOPEN_LIMIT`.
        let mut app = app_after_an_automatic_reopen();
        for _ in 1..AUTO_REOPEN_LIMIT {
            assert_eq!(app.reopen_after_reset(CAUSE, false), REOPENS);
            app.watch_output();
        }
        assert_eq!(app.reopen_after_reset(CAUSE, false), kept_asking(), "the limit is reached");
        app.apply_audio_config(app.ui.audio.clone()).unwrap();
        assert_eq!(app.reopen_after_reset(CAUSE, false), REOPENS, "after Apply");
        app.watch_output();

        app.reconnect_audio();
        assert_eq!(app.reopen_after_reset(CAUSE, false), REOPENS, "after Reconnect");
        app.watch_output();

        let mut cfg = app.ui.audio.clone();
        cfg.output = Some("Elsewhere".into());
        app.apply_audio_config(cfg).unwrap();
        assert_eq!(app.reopen_after_reset(CAUSE, false), REOPENS, "after a device change");
        app.watch_output();

        // The automatic reopens themselves still count: a driver resetting again and again is
        // left to the user.
        for _ in 1..AUTO_REOPEN_LIMIT {
            assert_eq!(app.reopen_after_reset(CAUSE, false), REOPENS);
            app.watch_output();
        }
        assert_eq!(app.reopen_after_reset(CAUSE, false), kept_asking());
        close(&mut app);
    }

    /// The observed ASIO4ALL failure: with the input opened first, the driver's reset request
    /// about 95 ms after the open lands on the input stream only. That alone reopens the devices
    /// on the next frame, through the one reopen path (`reopen_audio`, input first where the
    /// system allows: see `devices::open_in_order`'s tests), with no Reconnect by hand.
    #[test]
    fn a_reset_on_the_input_stream_reopens_the_devices_without_the_user() {
        use soundcraft_playback::record::Trouble;
        let mut app = frozen_app();
        app.input_trouble(Trouble::Reset(CAUSE.into()), false);
        assert!(app.reopen_pending.is_some(), "the input's reset asks for a reopen");
        assert!(app.recorder.is_none() && app.recorder_failed, "the reset input is closed and not reopened on its own");
        assert_eq!(app.ui.status, format!("Audio input: {CAUSE}. {REOPENS}"));
        app.watch_output();
        assert!(app.reopen_pending.is_none(), "the reopen is done on the next frame");
        assert!(app.player.is_some(), "the output was reopened");
        let silent = app.player.as_ref().is_none_or(|p| p.silent);
        // The status line says what happened to the input, not to the output: reopened (with the
        // output, or on its own right after it where the input does not open first), or why not.
        // An input that opened and delivers no signal yet: said once it does (`reset_news`).
        let said = app.signal.reset_news.clone().unwrap_or_else(|| app.ui.status.clone());
        if app.recorder_failed {
            assert!(app.ui.status.starts_with("No audio input: "), "{}", app.ui.status);
        } else {
            assert_eq!(said, reset_reopen_status(CAUSE, true, silent, app.recorder.is_some()));
        }
        if !silent && app.recorder.is_some() {
            assert_eq!(said, format!("Audio input: {CAUSE}. SoundCraft reopened it."));
        }
        // The reset the reopen itself brings is reopened too; a driver resetting again and again
        // is left to the user, and a user's Apply ends that.
        for _ in 1..AUTO_REOPEN_LIMIT {
            app.input_trouble(Trouble::Reset(CAUSE.into()), false);
            assert!(app.reopen_pending.is_some());
            app.watch_output();
        }
        app.input_trouble(Trouble::Reset(CAUSE.into()), false);
        assert!(app.reopen_pending.is_none());
        assert_eq!(app.ui.status, format!("Audio input: {CAUSE}. {}", kept_asking()));
        app.apply_audio_config(app.ui.audio.clone()).unwrap();
        app.input_trouble(Trouble::Reset(CAUSE.into()), false);
        assert!(app.reopen_pending.is_some(), "after Apply");
        app.watch_output();
        close(&mut app);
    }

    /// Windows (ASIO4ALL, Model 12): after the devices came back, by a Reconnect or an Apply, the
    /// status line kept "Audio input: … is unavailable. Reconnect it, then use Reconnect audio
    /// device …". A device problem on the status line goes once the devices open again: an input
    /// problem once the input opens (with the output where it opens first, else on the next
    /// record or monitor).
    #[test]
    fn a_device_problem_leaves_the_status_line_once_the_devices_open_again() {
        use soundcraft_playback::record::Trouble;
        let unavailable = "“Model Mixer ASIO” is unavailable";
        for user_open in ["Reconnect", "Apply"] {
            let mut app = frozen_app();
            app.input_trouble(Trouble::Device(unavailable.into()), false);
            assert!(app.ui.status.starts_with("Audio input: “Model Mixer ASIO” is unavailable."), "{}", app.ui.status);
            if user_open == "Reconnect" {
                app.reconnect_audio();
            } else {
                app.apply_audio_config(app.ui.audio.clone()).unwrap();
            }
            let shown = format!("Audio input: {unavailable}. Reconnect it, then use Reconnect audio device in Setup › Playback Engine.");
            if app.recorder.is_some() {
                assert_eq!(app.ui.status, "", "{user_open}: the problem is gone");
            } else {
                // No input opened (no output stream started, or the input opens on the next record
                // or monitor): the input is not back, and the line still says so.
                assert_eq!(app.ui.status, shown, "{user_open}");
            }
            close(&mut app);
        }
    }

    #[test]
    fn a_status_that_is_not_a_device_problem_stays_after_a_reconnect() {
        let mut app = frozen_app();
        app.ui.status = "Saved “Song”.".into();
        app.reconnect_audio();
        if app.player.as_ref().is_some_and(|p| !p.silent) {
            assert_eq!(app.ui.status, "Saved “Song”.");
        }
        close(&mut app);
    }

    /// The first run on ASIO4ALL: Apply, the driver's reset about 95 ms later, and the user
    /// pressing Record before the next frame reopened the devices. The Record found the input
    /// closed ("Cannot record: no audio input device"); the pending reopen is done first now.
    #[test]
    fn a_record_press_while_a_reopen_is_pending_reopens_first() {
        use soundcraft_engine::TransportRequest;
        use soundcraft_playback::record::Trouble;
        let mut app = frozen_app();
        app.input_trouble(Trouble::Reset(CAUSE.into()), false);
        assert!(app.reopen_pending.is_some());
        app.engine.transport_requests.push(TransportRequest::Record);
        app.handle_transport(1.0 / 60.0);
        assert!(app.reopen_pending.is_none(), "the devices were reopened before the record started");
        // The input opened (with the output, or right after it), or it could not and that is
        // recorded (`ensure_input` said why): a machine whose output opens without an input. A
        // silent output opens no input and tries none.
        let silent = app.player.as_ref().is_none_or(|p| p.silent);
        assert!(app.recorder.is_some() || app.recorder_failed || silent, "the input was opened or its failure recorded");
        close(&mut app);
    }

    /// A Play queued in the frame a reset is read goes to the reopened device: before, it started
    /// the player the reopen replaced on the next frame, and the reopen stopped it.
    #[test]
    fn a_play_queued_with_a_reset_in_the_same_frame_plays_on_the_reopened_device() {
        use soundcraft_engine::TransportRequest;
        use soundcraft_playback::record::Trouble;
        let mut app = frozen_app();
        app.input_trouble(Trouble::Reset(CAUSE.into()), false);
        assert!(app.reopen_pending.is_some());
        app.engine.transport_requests.push(TransportRequest::Play);
        app.handle_transport(1.0 / 60.0);
        assert!(app.reopen_pending.is_none(), "the devices were reopened before the Play");
        app.watch_output();
        assert!(app.is_playing(), "still playing after the frame that would have reopened");
        close(&mut app);
    }

    #[test]
    fn the_cause_and_the_advice_are_separate_sentences() {
        let (cause, then) = ("“UFX” asked to be reopened", "SoundCraft reopened it.");
        assert_eq!(output_status(false, true, cause, then), "Playback stopped: “UFX” asked to be reopened. SoundCraft reopened it.");
        assert_eq!(output_status(false, false, cause, then), "Audio output: “UFX” asked to be reopened. SoundCraft reopened it.");
        assert_eq!(
            output_status(true, true, cause, then),
            "Recording stopped: “UFX” asked to be reopened. The take is kept up to there. SoundCraft reopened it."
        );
        assert_eq!(input_status(false, "“Mic In” is unavailable", "Reconnect it."), "Audio input: “Mic In” is unavailable. Reconnect it.");
        assert_eq!(
            input_status(true, "“Mic In” is unavailable", "Reconnect it."),
            "Recording stopped: “Mic In” is unavailable. The take is kept up to there. Reconnect it."
        );
    }
}

#[cfg(test)]
mod audio_input_tests {
    use super::wants_audio_input;
    use soundcraft_model::{ChannelFormat, Session, TrackKind};

    /// Measured on Windows 11 (RME native ASIO): back at 48 kHz from a rate the input had not
    /// opened at, the input recorded but the status line still said "Cannot record: no audio input
    /// device". An input that opens clears it; a newer status stays.
    #[test]
    fn an_input_that_opens_clears_the_cannot_record_it_caused() {
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::services::Services::default());
        let s = app.engine.session_mut();
        let id = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        s.track_mut(id).unwrap().mixer.record_arm = true;
        app.start_recording();
        assert_eq!(app.ui.status, "Cannot record: no audio input device");
        app.input_back();
        assert_eq!(app.ui.status, "", "the input is there now");
        app.input_back();
        app.start_recording();
        app.ui.status = "Saved".into();
        app.input_back();
        assert_eq!(app.ui.status, "Saved", "a newer status stays");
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
            let m = snap.tracks.get(&t).map_or([0.0; 2], |m| m.peak);
            feed_meter(&mut d, m, 0.0, dt as f32);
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
        assert!(d.level == [0.0; 2] && d.hold == [0.0; 2], "the meter still reads {d:?}");
    }

    /// A silent channel does not keep the other channel's peak hold up: 0.0 meets a hold of 0.0
    /// every frame, which must not restart the shared hold time.
    #[test]
    fn a_silent_channel_does_not_keep_the_other_channels_peak_hold() {
        let (d, _) = run(6.0, [0.4, 0.0], |_, now| now < 1.0);
        assert!(d.level == [0.0; 2] && d.hold == [0.0; 2], "the meter still reads {d:?}");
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
        format!(
            "Audio input: “{DEV}” delivers only silence at {} (every input exactly zero). The interface may be running at another rate: set it to {}, or choose {} in Setup › Playback Engine.",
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
        assert_eq!(app.ui.audio.sample_rate, None, "no rate is known to work: the choice stays the user's");
        // Said once: news shown since stays.
        app.ui.status = "Saved".into();
        app.watch_signal();
        assert_eq!(app.ui.status, "Saved");
        // Once a recording starts on it, said again: the take will be silent.
        app.engine.transport.recording = true;
        app.watch_signal();
        assert!(app.ui.status.starts_with(&format!("Recording: “{DEV}” delivers only silence at {}", khz(dead))), "{}", app.ui.status);
        app.engine.transport.recording = false;
        // The signal comes (the interface was set to the rate): the silence status goes.
        noise(app.recorder.as_ref().unwrap());
        assert_eq!(app.silent_input(), None);
        app.watch_signal();
        assert_eq!(app.ui.status, "");
        assert_eq!(app.signal.heard, Some(OpenInput { system: app.ui.audio.system.clone(), device: DEV.into(), rate: dead }));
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

    /// The same input delivered a signal at 48 kHz, then only zeros once the user chose 44.1 kHz:
    /// SoundCraft goes back to 48 kHz on its own and says why, the reset that reopen brings keeps
    /// that news, and a user who chooses 44.1 kHz again is told, not overruled.
    #[test]
    fn an_input_silent_at_a_new_rate_goes_back_to_the_rate_it_delivered_at_once() {
        let mut app = app();
        let system = app.ui.audio.system.clone();
        app.signal.heard = Some(OpenInput { system: system.clone(), device: DEV.into(), rate: 48_000 });
        app.ui.audio.sample_rate = Some(44_100);
        // While recording or playing, nothing is reopened: it is said.
        app.recorder = Some(zeros(44_100, 1.0));
        app.engine.transport.recording = true;
        app.watch_signal();
        assert_eq!(app.ui.audio.sample_rate, Some(44_100));
        assert!(app.ui.status.ends_with("set it to 44.1 kHz, or choose 48 kHz in Setup › Playback Engine."), "{}", app.ui.status);
        app.engine.transport.recording = false;
        app.watch_signal();
        let note = format!(
            "Audio input: “{DEV}” delivered only silence at 44.1 kHz (every input exactly zero), so SoundCraft went back to 48 kHz, where it delivered audio. To record at 44.1 kHz, set the interface to 44.1 kHz first, then choose 44.1 kHz again in Setup › Playback Engine."
        );
        assert_eq!(app.ui.audio.sample_rate, Some(48_000), "back to the rate the input delivered at");
        assert!(app.player.is_some(), "the devices were reopened");
        // Said only when the input runs at 48 kHz again; this machine's devices decide.
        let reached = !app.player.as_ref().is_none_or(|p| p.silent) && app.recorder.as_ref().is_some_and(|r| r.sample_rate == 48_000);
        if reached {
            assert_eq!(app.ui.status, note);
            // ASIO4ALL answers the reopen with a reset: its reopen keeps the fallback's news.
            app.input_trouble(soundcraft_playback::record::Trouble::Reset(format!("“{DEV}” asked to be reopened")), false);
            assert!(app.reopen_pending.is_some());
            assert_eq!(app.ui.status, note, "the frame before the reopen keeps the news too");
            app.watch_output();
            // The news stays only when the reopen brought back the input that asked; this
            // machine's devices decide whether it did. Otherwise the input's failure is said.
            if !app.player.as_ref().is_none_or(|p| p.silent) && app.recorder.is_some() {
                assert_eq!(app.ui.status, note);
            } else {
                assert_ne!(app.ui.status, note);
                assert!(!app.ui.status.is_empty(), "the failed reopen is said");
            }
        } else {
            assert_ne!(app.ui.status, note);
        }
        // The user chooses 44.1 kHz again (Apply): its silence is said, not overruled.
        let mut again = app.ui.audio.clone();
        again.sample_rate = Some(44_100);
        app.signal.user_open(&again);
        app.ui.audio = again;
        app.signal.opened();
        app.recorder = Some(zeros(44_100, 1.0));
        app.watch_signal();
        assert_eq!(app.ui.audio.sample_rate, Some(44_100), "the user's second choice stands");
        assert_eq!(app.ui.status, silence_status(44_100, 48_000), "48 kHz, where it delivered, is the rate to try");
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    /// "…but the audio is silent…" tells about the take just recorded from a silent input: once
    /// the devices open again (Apply, Reconnect, an automatic reopen) it is old news and goes, as
    /// a device problem does. A status that is not about silence stays.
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
        silent_take(&mut app);
        app.input_trouble(soundcraft_playback::record::Trouble::Reset(format!("“{DEV}” asked to be reopened")), false);
        app.watch_output();
        assert!(!app.ui.status.contains("but the audio is silent"), "after an automatic reopen: {}", app.ui.status);
        // Told once: a later device open does not clear news shown since.
        silent_take(&mut app);
        app.ui.status = "Saved".into();
        app.reconnect_audio();
        assert_eq!(app.ui.status, "Saved");
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    /// A rate fallback is made once per input and rate. A reopen that lands on the rate left
    /// again (the input no longer offers the one it delivered at, or the user chose Device
    /// default, which opens there), or a fallback another input made since, does not reopen the
    /// devices again: the silence is said.
    #[test]
    fn a_rate_left_once_is_not_left_again() {
        let mut app = app();
        let system = app.ui.audio.system.clone();
        app.signal.heard = Some(OpenInput { system: system.clone(), device: DEV.into(), rate: 48_000 });
        app.ui.audio.sample_rate = Some(44_100);
        app.recorder = Some(zeros(44_100, 1.0));
        app.watch_signal();
        assert_eq!(app.ui.audio.sample_rate, Some(48_000), "the first fallback");
        let reopened_once = |app: &mut super::SoundApp| {
            if let Some(p) = app.player.take() {
                p.stop();
            }
            app.recorder = Some(zeros(44_100, 1.0));
            app.signal.opened();
            app.watch_signal();
            app.player.is_some()
        };
        // The reopen came back at 44.1 kHz: no second reopen.
        assert!(!reopened_once(&mut app), "not reopened again for the same input and rate");
        assert_eq!(app.ui.status, silence_status(44_100, 48_000));
        // Device default chosen again, opening at 44.1 kHz: the user's choice stands.
        let mut default = app.ui.audio.clone();
        default.sample_rate = None;
        app.signal.user_open(&default);
        app.ui.audio = default;
        assert!(!reopened_once(&mut app), "Device default at the rate left is not overruled");
        assert_eq!(app.ui.audio.sample_rate, None);
        // Another input falls back meanwhile: the first one's rate stays left.
        app.signal.heard = Some(OpenInput { system: system.clone(), device: "Other".into(), rate: 48_000 });
        app.ui.audio.sample_rate = Some(44_100);
        app.recorder = Some(Recorder::detached("Other", 44_100, 12));
        for _ in 0..200 {
            app.recorder.as_ref().unwrap().listen_for_test(&[0.0; 256 * 12]);
        }
        app.signal.opened();
        app.watch_signal();
        assert_eq!(app.ui.audio.sample_rate, Some(48_000), "the other input's fallback");
        app.signal.heard = Some(OpenInput { system, device: DEV.into(), rate: 48_000 });
        app.ui.audio.sample_rate = Some(44_100);
        assert!(!reopened_once(&mut app), "the first input's rate is still left");
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    /// The fallback says it went back only when the input runs at that rate again. Here the rate
    /// gone back to (1 kHz) is one no device opens at: whatever reopens, the status line does not
    /// claim it.
    #[test]
    fn a_fallback_that_does_not_reach_the_rate_does_not_say_it_went_back() {
        let mut app = app();
        app.signal.heard = Some(OpenInput { system: app.ui.audio.system.clone(), device: DEV.into(), rate: 1_000 });
        app.ui.audio.sample_rate = Some(44_100);
        app.recorder = Some(zeros(44_100, 1.0));
        app.watch_signal();
        assert!(!app.ui.status.contains("so SoundCraft went back to"), "{}", app.ui.status);
        assert!(!app.ui.status.is_empty(), "something is said");
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    /// A reset that is not the fallback's own reopen answering (more than `OWN_OPEN_WINDOW`
    /// after it) and stops a recording says so: the fallback's news does not replace it.
    #[test]
    fn a_later_reset_that_stops_a_recording_keeps_its_own_status() {
        let mut app = app();
        app.advance_test_clock(std::time::Duration::ZERO);
        // The fallback just reopened the devices and said so.
        let now = app.clock_now();
        app.opened_at = Some(now);
        app.signal.note = Some(("SoundCraft went back to 48 kHz".into(), now));
        app.recorder = Some(zeros(48_000, 0.5));
        app.advance_test_clock(std::time::Duration::from_secs(6));
        app.engine.transport.recording = true;
        app.input_trouble(soundcraft_playback::record::Trouble::Reset(format!("“{DEV}” asked to be reopened")), true);
        assert!(app.ui.status.starts_with("Recording stopped:"), "{}", app.ui.status);
        app.engine.transport.recording = false;
        app.watch_output();
        assert!(!app.ui.status.contains("SoundCraft went back to"), "{}", app.ui.status);
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    /// A reset inside `OWN_OPEN_WINDOW` of the fallback's reopen that stops a recording started
    /// since says so: the take was cut, which the fallback's news does not say.
    #[test]
    fn a_reset_that_stops_a_recording_soon_after_a_fallback_keeps_its_own_status() {
        let mut app = app();
        app.advance_test_clock(std::time::Duration::ZERO);
        let now = app.clock_now();
        app.opened_at = Some(now);
        app.signal.note = Some(("SoundCraft went back to 48 kHz".into(), now));
        app.recorder = Some(zeros(48_000, 0.5));
        app.advance_test_clock(std::time::Duration::from_millis(500));
        app.engine.transport.recording = true;
        app.input_trouble(soundcraft_playback::record::Trouble::Reset(format!("“{DEV}” asked to be reopened")), true);
        assert!(app.ui.status.starts_with("Recording stopped:"), "{}", app.ui.status);
        app.engine.transport.recording = false;
        app.watch_output();
        assert!(!app.ui.status.contains("SoundCraft went back to"), "{}", app.ui.status);
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    /// A signal the old input delivered just before Apply, not yet seen by `watch_signal`, still
    /// counts as the rate it delivered at.
    #[test]
    fn a_signal_heard_just_before_apply_is_kept() {
        let mut app = app();
        let r = Recorder::detached(DEV, 48_000, 12);
        noise(&r);
        app.recorder = Some(r);
        let system = app.ui.audio.system.clone();
        let mut cfg = app.ui.audio.clone();
        cfg.sample_rate = Some(44_100);
        app.apply_audio_config(cfg).unwrap();
        assert_eq!(app.signal.heard, Some(OpenInput { system, device: DEV.into(), rate: 48_000 }));
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    /// A rate the input never delivered at is not gone back to, and another device's rate does not
    /// count.
    #[test]
    fn only_a_rate_the_same_input_delivered_at_is_gone_back_to() {
        let mut app = app();
        app.signal.heard = Some(OpenInput { system: app.ui.audio.system.clone(), device: "Other".into(), rate: 96_000 });
        app.ui.audio.sample_rate = Some(44_100);
        app.recorder = Some(zeros(44_100, 1.0));
        app.watch_signal();
        assert_eq!(app.ui.audio.sample_rate, Some(44_100));
        assert!(app.player.is_none(), "nothing reopened");
        assert!(app.ui.status.contains("delivers only silence at 44.1 kHz"), "{}", app.ui.status);
    }
}

#[cfg(test)]
mod device_return_tests {
    const UFX: &str = "ASIO Fireface USB";

    fn app() -> super::SoundApp {
        let mut app = super::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::services::Services::default());
        app.ui.audio.output = Some(UFX.into());
        app.ui.audio.input = Some(UFX.into());
        app
    }

    /// Whether a reopen of the device waited for was tried: it is being checked, or it did not
    /// prove the device back and is to be tried again.
    fn reopen_tried(app: &super::SoundApp) -> bool {
        app.awaiting.as_ref().and_then(|a| a.stopped.as_ref()).is_some_and(|s| s.check.is_some() || s.tries == 1)
    }

    /// Wait for the probe running now, then let the app see its answer.
    fn settle_probe(app: &mut super::SoundApp) {
        if let Some(away) = &mut app.awaiting {
            away.next = std::time::Instant::now();
        }
        app.watch_device_return(false);
        while app.awaiting.as_ref().and_then(|a| a.probe.as_ref()).is_some_and(|p| !p.is_finished()) {
            std::thread::yield_now();
        }
        app.watch_device_return(false);
    }

    /// Windows: the RME UFX was unplugged under its own ASIO driver, which asked for a
    /// reset; the automatic reopen found "ASIO Fireface USB" missing and opened ASIO4ALL (the
    /// default) in its place, which streamed exact zeros, and stayed there after the UFX came
    /// back. Now the choice is kept, the status says the device is disconnected and is waited for,
    /// no other device opens (input included), and once it is back it is reopened by itself.
    #[test]
    fn a_chosen_device_missing_at_an_automatic_reopen_is_waited_for_and_reopened() {
        let mut app = app();
        app.find_missing = |_| Some(UFX.to_string());
        app.input_trouble(soundcraft_playback::record::Trouble::Reset(format!("“{UFX}” asked to be reopened")), false);
        app.watch_output();
        let away = format!("Audio device “{UFX}” is disconnected. SoundCraft reopens it when it is back.");
        assert_eq!(app.ui.status, away);
        assert_eq!((app.ui.audio.output.as_deref(), app.ui.audio.input.as_deref()), (Some(UFX), Some(UFX)), "the choice is kept");
        assert!(app.player.as_ref().is_some_and(|p| p.silent), "the silent clock, no other device");
        assert!(app.awaiting.is_some());
        app.ensure_input();
        assert!(app.recorder.is_none(), "no other device's input either");
        // Still away at the next look: nothing changes.
        settle_probe(&mut app);
        assert!(app.awaiting.is_some());
        assert_eq!(app.ui.status, away);
        // Listed again: reopened by itself, and back once the reopen proves it. There is no UFX
        // here: whatever opens in its place is not it, so it is closed again and still waited for.
        app.find_missing = |_| None;
        settle_probe(&mut app);
        assert!(reopen_tried(&app), "reopened");
        assert_eq!(app.ui.audio.output.as_deref(), Some(UFX));
        assert_eq!(app.ui.status, away, "not said to be back");
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    /// Not while the transport runs: the device is looked for once it stops.
    #[test]
    fn a_device_back_while_playing_is_reopened_once_stopped() {
        let mut app = app();
        app.find_missing = |_| Some(UFX.to_string());
        app.input_trouble(soundcraft_playback::record::Trouble::Reset(format!("“{UFX}” asked to be reopened")), false);
        app.watch_output();
        app.find_missing = |_| None;
        app.engine.transport.recording = true;
        settle_probe(&mut app);
        assert!(app.awaiting.as_ref().is_some_and(|a| a.probe.is_none()), "no look while recording");
        app.engine.transport.recording = false;
        settle_probe(&mut app);
        assert!(reopen_tried(&app));
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    /// A user's open (Apply) without the chosen device keeps today's fallback to the default
    /// device, and says which device opened instead.
    #[test]
    fn a_users_open_without_the_chosen_device_says_which_one_opened() {
        let mut app = app();
        app.find_missing = |_| panic!("only an automatic reopen looks");
        app.apply_audio_config(app.ui.audio.clone()).unwrap();
        assert!(app.awaiting.is_none());
        match app.player.as_ref() {
            Some(p) if !p.silent => assert_eq!(
                app.ui.status,
                format!(
                    "Audio device “{UFX}” is not available: SoundCraft opened “{}” instead. Choose the device again in Setup › Playback Engine once it is connected.",
                    p.device_name
                )
            ),
            _ => assert!(!app.ui.status.contains("instead"), "{}", app.ui.status),
        }
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    /// A user's Reconnect is the user's open: it ends the wait and opens what it can, as before.
    #[test]
    fn reconnect_ends_the_wait() {
        let mut app = app();
        app.find_missing = |_| Some(UFX.to_string());
        app.input_trouble(soundcraft_playback::record::Trouble::Reset(format!("“{UFX}” asked to be reopened")), false);
        app.watch_output();
        assert!(app.awaiting.is_some());
        app.reconnect_audio();
        assert!(app.awaiting.is_none());
        assert!(!app.recorder_failed, "the input may open again");
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    const M12: &str = "ASIO4ALL v2";
    const STOPPED: &str = "Recording stopped: “ASIO4ALL v2” stopped providing audio at its configured rate. The take is kept up to there. SoundCraft reopens it when it is back.";

    /// Windows: the Model 12 unplugged while recording under ASIO4ALL. The driver
    /// stopped calling back, the output's clock check stopped the take after 0.73 s and the status
    /// said to use Reconnect; after the replug nothing came back until the user did. Now the take
    /// is kept, the choice is kept, the status says SoundCraft reopens the device when it is back,
    /// and it is reopened while the transport is stopped.
    #[test]
    fn a_device_that_stops_providing_audio_while_recording_is_kept_and_reopened() {
        use soundcraft_model::{ChannelFormat, Route, TrackKind};
        let mut app = super::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::services::Services::default());
        app.ui.audio.system = Some("ASIO".into());
        app.ui.audio.output = Some(M12.into());
        app.ui.audio.input = Some(M12.into());
        let s = app.engine.session_mut();
        let id = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let t = s.track_mut(id).unwrap();
        t.mixer.input = Route::Hardware("In 3".into());
        t.mixer.record_arm = true;
        app.recorder = Some(soundcraft_playback::record::Recorder::detached(M12, 1_000, 12));
        app.start_recording();
        assert!(app.engine.transport.recording, "{}", app.ui.status);
        let block = vec![0.25f32; 100 * 12];
        for _ in 0..5 {
            app.recorder.as_ref().unwrap().listen_for_test(&block);
        }
        app.output_trouble(super::OutputTrouble::ClockTooSlow, M12.into(), 48_000);
        assert!(!app.engine.transport.recording);
        assert_eq!(app.ui.status, STOPPED);
        assert!(app.engine.session().track(id).is_some_and(|t| t.playlists.iter().any(|p| !p.clips.is_empty())), "the take is kept");
        assert_eq!((app.ui.audio.output.as_deref(), app.ui.audio.input.as_deref()), (Some(M12), Some(M12)), "the choice is kept");
        assert!(app.player.as_ref().is_some_and(|p| p.silent), "its streams are closed: the silent clock runs");
        assert!(app.recorder.is_none());
        assert!(app.awaiting.as_ref().is_some_and(|a| a.stopped.is_some()));
        app.ensure_input();
        assert!(app.recorder.is_none(), "no other device's input in its place");
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    /// ASIO4ALL stays listed while the interface behind it is unplugged: a reopen that opens no
    /// device, or another one, or whose callbacks do not run, is closed again; the status keeps
    /// saying the device is waited for; the next reopen comes later. A Reconnect ends the wait.
    #[test]
    fn a_reopen_that_does_not_run_is_closed_and_tried_again_later() {
        let mut app = app();
        // Not on this machine: whatever opens in its place is not the device.
        app.ui.audio.output = Some(M12.into());
        app.ui.audio.input = Some(M12.into());
        app.find_missing = |_| None;
        app.output_trouble(super::OutputTrouble::ClockTooSlow, M12.into(), 48_000);
        let status = STOPPED.replacen("Recording stopped", "Audio output", 1).replace(" The take is kept up to there.", "");
        assert_eq!(app.ui.status, status);
        settle_probe(&mut app);
        let away = app.awaiting.as_ref().expect("still waited for");
        let s = away.stopped.as_ref().expect("as a device that stopped");
        assert_eq!((s.tries, s.check.is_none()), (1, true), "one reopen did not run");
        assert!(away.next > std::time::Instant::now() + super::DEVICE_POLL + std::time::Duration::from_millis(1_500), "the next is later");
        assert!(app.player.as_ref().is_some_and(|p| p.silent), "closed again");
        assert_eq!(app.ui.status, status);
        app.reconnect_audio();
        assert!(app.awaiting.is_none(), "Reconnect ends the wait");
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    /// The default output, where this machine has one: a reopen whose callbacks run is the
    /// device back.
    #[test]
    fn a_reopen_whose_callbacks_run_is_the_device_back() {
        let mut app = super::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::services::Services::default());
        app.find_missing = |_| None;
        app.output_trouble(super::OutputTrouble::Stalled, "Speakers".into(), 48_000);
        assert_eq!(app.ui.status, "Audio output: “Speakers” stopped asking for audio. SoundCraft reopens it when it is back.");
        settle_probe(&mut app);
        if app.awaiting.as_ref().is_some_and(|a| a.stopped.as_ref().is_some_and(|s| s.check.is_some())) {
            std::thread::sleep(super::RUN_CHECK + std::time::Duration::from_millis(200));
            app.watch_device_return(false);
            // That look came long after the last: the next, a tick later, decides.
            std::thread::sleep(super::DEVICE_TICK);
            app.watch_device_return(false);
            if app.awaiting.is_none() {
                assert!(app.ui.status.ends_with("is back. SoundCraft reopened it."), "{}", app.ui.status);
            } else {
                assert_eq!(app.awaiting.as_ref().and_then(|a| a.stopped.as_ref()).map(|s| s.tries), Some(1), "did not call back");
            }
        } else {
            assert_eq!(app.awaiting.as_ref().and_then(|a| a.stopped.as_ref()).map(|s| s.tries), Some(1), "no output here");
        }
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    /// A device that opens as another one: what the default device gives when the chosen one
    /// was unplugged between the lookup and the open.
    fn opens_the_default(session: std::sync::Arc<soundcraft_model::Session>, _: &soundcraft_playback::AudioConfig) -> OpenedDevices {
        let mut p = soundcraft_playback::Player::without_device(session);
        p.silent = false;
        p.device_name = "Speakers".into();
        (p, None)
    }

    /// A device listed that starts no output: the silent clock.
    fn opens_nothing(session: std::sync::Arc<soundcraft_model::Session>, _: &soundcraft_playback::AudioConfig) -> OpenedDevices {
        (soundcraft_playback::Player::without_device(session), None)
    }

    /// The chosen device, opened and running.
    fn opens_the_ufx(session: std::sync::Arc<soundcraft_model::Session>, _: &soundcraft_playback::AudioConfig) -> OpenedDevices {
        let mut p = soundcraft_playback::Player::without_device(session);
        p.silent = false;
        p.device_name = UFX.into();
        (p, None)
    }

    type OpenedDevices = (soundcraft_playback::Player, Option<soundcraft_playback::record::Recorder>);

    /// A device that reports it went away while the transport is stopped (WASAPI and Core Audio
    /// report an unplugged device so) is waited for and reopened, as one that went away while
    /// playing: the idle ASIO recovery reopens only an output still calling back too slowly, and
    /// the Gone is told once, so the status advised Reconnect and nothing reopened it.
    #[test]
    fn an_output_that_goes_away_while_stopped_is_waited_for() {
        let mut app = app();
        app.find_missing = |_| None;
        app.output_trouble(super::OutputTrouble::Gone, UFX.into(), 48_000);
        assert!(app.awaiting.as_ref().is_some_and(|a| a.name == UFX && a.stopped.is_some()), "waited for");
        assert!(app.player.as_ref().is_some_and(|p| p.silent));
        assert_eq!(app.ui.status, "Audio output: “ASIO Fireface USB” is unavailable. SoundCraft reopens it when it is back.");
    }

    /// A device listed but not starting after its reset (a driver still restarting) is tried
    /// again with the backoff, without a lookup, instead of leaving the user to Reconnect.
    #[test]
    fn a_reset_reopen_that_starts_no_output_is_tried_again() {
        let mut app = app();
        app.advance_test_clock(std::time::Duration::ZERO);
        app.find_missing = |_| None;
        app.open_devices = opens_nothing;
        assert_eq!(app.reopen_after_reset("“ASIO Fireface USB” asked to be reopened", false), "SoundCraft reopens it in a moment.");
        app.watch_output();
        let away = app.awaiting.as_ref().expect("waited for");
        let s = away.stopped.as_ref().expect("as a reopen that did not run");
        assert_eq!((away.name.as_str(), s.reopens, s.listed), (UFX, 1, true));
        assert_eq!(app.ui.status, "Audio output: “ASIO Fireface USB” asked to be reopened. SoundCraft reopens it when it is back.");
        // The driver is ready: the next reopen opens it at once, and checks that it runs.
        app.open_devices = opens_the_ufx;
        let next = away.next;
        app.advance_test_clock(next.saturating_duration_since(app.clock_now()));
        app.watch_device_return(false);
        assert!(app.awaiting.as_ref().and_then(|a| a.stopped.as_ref()).is_some_and(|s| s.check.is_some()), "reopened, being checked");
        assert_eq!(app.player.as_ref().map(|p| p.device_name.as_str()), Some(UFX));
    }

    /// The chosen device unplugged between the lookup and the open, at launch: the default device
    /// that opened in its place is closed again, and the chosen one waited for.
    #[test]
    fn a_device_that_goes_away_as_it_opens_at_launch_is_not_replaced() {
        let mut app = app();
        app.find_missing = |_| None;
        app.open_devices = opens_the_default;
        app.open_audio_at_launch();
        assert!(app.awaiting.as_ref().is_some_and(|a| a.name == UFX), "waited for");
        assert!(app.player.as_ref().is_some_and(|p| p.silent), "the default device is closed again");
        assert_eq!(
            app.ui.status,
            "Audio device “ASIO Fireface USB” is not connected. SoundCraft opens it when it is back; to use another device, choose it in Setup › Playback Engine."
        );
    }

    /// The chosen device listed at launch but starting no output is waited for and tried again,
    /// as after a reset, rather than left on the silent clock with nothing said.
    #[test]
    fn a_device_listed_but_not_starting_at_launch_is_tried_again() {
        let mut app = app();
        app.advance_test_clock(std::time::Duration::ZERO);
        app.find_missing = |_| None;
        app.open_devices = opens_nothing;
        app.open_audio_at_launch();
        let away = app.awaiting.as_ref().expect("waited for");
        assert!(away.name == UFX && away.stopped.as_ref().is_some_and(|s| s.listed), "tried again without a lookup");
        assert_eq!(app.ui.status, "Audio output: “ASIO Fireface USB” is unavailable. SoundCraft reopens it when it is back.");
    }

    /// While the device is waited for and its reopen is checked, a chosen input that is not
    /// there opens nothing in its place (the default input of this machine, if it has one).
    #[test]
    fn a_missing_input_opens_no_other_while_the_device_is_waited_for() {
        let mut app = app();
        app.find_missing = |_| None;
        app.ui.audio.output = None;
        app.ui.audio.input = Some("No Such Input".into());
        app.output_trouble(super::OutputTrouble::Stalled, "Speakers".into(), 48_000);
        let mut p = soundcraft_playback::Player::without_device(app.engine.session_arc());
        p.silent = false;
        p.device_name = "Speakers".into();
        app.player = Some(p);
        app.recorder_failed = false;
        app.ensure_input();
        assert!(app.recorder.is_none(), "{:?}", app.recorder.as_ref().map(|r| r.device_name.clone()));
    }

    /// The same at the automatic reopen after a reset: no other device stays open in its place.
    #[test]
    fn a_device_that_goes_away_as_it_reopens_is_not_replaced() {
        let mut app = app();
        app.advance_test_clock(std::time::Duration::ZERO);
        app.find_missing = |_| None;
        app.open_devices = opens_the_default;
        app.reopen_after_reset("“ASIO Fireface USB” asked to be reopened", false);
        app.watch_output();
        assert!(app.awaiting.as_ref().is_some_and(|a| a.name == UFX), "waited for");
        assert!(app.player.as_ref().is_some_and(|p| p.silent), "the default device is closed again");
        assert_eq!(app.ui.status, "Audio device “ASIO Fireface USB” is disconnected. SoundCraft reopens it when it is back.");
        // A user's open still falls back to the default device, and says so.
        app.reconnect_audio();
        assert!(app.awaiting.is_none());
        assert_eq!(app.player.as_ref().map(|p| p.device_name.as_str()), Some("Speakers"));
    }

    #[test]
    fn reopens_back_off_and_a_few_callbacks_are_not_a_device_that_runs() {
        use std::time::Duration;
        let s = Duration::from_secs;
        assert_eq!([0, 1, 2, 3, 10].map(super::retry_delay), [s(2), s(4), s(8), s(8), s(8)]);
        assert!(super::callbacks_run(94, Some(512), 48_000, s(1)), "512 frames at 48 kHz: 94 a second");
        assert!(!super::callbacks_run(3, Some(512), 48_000, s(1)), "a driver calling back now and then");
        assert!(!super::callbacks_run(0, None, 48_000, s(1)));
        assert!(super::callbacks_run(5, None, 48_000, s(1)), "a stream that reports no buffer: any steady callbacks");
    }

    /// Windows (the UFX on RME native ASIO unplugged while recording): the take and
    /// the device were kept and reopened, but the status went straight to "is disconnected" and
    /// never said that the recording stopped and the take was kept. It says both now; stopped,
    /// it says only that the device is disconnected.
    #[test]
    fn a_disconnect_that_stops_a_recording_says_so_and_that_the_take_is_kept() {
        let mut app = app();
        app.find_missing = |_| Some(UFX.to_string());
        app.engine.transport.recording = true;
        app.input_trouble(soundcraft_playback::record::Trouble::Reset(format!("“{UFX}” asked to be reopened")), true);
        app.watch_output();
        assert_eq!(
            app.ui.status,
            format!("Recording stopped: “{UFX}” is disconnected. The take is kept up to there. SoundCraft reopens it when it is back.")
        );
        assert_eq!(
            super::disconnected_status(UFX, Some((false, true))),
            format!("Playback stopped: “{UFX}” is disconnected. SoundCraft reopens it when it is back.")
        );
        assert_eq!(super::disconnected_status(UFX, None), format!("Audio device “{UFX}” is disconnected. SoundCraft reopens it when it is back."));
        // The next wait, after a reset while stopped, does not say it again.
        app.reconnect_audio();
        app.input_trouble(soundcraft_playback::record::Trouble::Reset(format!("“{UFX}” asked to be reopened")), false);
        app.watch_output();
        assert_eq!(app.ui.status, format!("Audio device “{UFX}” is disconnected. SoundCraft reopens it when it is back."));
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    /// Windows: "ASIO Fireface USB" saved, the UFX unplugged before launch. The launch
    /// logged "is not available; using the default" and opened ASIO4ALL. Now nothing else opens:
    /// the choice is kept, the status says the device is not connected and where to choose
    /// another (Pro Tools p. 107), and it opens by itself once it is connected.
    #[test]
    fn a_saved_device_missing_at_launch_is_not_replaced_and_opens_when_connected() {
        let mut app = app();
        app.ui.audio.system = Some("ASIO".into());
        app.find_missing = |_| Some(UFX.to_string());
        app.open_audio_at_launch();
        assert!(app.player.as_ref().is_some_and(|p| p.silent), "the silent clock, no other device");
        assert_eq!(
            app.ui.status,
            format!(
                "Audio device “{UFX}” is not connected. SoundCraft opens it when it is back; to use another device, choose it in Setup › Playback Engine."
            )
        );
        assert_eq!(app.ui.audio.output.as_deref(), Some(UFX), "the choice is kept");
        app.ensure_input();
        assert!(app.recorder.is_none(), "no other device's input either");
        settle_probe(&mut app);
        assert!(app.awaiting.is_some(), "still not there");
        app.find_missing = |_| None;
        settle_probe(&mut app);
        assert!(reopen_tried(&app), "opened once connected");
        assert!(!app.ui.status.contains("SoundCraft reopened it"), "no UFX here: {}", app.ui.status);
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    /// A saved device that is there opens at launch as before.
    #[test]
    fn a_saved_device_present_at_launch_opens() {
        let mut app = super::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::services::Services::default());
        app.find_missing = |_| None;
        app.open_audio_at_launch();
        assert!(app.player.is_some() && app.awaiting.is_none() && app.opened_at.is_some());
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }
    /// ASIO4ALL with a TASCAM Model 12: the driver, chosen for input and output.
    fn asio4all() -> super::SoundApp {
        let mut app = super::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::services::Services::default());
        app.ui.audio.system = Some("ASIO".into());
        app.ui.audio.output = Some(M12.into());
        app.ui.audio.input = Some(M12.into());
        app.find_missing = |_| None;
        app.watch_endpoints = || None;
        app.advance_test_clock(std::time::Duration::ZERO);
        app
    }

    /// Feed `r` (12 channels at 1 kHz) `blocks` blocks of 100 frames, of a signal on In 3 or of
    /// exact zeros.
    fn feed(r: &soundcraft_playback::record::Recorder, signal: bool, blocks: usize) {
        let mut block = vec![0.0f32; 100 * 12];
        if signal {
            for frame in block.as_chunks_mut::<12>().0 {
                frame[2] = 0.25;
            }
        }
        for _ in 0..blocks {
            r.listen_for_test(&block);
        }
    }

    /// The Model 12 delivered a signal, then went away under ASIO4ALL: its output stopped
    /// providing audio, and the devices closed to wait for it.
    fn model12_unplugged(app: &mut super::SoundApp, heard_before: bool) {
        let r = soundcraft_playback::record::Recorder::detached(M12, 1_000, 12);
        feed(&r, heard_before, 5);
        app.recorder = Some(r);
        app.watch_signal();
        app.output_trouble(super::OutputTrouble::ClockTooSlow, M12.into(), 1_000);
        assert!(app.awaiting.is_some());
    }

    /// The reopen the wait does, as ASIO4ALL does it: the driver opens, its output calls back
    /// `callbacks` times (100 frames each at 1 kHz), and its input opens.
    fn reopen_as_asio4all(app: &mut super::SoundApp, callbacks: u64) {
        let mut p = soundcraft_playback::Player::without_device(app.engine.session_arc());
        p.silent = false;
        p.device_name = M12.into();
        p.device_rate = 1_000;
        p.device_buffer_running = Some(100);
        app.player = Some(p);
        app.recorder = Some(soundcraft_playback::record::Recorder::detached(M12, 1_000, 12));
        app.signal.opened();
        let now = app.clock_now();
        let s = app.awaiting.as_mut().and_then(|a| a.stopped.as_mut()).expect("waited for as a device that stopped");
        s.check = Some((now, 0));
        app.player.as_ref().unwrap().callbacks_for_test(callbacks);
    }

    /// Look at the reopen being checked `after` it, as the frames do while its output keeps
    /// calling back: a look a tick before, then one more callback and the look.
    fn look_running(app: &mut super::SoundApp, after: std::time::Duration) {
        app.advance_test_clock(after.saturating_sub(super::DEVICE_TICK));
        app.watch_device_return(false);
        app.player.as_ref().unwrap().callbacks_for_test(1);
        app.advance_test_clock(super::DEVICE_TICK);
        app.watch_device_return(false);
    }

    /// A session opened while the chosen device is waited for clears `recorder_failed` (there is
    /// no recorder to finish): an armed track then asks for the input, and the silent clock must
    /// not open the default input in the chosen device's place.
    #[test]
    fn a_session_opened_while_the_device_is_away_opens_no_other_input() {
        let mut app = app();
        app.find_missing = |_| Some(UFX.to_string());
        app.input_trouble(soundcraft_playback::record::Trouble::Reset(format!("“{UFX}” asked to be reopened")), false);
        app.watch_output();
        assert!(app.awaiting.is_some() && app.player.as_ref().is_some_and(|p| p.silent));
        app.engine.transport_requests.push(soundcraft_engine::TransportRequest::ResetSession);
        app.handle_transport(0.0);
        app.ensure_input();
        assert!(app.recorder.is_none(), "no other device's input");
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    /// The user opens another device (Apply, Reconnect) while a reopen for an endpoint arrival
    /// waits for the input's signal: that signal is no longer the arrival's device coming back.
    #[test]
    fn a_users_open_ends_the_wait_for_an_arrivals_signal() {
        let mut app = app();
        app.iface.arrival_reopen = Some(app.clock_now());
        app.reconnect_audio();
        assert!(app.iface.arrival_reopen.is_none(), "after Reconnect");
        app.iface.arrival_reopen = Some(app.clock_now());
        app.apply_audio_config(app.ui.audio.clone()).unwrap();
        assert!(app.iface.arrival_reopen.is_none(), "after Apply");
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    /// The interface known to be behind ASIO4ALL leaves the list while a reopen is checked, and
    /// no input opened with it: the output calling back alone is not the device back.
    #[test]
    fn a_reopen_whose_interface_is_away_is_not_back_on_its_output_alone() {
        static LIST: Endpoints = std::sync::Mutex::new(Vec::new());
        let mut app = asio4all();
        app.watch_endpoints = || watching(&LIST);
        model12_unplugged(&mut app, false);
        reopen_as_asio4all(&mut app, 15);
        app.recorder = None;
        knows_model12(&mut app);
        look_until(&mut app, "the endpoint list was not read", |app| app.endpoints.as_ref().and_then(|e| e.list()).is_some());
        assert!(app.interface_absent(M12).is_some());
        app.advance_test_clock(std::time::Duration::from_millis(600));
        app.watch_device_return(false);
        assert!(app.awaiting.is_some(), "still waited for: {}", app.ui.status);
        assert!(!app.ui.status.ends_with("SoundCraft reopened it."), "{}", app.ui.status);
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    /// A Record press waiting for the reopen is dropped by Stop, Pause or a new session: the
    /// device back later does not start a pass the user stopped, or one in another document.
    #[test]
    fn stop_or_a_new_session_drops_a_record_press_waiting_for_the_reopen() {
        use soundcraft_engine::TransportRequest;
        for stop in [TransportRequest::Stop, TransportRequest::Pause, TransportRequest::ResetSession] {
            let mut app = asio4all();
            model12_unplugged(&mut app, true);
            assert!(app.reopen_before_record(), "the press waits for the reopen");
            assert!(app.awaiting.as_ref().and_then(|a| a.stopped.as_ref()).is_some_and(|s| s.record));
            app.engine.transport_requests.push(stop.clone());
            app.handle_transport(0.0);
            assert!(!app.awaiting.as_ref().and_then(|a| a.stopped.as_ref()).is_some_and(|s| s.record), "{stop:?} drops it");
            // A Stop still queued when the device proves back: no Record behind it.
            let mut app = asio4all();
            model12_unplugged(&mut app, true);
            app.reopen_before_record();
            reopen_as_asio4all(&mut app, 15);
            feed(app.recorder.as_ref().unwrap(), true, 1);
            app.engine.transport_requests.push(stop.clone());
            app.advance_test_clock(std::time::Duration::from_millis(600));
            app.watch_device_return(false);
            assert!(app.awaiting.is_none(), "back");
            assert!(!app.engine.transport_requests.contains(&TransportRequest::Record), "{stop:?} queued first");
            if let Some(p) = app.player.take() {
                p.stop();
            }
        }
    }

    /// Record pressed again while the reopen is checked: that queued press is the waiting one,
    /// and the device back adds no second Record (which would punch the pass out at once).
    #[test]
    fn a_record_pressed_again_during_the_check_is_not_queued_twice() {
        use soundcraft_engine::TransportRequest;
        let mut app = asio4all();
        model12_unplugged(&mut app, true);
        app.reopen_before_record();
        reopen_as_asio4all(&mut app, 15);
        feed(app.recorder.as_ref().unwrap(), true, 1);
        app.engine.transport_requests.push(TransportRequest::Record);
        app.advance_test_clock(std::time::Duration::from_millis(600));
        app.watch_device_return(false);
        assert!(app.awaiting.is_none(), "back");
        assert_eq!(app.engine.transport_requests, [TransportRequest::Record], "one Record");
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    fn stopped_status() -> String {
        "Audio output: “ASIO4ALL v2” stopped providing audio at its configured rate. SoundCraft reopens it when it is back.".into()
    }

    /// Windows, ASIO4ALL with the Model 12 unplugged while recording: the driver stayed listed,
    /// its reopen 2 s later called back with exact zeros on every input, and the status said "is
    /// back", then blamed the rate or the clock for the silence. An input that delivered a signal
    /// before and delivers only exact zeros after the reopen is the interface still away: the
    /// reopen is closed and tried again, and the status keeps naming the device that stopped.
    #[test]
    fn a_reopen_whose_input_stays_silent_is_not_the_device_back() {
        let mut app = asio4all();
        model12_unplugged(&mut app, true);
        assert_eq!(app.ui.status, stopped_status());
        reopen_as_asio4all(&mut app, 15);
        feed(app.recorder.as_ref().unwrap(), false, 11);
        app.advance_test_clock(std::time::Duration::from_millis(1_200));
        app.watch_signal();
        assert_eq!(app.ui.status, stopped_status(), "no rate or clock advice while the device is waited for");
        app.watch_device_return(false);
        assert!(!app.ui.status.contains("SoundCraft reopened it"), "{}", app.ui.status);
        assert_eq!(app.ui.status, stopped_status());
        let s = app.awaiting.as_ref().and_then(|a| a.stopped.as_ref()).expect("still waited for");
        assert_eq!((s.tries, s.check.is_none()), (1, true), "closed, to be tried again");
        assert!(app.player.as_ref().is_some_and(|p| p.silent) && app.recorder.is_none(), "closed again");
    }

    /// An input that delivers a signal after the reopen is the device back at once, before the
    /// output's second of callbacks.
    #[test]
    fn a_reopen_whose_input_delivers_a_signal_is_the_device_back() {
        let mut app = asio4all();
        model12_unplugged(&mut app, true);
        reopen_as_asio4all(&mut app, 0);
        feed(app.recorder.as_ref().unwrap(), true, 1);
        app.watch_device_return(false);
        assert!(app.awaiting.is_none());
        assert_eq!(app.ui.status, format!("Audio device “{M12}” is back. SoundCraft reopened it."));
        app.watch_signal();
        assert_eq!(app.signal.lost, None, "a signal again: the loss is over");
        // A device back is news for a moment, as #2025's reopened notice is.
        app.advance_test_clock(super::RECOVERED_NOTICE_TIME);
        app.retire_recovered_notice();
        assert_eq!(app.ui.status, "", "the device is back: nothing to say any more");
    }

    /// An input that never delivered a signal tells nothing: the output's callbacks decide. When
    /// its silence is then said, it names the device that went away, not a rate or a clock.
    #[test]
    fn silence_after_a_device_went_away_names_that_device() {
        let mut app = asio4all();
        model12_unplugged(&mut app, false);
        reopen_as_asio4all(&mut app, 15);
        feed(app.recorder.as_ref().unwrap(), false, 5);
        look_running(&mut app, std::time::Duration::from_millis(1_200));
        assert_eq!(app.ui.status, format!("Audio device “{M12}” is back. SoundCraft reopened it."));
        feed(app.recorder.as_ref().unwrap(), false, 6);
        app.watch_signal();
        assert_eq!(
            app.ui.status,
            format!(
                "Audio input: “{M12}” delivers only silence at 1 kHz (every input exactly zero). “{M12}” went away or stopped providing audio before: check that the interface is connected and switched on, then use Reconnect audio device in Setup › Playback Engine."
            )
        );
        // A device the user chooses again: its silence is a rate's or a clock's to tell again.
        app.apply_audio_config(app.ui.audio.clone()).unwrap();
        assert_eq!(app.signal.lost, None);
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    type Endpoints = std::sync::Mutex<Vec<String>>;

    /// An endpoint watch over `list`, read every 5 ms.
    fn watching(list: &'static Endpoints) -> Option<soundcraft_playback::endpoints::EndpointWatch> {
        Some(soundcraft_playback::endpoints::EndpointWatch::with_lister(
            move || Some(list.lock().unwrap().clone()),
            std::time::Duration::from_millis(5),
        ))
    }

    /// One look at the endpoints and the device waited for, as `watch_output` does each frame.
    fn look(app: &mut super::SoundApp) {
        let arrival = app.watch_interface();
        app.watch_device_return(arrival);
    }

    /// Look (with the app's clock standing still) until `done`.
    fn look_until(app: &mut super::SoundApp, what: &str, done: impl Fn(&super::SoundApp) -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !done(app) {
            assert!(std::time::Instant::now() < deadline, "{what}");
            std::thread::sleep(std::time::Duration::from_millis(5));
            look(app);
        }
    }

    /// ASIO4ALL open as it opens with the Model 12 behind it: its output, and an input of 12
    /// channels at 1 kHz.
    fn open_asio4all(app: &mut super::SoundApp) {
        let mut p = soundcraft_playback::Player::without_device(app.engine.session_arc());
        p.silent = false;
        p.device_name = M12.into();
        p.device_rate = 1_000;
        p.device_buffer_running = Some(100);
        app.player = Some(p);
        app.recorder = Some(soundcraft_playback::record::Recorder::detached(M12, 1_000, 12));
        app.recorder_failed = false;
    }

    /// The Model 12 learned to be behind ASIO4ALL (see `learn_interface`).
    fn knows_model12(app: &mut super::SoundApp) {
        app.ui.audio_interface = Some(crate::AudioInterface { device: M12.into(), interfaces: vec!["Model 12".into()] });
    }

    fn line_and_speakers() -> Vec<String> {
        vec!["Speakers (Realtek(R) Audio)".into(), "Line (Model 12)".into(), "Speakers (Model 12)".into()]
    }

    const INTERFACE_AWAY: &str = "Audio device “ASIO4ALL v2”: its interface “Model 12” is not connected. SoundCraft reopens it when it is back.";

    /// Plugging the Model 12 back in reached neither ASIO4ALL's stream nor SoundCraft: the wait
    /// only tried again at its next retry, up to 8 s later. An audio endpoint that arrives has the
    /// device looked for at once, and the reopens after it come soon.
    /// ASIO4ALL open (at launch) while the Model 12 known to be behind it is not listed, and no
    /// wait began yet (its input has not shown a second of zeros): Record records nothing and
    /// says why.
    #[test]
    fn record_on_an_open_device_whose_interface_is_away_records_nothing() {
        static LIST: Endpoints = std::sync::Mutex::new(Vec::new());
        let mut app = asio4all();
        app.watch_endpoints = || watching(&LIST);
        knows_model12(&mut app);
        open_asio4all(&mut app);
        look_until(&mut app, "the endpoint list was not read", |app| app.endpoints.as_ref().and_then(|e| e.list()).is_some());
        assert!(app.awaiting.is_none());
        assert!(app.reopen_before_record(), "the press is answered here");
        assert!(app.ui.status.starts_with("Cannot record:"), "{}", app.ui.status);
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    /// The same while playing: a punch in on the fly on ASIO4ALL playing on without its known
    /// interface records nothing.
    #[test]
    fn a_punch_in_while_the_known_interface_is_away_records_nothing() {
        static LIST: Endpoints = std::sync::Mutex::new(Vec::new());
        let mut app = asio4all();
        app.watch_endpoints = || watching(&LIST);
        knows_model12(&mut app);
        open_asio4all(&mut app);
        look_until(&mut app, "the endpoint list was not read", |app| app.endpoints.as_ref().and_then(|e| e.list()).is_some());
        app.engine.transport.playing = true;
        assert!(app.reopen_before_record(), "the punch is answered here");
        assert!(app.ui.status.starts_with("Cannot record:"), "{}", app.ui.status);
        // With the interface listed, a punch in goes through without a reopen.
        LIST.lock().unwrap().push("Line (Model 12)".into());
        look_until(&mut app, "the arrival was not read", |app| app.interface_absent(M12).is_none());
        app.engine.transport.playing = true;
        assert!(!app.reopen_before_record());
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    #[test]
    fn an_endpoint_arrival_has_the_device_looked_for_at_once() {
        static LIST: Endpoints = std::sync::Mutex::new(Vec::new());
        let mut app = asio4all();
        app.watch_endpoints = || watching(&LIST);
        model12_unplugged(&mut app, true);
        let now = app.clock_now();
        let away = app.awaiting.as_mut().unwrap();
        away.stopped.as_mut().unwrap().tries = 2;
        away.next = now + super::retry_delay(2);
        look(&mut app);
        assert!(app.endpoints.is_some(), "the watch runs while the device is away");
        LIST.lock().unwrap().push("Line (Model 12)".into());
        look_until(&mut app, "the arrival was not acted on", |app| app.awaiting.as_ref().is_some_and(|a| a.next <= now));
        assert_eq!(app.awaiting.as_ref().and_then(|a| a.stopped.as_ref()).map(|s| s.quick), Some(super::ARRIVAL_RETRIES.len()), "quick reopens due");
        assert!(app.awaiting.as_ref().is_some_and(|a| a.probe.is_some()), "looked for now, not at the next retry");
        // Back (by Reconnect here): on ASIO the watch goes on, for the next time.
        app.reconnect_audio();
        look(&mut app);
        assert!(app.endpoints.is_some());
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    /// Windows hands-on: after the Model 12's endpoints came back, the first reopen found ASIO4ALL
    /// not driving it yet (0.2 s, 1 s, 2.3 s or 3.9 s after them alike), and the next came only on
    /// the 8 s retry (back 7.9 s after the replug), later 1 s on. After an arrival the next reopen
    /// comes at once, then 1 s, then 2 s apart, then the backoff resumes.
    #[test]
    fn after_an_arrival_the_reopens_come_soon_then_the_backoff_resumes() {
        let mut app = asio4all();
        model12_unplugged(&mut app, true);
        let away = app.awaiting.as_mut().unwrap();
        let s = away.stopped.as_mut().unwrap();
        s.tries = 2;
        look_arrival(&mut app);
        let s = app.awaiting.as_mut().and_then(|a| a.stopped.as_mut()).unwrap();
        let s_ = std::time::Duration::from_secs;
        assert_eq!([s.next_delay(), s.next_delay(), s.next_delay(), s.next_delay()], [s_(0), s_(1), s_(2), s_(8)]);
        // Through a reopen that does not run yet: the next one at once, not 4 s or 8 s on.
        let mut app = asio4all();
        model12_unplugged(&mut app, true);
        app.awaiting.as_mut().unwrap().stopped.as_mut().unwrap().tries = 2;
        look_arrival(&mut app);
        reopen_as_asio4all(&mut app, 15);
        feed(app.recorder.as_ref().unwrap(), false, 11);
        app.advance_test_clock(std::time::Duration::from_millis(1_200));
        app.watch_device_return(false);
        let now = app.clock_now();
        let away = app.awaiting.as_ref().expect("still waited for");
        assert_eq!(away.next, now, "the first quick reopen: at once");
        assert_eq!(app.device_wake(), Some(super::DEVICE_TICK), "on the next frame");
    }

    /// Windows hands-on (12-05, U learned): "trying again in 1s" after a reopen that did not run,
    /// and the next reopen came 2.2 s later: the frame after the delay started a lookup (on ASIO
    /// it loads drivers), and only the frame after that reopened. The device opened a moment
    /// ago: the next reopen opens it without a lookup, on the frame it is due.
    #[test]
    fn a_reopen_after_one_that_did_not_run_needs_no_lookup() {
        let mut app = asio4all();
        model12_unplugged(&mut app, true);
        reopen_as_asio4all(&mut app, 0);
        app.advance_test_clock(std::time::Duration::from_millis(1_200));
        app.watch_device_return(false);
        let s = app.awaiting.as_ref().and_then(|a| a.stopped.as_ref()).expect("still waited for");
        assert!(s.listed && s.reopens == 1 && s.tries == 1);
        app.awaiting.as_mut().unwrap().next = app.clock_now();
        app.watch_device_return(false);
        let away = app.awaiting.as_ref().expect("still waited for");
        assert!(away.probe.is_none(), "no lookup");
        // The reopen (one that cannot open here) was tried: the backoff moved on.
        assert_eq!(away.stopped.as_ref().map(|s| s.tries), Some(2), "reopened on the frame it was due");
        // Not listed at a reopen: the next one waits for a lookup again.
        app.find_missing = |_| Some(M12.to_string());
        app.awaiting.as_mut().unwrap().next = app.clock_now();
        app.watch_device_return(false);
        let away = app.awaiting.as_ref().expect("still waited for");
        assert!(away.stopped.as_ref().is_some_and(|s| !s.listed));
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    /// The frames come when the wait is due: every [`super::DEVICE_TICK`] while a reopen is
    /// checked, at the next reopen or lookup otherwise; none while the interface known to be
    /// behind the device is away, or no device is waited for. Windows hands-on: on the idle
    /// repaint, once a second, a reopen said to come "in 1s" came 2.2 s on.
    #[test]
    fn the_frames_come_when_the_wait_is_due() {
        static LIST: Endpoints = std::sync::Mutex::new(Vec::new());
        *LIST.lock().unwrap() = vec!["Speakers (Realtek(R) Audio)".into()];
        let mut app = asio4all();
        assert_eq!(app.device_wake(), None, "nothing waited for");
        model12_unplugged(&mut app, true);
        let now = app.clock_now();
        app.awaiting.as_mut().unwrap().next = now + std::time::Duration::from_secs(1);
        assert_eq!(app.device_wake(), Some(std::time::Duration::from_secs(1)));
        reopen_as_asio4all(&mut app, 0);
        assert_eq!(app.device_wake(), Some(super::DEVICE_TICK), "a reopen checked");
        app.reconnect_audio();
        model12_unplugged(&mut app, true);
        app.watch_endpoints = || watching(&LIST);
        knows_model12(&mut app);
        look_until(&mut app, "the endpoints were not read", |app| app.endpoints.as_ref().is_some_and(|e| e.list().is_some()));
        assert_eq!(app.device_wake(), None, "its interface away: an arrival comes first");
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    /// An arrival, as `watch_interface` reports one.
    fn look_arrival(app: &mut super::SoundApp) {
        app.watch_device_return(true);
    }

    /// Windows hands-on: "opens again, but its input delivers no signal" was a WARN at every
    /// reopen, 12 for one unplug. It is one WARN per away period: the device keeps the note
    /// through the reopens that follow, until it is back.
    #[test]
    fn a_reopen_with_a_silent_input_warns_once_per_away_period() {
        let mut app = asio4all();
        model12_unplugged(&mut app, true);
        for round in 0..2 {
            reopen_as_asio4all(&mut app, 15);
            feed(app.recorder.as_ref().unwrap(), false, 11);
            app.advance_test_clock(std::time::Duration::from_millis(1_200));
            app.watch_device_return(false);
            let s = app.awaiting.as_ref().and_then(|a| a.stopped.as_ref()).expect("still waited for");
            assert!(s.warned, "round {round}: said once, and not again");
            assert_eq!(s.reopens, round + 1);
        }
    }

    /// Windows hands-on (S): the Model 12 unplugged while stopped behind ASIO4ALL went unnoticed.
    /// With the interface known, its endpoints leaving the list is the device lost, whatever the
    /// transport does: kept, closed, said, and not reopened while none of its endpoints is listed.
    /// Its endpoints back: looked for at once.
    #[test]
    fn the_known_interface_leaving_while_stopped_is_the_device_lost() {
        static LIST: Endpoints = std::sync::Mutex::new(Vec::new());
        *LIST.lock().unwrap() = line_and_speakers();
        let mut app = asio4all();
        app.watch_endpoints = || watching(&LIST);
        knows_model12(&mut app);
        open_asio4all(&mut app);
        look(&mut app);
        assert!(app.awaiting.is_none());
        LIST.lock().unwrap().retain(|e| !e.contains("Model 12"));
        look_until(&mut app, "the loss was not told", |app| app.awaiting.is_some());
        assert_eq!(app.ui.status, INTERFACE_AWAY);
        assert!(app.player.as_ref().is_some_and(|p| p.silent) && app.recorder.is_none(), "closed: the silent clock runs");
        assert_eq!(app.ui.audio.output.as_deref(), Some(M12), "the choice is kept");
        // Not reopened while its interface is away, however long.
        app.advance_test_clock(std::time::Duration::from_secs(60));
        look(&mut app);
        assert!(app.awaiting.as_ref().is_some_and(|a| a.probe.is_none()), "no lookup while the interface is away");
        LIST.lock().unwrap().push("Line (Model 12)".into());
        look_until(&mut app, "the arrival was not acted on", |app| {
            app.awaiting.as_ref().and_then(|a| a.stopped.as_ref()).is_some_and(|s| s.quick > 0)
        });
        // Looked for at once, or, when the endpoint list showed it a look before the arrival was
        // told (the lookup due then found the device, whose reopen did not run here), reopened.
        let away = app.awaiting.as_ref().expect("still waited for");
        let reopened = away.stopped.as_ref().is_some_and(|s| s.quick < super::ARRIVAL_RETRIES.len());
        assert!(away.probe.is_some() || reopened, "looked for once its interface is back");
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    /// The first time, the interface is not known: an endpoint that leaves as the input, which
    /// delivered a signal, goes to exact zeros is the device's interface. It is learned (kept with
    /// the preferences) and the device is lost, named by it. An endpoint that leaves while the input
    /// goes on delivering is someone else's.
    #[test]
    fn an_endpoint_that_leaves_as_the_input_goes_silent_is_learned_as_the_interface() {
        static LIST: Endpoints = std::sync::Mutex::new(Vec::new());
        *LIST.lock().unwrap() = line_and_speakers();
        let mut app = asio4all();
        app.watch_endpoints = || watching(&LIST);
        open_asio4all(&mut app);
        feed(app.recorder.as_ref().unwrap(), true, 3);
        look(&mut app);
        // A headset that leaves while the Model 12 goes on delivering: not this device's.
        LIST.lock().unwrap().retain(|e| !e.contains("Realtek"));
        look_until(&mut app, "the departure was not seen", |app| app.iface.departure.is_some());
        feed(app.recorder.as_ref().unwrap(), true, 3);
        look(&mut app);
        assert!(app.iface.departure.is_some(), "not yet: a signal within CONFIRM of input after it may be the last of the device's");
        app.advance_test_clock(super::CONFIRM + std::time::Duration::from_secs(1));
        feed(app.recorder.as_ref().unwrap(), true, 28);
        look(&mut app);
        assert!(app.awaiting.is_none() && app.iface.departure.is_none(), "a signal after it: not the device's");
        assert!(app.ui.audio_interface.is_none());
        // The Model 12 unplugged: its endpoints leave and the input goes to exact zeros.
        LIST.lock().unwrap().retain(|e| !e.contains("Model 12"));
        look_until(&mut app, "the departure was not seen", |app| app.iface.departure.is_some());
        assert!(app.awaiting.is_none(), "not yet: the input has not gone silent");
        feed(app.recorder.as_ref().unwrap(), false, 11);
        look(&mut app);
        assert_eq!(app.ui.audio_interface, Some(crate::AudioInterface { device: M12.into(), interfaces: vec!["Model 12".into()] }));
        assert!(app.awaiting.is_some());
        assert_eq!(app.ui.status, INTERFACE_AWAY);
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    /// Windows hands-on (S): unplugged and plugged back in while stopped, the stream had stopped
    /// calling back, and the first Record recorded 6 s of exact zeros. An output that has not
    /// called back for half a second when Record is pressed is reopened first, and the pass
    /// starts once the reopen runs.
    #[test]
    fn a_record_press_on_an_output_that_stopped_calling_back_reopens_first() {
        use soundcraft_model::{ChannelFormat, Route, TrackKind};
        let mut app = asio4all();
        let s = app.engine.session_mut();
        let id = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let t = s.track_mut(id).unwrap();
        t.mixer.input = Route::Hardware("In 3".into());
        t.mixer.record_arm = true;
        open_asio4all(&mut app);
        let now = app.clock_now();
        assert_eq!(app.player.as_ref().unwrap().no_callbacks_for(now), Some(std::time::Duration::ZERO));
        app.advance_test_clock(std::time::Duration::from_millis(600));
        app.start_recording();
        assert!(!app.engine.transport.recording, "no pass on a device that does not run");
        assert_eq!(app.ui.status, "Audio output: “ASIO4ALL v2” stopped asking for audio. SoundCraft reopens it, then starts recording.");
        let away = app.awaiting.as_ref().expect("reopened first");
        assert!(away.next <= app.clock_now() && away.stopped.as_ref().is_some_and(|s| s.record), "now, with the Record waiting");
        // The reopen runs: the Record goes through.
        reopen_as_asio4all(&mut app, 15);
        look_running(&mut app, std::time::Duration::from_millis(1_200));
        assert!(app.awaiting.is_none(), "{}", app.ui.status);
        assert_eq!(app.engine.transport_requests, [soundcraft_engine::TransportRequest::Record]);
        // An output that calls back records at once.
        let mut app = asio4all();
        let s = app.engine.session_mut();
        let id = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        s.track_mut(id).unwrap().mixer.record_arm = true;
        open_asio4all(&mut app);
        let now = app.clock_now();
        app.player.as_ref().unwrap().no_callbacks_for(now);
        app.advance_test_clock(std::time::Duration::from_millis(600));
        app.player.as_ref().unwrap().callbacks_for_test(1);
        assert!(!app.reopen_before_record());
    }

    /// Record pressed while the interface known to be behind the device waited for is away:
    /// nothing to record from, and the press says which interface.
    #[test]
    fn a_record_press_while_the_interface_is_away_says_so() {
        static LIST: Endpoints = std::sync::Mutex::new(Vec::new());
        *LIST.lock().unwrap() = vec!["Speakers (Realtek(R) Audio)".into()];
        let mut app = asio4all();
        app.watch_endpoints = || watching(&LIST);
        knows_model12(&mut app);
        model12_unplugged(&mut app, true);
        look(&mut app);
        assert!(app.reopen_before_record());
        assert_eq!(app.ui.status, "Cannot record: the interface “Model 12” behind “ASIO4ALL v2” is not connected");
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    /// Windows hands-on (L): launched with the Model 12 unplugged, ASIO4ALL opened without it, and
    /// the status blamed the rate or the clock. With the interface known and none of its endpoints
    /// listed, the silence names it, and the device is waited for. With it listed, the rate or
    /// clock advice stays.
    #[test]
    fn an_open_without_the_known_interface_names_it_instead_of_the_rate() {
        static LIST: Endpoints = std::sync::Mutex::new(Vec::new());
        *LIST.lock().unwrap() = vec!["Speakers (Realtek(R) Audio)".into()];
        let mut app = asio4all();
        app.watch_endpoints = || watching(&LIST);
        knows_model12(&mut app);
        open_asio4all(&mut app);
        look(&mut app);
        feed(app.recorder.as_ref().unwrap(), false, 11);
        app.watch_signal();
        assert_eq!(app.ui.status, INTERFACE_AWAY);
        assert!(app.awaiting.is_some(), "waited for, to be reopened when its interface is back");
        if let Some(p) = app.player.take() {
            p.stop();
        }
        // The interface listed: the silence is a rate's or a clock's to tell.
        *LIST.lock().unwrap() = line_and_speakers();
        let mut app = asio4all();
        app.watch_endpoints = || watching(&LIST);
        knows_model12(&mut app);
        open_asio4all(&mut app);
        look(&mut app);
        feed(app.recorder.as_ref().unwrap(), false, 11);
        app.watch_signal();
        assert!(app.awaiting.is_none());
        assert!(app.ui.status.contains("The interface may be running at another rate"), "{}", app.ui.status);
    }

    /// Windows hands-on (L, N): the Model 12 plugged in after a launch without it, or after it was
    /// unplugged while nothing was recorded, reached nothing: no loss was registered. An endpoint
    /// that arrives while the transport is stopped and the input delivers nothing reopens the
    /// devices.
    #[test]
    fn an_arrival_while_the_input_delivers_nothing_reopens_the_devices() {
        static LIST: Endpoints = std::sync::Mutex::new(Vec::new());
        *LIST.lock().unwrap() = vec!["Speakers (Realtek(R) Audio)".into()];
        let mut app = asio4all();
        app.watch_endpoints = || watching(&LIST);
        open_asio4all(&mut app);
        feed(app.recorder.as_ref().unwrap(), false, 11);
        look(&mut app);
        LIST.lock().unwrap().push("Line (Model 12)".into());
        look_until(&mut app, "the arrival did not reopen the devices", |app| app.iface.arrival_reopen.is_some());
        // An input that delivers a signal: an arrival is none of its business.
        let mut app = asio4all();
        *LIST.lock().unwrap() = vec!["Speakers (Realtek(R) Audio)".into()];
        app.watch_endpoints = || watching(&LIST);
        open_asio4all(&mut app);
        feed(app.recorder.as_ref().unwrap(), true, 3);
        look(&mut app);
        LIST.lock().unwrap().push("Line (Model 12)".into());
        look_until(&mut app, "the arrival was not seen", |app| app.iface.arrived.iter().any(|(i, _)| i == "Model 12"));
        assert!(app.iface.arrival_reopen.is_none());
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    /// An armed audio track on In 3, as the hands-on records.
    fn arm_in3(app: &mut super::SoundApp) {
        use soundcraft_model::{ChannelFormat, Route, TrackKind};
        let s = app.engine.session_mut();
        let id = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let t = s.track_mut(id).unwrap();
        t.mixer.input = Route::Hardware("In 3".into());
        t.mixer.record_arm = true;
    }

    /// Windows hands-on (S2b, fresh profile): the Model 12 unplugged and plugged back in within
    /// 1.8 s while stopped. The endpoints left and arrived and nothing acted on it; Record pressed
    /// just after the arrival started on the dying stream with the status empty, and the output's
    /// clock check cut the take at 0.877 s of an 8 s pass. An endpoint that left and came back
    /// while the device stayed open, with no signal since, has the next Record reopen it first, at
    /// once, waiting through the quick reopens after it; nothing is learned from it.
    #[test]
    fn an_endpoint_that_left_and_came_back_has_the_next_record_reopen_first() {
        static LIST: Endpoints = std::sync::Mutex::new(Vec::new());
        *LIST.lock().unwrap() = line_and_speakers();
        let mut app = asio4all();
        app.watch_endpoints = || watching(&LIST);
        arm_in3(&mut app);
        open_asio4all(&mut app);
        feed(app.recorder.as_ref().unwrap(), true, 3);
        look(&mut app);
        LIST.lock().unwrap().retain(|e| !e.contains("Model 12"));
        look_until(&mut app, "the departure was not seen", |app| app.iface.departure.is_some());
        // The stream stopped delivering: its last signal stands still, which is no signal after
        // the departure however long the app's clock runs.
        app.advance_test_clock(super::CONFIRM + std::time::Duration::from_secs(1));
        look(&mut app);
        assert!(app.iface.departure.is_some(), "an input that stopped calling back is no signal after it");
        LIST.lock().unwrap().extend(["Line (Model 12)".to_string(), "Speakers (Model 12)".to_string()]);
        look_until(&mut app, "the arrival was not seen", |app| app.iface.departure.is_some_and(|d| d.arrived.is_some()));
        // The output still calls back now and then.
        app.player.as_ref().unwrap().no_callbacks_for(app.clock_now());
        app.advance_test_clock(std::time::Duration::from_millis(100));
        app.player.as_ref().unwrap().callbacks_for_test(1);
        app.start_recording();
        assert!(!app.engine.transport.recording, "no pass on a device not shown to run");
        assert_eq!(
            app.ui.status,
            "Audio output: an audio interface was unplugged and plugged back in while “ASIO4ALL v2” was open. SoundCraft reopens it, then starts recording."
        );
        let away = app.awaiting.as_ref().expect("reopened first");
        let s = away.stopped.as_ref().unwrap();
        assert!(s.record && s.quick == super::ARRIVAL_RETRIES.len(), "the press waits through the quick reopens");
        assert_eq!(away.next, app.clock_now(), "at once");
        assert!(app.ui.audio_interface.is_none(), "a replug may be another device's: nothing learned");
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    /// The same with the interface known, one of its endpoints leaving and coming back while
    /// another stays listed: the press names the interface. A signal well after the departure is
    /// the device running: no reopen.
    #[test]
    fn a_known_interface_that_left_and_came_back_is_named_and_a_signal_clears_it() {
        static LIST: Endpoints = std::sync::Mutex::new(Vec::new());
        *LIST.lock().unwrap() = line_and_speakers();
        let mut app = asio4all();
        app.watch_endpoints = || watching(&LIST);
        knows_model12(&mut app);
        arm_in3(&mut app);
        open_asio4all(&mut app);
        // A signal before: an arrival is then none of the no-signal reopen's business.
        feed(app.recorder.as_ref().unwrap(), true, 3);
        look(&mut app);
        LIST.lock().unwrap().retain(|e| e != "Line (Model 12)");
        look_until(&mut app, "the departure was not seen", |app| app.iface.departure.is_some());
        assert!(app.awaiting.is_none(), "one of its endpoints is still listed");
        LIST.lock().unwrap().push("Line (Model 12)".into());
        look_until(&mut app, "the arrival was not seen", |app| app.iface.departure.is_some_and(|d| d.arrived.is_some()));
        // A signal more than CONFIRM of input after it: the device runs.
        feed(app.recorder.as_ref().unwrap(), true, 31);
        look(&mut app);
        assert!(app.iface.departure.is_none());
        app.player.as_ref().unwrap().no_callbacks_for(app.clock_now());
        assert!(!app.reopen_before_record());
        // Again, with no signal after it: the press names the interface.
        LIST.lock().unwrap().retain(|e| e != "Line (Model 12)");
        look_until(&mut app, "the departure was not seen", |app| app.iface.departure.is_some());
        LIST.lock().unwrap().push("Line (Model 12)".into());
        look_until(&mut app, "the arrival was not seen", |app| app.iface.departure.is_some_and(|d| d.arrived.is_some()));
        assert!(app.reopen_before_record());
        assert_eq!(
            app.ui.status,
            "Audio output: the interface “Model 12” behind “ASIO4ALL v2” was unplugged and plugged back in. SoundCraft reopens it, then starts recording."
        );
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    /// Windows hands-on: after an arrival the first reopen never ran, and a Record pressed then was
    /// dropped when it did not. A Record pressed after an arrival reopens at once, and the press
    /// waits through the quick reopens that follow.
    #[test]
    fn after_an_arrival_a_record_press_reopens_at_once_and_waits_through_the_quick_reopens() {
        let mut app = asio4all();
        model12_unplugged(&mut app, true);
        app.awaiting.as_mut().unwrap().stopped.as_mut().unwrap().tries = 2;
        look_arrival(&mut app);
        assert!(app.reopen_before_record());
        assert_eq!(app.awaiting.as_ref().map(|a| a.next), Some(app.clock_now()), "a Record press reopens at once");
        // That reopen does not run yet: the press waits for the next one, due at once.
        reopen_as_asio4all(&mut app, 0);
        app.advance_test_clock(std::time::Duration::from_millis(1_200));
        app.watch_device_return(false);
        let away = app.awaiting.as_ref().expect("still waited for");
        assert!(away.stopped.as_ref().is_some_and(|s| s.record), "still waiting to record");
        assert_eq!(away.next, app.clock_now());
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    /// Windows hands-on (12-05; S2b learned, L2, U, S1, then U at a 3.5 s wait): with the
    /// interface known and away no lookup runs; its endpoints back, the first reopen never ran
    /// whether it came 0.2 s, 2.3 s or 3.9 s after the arrival. The lookup comes at once, however
    /// long the interface was away, so the quick reopen after it comes soon.
    #[test]
    fn the_known_interface_back_is_looked_for_at_once() {
        static LIST: Endpoints = std::sync::Mutex::new(Vec::new());
        *LIST.lock().unwrap() = line_and_speakers();
        let mut app = asio4all();
        app.watch_endpoints = || watching(&LIST);
        knows_model12(&mut app);
        open_asio4all(&mut app);
        look(&mut app);
        LIST.lock().unwrap().retain(|e| !e.contains("Model 12"));
        look_until(&mut app, "the loss was not told", |app| app.awaiting.is_some());
        app.advance_test_clock(std::time::Duration::from_secs(60));
        look(&mut app);
        LIST.lock().unwrap().push("Line (Model 12)".into());
        look_until(&mut app, "the arrival was not acted on", |app| {
            app.awaiting.as_ref().and_then(|a| a.stopped.as_ref()).is_some_and(|s| s.quick > 0)
        });
        // Looked for at once (or, when the endpoint list showed it a look before the arrival was
        // told, reopened at once: the reopen, which cannot open here, spent a quick one).
        let away = app.awaiting.as_ref().expect("still waited for");
        let reopened = away.stopped.as_ref().is_some_and(|s| s.quick < super::ARRIVAL_RETRIES.len());
        assert!(away.probe.is_some() || reopened, "looked for at once");
        assert_eq!(away.next, app.clock_now(), "nothing put off");
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    /// A lookup that was running when an endpoint arrived: one that finds the device listed
    /// reopens it at once; one that does not is run again at once, not after the backoff (it
    /// may have looked before the interface was back).
    #[test]
    fn a_lookup_across_an_arrival_is_acted_on_at_once() {
        let finished = |listed: bool| {
            let probe = std::thread::spawn(move || listed);
            while !probe.is_finished() {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            probe
        };
        let mut app = asio4all();
        model12_unplugged(&mut app, true);
        let away = app.awaiting.as_mut().unwrap();
        away.stopped.as_mut().unwrap().tries = 2;
        away.probe = Some(finished(false));
        look_arrival(&mut app);
        let away = app.awaiting.as_ref().expect("still waited for");
        assert!(away.probe.is_some() && !away.rerun, "looked for again at once");
        assert_eq!(away.next, app.clock_now());
        // Listed: reopened (one that cannot open here, which spends a quick reopen).
        let mut app = asio4all();
        model12_unplugged(&mut app, true);
        app.awaiting.as_mut().unwrap().probe = Some(finished(true));
        look_arrival(&mut app);
        let s = app.awaiting.as_ref().and_then(|a| a.stopped.as_ref()).expect("still waited for");
        assert_eq!(s.quick, super::ARRIVAL_RETRIES.len() - 1, "reopened at once");
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    /// Windows hands-on (12-05, S2b fresh and learned): while a Record press waited for a reopen,
    /// the status went back to "… SoundCraft reopens it when it is back." between reopens, then
    /// to "… then starts recording." again. It says the press waits for as long as it does.
    #[test]
    fn a_waiting_record_press_stays_said_between_reopens() {
        let mut app = asio4all();
        model12_unplugged(&mut app, true);
        look_arrival(&mut app);
        assert!(app.reopen_before_record());
        let waiting = "Audio output: “ASIO4ALL v2” stopped providing audio at its configured rate. SoundCraft reopens it, then starts recording.";
        assert_eq!(app.ui.status, waiting);
        reopen_as_asio4all(&mut app, 0);
        app.advance_test_clock(std::time::Duration::from_millis(1_200));
        app.watch_device_return(false);
        assert!(app.awaiting.as_ref().and_then(|a| a.stopped.as_ref()).is_some_and(|s| s.record), "still waiting to record");
        assert_eq!(app.ui.status, waiting, "between reopens");
        // Once the quick reopens are spent the press is dropped: the status says only the wait.
        for _ in 0..super::ARRIVAL_RETRIES.len() {
            app.advance_test_clock(std::time::Duration::from_secs(3));
            reopen_as_asio4all(&mut app, 0);
            app.advance_test_clock(std::time::Duration::from_millis(1_200));
            app.watch_device_return(false);
        }
        assert!(app.awaiting.as_ref().and_then(|a| a.stopped.as_ref()).is_some_and(|s| !s.record));
        assert_eq!(app.ui.status, stopped_status());
    }

    /// Windows hands-on (S2b): a take cut by a device loss that came back within seconds showed
    /// only "is back" a moment later, which reads as nothing lost. The back status says the
    /// recording stopped and the take was kept.
    #[test]
    fn a_device_back_after_it_cut_a_recording_says_the_take_was_cut() {
        let mut app = asio4all();
        arm_in3(&mut app);
        app.recorder = Some(soundcraft_playback::record::Recorder::detached(M12, 1_000, 12));
        feed(app.recorder.as_ref().unwrap(), true, 5);
        app.watch_signal();
        app.start_recording();
        assert!(app.engine.transport.recording, "{}", app.ui.status);
        app.output_trouble(super::OutputTrouble::ClockTooSlow, M12.into(), 1_000);
        assert!(!app.engine.transport.recording);
        reopen_as_asio4all(&mut app, 0);
        feed(app.recorder.as_ref().unwrap(), true, 1);
        app.watch_device_return(false);
        assert!(app.awaiting.is_none());
        assert_eq!(
            app.ui.status,
            format!("Audio device “{M12}” is back. SoundCraft reopened it. The recording stopped when it went away; the take is kept up to there.")
        );
    }

    /// Windows hands-on (L1, L3): "“ASIO4ALL v2” asked to be reopened. SoundCraft reopened it."
    /// showed 0.65 s after a launch with the Model 12 unplugged (the driver's reset answering the
    /// open), read as the device working. The news waits for the input to deliver; it is dropped
    /// when the input delivers only silence, and never kept while the known interface is away.
    #[test]
    fn the_reopen_after_a_reset_is_said_once_the_input_delivers() {
        const DONE: &str = "Audio input: “ASIO4ALL v2” asked to be reopened. SoundCraft reopened it.";
        let mut app = asio4all();
        open_asio4all(&mut app);
        app.show_device_problem("Audio input: “ASIO4ALL v2” asked to be reopened. SoundCraft reopens it in a moment.".into(), super::Side::Input);
        app.say_reset_reopened(DONE.into());
        assert_eq!(app.ui.status, "", "not before the input delivers");
        feed(app.recorder.as_ref().unwrap(), true, 1);
        app.watch_signal();
        assert_eq!(app.ui.status, DONE);
        // Only silence: the silence speaks instead.
        let mut app = asio4all();
        open_asio4all(&mut app);
        app.say_reset_reopened(DONE.into());
        feed(app.recorder.as_ref().unwrap(), false, 11);
        app.watch_signal();
        assert!(
            app.signal.reset_news.is_none() && app.ui.status.starts_with("Audio input: “ASIO4ALL v2” delivers only silence"),
            "{}",
            app.ui.status
        );
        // The known interface away: not kept at all.
        static LIST: Endpoints = std::sync::Mutex::new(Vec::new());
        *LIST.lock().unwrap() = vec!["Speakers (Realtek(R) Audio)".into()];
        let mut app = asio4all();
        app.watch_endpoints = || watching(&LIST);
        knows_model12(&mut app);
        open_asio4all(&mut app);
        look(&mut app);
        app.say_reset_reopened(DONE.into());
        assert!(app.signal.reset_news.is_none() && app.ui.status.is_empty());
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    /// Windows hands-on (L3, fresh profile, launched with the Model 12 unplugged): the silence
    /// notice gave only the rate or clock advice. On ASIO, with the interface not known and the
    /// input never having delivered a signal, an unplugged or switched-off interface comes first.
    #[test]
    fn a_never_heard_input_on_asio_says_the_interface_may_be_unplugged_first() {
        let mut app = asio4all();
        open_asio4all(&mut app);
        feed(app.recorder.as_ref().unwrap(), false, 11);
        app.watch_signal();
        assert!(
            app.ui.status.starts_with(
                "Audio input: “ASIO4ALL v2” delivers only silence at 1 kHz (every input exactly zero). The interface behind it may be unplugged or switched off: check that it is connected and switched on. The interface may be running at another rate"
            ),
            "{}",
            app.ui.status
        );
        // Known (and listed): the rate or clock advice alone.
        let mut app = asio4all();
        knows_model12(&mut app);
        open_asio4all(&mut app);
        feed(app.recorder.as_ref().unwrap(), false, 11);
        app.watch_signal();
        assert!(!app.ui.status.contains("unplugged"), "{}", app.ui.status);
    }

    /// Windows hands-on (L3): the reopen an arrival made delivered a signal 3.4 s after the
    /// replug, and the status showed the driver's reset text ("asked to be reopened. SoundCraft
    /// reopened it.") instead of the device back. Once that reopen's input delivers, the device is
    /// said to be back.
    #[test]
    fn the_reopen_for_an_arrival_says_the_device_is_back_once_it_delivers() {
        static LIST: Endpoints = std::sync::Mutex::new(Vec::new());
        *LIST.lock().unwrap() = line_and_speakers();
        let mut app = asio4all();
        app.watch_endpoints = || watching(&LIST);
        open_asio4all(&mut app);
        app.iface.arrival_reopen = Some(app.clock_now());
        app.signal.reset_news = Some("Audio input: “ASIO4ALL v2” asked to be reopened. SoundCraft reopened it.".into());
        app.watch_interface();
        assert_eq!(app.ui.status, "", "not before it delivers");
        app.advance_test_clock(std::time::Duration::from_secs(3));
        feed(app.recorder.as_ref().unwrap(), true, 1);
        app.watch_interface();
        app.watch_signal();
        assert_eq!(app.ui.status, format!("Audio device “{M12}” is back. SoundCraft reopened it."));
        assert!(app.iface.arrival_reopen.is_none());
        app.advance_test_clock(super::RECOVERED_NOTICE_TIME);
        app.retire_recovered_notice();
        assert_eq!(app.ui.status, "", "news for a moment");
    }

    #[test]
    fn a_reopen_is_told_by_its_input_then_its_output() {
        use super::{RUN_CHECK, Reopened, SIGNAL_CHECK, reopened};
        use soundcraft_playback::record::InputSignal::{Heard, Silent, Waiting};
        let soon = std::time::Duration::from_millis(200);
        let later = RUN_CHECK + soon;
        assert_eq!(reopened(soon, false, false, Some(Heard), true), Reopened::Back, "a signal at once");
        assert_eq!(reopened(soon, false, false, Some(Silent), true), Reopened::SilentInput);
        assert_eq!(reopened(soon, true, true, Some(Silent), false), Reopened::Checking, "never heard: the output decides");
        assert_eq!(reopened(later, false, true, Some(Silent), false), Reopened::NotRunning);
        assert_eq!(reopened(later, true, true, Some(Silent), false), Reopened::Back);
        assert_eq!(reopened(later, true, true, None, true), Reopened::Back, "no input open: the output decides");
        assert_eq!(reopened(later, true, true, Some(Waiting), true), Reopened::Checking);
        assert_eq!(reopened(SIGNAL_CHECK, true, true, Some(Waiting), true), Reopened::SilentInput, "an input that does not call back");
        assert_eq!(reopened(later, false, true, Some(Waiting), true), Reopened::NotRunning);
    }

    /// Windows hands-on (12-05, ASIO4ALL with the Model 12): a reopen that did not run was told
    /// "does not run yet" about 1.5 s after it, while one that ran delivered within 220 to 270 ms.
    /// The output decides from [`super::RUN_EARLY`] on: one that runs then is back, one that has
    /// not even started is not; one that started slowly has until [`super::RUN_CHECK`].
    #[test]
    fn a_reopen_is_told_by_its_output_from_half_a_second_on() {
        use super::{RUN_CHECK, RUN_EARLY, Reopened, callbacks_start, reopened};
        let ms = std::time::Duration::from_millis;
        let early = RUN_EARLY + ms(10);
        assert_eq!(reopened(RUN_EARLY - ms(10), false, false, None, false), Reopened::Checking);
        assert_eq!(reopened(early, false, false, None, false), Reopened::NotRunning, "not even starting: told at once");
        assert_eq!(reopened(early, true, true, None, false), Reopened::Back, "runs: back at once");
        assert_eq!(reopened(early, false, true, None, false), Reopened::Checking, "starting: has until RUN_CHECK");
        assert_eq!(reopened(RUN_CHECK, false, true, None, false), Reopened::NotRunning);
        // 100 frames at 1 kHz a callback: 2 of 5 due by 500 ms is starting, 1 is not.
        assert!(callbacks_start(2, Some(100), 1_000, ms(500)));
        assert!(!callbacks_start(1, Some(100), 1_000, ms(500)));
        assert!(!callbacks_start(0, None, 1_000, ms(500)) && callbacks_start(1, None, 1_000, ms(500)));
    }

    /// A reopen whose output called back in a burst that stopped, looked at late (a frame held
    /// up): the callbacks counted since the open pass, but none came since the last look, so it
    /// is not the device back. One that keeps calling back is.
    #[test]
    fn a_burst_of_callbacks_that_stopped_is_not_the_device_back() {
        let ms = std::time::Duration::from_millis;
        for runs_on in [false, true] {
            let mut app = asio4all();
            model12_unplugged(&mut app, false);
            reopen_as_asio4all(&mut app, 20);
            app.advance_test_clock(ms(1_200));
            app.watch_device_return(false);
            let s = app.awaiting.as_ref().and_then(|a| a.stopped.as_ref()).expect("still waited for");
            assert_eq!((s.reopens, s.check.is_some()), (0, true), "a late look tells nothing yet");
            if runs_on {
                app.player.as_ref().unwrap().callbacks_for_test(1);
            }
            app.advance_test_clock(super::DEVICE_TICK);
            app.watch_device_return(false);
            if runs_on {
                assert!(app.awaiting.is_none(), "it calls back still: back");
            } else {
                // No callback within two buffer periods and a tick of the late look: stopped.
                app.advance_test_clock(super::fresh_window(Some(100), 1_000));
                app.watch_device_return(false);
                let s = app.awaiting.as_ref().and_then(|a| a.stopped.as_ref()).expect("still waited for");
                assert_eq!((s.reopens, s.check.is_none()), (1, true), "no callback since the late look: not back");
            }
        }
    }

    /// A diagnostics reset of the health counts (`audio.health` with `reset`) during the check
    /// does not take the callbacks so far from a reopen that runs.
    #[test]
    fn a_health_reset_during_the_check_keeps_the_callbacks_counted() {
        let mut app = asio4all();
        model12_unplugged(&mut app, false);
        reopen_as_asio4all(&mut app, 8);
        app.player.as_ref().unwrap().take_health();
        look_running(&mut app, std::time::Duration::from_millis(600));
        assert!(app.awaiting.is_none(), "back: {}", app.ui.status);
    }

    /// An output that calls back every 100 ms (100 frames at 1 kHz) is seen calling back in every
    /// other look: after a look that could not tell (a frame held up), one look without a new
    /// callback is not the output stopped.
    #[test]
    fn an_output_calling_back_less_often_than_the_looks_is_back() {
        let mut app = asio4all();
        model12_unplugged(&mut app, false);
        reopen_as_asio4all(&mut app, 12);
        app.advance_test_clock(std::time::Duration::from_millis(1_200));
        app.watch_device_return(false);
        app.advance_test_clock(super::DEVICE_TICK);
        app.watch_device_return(false);
        assert!(app.awaiting.as_ref().and_then(|a| a.stopped.as_ref()).is_some_and(|s| s.check.is_some()), "still checked");
        app.player.as_ref().unwrap().callbacks_for_test(1);
        app.advance_test_clock(super::DEVICE_TICK);
        app.watch_device_return(false);
        assert!(app.awaiting.is_none(), "back: {}", app.ui.status);
    }

    /// The known interface leaves while a reopen is checked: an input signal seen before is not
    /// the device back, and the reopen is closed.
    #[test]
    fn an_interface_leaving_during_the_check_ends_the_reopen() {
        static LIST: Endpoints = std::sync::Mutex::new(Vec::new());
        LIST.lock().unwrap().push("Line (Model 12)".into());
        let mut app = asio4all();
        app.watch_endpoints = || watching(&LIST);
        knows_model12(&mut app);
        look_until(&mut app, "the endpoint list was not read", |app| app.endpoints.as_ref().and_then(|e| e.list()).is_some());
        model12_unplugged(&mut app, true);
        reopen_as_asio4all(&mut app, 0);
        feed(app.recorder.as_ref().unwrap(), true, 1);
        LIST.lock().unwrap().clear();
        std::thread::sleep(std::time::Duration::from_millis(60));
        look(&mut app);
        let s = app.awaiting.as_ref().and_then(|a| a.stopped.as_ref()).expect("still waited for");
        assert!(s.check.is_none(), "the reopen was closed");
        assert!(!app.ui.status.contains("SoundCraft reopened it"), "{}", app.ui.status);
    }

    /// A reopen with no callbacks after half a second is closed then, and, after an arrival, the
    /// next one is due at once.
    #[test]
    fn a_reopen_that_does_not_start_is_told_after_half_a_second() {
        let mut app = asio4all();
        model12_unplugged(&mut app, false);
        look_arrival(&mut app);
        reopen_as_asio4all(&mut app, 0);
        app.advance_test_clock(super::RUN_EARLY + std::time::Duration::from_millis(10));
        app.watch_device_return(false);
        let away = app.awaiting.as_ref().expect("still waited for");
        let s = away.stopped.as_ref().unwrap();
        assert_eq!((s.reopens, s.check.is_none()), (1, true), "told, not checked until RUN_CHECK");
        assert_eq!(away.next, app.clock_now(), "the next reopen at once");
    }
}
