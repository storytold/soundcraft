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
        self.ui.audio = cfg;
        self.auto_reopens.clear();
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
                // The input of the same device can have asked in this frame too, before
                // `watch_input` looks.
                let input_asked = self.recorder.as_ref().is_some_and(soundcraft_playback::record::Recorder::reset_requested);
                self.output_reset(&cause, recording, playing, input_asked);
                self.keep_fallback_news();
                return;
            }
        };
        let (recording, playing) = (self.engine.transport.recording, self.engine.transport.playing);
        // Reported once per event (`Player::trouble`), so this is no spam.
        log::warn!(
            "audio output trouble: {trouble:?} on “{name}” at {rate} Hz while {}: {cause}{}",
            doing(recording, playing),
            if trouble == OutputTrouble::ClockTooSlow {
                " (under half the device rate's frames in 2 s; the input closes until Reconnect)"
            } else {
                ""
            }
        );
        if recording || playing {
            self.stop_play();
        }
        if trouble == OutputTrouble::ClockTooSlow {
            // The input shares the failed driver: it reopens with Reconnect, not on its own, and
            // a take in its tail gets nothing more from it.
            self.end_take_tail();
            self.recorder = None;
            self.recorder_failed = true;
        }
        self.show_device_problem(output_status(recording, playing, &cause, then), Side::Output);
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
        self.reopen_devices();
        let silent = self.player.as_ref().is_none_or(|p| p.silent);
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
            self.device_problem = None;
            self.show_recovered(status);
        }
        true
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
        if self.is_playing() || self.engine.transport.recording {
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
        self.auto_reopens.clear();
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
        self.note_heard();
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
        self.signal_measured_anew();
        let (player, input) = Self::open_audio_devices(self.engine.session_arc(), &self.ui.audio);
        self.attach_midi(&player);
        player.locate(at);
        let input_opened = input.is_some();
        self.recorder = input;
        self.opened_at = Some(self.clock_now());
        self.reset_since_open = false;
        let started = !player.silent;
        self.player = Some(player);
        if started {
            self.device_back(Side::Output);
        }
        if input_opened {
            self.device_back(Side::Input);
            self.input_back();
        }
    }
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
                self.note_heard();
                if let Some(shown) = self.signal.shown.take()
                    && shown == self.ui.status
                {
                    self.ui.status.clear();
                }
            }
            InputSignal::Silent => {
                let channels = r.channels;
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
    fn input_silent(&mut self, here: OpenInput, channels: usize) {
        let recording = self.engine.transport.recording;
        let busy = recording || self.is_playing();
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
        if let Some(to) = back.filter(|_| !left_before && !busy) {
            log::info!("audio input silent: going back to {to} Hz, where “{}” last delivered a signal", here.device);
            let (name, rate) = (here.device.clone(), here.rate);
            self.signal.left.push(here);
            self.ui.audio.sample_rate = Some(to);
            self.reopen_devices();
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
