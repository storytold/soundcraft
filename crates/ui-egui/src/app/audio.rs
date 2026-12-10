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
    /// then stays the configuration of the open device.
    pub fn apply_audio_config(&mut self, cfg: soundcraft_playback::AudioConfig) -> Result<(), String> {
        if self.engine.transport.recording {
            return Err(crate::localization::text("stop recording before changing the audio device").into());
        }
        self.ui.audio = cfg;
        let at = self.position();
        if let Some(p) = &self.player {
            p.stop();
            // The old player's plugin instances go away with it; their editor windows must be
            // closed here, on the main thread, or they would stay on screen orphaned.
            p.close_editors();
        }
        // The input reopens on the next record or monitor with the new choice.
        self.recorder = None;
        self.recorder_failed = false;
        let player = soundcraft_playback::Player::with_config(self.engine.session_arc(), &self.ui.audio);
        self.attach_midi(&player);
        player.locate(at);
        self.player = Some(player);
        Ok(())
    }

    /// Open the input device once (for recording and input monitoring) and feed the player. When a
    /// shared ASIO capture fails and takes the output down with it, reopen the output so it is
    /// not left without buffers. As with any reopen of the device (Apply, Reconnect audio
    /// device), the transport stops there; the status line says so and how to try the input again.
    pub(super) fn ensure_input(&mut self) {
        if self.recorder.is_some() || self.recorder_failed {
            return;
        }
        let Some(player) = &self.player else { return };
        match player.open_input(&self.ui.audio) {
            Ok(r) => {
                player.set_recorder_input(&r);
                self.recorder = Some(r);
                if let Some(device) = self.direct_monitoring_device() {
                    self.ui.status = low_latency_monitoring_note(&device);
                }
            }
            Err(e) => self.input_failed(&e),
        }
    }

    /// The device whose own monitor mix plays the monitored inputs instead of SoundCraft: Low
    /// Latency Monitoring is on and the input runs on the open ASIO output. `None` while SoundCraft
    /// plays them itself.
    pub(super) fn direct_monitoring_device(&self) -> Option<String> {
        let r = self.recorder.as_ref().filter(|r| r.shares_asio_output())?;
        self.engine.session().edit.flag("options.low_latency_monitoring").then(|| r.device_name.clone())
    }

    /// The input could not open: it is not tried again until Reconnect audio device. When the
    /// failed shared ASIO capture took the output down with it (`rebuild_output`), the transport
    /// stops and the output reopens at the same position, with the MIDI inputs handed over.
    fn input_failed(&mut self, e: &soundcraft_playback::record::InputOpenError) {
        let was_playing = self.is_playing();
        if e.rebuild_output {
            let at = self.position();
            self.capture_plugin_states();
            if was_playing {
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
        self.ui.status = input_failure_status(&e.message, e.rebuild_output, was_playing);
    }

    /// Stop the transport, keeping a take in progress, when the audio output fails.
    pub(super) fn watch_output(&mut self) {
        let Some(p) = &self.player else { return };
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
        };
        let (recording, playing) = (self.engine.transport.recording, self.engine.transport.playing);
        if recording || playing {
            self.stop_play();
        }
        self.ui.status = if recording {
            crate::localized_format!("Recording stopped: {cause} The take is kept up to there. {then}", cause = cause, then = then)
        } else if playing {
            crate::localized_format!("Playback stopped: {cause} {then}", cause = cause, then = then)
        } else {
            crate::localized_format!("Audio output: {cause} {then}", cause = cause, then = then)
        };
    }

    /// Stop recording, keeping the take, when the input device or the disk fails, and say as soon
    /// as a slow disk loses input.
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
        if recording {
            self.stop_play();
        }
        let (what, then) = match trouble {
            Trouble::Device(what) => {
                self.recorder = None;
                self.recorder_failed = true;
                (what, crate::localization::text("Reconnect it, then use Reconnect audio device in Setup › Playback Engine."))
            }
            Trouble::Disk(what) => (what, crate::localization::text("Check the disk, then record again.")),
        };
        self.ui.status = if recording {
            crate::localized_format!("Recording stopped: {what} The take is kept up to there. {then}", what = what, then = then)
        } else {
            crate::localized_format!("Audio input: {what} {then}", what = what, then = then)
        };
    }

    /// Reopen the audio devices, keeping a take in progress.
    pub fn reconnect_audio(&mut self) {
        if self.is_playing() || self.engine.transport.recording {
            self.stop_play();
        }
        if let Some(p) = &self.player {
            // Its plugin editors go with it; closed here, on the main thread (see `apply_audio_config`).
            p.close_editors();
        }
        self.recorder = None;
        self.recorder_failed = false;
        let player = Player::with_config(self.engine.session_arc(), &self.ui.audio);
        self.attach_midi(&player);
        self.player = Some(player);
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

/// The status line when the input cannot open. The input is not tried again until Reconnect
/// audio device (or a new device choice). When a shared ASIO capture took the output down
/// (`output_reopened`), the output was reopened and the transport stopped: say so, and how to try
/// the input again.
fn input_failure_status(message: &str, output_reopened: bool, was_playing: bool) -> String {
    if !output_reopened {
        return crate::localized_format!("No audio input: {e}", e = message);
    }
    let then = crate::localization::text("Use Reconnect audio device in Setup › Playback Engine.");
    if was_playing {
        crate::localized_format!("Playback stopped: {cause} {then}", cause = message, then = then)
    } else {
        crate::localized_format!("Audio input: {what} {then}", what = message, then = then)
    }
}

/// The status line while Low Latency Monitoring leaves the monitored inputs on `device` to the
/// interface (AGENTS.md rule 15): SoundCraft no longer plays them, and an interface without a
/// monitor mix of its own plays them nowhere (Pro Tools Reference Guide p.785).
pub(super) fn low_latency_monitoring_note(device: &str) -> String {
    crate::localized_format!(
        "Low Latency Monitoring: SoundCraft no longer plays monitored inputs on “{device}”; only the interface's own monitor mix does. An interface without one (ASIO4ALL, for example) plays them nowhere.",
        device = device
    )
}

/// Low Latency Monitoring went off: SoundCraft plays the monitored inputs on `device` again, so
/// the note that said it no longer does is cleared, if it is still the one showing.
pub(super) fn clear_low_latency_monitoring_note(status: &mut String, device: &str) {
    if *status == low_latency_monitoring_note(device) {
        status.clear();
    }
}

#[cfg(test)]
mod audio_input_tests {
    use super::{input_failure_status, wants_audio_input};

    /// A shared ASIO capture that fails reopens the output and stops the transport; the input is
    /// tried again only on Reconnect audio device, so the status says both.
    #[test]
    fn a_failed_shared_capture_says_playback_stopped_and_how_to_retry() {
        let reconnect = "Use Reconnect audio device in Setup › Playback Engine.";
        let playing = input_failure_status("duplex build refused", true, true);
        assert!(playing.starts_with("Playback stopped: duplex build refused"), "{playing}");
        assert!(playing.ends_with(reconnect), "{playing}");
        let stopped = input_failure_status("duplex build refused", true, false);
        assert!(stopped.starts_with("Audio input: duplex build refused"), "{stopped}");
        assert!(stopped.ends_with(reconnect), "{stopped}");
        assert_eq!(input_failure_status("no audio input device", false, true), "No audio input: no audio input device");
    }
    use soundcraft_model::{ChannelFormat, Session, TrackKind};

    /// Turning Low Latency Monitoring off clears its note, which would now be false, but leaves
    /// any later status line alone.
    #[test]
    fn turning_low_latency_monitoring_off_clears_its_note() {
        let mut status = super::low_latency_monitoring_note("Model 12");
        super::clear_low_latency_monitoring_note(&mut status, "Model 12");
        assert!(status.is_empty(), "{status}");
        let mut other = "Recording stopped".to_string();
        super::clear_low_latency_monitoring_note(&mut other, "Model 12");
        assert_eq!(other, "Recording stopped");
    }

    /// Low Latency Monitoring says what it does (rule 15): the status names the device and that an
    /// interface without its own monitor mix plays the inputs nowhere, and the command result says
    /// whether the interface monitors now (not without an input on the open ASIO device).
    #[test]
    fn low_latency_monitoring_says_who_plays_the_monitored_inputs() {
        let note = super::low_latency_monitoring_note("Model 12");
        assert!(note.contains("“Model 12”") && note.contains("ASIO4ALL"), "{note}");
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        let on = app.run("options.low_latency_monitoring", serde_json::json!({"value": true})).unwrap();
        assert_eq!(on["direct_monitoring"], false, "{on}");
        assert_eq!(on["value"], true, "{on}");
        assert!(app.direct_monitoring_device().is_none());
    }

    /// The output a failed shared ASIO capture took down is reopened where the transport was, with
    /// the transport stopped; a capture that failed on its own leaves the output alone.
    #[test]
    fn a_shared_capture_that_took_the_output_down_reopens_it_where_it_was() {
        use soundcraft_playback::record::InputOpenError;
        let engine = soundcraft_engine::Engine::default();
        let player = soundcraft_playback::Player::new(engine.session_arc());
        let mut app = crate::SoundApp::new(engine, Some(player), crate::Services::default());
        let mark = |app: &mut crate::SoundApp| app.player.as_mut().unwrap().device_name = "the player before".into();
        let name = |app: &crate::SoundApp| app.player.as_ref().unwrap().device_name.clone();
        app.engine.execute("edit.select", &serde_json::json!({"start": 96_000, "end": 96_000})).unwrap();
        mark(&mut app);
        app.input_failed(&InputOpenError { message: "no input".into(), rebuild_output: false });
        assert_eq!(name(&app), "the player before", "an input that failed alone keeps the output");
        app.recorder_failed = false;
        app.input_failed(&InputOpenError { message: "duplex build refused".into(), rebuild_output: true });
        assert_ne!(name(&app), "the player before", "the output is reopened");
        assert_eq!(app.player.as_ref().unwrap().position(), 96_000, "where the transport was");
        assert!(app.recorder_failed, "the input waits for Reconnect audio device");
        // While playing: the transport stops.
        app.recorder_failed = false;
        app.engine.execute("transport.play", &serde_json::json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert!(app.is_playing());
        mark(&mut app);
        app.input_failed(&InputOpenError { message: "duplex build refused".into(), rebuild_output: true });
        assert_ne!(name(&app), "the player before");
        assert!(!app.is_playing(), "the transport stops");
        assert!(app.ui.status.starts_with("Playback stopped"), "{}", app.ui.status);
        app.player.as_ref().unwrap().stop();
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
