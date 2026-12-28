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
        self.open_output(true);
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
        if !exclusive && self.output_open.is_none() {
            let open = std::sync::Arc::clone(&self.output_opener.open);
            let player = reopen(&mut self.player, &cfg, || open(self.engine.session_arc(), &cfg));
            self.output_opened(player, locate);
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
        drop(self.player.take());
        let earlier = self.output_open.take().map(|o| o.rx);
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
                self.output_open = Some(OutputOpen { rx, locate });
                if exclusive {
                    self.ui.status = crate::localization::text("Opening the audio device in Exclusive mode…").into();
                }
            }
            Err(e) => {
                // No thread to open it on: open it here, as before.
                log::warn!("cannot start the audio output open thread: {e}; opening on the UI thread");
                let player = (self.output_opener.open)(self.engine.session_arc(), &self.ui.audio);
                self.output_opened(player, locate);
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
                self.output_open = None;
                // Playback started meanwhile ran on the silent clock: stop it rather than have
                // the transport say it plays while the new output does not.
                if self.is_playing() {
                    self.stop_play();
                }
                // The status that said it was opening is done with; another message stays.
                if self.ui.status == crate::localization::text("Opening the audio device in Exclusive mode…") {
                    self.ui.status.clear();
                }
                self.output_opened(player, locate);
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
    fn output_opened(&mut self, player: Player, locate: bool) {
        player.update_session(self.engine.session_arc());
        self.attach_midi(&player);
        if locate {
            player.locate(self.position());
        }
        self.note_open_error(&player);
        self.player = Some(player);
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
        self.open_output(false);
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
