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
        self.input_error = None;
        self.record_loss = None;
        // An output open in exclusive mode holds its device: close it before the new one opens.
        if self.player.as_ref().is_some_and(|p| p.wasapi_mode == Some(soundcraft_playback::devices::WasapiMode::Exclusive)) {
            self.player = None;
        }
        let player = reopen(&mut self.player, &self.ui.audio, || soundcraft_playback::Player::with_config(self.engine.session_arc(), &self.ui.audio));
        self.attach_midi(&player);
        player.locate(at);
        self.note_open_error(&player);
        self.player = Some(player);
        Ok(())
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
        if self.recorder.is_some() || self.input_error.is_some() || self.player.is_none() {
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
                    p.set_input(std::sync::Arc::clone(&r.monitor));
                }
                self.recorder = Some(r);
            }
            Err(e) => {
                // The host's reason (a device that refused exclusive mode, a missing device) is
                // logged, shown now, and given again when Record is refused for it.
                log::warn!("audio input: {e}");
                self.ui.status = crate::localized_format!("No audio input: {e}", e = e);
                self.input_error = Some(e);
            }
        }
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
        let otherwise = if playing {
            crate::localized_format!("Playback stopped: {cause} {then}", cause = cause, then = then)
        } else {
            crate::localized_format!("Audio output: {cause} {then}", cause = cause, then = then)
        };
        self.device_lost(&cause, then, recording, otherwise);
    }

    /// Say that a device is lost, as `cause` says. A loss that stops a recording says the take is
    /// kept. The input and output of one interface go a moment apart, in either order: the side
    /// that follows within two seconds keeps that message and is named beside the first, rather
    /// than replacing it. Any other loss says `otherwise`.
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
                self.input_error = Some(what.clone());
                let then = crate::localization::text("Reconnect it, then use Reconnect audio device in Setup › Playback Engine.");
                let otherwise = crate::localized_format!("Audio input: {what} {then}", what = what, then = then);
                self.device_lost(&what, then, recording, otherwise);
                return;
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
        self.input_error = None;
        self.record_loss = None;
        let player = reopen(&mut self.player, &self.ui.audio, || Player::with_config(self.engine.session_arc(), &self.ui.audio));
        self.attach_midi(&player);
        self.note_open_error(&player);
        self.player = Some(player);
    }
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
/// (`status` is what it says otherwise).
pub(crate) fn pass_warning_text(
    status: &str,
    w: &soundcraft_playback::record::PassWarning,
    device: &str,
    input: &soundcraft_playback::record::InputInfo,
) -> String {
    use soundcraft_playback::record::PassWarning;
    match w {
        // No frames, so no take holds audio: the status says nothing was recorded, and why.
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

/// The settings the input opens with. In WASAPI Exclusive mode the input runs with the open
/// output (`output`: its rate and the buffer it runs at): at its rate when none is chosen, and at
/// the period it runs at, so a buffer the driver raised for the output is asked of the input too
/// and both sides run at the same period (the reference DAW warns that differing periods in
/// shared mode may cause errors, Reference Guide p. 114). Other modes and systems are unchanged.
fn exclusive_input_config(cfg: &soundcraft_playback::AudioConfig, output: Option<(u32, Option<u32>)>) -> soundcraft_playback::AudioConfig {
    let mut cfg = cfg.clone();
    if cfg.wasapi_mode == soundcraft_playback::devices::WasapiMode::Exclusive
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
/// exclusive mode, which holds the device it opens), so the device in use must close before
/// another (or the same one again) can be found.
fn one_driver_per_process(cfg: &soundcraft_playback::AudioConfig) -> bool {
    cfg.system.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("ASIO")) || cfg.wasapi_mode == soundcraft_playback::devices::WasapiMode::Exclusive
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

/// Whether a track needs the audio input opened: an audio track (or an aux) that is
/// record-enabled or input-monitored. A MIDI or instrument track listens to MIDI devices, so
/// arming one does not open an audio device or complain that there is none.
pub(super) fn wants_audio_input(s: &soundcraft_model::Session) -> bool {
    s.tracks.iter().any(|t| !t.kind.is_midi() && (t.mixer.input_monitor || t.mixer.record_arm))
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
mod audio_input_tests {
    use super::{exclusive_input_config, inputs_label, missing_input_text, pass_warning_text, wants_audio_input};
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
        let status = pass_warning_text("Recorded 12 clip(s)", &silence, device, &wasapi(WasapiMode::Shared));
        assert!(status.starts_with("Recorded 12 clip(s), but In 1–12 received only digital silence"), "{status}");
        for part in ["(2 ch, 48000 Hz, 32-bit float)", "“Microphone (Model 12)” (12 ch, 48000 Hz, 24-bit integer)", "Choose Exclusive mode"] {
            assert!(status.contains(part), "{part}: {status}");
        }
        let none = pass_warning_text("Recorded 1 clip(s)", &PassWarning::NoFrames, device, &wasapi(WasapiMode::Exclusive));
        assert!(none.starts_with("Nothing was recorded: “Microphone (Model 12)” delivered no input"), "{none}");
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
