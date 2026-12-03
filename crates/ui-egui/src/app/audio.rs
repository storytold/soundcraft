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
        self.signal.user_open(&cfg);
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
    pub fn open_audio_at_launch(&mut self) {
        if let Some(missing) = (self.find_missing)(&self.ui.audio) {
            self.wait_for_device(missing.clone(), 0);
            self.show_device_problem(
                crate::localized_format!(
                    "Audio device “{name}” is not connected. SoundCraft opens it when it is back; to use another device, choose it in Setup › Playback Engine.",
                    name = missing
                ),
                Side::Output,
            );
            return;
        }
        let (player, input) = Self::open_audio_devices(self.engine.session_arc(), &self.ui.audio);
        self.opened_at = Some(self.clock_now());
        self.player = Some(player);
        self.recorder = input;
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
        // After an idle ASIO recovery, wait for the output to reopen before attaching the input.
        if player.awaiting_asio_output() {
            return;
        }
        match player.open_input(&self.ui.audio) {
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
        if self.reopen_if_pending() {
            return;
        }
        self.watch_device_return();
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
                    self.ui.status = status;
                }
            }
        }
        let Some(p) = &self.player else { return };
        // While the device is away there is no output stream to run the transport: a Play (or a
        // record) started meanwhile stops at once, and the idle recovery keeps trying.
        let (recording, playing) = (self.engine.transport.recording, self.engine.transport.playing);
        if p.awaiting_asio_output() && (recording || playing) {
            let cause = format!("“{}” {}", p.device_name, crate::localization::text("is unavailable"));
            log::warn!("audio output trouble: “{}” is unavailable while {}; stopping the transport", p.device_name, doing(recording, playing));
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
    /// callbacks stopped or ran far too slow, or it went away while the transport ran) is kept and
    /// reopened when it runs again (`stop_and_watch`); a take in progress is kept up to there.
    fn output_trouble(&mut self, trouble: OutputTrouble, name: String, rate: u32) {
        let (cause, then) = match trouble {
            OutputTrouble::Bug => (
                crate::localization::text("the audio engine hit an internal error (see the log)").to_string(),
                "Use Reconnect audio device in Setup › Playback Engine, or restart SoundCraft.",
            ),
            // Reported while stopped, a device that went away keeps the earlier path: on ASIO the
            // idle recovery (`recover_idle_asio`) reopens it, and ASIO4ALL with the Model 12
            // unplugged while stopped came back by itself that way (Windows).
            OutputTrouble::Gone if !(self.engine.transport.recording || self.engine.transport.playing) => (
                format!("“{}” {}", name, crate::localization::text("is unavailable")),
                "Check the audio device, then use Reconnect audio device in Setup › Playback Engine.",
            ),
            OutputTrouble::Gone => (format!("“{}” {}", name, crate::localization::text("is unavailable")), BACK_WHEN_BACK),
            OutputTrouble::Stalled => (format!("“{}” {}", name, crate::localization::text("stopped asking for audio")), BACK_WHEN_BACK),
            OutputTrouble::ClockTooSlow => {
                (format!("“{}” {}", name, crate::localization::text("stopped providing audio at its configured rate")), BACK_WHEN_BACK)
            }
            OutputTrouble::Reset => {
                let cause = format!("“{}” {}", name, crate::localization::text("asked to be reopened"));
                let (recording, playing) = (self.engine.transport.recording, self.engine.transport.playing);
                let then = self.reopen_after_reset(&cause, false);
                self.show_device_problem(output_status(recording, playing, &cause, &then), Side::Output);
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
            self.stop_and_watch(name, status);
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
        self.reopen_devices(true);
        // The chosen device is gone: the status line already says it is waited for.
        if self.awaiting.is_some() {
            return true;
        }
        let silent = self.player.as_ref().is_none_or(|p| p.silent);
        if input && !silent && self.recorder.is_none() {
            self.ensure_input();
            if self.recorder_failed {
                // `ensure_input` said why the input did not open.
                return true;
            }
        }
        let input_open = self.recorder.is_some();
        let mut status = reset_reopen_status(&cause, input, silent, input_open);
        // The reset that answers the reopen of a rate fallback is part of it: its news stays.
        if !silent
            && !(input && !input_open)
            && let Some(note) = self.signal.recent_note(self.clock_now())
        {
            status = note;
        }
        if silent {
            self.show_device_problem(status, Side::Output);
        } else if input && !input_open {
            self.show_device_problem(status, Side::Input);
        } else {
            self.device_problem = None;
            self.ui.status = status;
        }
        true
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
    /// reset in this frame, joins the one reopen. Says what happens next.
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
        // Stop first in every case: stopping finishes the take with the recorder still open.
        let then = match &trouble {
            Trouble::Reset(what) => self.reopen_after_reset(what, true),
            Trouble::Device(what) => {
                // Reported once: the input closes here until Reconnect.
                log::warn!("audio input trouble: {what} while {}; the input closes until Reconnect", doing(recording, false));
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
                log::warn!("audio input trouble: writing the take failed while {}: {what}", doing(recording, false));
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
                let s = away.stopped.take().unwrap_or(StoppedDevice { status, tries: 0, check: None });
                stopped = Some((away.name, s));
            }
        }
        if automatic && let Some(missing) = (self.find_missing)(&self.ui.audio) {
            self.wait_for_device(missing, at);
            // A device that stopped providing audio and is now not even listed: still waited for
            // as one that stopped, with its status.
            if let Some((_, s)) = stopped {
                self.show_device_problem(s.status.clone(), Side::Output);
                let now = self.clock_now();
                if let Some(away) = &mut self.awaiting {
                    away.next = now + retry_delay(s.tries);
                    away.stopped = Some(s);
                }
            }
            return;
        }
        // The reset that stopped the transport is answered: the device opens again.
        self.reset_stopped = None;
        let (player, input) = Self::open_audio_devices(self.engine.session_arc(), &self.ui.audio);
        let other = self.ui.audio.output.clone().filter(|want| !player.silent && *want != player.device_name);
        self.attach_midi(&player);
        player.locate(at);
        let input_opened = input.is_some();
        self.recorder = input;
        self.opened_at = Some(self.clock_now());
        self.reset_since_open = false;
        let started = !player.silent;
        let opened = player.device_name.clone();
        let callbacks = player.health().callbacks;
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
        if let Some((name, mut s)) = stopped {
            if started && other.is_none() {
                let now = self.clock_now();
                s.check = Some((now, callbacks));
                self.show_device_problem(s.status.clone(), Side::Output);
                self.awaiting = Some(AwaitDevice { name, next: now, probe: None, stopped: Some(s) });
            } else {
                self.not_running_yet(name, s);
            }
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
        at
    }

    /// The chosen device `missing` was not there at an automatic reopen: run the silent clock from
    /// position `at`, keep the choice, open no other device's input either, say so, and look for
    /// the device every [`DEVICE_POLL`] (see `watch_device_return`).
    fn wait_for_device(&mut self, missing: String, at: super::Samples) {
        log::warn!(
            "audio device “{missing}” is disconnected: SoundCraft keeps it chosen, runs without audio, and looks for it every {DEVICE_POLL:?} to reopen it"
        );
        self.run_without_device(at);
        self.signal.lost = Some(missing.clone());
        self.awaiting = Some(AwaitDevice { name: missing.clone(), next: self.clock_now() + DEVICE_POLL, probe: None, stopped: None });
        let stopped = self.reset_stopped.take();
        self.show_device_problem(disconnected_status(&missing, stopped), Side::Output);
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
    fn stop_and_watch(&mut self, name: String, status: String) {
        // The take still taking in its tail keeps what the input gave it; the device gives it
        // nothing more, so there is no wait.
        self.end_take_tail();
        let at = self.close_audio();
        log::warn!(
            "audio device “{name}” stopped providing audio: SoundCraft keeps it chosen, runs without audio, and tries to reopen it while the transport is stopped (first in {DEVICE_POLL:?})"
        );
        self.run_without_device(at);
        self.signal.lost = Some(name.clone());
        self.awaiting = Some(AwaitDevice {
            name,
            next: self.clock_now() + DEVICE_POLL,
            probe: None,
            stopped: Some(StoppedDevice { status: status.clone(), tries: 0, check: None }),
        });
        self.show_device_problem(status, Side::Output);
    }

    /// A reopen of the device `name` waited for did not prove it back (`s`: its output did not
    /// run, or its input delivered no signal; see [`reopened`]): close it again, run the silent
    /// clock, and try again, each time a little later ([`retry_delay`]).
    fn not_running_yet(&mut self, name: String, mut s: StoppedDevice) {
        s.tries += 1;
        s.check = None;
        let delay = retry_delay(s.tries);
        log::info!("audio device “{name}” does not run yet after reopen {}; trying again in {delay:?}", s.tries);
        if self.is_playing() || self.engine.transport.recording {
            self.stop_play();
        }
        self.settle_take_tail();
        let at = self.close_audio();
        self.run_without_device(at);
        self.show_device_problem(s.status.clone(), Side::Output);
        self.awaiting = Some(AwaitDevice { name, next: self.clock_now() + delay, probe: None, stopped: Some(s) });
    }

    /// While a chosen device is away (`wait_for_device`, `stop_and_watch`), look for it every
    /// [`DEVICE_POLL`] on a thread of its own (a lookup lists the audio system's devices, and on
    /// ASIO loads drivers), and reopen it once it is listed and the transport is stopped. An audio
    /// endpoint that arrives meanwhile ([`EndpointWatch`]) has it looked for at once.
    ///
    /// A reopen is the device back only once it proves it ([`reopened`]): its input delivers a
    /// signal, or its output calls back ([`callbacks_run`] within [`RUN_CHECK`]) and its input,
    /// if it delivered a signal before the device went away, delivers one again. Otherwise it is
    /// closed again and tried again later ([`retry_delay`]), and the status line keeps naming the
    /// device that went away. Windows, ASIO4ALL with a TASCAM Model 12 unplugged while recording:
    /// the driver stayed listed, its reopen called back with exact zeros, and the status said "is
    /// back"; plugging the Model 12 back in then reached nothing. Pro Tools keeps unavailable
    /// hardware as inactive (Reference Guide p. 58) and shows unavailable hardware inputs and
    /// outputs as such (p. 97): a device whose interface is away is not shown as back.
    ///
    /// [`EndpointWatch`]: soundcraft_playback::endpoints::EndpointWatch
    pub(super) fn watch_device_return(&mut self) {
        let busy = self.engine.transport.recording || self.is_playing();
        let now = self.clock_now();
        if self.awaiting.is_none() {
            self.endpoints = None;
            return;
        }
        if self.endpoints.is_none() {
            self.endpoints = (self.watch_endpoints)();
        }
        let arrival = self.endpoints.as_mut().is_some_and(|w| w.arrived());
        let check = self.awaiting.as_ref().and_then(|a| a.stopped.as_ref()).and_then(|s| s.check);
        let Some(away) = &mut self.awaiting else { return };
        if arrival {
            log::info!("audio endpoint arrived while “{}” is away: looking for it now", away.name);
            if let Some(s) = &mut away.stopped {
                s.tries = 0;
            }
            away.next = away.next.min(now + ARRIVAL_SETTLE);
        }
        if let Some((since, base)) = check {
            let elapsed = now.saturating_duration_since(since);
            let open = self.player.as_ref().filter(|p| !p.silent);
            let callbacks = open.map_or(0, |p| p.health().callbacks.saturating_sub(base));
            let runs = open.is_some_and(|p| callbacks_run(callbacks, p.device_buffer_running.or(p.device_buffer), p.device_rate, elapsed));
            let input = self.recorder.as_ref().map(|r| r.signal());
            let system = self.ui.audio.system.clone();
            let expected =
                self.recorder.as_ref().is_some_and(|r| self.signal.heard.as_ref().is_some_and(|h| h.system == system && h.device == r.device_name));
            let verdict = reopened(elapsed, runs, input, expected);
            if verdict == Reopened::Checking {
                return;
            }
            let name = away.name.clone();
            let Some(s) = self.awaiting.take().and_then(|a| a.stopped) else { return };
            match verdict {
                Reopened::Back => {
                    log::info!(
                        "audio device “{name}” runs again after reopen {}: {callbacks} callbacks in {elapsed:?}, input {input:?}",
                        s.tries + 1
                    );
                    self.device_problem = None;
                    self.ui.status = crate::localized_format!("Audio device “{name}” is back. SoundCraft reopened it.", name = name);
                }
                Reopened::SilentInput => {
                    log::warn!(
                        "audio device “{name}” opens again, but its input delivers no signal ({input:?} after {elapsed:?}; it delivered one before the device went away): the interface behind the driver is still away"
                    );
                    self.not_running_yet(name, s);
                }
                Reopened::NotRunning | Reopened::Checking => self.not_running_yet(name, s),
            }
            return;
        }
        if let Some(probe) = away.probe.take_if(|p| p.is_finished()) {
            if probe.join().unwrap_or(false) && !busy {
                log::info!("audio device “{}” is listed: reopening it", away.name);
                self.reopen_devices(true);
                return;
            }
            away.next = now + away.stopped.as_ref().map_or(DEVICE_POLL, |s| retry_delay(s.tries));
        }
        if away.probe.is_none() && now >= away.next && !busy {
            let (cfg, find) = (self.ui.audio.clone(), self.find_missing);
            away.probe = std::thread::Builder::new().name("audio device probe".into()).spawn(move || find(&cfg).is_none()).ok();
        }
    }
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

/// How a reopen shows `elapsed` after it: whether its output `runs` ([`callbacks_run`]), the
/// signal of its input if one opened, and whether that input delivered a signal before the
/// device went away (`expected`). A signal is the device back at once. Exact zeros from an input
/// that delivered a signal before are a driver that opens with its interface away (ASIO4ALL),
/// and so is such an input that calls back nothing for [`SIGNAL_CHECK`]. An input that never
/// delivered a signal tells nothing either way: the output decides.
fn reopened(elapsed: std::time::Duration, runs: bool, input: Option<soundcraft_playback::record::InputSignal>, expected: bool) -> Reopened {
    use soundcraft_playback::record::InputSignal;
    match input {
        Some(InputSignal::Heard) => return Reopened::Back,
        Some(InputSignal::Silent) if expected => return Reopened::SilentInput,
        _ => {}
    }
    if elapsed < RUN_CHECK {
        return Reopened::Checking;
    }
    if !runs {
        return Reopened::NotRunning;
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

/// How long a reopen of a device that went away has to show that it calls back.
const RUN_CHECK: std::time::Duration = std::time::Duration::from_secs(1);

/// How long the input of such a reopen has to call back at all, when it delivered a signal before
/// the device went away: a second of exact zeros is told by the input itself
/// ([`soundcraft_playback::record::SILENT_AFTER`]); this is for an input that does not call back.
const SIGNAL_CHECK: std::time::Duration = std::time::Duration::from_secs(3);

/// How soon after an audio endpoint arrives the device waited for is looked for: the driver of an
/// interface just plugged in may need a moment before it opens.
const ARRIVAL_SETTLE: std::time::Duration = std::time::Duration::from_secs(1);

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

/// A chosen device that went away (see `SoundApp::wait_for_device`) or stopped providing audio
/// (`SoundApp::stop_and_watch`): its name, when to look for it next, the lookup running now, which
/// says whether it is listed, and, once a reopen of it was tried or for one that stopped, how its
/// reopens went.
pub(crate) struct AwaitDevice {
    name: String,
    next: web_time::Instant,
    probe: Option<std::thread::JoinHandle<bool>>,
    stopped: Option<StoppedDevice>,
}

/// A device waited for once a reopen of it is tried: one that stopped providing audio
/// (`SoundApp::stop_and_watch`), or one that went away and is listed again. The status that says
/// so, the reopens that did not prove the device back, and the reopen being checked now (when it
/// opened, and the output's callbacks then).
pub(crate) struct StoppedDevice {
    status: String,
    tries: u32,
    check: Option<(web_time::Instant, u64)>,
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
    /// The input SoundCraft left for the rate it last delivered a signal at, because it delivered
    /// only silence.
    left: Option<OpenInput>,
    /// The user chose the left rate again: its silence is only said from then on.
    insisted: bool,
    /// The status of the last rate fallback and when it was, kept over a reset its reopen brings.
    note: Option<(String, web_time::Instant)>,
    /// The device that last went away or stopped providing audio (`SoundApp::wait_for_device`,
    /// `SoundApp::stop_and_watch`), until an input delivers a signal again: a silence that follows
    /// it is that device's, not a rate's or a clock's.
    lost: Option<String>,
    /// The status that said the last take is silent, to go once the devices open again.
    take_note: Option<String>,
    /// The recorded inputs (device channels) said to deliver only exact zeros now, while recording
    /// (see `SoundApp::watch_recorded_inputs`), and the status that said so.
    quiet: Vec<usize>,
    quiet_shown: Option<String>,
}

impl SignalWatch {
    /// The devices open again: a new stream, measured anew. The silence statuses shown (the open
    /// input's, and the last take's), which are old news now.
    fn opened(&mut self) -> [Option<String>; 3] {
        self.said = None;
        self.quiet.clear();
        [self.shown.take(), self.take_note.take(), self.quiet_shown.take()]
    }

    /// A recording starts: which of its inputs is silent is measured anew.
    pub(super) fn new_take(&mut self) {
        self.quiet.clear();
        self.quiet_shown = None;
    }

    /// The user opens the devices with `cfg` (Apply, Reconnect): choosing again the rate
    /// SoundCraft left is the user's to make, so from then on its silence is only said.
    fn user_open(&mut self, cfg: &soundcraft_playback::AudioConfig) {
        self.note = None;
        if let Some(left) = &self.left
            && cfg.sample_rate == Some(left.rate)
            && cfg.system == left.system
        {
            log::info!("audio input silent: {} Hz chosen again after SoundCraft left it; its silence is only reported", left.rate);
            self.insisted = true;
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
                if self.signal.heard.as_ref() != Some(&here) {
                    log::info!("audio input signal: “{}” delivers a signal at {} Hz", here.device, here.rate);
                    if self.signal.left.as_ref() == Some(&here) {
                        self.signal.left = None;
                        self.signal.insisted = false;
                    }
                    self.signal.heard = Some(here);
                }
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
    /// recorded (the status line says how it went), from its first frame to its last.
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
        let busy = recording || self.is_playing();
        let back = self.signal.heard.as_ref().filter(|h| h.system == here.system && h.device == here.device && h.rate != here.rate).map(|h| h.rate);
        let insisted = self.signal.insisted && self.signal.left.as_ref() == Some(&here);
        if self.signal.said.is_none() {
            log::warn!(
                "audio input silent: “{}” delivered only exact zeros on all {channels} channel(s) for {:?} after it opened at {} Hz",
                here.device,
                soundcraft_playback::record::SILENT_AFTER,
                here.rate
            );
        }
        // After a device went away, the silence is that device's: no rate to go back to.
        if let Some(to) = back.filter(|_| !insisted && !busy && self.signal.lost.is_none()) {
            log::info!("audio input silent: going back to {to} Hz, where “{}” last delivered a signal", here.device);
            let note = crate::localized_format!(
                "Audio input: “{name}” delivered only silence at {rate} (every input exactly zero), so SoundCraft went back to {to}, where it delivered audio. To record at {rate}, set the interface to {rate} first, then choose {rate} again in Setup › Playback Engine.",
                name = here.device,
                rate = khz(here.rate),
                to = khz(to)
            );
            self.signal.left = Some(here);
            self.signal.insisted = false;
            self.ui.audio.sample_rate = Some(to);
            self.reopen_devices(true);
            self.signal.note = Some((note.clone(), self.clock_now()));
            self.device_problem = None;
            self.ui.status = note;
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
        let status = if recording {
            crate::localized_format!("Recording: {what}. {then}", what = what, then = then)
        } else {
            input_status(false, &what, &then)
        };
        self.signal.shown = Some(status.clone());
        self.ui.status = status;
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

/// `rate` in kHz as a user reads it: "48 kHz", "44.1 kHz", "22.05 kHz".
fn khz(rate: u32) -> String {
    let k = format!("{:.2}", f64::from(rate) / 1000.0);
    format!("{} kHz", k.trim_end_matches('0').trim_end_matches('.'))
}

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
        output_status(false, false, cause, crate::localization::text("Use Reconnect audio device in Setup › Playback Engine."))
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
    use super::{
        AUTO_REOPEN_GAP, AUTO_REOPEN_LIMIT, OWN_OPEN_WINDOW, Side, follows_own_open, idle_recovery_status, input_status, may_reopen, output_status,
        reset_reopen_status,
    };
    use soundcraft_playback::IdleRecovery;
    use std::time::{Duration, Instant};

    #[test]
    fn a_reset_reopen_that_found_no_output_says_to_reconnect() {
        // The reopen falls back to the silent clock when no output stream starts: then nothing
        // plays, and the status line says to reconnect instead of "SoundCraft reopened it.".
        let cause = "“Model Mixer ASIO” asked to be reopened";
        assert_eq!(reset_reopen_status(cause, false, false, true), "Audio output: “Model Mixer ASIO” asked to be reopened. SoundCraft reopened it.");
        assert_eq!(reset_reopen_status(cause, true, false, true), "Audio input: “Model Mixer ASIO” asked to be reopened. SoundCraft reopened it.");
        assert_eq!(
            reset_reopen_status(cause, false, true, true),
            "Audio output: “Model Mixer ASIO” asked to be reopened. Use Reconnect audio device in Setup › Playback Engine."
        );
        assert_eq!(
            reset_reopen_status(cause, true, true, false),
            "Audio output: “Model Mixer ASIO” asked to be reopened. Use Reconnect audio device in Setup › Playback Engine.",
            "no output started: that is what the user must fix"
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
        if app.recorder_failed {
            assert!(app.ui.status.starts_with("No audio input: "), "{}", app.ui.status);
        } else {
            assert_eq!(app.ui.status, reset_reopen_status(CAUSE, true, silent, app.recorder.is_some()));
        }
        if !silent && app.recorder.is_some() {
            assert_eq!(app.ui.status, format!("Audio input: {CAUSE}. SoundCraft reopened it."));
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
        assert_eq!(app.ui.status, note);
        assert!(app.player.is_some(), "the devices were reopened");
        // ASIO4ALL answers the reopen with a reset: its reopen keeps the fallback's news.
        app.input_trouble(soundcraft_playback::record::Trouble::Reset(format!("“{DEV}” asked to be reopened")), false);
        assert!(app.reopen_pending.is_some());
        assert_eq!(app.ui.status, note, "the frame before the reopen keeps the news too");
        app.watch_output();
        if !app.player.as_ref().is_none_or(|p| p.silent) {
            assert_eq!(app.ui.status, note);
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
        app.watch_device_return();
        while app.awaiting.as_ref().and_then(|a| a.probe.as_ref()).is_some_and(|p| !p.is_finished()) {
            std::thread::yield_now();
        }
        app.watch_device_return();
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
            app.watch_device_return();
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
        app.watch_device_return();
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
        app.watch_device_return();
        assert!(app.awaiting.is_none());
        assert_eq!(app.ui.status, format!("Audio device “{M12}” is back. SoundCraft reopened it."));
        app.watch_signal();
        assert_eq!(app.signal.lost, None, "a signal again: the loss is over");
    }

    /// An input that never delivered a signal tells nothing: the output's callbacks decide. When
    /// its silence is then said, it names the device that went away, not a rate or a clock.
    #[test]
    fn silence_after_a_device_went_away_names_that_device() {
        let mut app = asio4all();
        model12_unplugged(&mut app, false);
        reopen_as_asio4all(&mut app, 15);
        feed(app.recorder.as_ref().unwrap(), false, 5);
        app.advance_test_clock(std::time::Duration::from_millis(1_200));
        app.watch_device_return();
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

    static ENDPOINTS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

    /// Plugging the Model 12 back in reached neither ASIO4ALL's stream nor SoundCraft: the wait
    /// only tried again at its next retry, up to 8 s later. An audio endpoint that arrives has the
    /// device looked for at once (after a settling second), with the retries counted afresh.
    #[test]
    fn an_endpoint_arrival_has_the_device_looked_for_at_once() {
        let mut app = asio4all();
        app.watch_endpoints = || {
            Some(soundcraft_playback::endpoints::EndpointWatch::with_lister(
                || Some(ENDPOINTS.lock().unwrap().clone()),
                std::time::Duration::from_millis(5),
            ))
        };
        model12_unplugged(&mut app, true);
        let now = app.clock_now();
        let away = app.awaiting.as_mut().unwrap();
        away.stopped.as_mut().unwrap().tries = 2;
        away.next = now + super::retry_delay(2);
        app.watch_device_return();
        assert!(app.endpoints.is_some(), "the watch runs while the device is away");
        std::thread::sleep(std::time::Duration::from_millis(30));
        ENDPOINTS.lock().unwrap().push("Line (Model 12)".into());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while app.awaiting.as_ref().is_some_and(|a| a.next > now + super::ARRIVAL_SETTLE) {
            assert!(std::time::Instant::now() < deadline, "the arrival was not acted on");
            std::thread::sleep(std::time::Duration::from_millis(5));
            app.watch_device_return();
        }
        assert_eq!(app.awaiting.as_ref().and_then(|a| a.stopped.as_ref()).map(|s| s.tries), Some(0), "retries counted afresh");
        app.advance_test_clock(super::ARRIVAL_SETTLE);
        app.watch_device_return();
        assert!(app.awaiting.as_ref().is_some_and(|a| a.probe.is_some()), "looked for now, not at the next retry");
        // Back (by Reconnect here): the watch stops.
        app.reconnect_audio();
        app.watch_device_return();
        assert!(app.endpoints.is_none());
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    #[test]
    fn a_reopen_is_told_by_its_input_then_its_output() {
        use super::{RUN_CHECK, Reopened, SIGNAL_CHECK, reopened};
        use soundcraft_playback::record::InputSignal::{Heard, Silent, Waiting};
        let soon = std::time::Duration::from_millis(200);
        let later = RUN_CHECK + soon;
        assert_eq!(reopened(soon, false, Some(Heard), true), Reopened::Back, "a signal at once");
        assert_eq!(reopened(soon, false, Some(Silent), true), Reopened::SilentInput);
        assert_eq!(reopened(soon, true, Some(Silent), false), Reopened::Checking, "never heard: the output decides");
        assert_eq!(reopened(later, false, Some(Silent), false), Reopened::NotRunning);
        assert_eq!(reopened(later, true, Some(Silent), false), Reopened::Back);
        assert_eq!(reopened(later, true, None, true), Reopened::Back, "no input open: the output decides");
        assert_eq!(reopened(later, true, Some(Waiting), true), Reopened::Checking);
        assert_eq!(reopened(SIGNAL_CHECK, true, Some(Waiting), true), Reopened::SilentInput, "an input that does not call back");
        assert_eq!(reopened(later, false, Some(Waiting), true), Reopened::NotRunning);
    }
}
