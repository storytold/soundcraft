use super::{MeterDisplay, OutputTrouble, Player, SoundApp, Trouble};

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
        self.ui.audio = cfg;
        self.auto_reopened = None;
        // The new player starts stopped: so does the transport, as with Reconnect.
        if self.is_playing() {
            self.stop_play();
        }
        self.reopen_audio();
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
                self.ui.status = crate::localized_format!("No audio input: {e}", e = e.message);
            }
        }
    }

    /// Stop the transport, keeping a take in progress, when the audio output fails. An output that
    /// asked for its stream to be rebuilt is reopened on the next frame unless it asked again too
    /// soon (`reopen_after_reset`), and an idle ASIO output whose clock ran too slow is rebuilt
    /// (`Player::recover_idle_asio`), with the status line saying what happened.
    pub(super) fn watch_output(&mut self) {
        if let Some(cause) = self.reopen_pending.take() {
            self.reopen_devices();
            let silent = self.player.as_ref().is_none_or(|p| p.silent);
            self.ui.status = reset_reopen_status(&cause, silent);
            return;
        }
        if let Some(p) = &mut self.player {
            let outcome = p.recover_idle_asio(
                self.engine.transport.playing,
                self.engine.transport.recording,
                !self.engine.transport_requests.is_empty(),
                || {
                    self.recorder = None;
                    self.recorder_failed = false;
                },
            );
            // Without this the status line keeps the last advice (to reconnect by hand) after the
            // device came back on its own, and says nothing while it is away.
            if let Some(status) = idle_recovery_status(outcome, &p.device_name) {
                self.ui.status = status;
            }
        }
        let Some(p) = &self.player else { return };
        // While the device is away there is no output stream to run the transport: a Play (or a
        // record) started meanwhile stops at once, and the idle recovery keeps trying.
        let (recording, playing) = (self.engine.transport.recording, self.engine.transport.playing);
        if p.awaiting_asio_output() && (recording || playing) {
            let cause = format!("“{}” {}", p.device_name, crate::localization::text("is unavailable"));
            self.stop_play();
            self.ui.status = output_status(recording, playing, &cause, crate::localization::text("SoundCraft reopens it when it is back."));
            return;
        }
        let Some(trouble) = p.trouble() else { return };
        let name = p.device_name.clone();
        let (cause, then) = match trouble {
            OutputTrouble::Bug => (
                crate::localization::text("the audio engine hit an internal error (see the log)").to_string(),
                crate::localization::text("Use Reconnect audio device in Setup › Playback Engine, or restart SoundCraft."),
            ),
            OutputTrouble::Gone => (
                format!("“{}” {}", name, crate::localization::text("is unavailable")),
                crate::localization::text("Check the audio device, then use Reconnect audio device in Setup › Playback Engine."),
            ),
            OutputTrouble::Stalled => (
                format!("“{}” {}", name, crate::localization::text("stopped asking for audio")),
                crate::localization::text("Use Reconnect audio device in Setup › Playback Engine."),
            ),
            OutputTrouble::ClockTooSlow => (
                format!("“{}” {}", name, crate::localization::text("stopped providing audio at its configured rate")),
                crate::localization::text("Check the audio device, then use Reconnect audio device in Setup › Playback Engine."),
            ),
            OutputTrouble::Reset => {
                let cause = format!("“{}” {}", name, crate::localization::text("asked to be reopened"));
                let (recording, playing) = (self.engine.transport.recording, self.engine.transport.playing);
                let then = self.reopen_after_reset(&cause);
                self.ui.status = output_status(recording, playing, &cause, then);
                return;
            }
        };
        let (recording, playing) = (self.engine.transport.recording, self.engine.transport.playing);
        if recording || playing {
            self.stop_play();
        }
        if trouble == OutputTrouble::ClockTooSlow {
            // The input shares the failed driver: it reopens with Reconnect, not on its own.
            self.settle_take_tail();
            self.recorder = None;
            self.recorder_failed = true;
        }
        self.ui.status = output_status(recording, playing, &cause, then);
    }

    /// The device asked for its stream to be rebuilt (cpal's `StreamInvalidated` on any audio
    /// system, for example an ASIO driver's reset request after its buffer size changed in the
    /// driver's own settings). Stop the transport, keeping a take in progress up to here, and
    /// reopen the device on the next frame, as Reconnect audio
    /// device does, so that the input of the same device, reporting its reset in this frame, joins
    /// the one reopen. Says what happens next. A device that asks again within [`AUTO_REOPEN_GAP`]
    /// of the last automatic reopen is left to the user, so a driver that keeps resetting cannot
    /// keep the app reopening it. A user's open (Apply, Reconnect) ends that guard: ASIO4ALL asks
    /// for a reset shortly after an Apply (on the input stream when the input opened first), and a
    /// second Apply soon after would otherwise need a Reconnect by hand.
    fn reopen_after_reset(&mut self, cause: &str) -> &'static str {
        if self.is_playing() || self.engine.transport.recording {
            self.stop_play();
        }
        // The take still taking in its tail keeps what the input gave it before the reset.
        self.settle_take_tail();
        // The input of a resetting device is gone too; it opens again, first, with the reopened
        // devices (`reopen_audio`).
        self.recorder = None;
        self.recorder_failed = true;
        if self.reopen_pending.is_some() {
            return crate::localization::text("SoundCraft reopens it in a moment.");
        }
        let now = std::time::Instant::now();
        if may_reopen(self.auto_reopened, now) {
            self.auto_reopened = Some(now);
            self.reopen_pending = Some(cause.to_string());
            crate::localization::text("SoundCraft reopens it in a moment.")
        } else {
            crate::localization::text("Use Reconnect audio device in Setup › Playback Engine.")
        }
    }

    /// Stop recording, keeping the take, when the input device or the disk fails, and say as soon
    /// as a slow disk loses input. An input that asked for its stream to be rebuilt is reopened
    /// with the output (`reopen_after_reset`).
    pub(super) fn watch_input(&mut self) {
        let recording = self.engine.transport.recording;
        let Some(r) = &mut self.recorder else { return };
        if let Some(trim) = r.monitor.take_trim() {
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
            Trouble::Reset(what) => self.reopen_after_reset(what),
            Trouble::Device(_) => {
                if recording {
                    self.stop_play();
                }
                // The take still taking in its tail needs the input it records from.
                self.settle_take_tail();
                self.recorder = None;
                self.recorder_failed = true;
                crate::localization::text("Reconnect it, then use Reconnect audio device in Setup › Playback Engine.")
            }
            Trouble::Disk(_) => {
                if recording {
                    self.stop_play();
                }
                crate::localization::text("Check the disk, then record again.")
            }
        };
        let (Trouble::Reset(what) | Trouble::Device(what) | Trouble::Disk(what)) = trouble;
        self.ui.status = input_status(recording, &what, then);
    }

    /// Reopen the audio devices, keeping a take in progress (Setup › Playback Engine › Reconnect
    /// audio device). A user's reopen ends the guard against a device that keeps resetting
    /// (`reopen_after_reset`).
    pub fn reconnect_audio(&mut self) {
        self.auto_reopened = None;
        self.reopen_devices();
    }

    /// Reopen the audio devices, keeping a take in progress: Reconnect, and the automatic reopen
    /// after a device reset.
    fn reopen_devices(&mut self) {
        // A reopen pending after a device reset is done now.
        self.reopen_pending = None;
        if self.is_playing() || self.engine.transport.recording {
            self.stop_play();
        }
        self.settle_take_tail();
        self.reopen_audio();
    }

    /// Close the open audio devices and open those of `ui.audio`, input first (see
    /// [`Self::open_audio_devices`]), keeping the transport position: Apply, Reconnect, and the
    /// automatic reopen after a device reset all come here.
    fn reopen_audio(&mut self) {
        let at = self.position();
        // Keep what open plugin editors changed: the plugins go with the old player.
        self.capture_plugin_states();
        // The device opened here replaces one a device reset would have reopened.
        self.reopen_pending = None;
        // Drop the old player and input, with all their streams, before the devices open again:
        // the new input is then the first stream the driver calls back, and an ASIO driver is
        // loaded once per process, so dropping an old stream after the new ones opened would stop
        // them too (or reuse a disconnected driver instance). Its plugin editors go with it and are
        // closed here, on the main thread, or they would stay on screen orphaned.
        if let Some(p) = self.player.take() {
            p.stop();
            p.close_editors();
            drop(p);
        }
        self.recorder = None;
        self.recorder_failed = false;
        let (player, input) = Self::open_audio_devices(self.engine.session_arc(), &self.ui.audio);
        self.attach_midi(&player);
        player.locate(at);
        self.recorder = input;
        self.player = Some(player);
    }
}

/// The shortest time between two automatic reopens after a device reset (see
/// `SoundApp::reopen_after_reset`).
const AUTO_REOPEN_GAP: std::time::Duration = std::time::Duration::from_secs(10);

/// Whether a device reset at `now` may be answered by reopening the device automatically, given
/// the last automatic reopen `last`.
fn may_reopen(last: Option<std::time::Instant>, now: std::time::Instant) -> bool {
    last.is_none_or(|t| now.saturating_duration_since(t) >= AUTO_REOPEN_GAP)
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

/// The status line after the automatic reopen that followed a device reset (`cause`). A reopen
/// that could not start an output stream falls back to the silent clock, which has no recovery of
/// its own: the user must reconnect.
fn reset_reopen_status(cause: &str, silent: bool) -> String {
    let then = if silent {
        crate::localization::text("Use Reconnect audio device in Setup › Playback Engine.")
    } else {
        crate::localization::text("SoundCraft reopened it.")
    };
    output_status(false, false, cause, then)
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
    use super::{AUTO_REOPEN_GAP, idle_recovery_status, input_status, may_reopen, output_status, reset_reopen_status};
    use soundcraft_playback::IdleRecovery;
    use std::time::{Duration, Instant};

    #[test]
    fn a_reset_reopen_that_found_no_output_says_to_reconnect() {
        // The reopen falls back to the silent clock when no output stream starts; the status line
        // said "SoundCraft reopened it." while nothing played, and nothing later corrected it.
        let cause = "“Model Mixer ASIO” asked to be reopened";
        assert_eq!(reset_reopen_status(cause, false), "Audio output: “Model Mixer ASIO” asked to be reopened. SoundCraft reopened it.");
        assert_eq!(
            reset_reopen_status(cause, true),
            "Audio output: “Model Mixer ASIO” asked to be reopened. Use Reconnect audio device in Setup › Playback Engine."
        );
    }

    #[test]
    fn an_idle_recovery_says_whether_the_device_is_back() {
        // On a Model 12 put in USB STORAGE mode or unplugged and plugged back, the status line kept
        // "use Reconnect audio device" after SoundCraft had reopened the device on its own.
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
    fn a_reset_is_reopened_automatically_unless_one_was_just_reopened() {
        let now = Instant::now();
        assert!(may_reopen(None, now), "the first reset reopens the device");
        assert!(!may_reopen(Some(now), now), "a device that resets again at once is left to the user");
        assert!(!may_reopen(Some(now), now + AUTO_REOPEN_GAP - Duration::from_millis(1)));
        assert!(may_reopen(Some(now), now + AUTO_REOPEN_GAP), "a later reset reopens it again");
    }

    const REOPENS: &str = "SoundCraft reopens it in a moment.";
    const LEFT_TO_USER: &str = "Use Reconnect audio device in Setup › Playback Engine.";
    const CAUSE: &str = "“ASIO4ALL v2” asked to be reopened";

    /// An app whose device reset was just reopened automatically, as `watch_output` does on the
    /// next frame.
    fn app_after_an_automatic_reopen() -> super::SoundApp {
        let mut app = super::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::services::Services::default());
        assert_eq!(app.reopen_after_reset(CAUSE), REOPENS);
        app.watch_output();
        assert!(app.reopen_pending.is_none(), "the pending reopen is done");
        app
    }

    fn close(app: &mut super::SoundApp) {
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    #[test]
    fn a_driver_that_resets_again_on_its_own_is_left_to_the_user() {
        let mut app = app_after_an_automatic_reopen();
        assert_eq!(app.reopen_after_reset(CAUSE), LEFT_TO_USER);
        assert!(app.reopen_pending.is_none(), "no second automatic reopen within the gap");
        close(&mut app);
    }

    #[test]
    fn a_reset_after_a_user_open_is_reopened_automatically() {
        // ASIO4ALL asks for a reset about 500 ms after an Apply, so a second Apply within 10 s of
        // an automatic reopen left the device closed until the user pressed Reconnect.
        let mut app = app_after_an_automatic_reopen();
        app.apply_audio_config(app.ui.audio.clone()).unwrap();
        assert_eq!(app.reopen_after_reset(CAUSE), REOPENS, "after Apply");
        app.watch_output();

        app.reconnect_audio();
        assert_eq!(app.reopen_after_reset(CAUSE), REOPENS, "after Reconnect");
        app.watch_output();

        let mut cfg = app.ui.audio.clone();
        cfg.output = Some("Elsewhere".into());
        app.apply_audio_config(cfg).unwrap();
        assert_eq!(app.reopen_after_reset(CAUSE), REOPENS, "after a device change");
        app.watch_output();

        // The automatic reopens themselves still count: the driver resetting on its own now is
        // left to the user.
        assert_eq!(app.reopen_after_reset(CAUSE), LEFT_TO_USER);
        close(&mut app);
    }

    /// The observed ASIO4ALL failure: with the input opened first, the driver's reset request
    /// about 95 ms after the open lands on the input stream only. That alone reopens the devices
    /// on the next frame, through the one reopen path (`reopen_audio`, input first where the
    /// system allows: see `devices::open_in_order`'s tests), with no Reconnect by hand.
    #[test]
    fn a_reset_on_the_input_stream_reopens_the_devices_without_the_user() {
        use soundcraft_playback::record::Trouble;
        let mut app = super::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::services::Services::default());
        app.input_trouble(Trouble::Reset(CAUSE.into()), false);
        assert!(app.reopen_pending.is_some(), "the input's reset asks for a reopen");
        assert!(app.recorder.is_none() && app.recorder_failed, "the reset input is closed and not reopened on its own");
        assert_eq!(app.ui.status, format!("Audio input: {CAUSE}. {REOPENS}"));
        app.watch_output();
        assert!(app.reopen_pending.is_none(), "the reopen is done on the next frame");
        assert!(app.player.is_some(), "the output was reopened");
        assert!(!app.recorder_failed, "the input opened with the output, or opens on the next record or monitor");
        let silent = app.player.as_ref().is_some_and(|p| p.silent);
        assert_eq!(app.ui.status, reset_reopen_status(CAUSE, silent));
        // The driver resetting again on its own within the guard is left to the user; a user's
        // Apply ends the guard.
        app.input_trouble(Trouble::Reset(CAUSE.into()), false);
        assert!(app.reopen_pending.is_none());
        assert_eq!(app.ui.status, format!("Audio input: {CAUSE}. {LEFT_TO_USER}"));
        app.apply_audio_config(app.ui.audio.clone()).unwrap();
        app.input_trouble(Trouble::Reset(CAUSE.into()), false);
        assert!(app.reopen_pending.is_some(), "after Apply");
        app.watch_output();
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
