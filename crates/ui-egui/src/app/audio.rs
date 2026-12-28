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
        self.ui.audio = cfg;
        self.auto_reopened = None;
        // The new player starts stopped: so does the transport, as with Reconnect.
        if self.is_playing() {
            self.stop_play();
        }
        self.reopen_audio(false);
        Ok(())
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
                    // An output that a reset reopened is rebuilt the same way.
                    let after_reset = self.player.as_ref().is_some_and(Player::keeps_device_rate);
                    if let Some(player) = self.player.take() {
                        player.close_editors();
                        // The old ASIO callback must be dropped before reopening the device.
                    }
                    let restored = open_player(self.engine.session_arc(), &self.ui.audio, after_reset);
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
        if let Some(pending) = self.reopen_pending.take() {
            self.reopen_devices(true);
            let silent = self.player.as_ref().is_none_or(|p| p.silent);
            self.ui.status = reset_reopen_status(&pending, silent);
            return;
        }
        // What a clock failure, stall or lost device stopped, while the idle recovery may still
        // answer it: its status keeps saying so instead of replacing the stop's notice (and the
        // take kept).
        let clock_stop = self.clock_stop.filter(|(_, _, at)| at.elapsed() < CLOCK_STOP_NOTICE).map(|(recording, playing, _)| (recording, playing));
        let mut outcome = soundcraft_playback::IdleRecovery::None;
        if let Some(p) = &mut self.player {
            outcome = p.recover_idle_asio(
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
            if let Some(status) = idle_recovery_status(outcome, &p.device_name, clock_stop) {
                self.ui.status = status;
            }
        }
        // The stop is told until the recovery has settled (the stream is open again, or given up),
        // the transport runs again, or the notice is too old to belong to what the recovery says.
        let settled = matches!(
            outcome,
            soundcraft_playback::IdleRecovery::Reopened | soundcraft_playback::IdleRecovery::ReopenedSlow | soundcraft_playback::IdleRecovery::GaveUp
        );
        if settled || clock_stop.is_none() || self.engine.transport.playing || self.engine.transport.recording {
            self.clock_stop = None;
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
                let then = self.reopen_after_reset(&cause, ResetSide::Output);
                self.ui.status = output_status(recording, playing, &cause, then);
                return;
            }
        };
        let (recording, playing) = (self.engine.transport.recording, self.engine.transport.playing);
        if recording || playing {
            self.stop_play();
        }
        if trouble == OutputTrouble::ClockTooSlow {
            // The input shares the failed driver: it is released, and opens again once the idle
            // recovery has reopened the output, or with Reconnect.
            self.recorder = None;
            self.recorder_failed = true;
        }
        let (note_recording, note_playing) = self.note_output_stop(trouble, recording, playing);
        self.ui.status = output_status(note_recording, note_playing, &cause, then);
    }

    /// Record an output fault stop for a following idle recovery, and return the `(recording,
    /// playing)` state the status line should report. A loss or stall right after a fault stopped
    /// a take keeps saying the take is kept until recovery settles or expires.
    fn note_output_stop(&mut self, trouble: OutputTrouble, recording: bool, playing: bool) -> (bool, bool) {
        if keeps_stop_for_idle_recovery(trouble, recording, playing) {
            self.clock_stop = Some((recording, playing, std::time::Instant::now()));
            (recording, playing)
        } else if matches!(trouble, OutputTrouble::Gone | OutputTrouble::Stalled) {
            self.clock_stop.map_or((recording, playing), |(r, p, _)| (r, p))
        } else {
            (recording, playing)
        }
    }

    /// The device asked for its stream to be rebuilt (cpal's `StreamInvalidated` on any audio
    /// system, for example an ASIO driver's reset request after its buffer size changed in the
    /// driver's own settings). Stop the transport, keeping a take in progress up to here, and
    /// reopen the device on the next frame, as Reconnect audio
    /// device does, so that the input of the same device, reporting its reset in this frame, joins
    /// the one reopen. Says what happens next. A device that asks again within [`AUTO_REOPEN_GAP`]
    /// of the last automatic reopen is left to the user, so a driver that keeps resetting cannot
    /// keep the app reopening it. A user's open (Apply, Reconnect) ends that guard: ASIO4ALL asks
    /// for a reset about 500 ms after an Apply, and a second Apply soon after would otherwise need
    /// a Reconnect by hand.
    fn reopen_after_reset(&mut self, cause: &str, side: ResetSide) -> &'static str {
        let (recording, playing) = (self.engine.transport.recording, self.engine.transport.playing);
        if self.is_playing() || recording {
            self.stop_play();
        }
        // The input of a resetting device is gone too; it opens again with the reopened output.
        self.recorder = None;
        self.recorder_failed = true;
        if self.reopen_pending.is_some() {
            return crate::localization::text("SoundCraft reopens it in a moment.");
        }
        let now = std::time::Instant::now();
        if may_reopen(self.auto_reopened, now) {
            self.auto_reopened = Some(now);
            self.reopen_pending = Some(PendingReopen { cause: cause.to_string(), side, recording, playing });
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
        let Some(trouble) = r.trouble() else {
            let lost = r.lost_ms();
            if recording && lost > self.lost_shown {
                self.lost_shown = lost;
                self.ui.status = crate::localized_format!("The disk is too slow: this take has lost {lost} ms of input so far.", lost = lost);
            }
            return;
        };
        // Stop first in every case: stopping finishes the take with the recorder still open.
        let then = match &trouble {
            Trouble::Reset(what) => self.reopen_after_reset(what, ResetSide::Input),
            Trouble::Device(_) => {
                if recording {
                    let playing = self.engine.transport.playing;
                    self.stop_play();
                    // A shared ASIO output may run idle recovery next frame: keep this stop in it.
                    self.clock_stop = Some((true, playing, std::time::Instant::now()));
                }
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
        self.reopen_devices(false);
    }

    /// Reopen the audio devices, keeping a take in progress: Reconnect, and the automatic reopen
    /// after a device reset.
    /// `after_reset` is the automatic reopen of a device that asked for it: it asks for the rate
    /// the device runs at now, for the output and for the input opened afterwards (see
    /// [`Player::reopened_after_reset`]), so that another application's rate change is not undone.
    fn reopen_devices(&mut self, after_reset: bool) {
        // A reopen pending after a device reset is done now.
        self.reopen_pending = None;
        if self.is_playing() || self.engine.transport.recording {
            self.stop_play();
        }
        self.reopen_audio(after_reset);
    }

    /// Open the player again with `ui.audio`, keeping the transport position. The input reopens
    /// on the next record or monitor. `after_reset`: see `reopen_devices`; `ui.audio` itself is
    /// not changed.
    fn reopen_audio(&mut self, after_reset: bool) {
        let at = self.position();
        // Keep what open plugin editors changed: the plugins go with the old player.
        self.capture_plugin_states();
        // The device opened here replaces one a device reset would have reopened.
        self.reopen_pending = None;
        self.clock_stop = None;
        self.recorder = None;
        self.recorder_failed = false;
        // An ASIO driver is loaded once per process, and dropping the old stream after the new one
        // opened stops the new one too (or reuses a disconnected driver instance): with ASIO the
        // old player, with both its streams, is dropped before the device opens again. Other audio
        // systems open the new player first, which keeps Apply fast (on Core Audio, about ten
        // times as fast as opening after the drop).
        let asio_first = self.player.as_ref().is_some_and(Player::uses_asio) || asks_for_asio(&self.ui.audio);
        // The old plugin editors go with it and are closed here, on the main thread, or they would
        // stay on screen orphaned.
        let mut old = self.player.take();
        if let Some(p) = &old {
            p.stop();
            p.close_editors();
        }
        if asio_first {
            old = None;
        }
        let session = self.engine.session_arc();
        let player = open_player(session, &self.ui.audio, after_reset);
        self.attach_midi(&player);
        player.locate(at);
        self.player = Some(player);
        drop(old);
    }
}

/// A new player for `cfg`. `after_reset`: it replaces one that a device reset asked to be
/// reopened (`Player::reopened_after_reset`).
fn open_player(session: std::sync::Arc<soundcraft_model::Session>, cfg: &soundcraft_playback::AudioConfig, after_reset: bool) -> Player {
    if after_reset { Player::reopened_after_reset(session, cfg) } else { Player::with_config(session, cfg) }
}

/// Whether `cfg` chooses the ASIO audio system (cpal's host name "ASIO").
fn asks_for_asio(cfg: &soundcraft_playback::AudioConfig) -> bool {
    cfg.system.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("ASIO"))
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

/// Which side of the device asked to be reopened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ResetSide {
    Output,
    Input,
}

/// A reopen after a device reset, waiting for the next frame: what to say once it is done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingReopen {
    /// The device's own words, for example “X” asked to be reopened.
    cause: String,
    /// Which side asked.
    side: ResetSide,
    /// What the transport was doing when the reset stopped it.
    recording: bool,
    playing: bool,
}

/// The status line after the automatic reopen that followed a device reset. It keeps what the
/// reset stopped (a take kept, a playback) and which side asked. A reopen that could not start an
/// output stream falls back to the silent clock, which has no recovery of its own: the user must
/// reconnect. An input is not opened by the reopen: it opens with the next record or monitor.
fn reset_reopen_status(pending: &PendingReopen, silent: bool) -> String {
    let PendingReopen { cause, side, recording, playing } = pending;
    let then = match (silent, side) {
        (true, _) => crate::localization::text("Use Reconnect audio device in Setup › Playback Engine."),
        (false, ResetSide::Output) => crate::localization::text("SoundCraft reopened it."),
        (false, ResetSide::Input) => crate::localization::text("SoundCraft reopened the device. The input opens again when you record or monitor."),
    };
    match side {
        ResetSide::Output => output_status(*recording, *playing, cause, then),
        ResetSide::Input => input_status(*recording, cause, then),
    }
}

/// How long after a clock failure, stall or lost device stopped the transport the idle recovery's
/// status still says so.
const CLOCK_STOP_NOTICE: std::time::Duration = std::time::Duration::from_secs(30);

/// Whether an output trouble that stopped the transport must keep its notice across an idle ASIO
/// recovery that follows, so the recovery does not replace "Recording stopped: … The take is kept
/// up to there." (or "Playback stopped: …") with "Audio output: …".
fn keeps_stop_for_idle_recovery(trouble: OutputTrouble, recording: bool, playing: bool) -> bool {
    (recording || playing) && matches!(trouble, OutputTrouble::ClockTooSlow | OutputTrouble::Stalled | OutputTrouble::Gone)
}

/// The status line for an idle ASIO recovery attempt on device `name`, if it did anything.
/// `stopped` is what a clock failure, stall or lost device stopped (recording, playing): whatever
/// the recovery found, a reopen, a device still away or a stream given up, keeps saying so, as the
/// stop's own status line did.
fn idle_recovery_status(outcome: soundcraft_playback::IdleRecovery, name: &str, stopped: Option<(bool, bool)>) -> Option<String> {
    use soundcraft_playback::IdleRecovery;
    let slow = crate::localization::text("stopped providing audio at its configured rate");
    let (cause, then) = match outcome {
        IdleRecovery::None => return None,
        IdleRecovery::Reopened => (crate::localization::text("is available again"), crate::localization::text("SoundCraft reopened it.")),
        IdleRecovery::ReopenedSlow => (slow, crate::localization::text("SoundCraft reopened it.")),
        IdleRecovery::Waiting => (crate::localization::text("is unavailable"), crate::localization::text("SoundCraft reopens it when it is back.")),
        IdleRecovery::GaveUp => (slow, crate::localization::text("Use Reconnect audio device in Setup › Playback Engine.")),
    };
    let (recording, playing) = stopped.unwrap_or((false, false));
    Some(output_status(recording, playing, &format!("“{name}” {cause}"), then))
}

/// The status line for an input problem `what`, with what to do about it (`then`).
fn input_status(recording: bool, what: &str, then: &str) -> String {
    if recording {
        crate::localized_format!("Recording stopped: {what}. The take is kept up to there. {then}", what = what, then = then)
    } else {
        crate::localized_format!("Audio input: {what}. {then}", what = what, then = then)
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
        if v >= d.hold.get(c).copied().unwrap_or(0.0) {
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
        AUTO_REOPEN_GAP, CLOCK_STOP_NOTICE, OutputTrouble, PendingReopen, ResetSide, idle_recovery_status, input_status,
        keeps_stop_for_idle_recovery, may_reopen, output_status, reset_reopen_status,
    };
    use soundcraft_playback::IdleRecovery;
    use std::time::{Duration, Instant};

    fn pending(side: ResetSide, recording: bool, playing: bool) -> PendingReopen {
        PendingReopen { cause: "“Model Mixer ASIO” asked to be reopened".into(), side, recording, playing }
    }

    #[test]
    fn a_reset_reopen_that_found_no_output_says_to_reconnect() {
        // The reopen falls back to the silent clock when no output stream starts: then nothing
        // plays, and the status line says to reconnect instead of "SoundCraft reopened it.".
        let idle = pending(ResetSide::Output, false, false);
        assert_eq!(reset_reopen_status(&idle, false), "Audio output: “Model Mixer ASIO” asked to be reopened. SoundCraft reopened it.");
        assert_eq!(
            reset_reopen_status(&idle, true),
            "Audio output: “Model Mixer ASIO” asked to be reopened. Use Reconnect audio device in Setup › Playback Engine."
        );
    }

    #[test]
    fn a_reset_reopen_keeps_what_it_stopped_and_which_side_asked() {
        assert_eq!(
            reset_reopen_status(&pending(ResetSide::Output, true, true), false),
            "Recording stopped: “Model Mixer ASIO” asked to be reopened. The take is kept up to there. SoundCraft reopened it."
        );
        assert_eq!(
            reset_reopen_status(&pending(ResetSide::Output, false, true), false),
            "Playback stopped: “Model Mixer ASIO” asked to be reopened. SoundCraft reopened it."
        );
        // An input's reset is not an output problem, and the reopen leaves the input to open with
        // the next record or monitor.
        let input = reset_reopen_status(&pending(ResetSide::Input, false, false), false);
        assert!(input.starts_with("Audio input: “Model Mixer ASIO” asked to be reopened."), "{input}");
        assert!(!input.contains("SoundCraft reopened it."), "{input}");
        let take = reset_reopen_status(&pending(ResetSide::Input, true, true), false);
        assert!(take.starts_with("Recording stopped: “Model Mixer ASIO” asked to be reopened. The take is kept up to there."), "{take}");
    }

    #[test]
    fn an_idle_recovery_says_whether_the_device_is_back() {
        // A device that goes away while idle (a Model 12 switched to its USB storage mode, or
        // unplugged) and comes back is reopened by SoundCraft on its own: the status line says
        // whether it is back instead of keeping the advice to reconnect.
        assert_eq!(idle_recovery_status(IdleRecovery::None, "Model Mixer ASIO", None), None, "a quiet frame keeps the status");
        assert_eq!(
            idle_recovery_status(IdleRecovery::Waiting, "Model Mixer ASIO", None).as_deref(),
            Some("Audio output: “Model Mixer ASIO” is unavailable. SoundCraft reopens it when it is back.")
        );
        assert_eq!(
            idle_recovery_status(IdleRecovery::Reopened, "Model Mixer ASIO", None).as_deref(),
            Some("Audio output: “Model Mixer ASIO” is available again. SoundCraft reopened it.")
        );
        // A driver still slow after the reopens allowed in a row is left to the user.
        assert_eq!(
            idle_recovery_status(IdleRecovery::GaveUp, "Model Mixer ASIO", None).as_deref(),
            Some(
                "Audio output: “Model Mixer ASIO” stopped providing audio at its configured rate. Use Reconnect audio device in Setup › Playback Engine."
            )
        );
    }

    #[test]
    fn an_idle_reopen_of_a_slow_stream_does_not_say_the_device_was_away() {
        // The stream was open the whole time: no “available again”, and a take a clock failure
        // stopped is still said to be kept.
        let quiet = idle_recovery_status(IdleRecovery::ReopenedSlow, "Model Mixer ASIO", None).unwrap();
        assert_eq!(quiet, "Audio output: “Model Mixer ASIO” stopped providing audio at its configured rate. SoundCraft reopened it.");
        let take = idle_recovery_status(IdleRecovery::ReopenedSlow, "Model Mixer ASIO", Some((true, true))).unwrap();
        assert_eq!(
            take,
            "Recording stopped: “Model Mixer ASIO” stopped providing audio at its configured rate. The take is kept up to there. SoundCraft reopened it."
        );
        let given_up = idle_recovery_status(IdleRecovery::GaveUp, "Model Mixer ASIO", Some((false, true))).unwrap();
        assert!(given_up.starts_with("Playback stopped: “Model Mixer ASIO” stopped providing audio at its configured rate."), "{given_up}");
        // A reopen that fails (the device is gone) or finds the device back does not replace the
        // notice of the stopped take either.
        let away = idle_recovery_status(IdleRecovery::Waiting, "Model Mixer ASIO", Some((true, true))).unwrap();
        assert_eq!(
            away,
            "Recording stopped: “Model Mixer ASIO” is unavailable. The take is kept up to there. SoundCraft reopens it when it is back."
        );
        let back = idle_recovery_status(IdleRecovery::Reopened, "Model Mixer ASIO", Some((true, true))).unwrap();
        assert!(back.starts_with("Recording stopped: “Model Mixer ASIO” is available again. The take is kept up to there."), "{back}");
    }

    #[test]
    fn a_take_stopped_by_a_stall_or_lost_device_keeps_its_notice_for_idle_recovery() {
        for trouble in [OutputTrouble::ClockTooSlow, OutputTrouble::Stalled, OutputTrouble::Gone] {
            assert!(keeps_stop_for_idle_recovery(trouble, true, true), "recording stopped by {trouble:?}");
            assert!(keeps_stop_for_idle_recovery(trouble, false, true), "playback stopped by {trouble:?}");
            assert!(!keeps_stop_for_idle_recovery(trouble, false, false), "idle {trouble:?} stopped nothing");
        }
        assert!(!keeps_stop_for_idle_recovery(OutputTrouble::Bug, true, true));
        assert!(!keeps_stop_for_idle_recovery(OutputTrouble::Reset, true, true));

        let mut app = super::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::services::Services::default());
        assert_eq!(app.note_output_stop(OutputTrouble::Gone, false, false), (false, false));
        assert!(app.clock_stop.is_none());
        assert_eq!(app.note_output_stop(OutputTrouble::Bug, true, true), (true, true));
        assert!(app.clock_stop.is_none());
        for trouble in [OutputTrouble::ClockTooSlow, OutputTrouble::Stalled, OutputTrouble::Gone] {
            app.clock_stop = None;
            assert_eq!(app.note_output_stop(trouble, true, true), (true, true), "{trouble:?}");
            assert!(app.clock_stop.is_some(), "{trouble:?} records the stopped take");
        }
        // A follow-up loss or stall while idle keeps saying the take was kept.
        assert_eq!(app.note_output_stop(OutputTrouble::Gone, false, false), (true, true));
        assert_eq!(app.note_output_stop(OutputTrouble::Stalled, false, false), (true, true));
        app.watch_output();
        assert!(app.clock_stop.is_some(), "recent stop notice stays while recovery has not settled");
        app.engine.transport.playing = true;
        app.watch_output();
        assert!(app.clock_stop.is_none(), "starting playback again clears the old stop notice");
        app.engine.transport.playing = false;

        if let Some(old) = Instant::now().checked_sub(CLOCK_STOP_NOTICE + Duration::from_secs(1)) {
            app.clock_stop = Some((true, true, old));
            app.watch_output();
            assert!(app.clock_stop.is_none(), "expired stop notice is cleared");
        }
        close(&mut app);
    }

    #[test]
    fn only_the_asio_system_drops_the_old_player_before_the_reopen() {
        use soundcraft_playback::AudioConfig;
        let on = |system: Option<&str>| super::asks_for_asio(&AudioConfig { system: system.map(Into::into), ..AudioConfig::default() });
        assert!(on(Some("ASIO")));
        assert!(!on(Some("CoreAudio")));
        assert!(!on(Some("WASAPI")));
        assert!(!on(None));
        let silent = soundcraft_playback::Player::new(std::sync::Arc::new(soundcraft_model::Session::default()));
        assert!(!silent.uses_asio(), "a player on no ASIO device holds no driver");
        silent.stop();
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
        assert_eq!(app.reopen_after_reset(CAUSE, ResetSide::Output), REOPENS);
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
        assert_eq!(app.reopen_after_reset(CAUSE, ResetSide::Output), LEFT_TO_USER);
        assert!(app.reopen_pending.is_none(), "no second automatic reopen within the gap");
        close(&mut app);
    }

    #[test]
    fn a_reset_after_a_user_open_is_reopened_automatically() {
        // ASIO4ALL asks for a reset about 500 ms after an Apply: a user's open ends the guard, so
        // that reset is reopened automatically even within `AUTO_REOPEN_GAP` of an automatic one.
        let mut app = app_after_an_automatic_reopen();
        app.apply_audio_config(app.ui.audio.clone()).unwrap();
        assert_eq!(app.reopen_after_reset(CAUSE, ResetSide::Output), REOPENS, "after Apply");
        app.watch_output();

        app.reconnect_audio();
        assert_eq!(app.reopen_after_reset(CAUSE, ResetSide::Output), REOPENS, "after Reconnect");
        app.watch_output();

        let mut cfg = app.ui.audio.clone();
        cfg.output = Some("Elsewhere".into());
        app.apply_audio_config(cfg).unwrap();
        assert_eq!(app.reopen_after_reset(CAUSE, ResetSide::Output), REOPENS, "after a device change");
        app.watch_output();

        // The automatic reopens themselves still count: the driver resetting on its own now is
        // left to the user.
        assert_eq!(app.reopen_after_reset(CAUSE, ResetSide::Output), LEFT_TO_USER);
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
