use super::{Engine, METER_BARS, MeterDisplay, OutputTrouble, Player, SoundApp, TrackId, Trouble};
use soundcraft_playback::OwnValues;
use soundcraft_playback::record::Recorder;

/// The state each plugin slot of a session holds (`None` for a slot with none).
type StoredStates = std::collections::BTreeMap<PluginSlot, Option<Vec<u8>>>;

/// A track and the insert index on it, or `soundcraft_mix::INSTRUMENT_SLOT`.
type PluginSlot = (soundcraft_model::TrackId, usize);

pub(super) fn install_live_plugins(engine: &mut Engine, player: &Player) {
    engine.set_live_plugins(Some(player.live_plugins()));
}

/// What reads the audio input for [`InputWidth`]. A test stands in another.
#[derive(Clone, Copy)]
pub(crate) struct InputDriver {
    /// The width of the input the recorder would open and the names of its channels. This asks
    /// the driver, which may never answer: run it through [`InputWidth`] only.
    pub(crate) layout: fn(&soundcraft_playback::AudioConfig) -> (usize, Vec<String>),
    /// Whether the audio system names channels at all. No device is asked.
    pub(crate) names_channels: fn(&soundcraft_playback::AudioConfig) -> bool,
}

impl Default for InputDriver {
    fn default() -> Self {
        Self { layout: soundcraft_playback::input_layout, names_channels: soundcraft_playback::names_channels }
    }
}

/// Cached hardware input width and channel names, read off the UI thread with no recorder open:
/// for `track.new` (and the New Tracks dialog with an audio row), the input menu, the input
/// selectors' tooltips and `ui.audio_device`.
#[derive(Default)]
pub(crate) struct InputWidth {
    generation: u64,
    known: Option<(usize, Vec<String>)>,
    #[cfg(not(target_arch = "wasm32"))]
    in_flight: Option<(u64, std::sync::mpsc::Receiver<(usize, Vec<String>)>)>,
    pub(crate) driver: InputDriver,
}

impl InputWidth {
    /// Clears the cached answer for a new player or device; any in-flight answer from the previous
    /// generation is discarded when it finishes.
    pub(crate) fn reset(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.known = None;
    }

    /// Collects a finished background probe, returning the cached width if known for the current
    /// generation.
    pub(crate) fn poll(&mut self) -> Option<usize> {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some((probe_gen, rx)) = &self.in_flight {
            match rx.try_recv() {
                Ok(layout) => {
                    let probe_gen = *probe_gen;
                    self.in_flight = None;
                    if probe_gen == self.generation {
                        self.known = Some(layout);
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    let probe_gen = *probe_gen;
                    self.in_flight = None;
                    if probe_gen == self.generation {
                        // The probe thread died without answering; don't respawn in a tight loop.
                        // An earlier answer stays.
                        self.known.get_or_insert_default();
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        self.known.as_ref().map(|(channels, _)| *channels)
    }

    /// The width and channel names last read for the current generation: 0 and none when nothing
    /// has answered yet. Starts no probe.
    pub(crate) fn layout(&mut self) -> (usize, Vec<String>) {
        self.poll();
        self.known.clone().unwrap_or_default()
    }

    /// Whether a probe has yet to answer.
    pub(crate) fn reading(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        return self.in_flight.is_some();
        #[cfg(target_arch = "wasm32")]
        false
    }

    /// Returns the cached width if ready, otherwise starts at most one background probe (so a
    /// stalled driver cannot accumulate threads) and returns `None`.
    pub(crate) fn get_or_probe(
        &mut self,
        cfg: &soundcraft_playback::AudioConfig,
        probe: impl FnOnce(&soundcraft_playback::AudioConfig) -> (usize, Vec<String>) + Send + 'static,
    ) -> Option<usize> {
        if let Some(known) = self.poll() {
            return Some(known);
        }
        self.start(cfg, probe);
        // In the browser the probe has answered by now.
        self.known.as_ref().map(|(channels, _)| *channels)
    }

    /// Reads again although an answer is cached (the system's default input may be another by
    /// now): the cached one stays until the new one arrives. As [`Self::get_or_probe`], starts no
    /// second probe beside one still running.
    pub(crate) fn refresh(
        &mut self,
        cfg: &soundcraft_playback::AudioConfig,
        probe: impl FnOnce(&soundcraft_playback::AudioConfig) -> (usize, Vec<String>) + Send + 'static,
    ) {
        self.poll();
        self.start(cfg, probe);
    }

    fn start(
        &mut self,
        cfg: &soundcraft_playback::AudioConfig,
        probe: impl FnOnce(&soundcraft_playback::AudioConfig) -> (usize, Vec<String>) + Send + 'static,
    ) {
        #[cfg(not(target_arch = "wasm32"))]
        if self.in_flight.is_none() {
            let probe_gen = self.generation;
            let cfg = cfg.clone();
            let (tx, rx) = std::sync::mpsc::channel();
            match std::thread::Builder::new().name("soundcraft-input-width".into()).spawn(move || {
                let _ = tx.send(probe(&cfg));
            }) {
                Ok(_) => self.in_flight = Some((probe_gen, rx)),
                Err(_) => {
                    self.known.get_or_insert_default();
                }
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            self.known = Some(probe(cfg));
        }
    }
}

impl SoundApp {
    /// Whether the audio input can be asked about now: one is open, or the output device has
    /// answered.
    pub(crate) fn input_answers(&self) -> bool {
        self.recorder.is_some() || self.player.as_ref().is_some_and(|player| !player.output_pending())
    }

    /// Changes when the audio devices are replaced or lost, so that what was read of the input
    /// before is read again.
    pub(crate) fn input_generation(&self) -> u64 {
        self.input_width.generation
    }

    /// Has the input read on a thread of its own, when no input is open and the output device has
    /// answered: if nothing is known of it yet, or anew with `again`. Never waits for the driver.
    /// Returns whether an answer is still to come.
    pub(crate) fn read_input(&mut self, again: bool) -> bool {
        if self.recorder.is_some() || !self.input_answers() {
            return false;
        }
        let probe = self.input_width.driver.layout;
        if again {
            self.input_width.refresh(&self.ui.audio, probe);
        } else {
            self.input_width.get_or_probe(&self.ui.audio, probe);
        }
        self.input_width.reading()
    }

    /// [`Self::read_input`] for the channels' names alone: no device is asked where the audio
    /// system names none.
    pub(crate) fn read_input_names(&mut self, again: bool) -> bool {
        (self.input_width.driver.names_channels)(&self.ui.audio) && self.read_input(again)
    }

    /// How many channels the audio input has (0 when that isn't known) and their names, for the
    /// input menu: those of the open input, else those last read of the device it would open
    /// ([`Self::read_input`]). Never asks the driver.
    pub(crate) fn available_input_layout(&mut self) -> (usize, Vec<String>) {
        if let Some(recorder) = &self.recorder {
            return (recorder.channels, recorder.channel_names.clone());
        }
        // Nothing while the output device has not answered: nothing is read then (#2222).
        if !self.input_answers() {
            return (0, Vec::new());
        }
        // An input on the open ASIO device is read from that driver: listing the drivers finds none
        // while one is loaded. That audio system names no channels.
        if let Some(channels) = self.player.as_ref().and_then(|player| player.shared_input_channels(&self.ui.audio)) {
            return (channels, Vec::new());
        }
        self.input_width.layout()
    }

    /// The names of the input's channels, as [`Self::available_input_layout`] gives them (read
    /// only on Core Audio on macOS; empty elsewhere).
    pub(crate) fn available_input_channel_names(&mut self) -> Vec<String> {
        self.available_input_layout().1
    }

    /// Returns the open recorder's width or a cached width probed off the UI thread, starting one
    /// background probe when needed so neither startup, device changes, nor edits wait on the
    /// audio driver.
    pub(crate) fn probe_input_width(&mut self) -> usize {
        if let Some(recorder) = &self.recorder {
            return recorder.channels;
        }
        // Nor while an idle ASIO recovery waits for its device: the width read then would be kept.
        let Some(player) = self.player.as_ref().filter(|player| !player.output_pending() && !player.awaiting_asio_output()) else { return 0 };
        // An input on the open ASIO device is read from that driver, once for this player (a new
        // player resets the cache): a probe of its own would list the drivers, and finds none while
        // one is loaded.
        if let Some(known) = self.input_width.poll() {
            return known;
        }
        if let Some(channels) = player.shared_input_channels(&self.ui.audio) {
            self.input_width.known = Some((channels, Vec::new()));
            return channels;
        }
        self.input_width.get_or_probe(&self.ui.audio, self.input_width.driver.layout).unwrap_or(0)
    }

    /// Whether the meters are live: while playing, and while inputs are heard ([`soundcraft_mix::monitors_audio_input`]).
    pub(crate) fn meters_live(&self) -> bool {
        let s = self.engine.session();
        self.engine.transport.playing
            || soundcraft_mix::monitors_audio_input(s, self.recorder.is_some())
            || (self.midi_connected() && s.tracks.iter().any(|t| t.kind.is_midi() && soundcraft_mix::midi_thru(s, t)))
    }

    /// Puts on record whether audio runs through installed plugins, for the next launch in case one of them ends this
    /// run. Called before what starts the audio reaches the player: `starting` when that is a Play.
    pub(crate) fn note_playback(&mut self, starting: bool) {
        let live = self.player.is_some() && (starting || self.meters_live());
        let now = (live, self.engine.revision, soundcraft_dsp::plugin_activity::releases());
        if std::mem::replace(&mut self.playback_noted, now) != now {
            let through = live && self.engine.plays_installed_plugins();
            soundcraft_dsp::plugin_activity::set_playing(through.then(|| self.engine.session().name.as_str()));
        }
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
        // A user's open ends the guard against a device that keeps resetting (`reopen_after_reset`).
        self.auto_reopened = None;
        let at = self.position();
        // The new player starts stopped: so does the transport, as with Reconnect.
        if self.is_playing() {
            self.stop_play_unasked();
        }
        // The input reopens with the new choice: first, with the output, on one device where the
        // audio system calls the callbacks in open order (see `Player::with_input`), else on the
        // next record or monitor.
        self.recorder = None;
        self.recorder_failed = false;
        self.input_error = None;
        self.record_loss = None;
        // A loss that cancelled Record Ready was of the devices before.
        self.record_ready_lost = None;
        self.signal_measured_anew();
        self.open_output(Some(at), reopening(false));
        // A stall of the device chosen now is a first one.
        self.stall = None;
        Ok(())
    }

    /// Open the output `ui.audio` chooses in place of the open one (located to `locate`, the
    /// transport position, when given; `how` is how it opens, see [`Opening`]). A
    /// WASAPI Exclusive output opens on a thread of its own: it plays silence until its pace
    /// check says it keeps up and may reopen at a larger period, which takes from 0.5 s to
    /// several seconds with a driver that does not keep up (#1963). The UI keeps running
    /// meanwhile, the status says the device is opening, and [`SoundApp::poll_output_open`] takes
    /// the player once it is there. Every other output opens here, as before (after an exclusive
    /// one still opening, on the open thread too).
    fn open_output(&mut self, locate: Option<soundcraft_time::Samples>, how: Opening) {
        let cfg = self.ui.audio.clone();
        let exclusive = (self.output_opener.off_thread)(&cfg);
        // While an exclusive output is still opening, any other open waits for it too: it holds
        // the device, and it must not arrive after (and replace) the newer output.
        if !exclusive && self.output_open.is_none() {
            let player = self.reopen_player_with(how);
            self.output_opened(player, locate);
            return;
        }
        // A plugin can give a state that a new instance of it refuses: note what the session holds
        // before anything is read, the editors included.
        let before = self.stored_plugin_states();
        self.apply_last_editor_edits();
        let polled = self.stored_plugin_states();
        self.capture_plugin_states();
        let captured = self.stored_plugin_states();
        let own = self.player.as_ref().map(Player::own_values).unwrap_or_default();
        // The exclusive device must be closed before it opens again: the open one now, and one
        // still opening (an Apply or Reconnect before it was done) on the new open's thread,
        // which waits for it and drops it before opening. With no player, nothing would end a
        // playback that runs: the callers stop it first.
        self.retire_player();
        drop(self.player.take());
        // The device opened here replaces one a device reset would have reopened, and answers the
        // stop a clock failure noted.
        self.reopen_pending = None;
        self.clock_stop = None;
        // An open still pending was read before this one, from the plugins that then ran: its
        // states are the earlier ones to take back. The reads above came after its player was
        // dropped, so they only show what the session holds now.
        let (earlier, states, own) = match self.output_open.take() {
            Some(o) => (Some(o.rx), o.states, o.own),
            None => (None, PluginStates { before, polled, captured }, own),
        };
        let (open, session) = (std::sync::Arc::clone(&self.output_opener.open), self.engine.audio_session_arc());
        let (tx, rx) = std::sync::mpsc::channel();
        let work = move || {
            if let Some(earlier) = earlier {
                drop(earlier.recv());
            }
            // The app may be gone (or have asked for another open) by then: the player closes.
            let _ = tx.send(open(session, &cfg, how));
        };
        match std::thread::Builder::new().name("audio-output-open".into()).spawn(work) {
            Ok(_) => {
                self.output_open = Some(OutputOpen { rx, locate: locate.is_some(), states, own });
                if exclusive {
                    self.ui.status = crate::localization::text("Opening the audio device in Exclusive mode…").into();
                }
            }
            Err(e) => {
                // No thread to open it on: open it here, as before.
                log::warn!("cannot start the audio output open thread: {e}; opening on the UI thread");
                let player = (self.output_opener.open)(self.engine.audio_session_arc(), &self.ui.audio, how);
                let player = self.start_opened(player, own);
                self.output_opened(player, locate);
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
                let Some(o) = self.output_open.take() else { return };
                let (locate, states) = (o.locate, o.states);
                // Playback started meanwhile ran on the silent clock: stop it rather than have
                // the transport say it plays while the new output does not.
                if self.is_playing() {
                    self.stop_play();
                }
                // The status that said it was opening is done with; another message stays.
                if self.ui.status == crate::localization::text("Opening the audio device in Exclusive mode…") {
                    self.ui.status.clear();
                }
                let player = self.start_opened(player, o.own);
                self.output_opened(player, locate.then(|| self.position()));
                // As the other opens do: a plugin whose new instance refuses its state gets the
                // earlier state back.
                if let Some(player) = self.player.take() {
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

    /// The session's plugins and the MIDI inputs for `player`, opened off the UI thread by
    /// [`Player::open_device`]: they are created, restored and prepared here, on the UI thread,
    /// whichever thread opened the device. `own` is what the player it replaces had of its own.
    fn start_opened(&mut self, player: Player, own: OwnValues) -> Player {
        // As playback hears it: a record-enabled audio track at its record level.
        let session = self.engine.audio_session_arc();
        #[cfg(test)]
        {
            self.opened_player_session = Some(std::sync::Arc::clone(&session));
        }
        let player = player.started_in_place_of(own, session, self.engine.state_generations());
        self.attach_midi(&player);
        player
    }

    /// Keep `player` as the output: the transport position (`locate_at`) and its status. Every
    /// open comes through here on the UI thread.
    fn output_opened(&mut self, player: Player, locate_at: Option<soundcraft_time::Samples>) {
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

    /// Open the input device once (for recording, input monitoring and the tuner) and feed the player. When a
    /// shared ASIO capture fails and takes the output down with it, reopen the output so playback goes on.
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
        // After an idle ASIO recovery, wait for the output to reopen before attaching the input.
        if self.player.as_ref().is_some_and(Player::awaiting_asio_output) {
            return;
        }
        // With no track or take asking, it is the tuner that does.
        (self.tuner_opened_input, self.tuner_only_input) = (!wanted, !wanted);
        let Some(player) = &self.player else { return };
        // WASAPI Exclusive: the input asks for the period and rate the output runs at.
        let output = Some(player).filter(|p| !p.silent).map(|p| (p.device_rate, p.device_buffer_running));
        let cfg = exclusive_input_config(&self.ui.audio, output);
        let opened = player.open_input(&cfg);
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
    pub(crate) fn input_opened(&mut self, opened: Result<soundcraft_playback::record::Recorder, soundcraft_playback::record::InputOpenError>) {
        match opened {
            Ok(r) => {
                if let Some(player) = &self.player {
                    player.set_input(&r);
                }
                self.recorder = Some(r);
                self.input_error = None;
                self.signal_measured_anew();
                self.input_back();
            }
            Err(e) => {
                // The host's reason (a device that refused exclusive mode, a missing device) is
                // logged, shown now, and given again when Record is refused for it.
                log::warn!("audio input: {}", e.message);
                self.input_error = Some(e.message.clone());
                self.input_open_failed(&e, |app| {
                    // An output that a reset reopened is rebuilt the same way, and without an input
                    // opened first: the input that failed waits for Reconnect audio device.
                    let after_reset = app.player.as_ref().is_some_and(Player::keeps_device_rate);
                    app.reopen_output(after_reset)
                });
                // For want of an input: said until one opens (`input_back`).
                self.input_problem = Some(self.ui.status.clone());
            }
        }
    }

    /// New, Open or Close Session: the old capture ends with its document. An input opened first
    /// with the output keeps its stream: reopened now it would open after the output and monitor a
    /// device cycle late (see `Player::with_input`). Any other input closes, and opens on the next
    /// record or monitor, as the system default input of that moment. The kept input is checked
    /// against the system default input again at the next record or monitor (see
    /// [`Self::recheck_default_input`]), as the one that opens anew would be: another microphone
    /// may have been chosen in the system settings since it opened or was last checked.
    pub(super) fn close_input_for_new_document(&mut self) {
        match &mut self.recorder {
            Some(r) if r.opened_first => {
                r.discard_takes();
                self.default_input_unchecked = true;
                self.default_input_tuner_checked = false;
            }
            _ => {
                self.recorder = None;
                self.recorder_failed = false;
            }
        }
    }

    /// Take up the input the player opened first with the output (see `Player::with_input`).
    pub(super) fn adopt_input(&mut self, input: Option<soundcraft_playback::record::Recorder>) {
        self.default_input_unchecked = input.is_some();
        self.default_input_tuner_checked = false;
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

    /// The first time the input opened first with the output is wanted by a record or monitor, with
    /// no input chosen: when the system default input is another device now (another microphone
    /// was chosen in the system settings since it opened), close it, so that [`Self::ensure_input`]
    /// opens the default as it is now. An input opened by a record or monitor is the default of
    /// that moment and is not checked again. An input writing a take stays; the check waits for the
    /// next record or monitor.
    ///
    /// The tuner alone (no track or take asking) checks the input once for itself, so that it does
    /// not listen to another device than the next record would, but that is not the record's check:
    /// that stays pending, for the system default can change again after the tuner is closed, and
    /// the first record or monitor would otherwise take the input as it is.
    pub(super) fn recheck_default_input(&mut self) {
        self.recheck_default_input_with(|r, audio| r.default_input_moved(audio));
    }

    /// [`Self::recheck_default_input`] with `moved` telling whether the system default input is
    /// another device than the recorder's now.
    fn recheck_default_input_with(&mut self, moved: impl FnOnce(&soundcraft_playback::record::Recorder, &soundcraft_playback::AudioConfig) -> bool) {
        if !self.default_input_unchecked || self.recorder.as_ref().is_some_and(|r| r.holds_take()) || self.take_tail.is_some() {
            return;
        }
        let asked_by_track = wants_audio_input(self.engine.session());
        if !asked_by_track {
            // Only the tuner asks: once while it is shown.
            if std::mem::replace(&mut self.default_input_tuner_checked, true) {
                return;
            }
        }
        if let Some(r) = self.recorder.as_ref().filter(|r| moved(r, &self.ui.audio)) {
            log::info!("the system default input is no longer “{}”; opening the default input now", r.device_name);
            self.recorder = None;
            // What opens next is the default of that moment: nothing is left to check.
            self.default_input_unchecked = false;
        } else if asked_by_track || self.recorder.is_none() {
            self.default_input_unchecked = false;
        }
    }

    /// Whether the frame opens or checks the input ([`Self::ensure_input`]): tracks ask even with an input open or
    /// failed (one that only the tuner asked for may have to be opened anew); the tuner asks with no input open, and
    /// once while it is shown for an input opened first with the output that is still to be checked against the
    /// system default (see [`Self::recheck_default_input`]), so it does not listen to another device than the next
    /// record would.
    pub(crate) fn input_wanted_now(&self) -> bool {
        wants_audio_input(self.engine.session())
            || (self.ui.show_tuner && (self.recorder.is_none() || (self.default_input_unchecked && !self.default_input_tuner_checked)))
    }

    /// The input could not open: it is not tried again until Reconnect audio device. When the
    /// failed shared ASIO capture took the output down with it (`rebuild_output`), the transport
    /// stops and the output reopens (`reopen`: [`Self::reopen_output`], with no input opened
    /// first, or a stand-in in a test) at the same position, with the MIDI inputs handed over.
    fn input_open_failed(&mut self, e: &soundcraft_playback::record::InputOpenError, reopen: impl FnOnce(&mut Self) -> Player) {
        let (recording, was_playing) = (self.engine.transport.recording, self.is_playing());
        let mut said = input_failure_status(&e.message, e.rebuild_output, was_playing);
        if e.rebuild_output {
            // The failure took the device down, whoever asked: the tuner doesn't forget it on closing, nor a track on
            // arming, or the next one would take the output down again. Only Reconnect audio device tries it again.
            (self.tuner_opened_input, self.tuner_only_input) = (false, false);
            let at = self.position();
            if was_playing {
                self.stop_play_unasked();
            }
            // A pass that records only MIDI can be running: its take is kept, and what Stop told about it is said.
            // Read before the reopen, which may say something of its own.
            let then = crate::localization::text("Use Reconnect audio device in Setup › Playback Engine.");
            if recording && self.take_unread {
                said = self.stopped_with_take_unread(&e.message, Some(then));
            } else if recording {
                said = self.with_stop_note(crate::localized_format!(
                    "Recording stopped: {cause} The take is kept up to there. {then}",
                    cause = e.message,
                    then = then
                ));
            } else {
                said = self.after_take_notice(said);
            }
            let restored = reopen(self);
            if restored.silent && !restored.output_pending() {
                said = format!("{said} {}", output_cannot_open());
            }
            restored.locate(at);
            self.set_player(Some(restored));
            self.output_wait_said = false;
            self.sync_live_audio();
            self.settle_lost_refusal();
        }
        self.recorder_failed = true;
        self.say_audio_problem(said, recording && e.rebuild_output);
    }

    /// The tuner is closed: closes the input too, unless a track or a take uses it or it opened first with the
    /// output. One opened for the tuner closes once they are done with it.
    pub(crate) fn release_tuner_input(&mut self) {
        // The tuner's own look at the default input ends with it; the record's check is still due
        // ([`Self::recheck_default_input`]).
        self.default_input_tuner_checked = false;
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

    /// Stop the transport, keeping a take in progress, when the audio output fails. An output that
    /// asked for its stream to be rebuilt is reopened on the next frame unless it asked again too
    /// soon (`reopen_after_reset`), and an idle ASIO output whose clock ran too slow is rebuilt
    /// (`Player::recover_idle_asio`), with the status line saying what happened.
    pub(super) fn watch_output(&mut self) {
        // Before anything replaces the player, and also while no window draws the notice.
        if self.output_missing() {
            self.lost_output = true;
        } else if self.player.as_ref().is_some_and(|p| !p.silent) {
            self.lost_output = false;
        }
        if let Some(pending) = self.reopen_pending.take() {
            self.reopen_devices(true);
            let silent = self.player.as_ref().is_none_or(|p| p.silent);
            let said = reset_reopen_status(&pending, self.last_take_kept, silent, self.recorder.is_some());
            if silent {
                // Nothing plays: it stays on the line until the user reconnects.
                self.say_audio_problem(said, pending.recording);
            } else {
                self.ui.say(said);
            }
            return;
        }
        // What a clock failure, stall or lost device stopped, while the idle recovery may still
        // answer it: its status keeps saying so instead of replacing the stop's notice (and the
        // take kept).
        let clock_stop = self.clock_stop.filter(|(_, _, at)| at.elapsed() < CLOCK_STOP_NOTICE).map(|(recording, playing, _)| (recording, playing));
        let mut outcome = soundcraft_playback::IdleRecovery::None;
        let mut status = None;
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
            status = idle_recovery_status(outcome, &p.device_name, clock_stop, self.last_take_kept);
        }
        if let Some(status) = status.filter(|status| *status != self.ui.status) {
            // Said once, though the device being away is looked for every few seconds.
            match outcome {
                soundcraft_playback::IdleRecovery::Waiting | soundcraft_playback::IdleRecovery::GaveUp => {
                    self.say_audio_problem(status, clock_stop.is_some_and(|(recording, _)| recording));
                }
                _ => self.ui.say(status),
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
            self.stop_play_unasked();
            self.settle_take_tail();
            let said =
                output_status(recording, self.last_take_kept, playing, &cause, crate::localization::text("SoundCraft reopens it when it is back."));
            let said = self.with_shown_stop_note(said);
            self.say_audio_problem(said, recording);
            return;
        }
        let Some(trouble) = p.trouble() else {
            // An output runs again: the line stops saying that it doesn't. What else it says, such as what became of a
            // take, stays.
            if !p.silent
                && !self.output_missing()
                && let Some(said) = self.loss_said.take()
                && let Some((before, after)) = self.ui.status.split_once(&said)
            {
                self.ui.status = format!("{} {}", before.trim(), after.trim()).trim().to_owned();
            }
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

    /// Whether there is no output although the player was opened on one: it was lost, or it is away while an idle ASIO
    /// device is reopened.
    pub(crate) fn output_missing(&self) -> bool {
        self.player.as_ref().is_some_and(|p| p.lost() || p.awaiting_asio_output())
    }

    /// What [`Self::watch_output`] does once the output, the device `name`, can't go on.
    pub(super) fn output_failed(&mut self, trouble: OutputTrouble, name: &str) {
        let (recording, playing) = (self.engine.transport.recording, self.engine.transport.playing);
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
            OutputTrouble::ClockTooSlow => (
                format!("“{}” {}", name, crate::localization::text("stopped providing audio at its configured rate")),
                crate::localization::text("Check the audio device, then use Reconnect audio device in Setup › Playback Engine."),
            ),
            OutputTrouble::Reset => {
                let cause = format!("“{}” {}", name, crate::localization::text("asked to be reopened"));
                let then = self.reopen_after_reset(&cause, ResetSide::Output, recording, playing);
                (cause, then)
            }
        };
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
        if matches!(trouble, OutputTrouble::ClockTooSlow | OutputTrouble::Reset) {
            // The input shares the failed driver: it is released, and opens again once the output
            // has been reopened (the idle recovery's, or a device reset's), or with Reconnect.
            self.recorder = None;
            self.recorder_failed = true;
        }
        let (note_recording, note_playing) = self.note_output_stop(trouble, recording, playing);
        let said = if recording && self.take_unread {
            self.stopped_with_take_unread(&cause, Some(then))
        } else if note_recording {
            self.with_stop_note(output_status(true, self.last_take_kept, note_playing, &cause, then))
        } else {
            let lost = output_status(false, false, note_playing, &cause, then);
            // A slow clock stops the transport, but the output still counts as running: nothing would mark its return.
            self.loss_said = (trouble != OutputTrouble::ClockTooSlow).then(|| lost.clone());
            self.with_shown_stop_note(if note_playing { lost } else { self.after_take_notice(lost) })
        };
        // An armed transport is told apart: Record Ready ends with it. Not for a reset or a slow
        // clock, which SoundCraft recovers from by itself (a Play meanwhile is refused and says why).
        let gone = matches!(trouble, OutputTrouble::Gone | OutputTrouble::Stalled | OutputTrouble::Bug);
        let said = match gone.then(|| self.record_ready_cancelled(true, &cause, then)).flatten() {
            // What the line says goes once the output runs again, as the loss's own line does.
            Some(cancelled) => {
                self.loss_said = Some(cancelled.clone());
                cancelled
            }
            None => said,
        };
        self.say_audio_problem(said, note_recording);
        if recording {
            self.say_again_once_placed(&cause, Some(then));
        }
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
    /// driver's own settings). Reopen the device on the next frame, as Reconnect audio device
    /// does, so that the input of the same device, reporting its reset in this frame, joins the
    /// one reopen; `recording` and `playing` are what the reset stopped, which the status line
    /// keeps saying. Says what happens next. A device that asks again within [`AUTO_REOPEN_GAP`]
    /// of the last automatic reopen is left to the user, so a driver that keeps resetting cannot
    /// keep the app reopening it. A user's open (Apply, Reconnect) ends that guard: ASIO4ALL asks
    /// for a reset about 500 ms after an Apply, and a second Apply soon after would otherwise need
    /// a Reconnect by hand. The caller stops the transport and lets go of the input.
    fn reopen_after_reset(&mut self, cause: &str, side: ResetSide, recording: bool, playing: bool) -> &'static str {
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
        // Automatic punch-out clears the transport flag while a recording
        // can still depend on the input or writer through post-roll.
        let pending = self.pass_ended && self.play_end.is_some() && self.take_tail.is_some();
        (self.engine.transport.recording || pending) && self.take_plan.as_ref().is_none_or(|plan| !plan.takes.is_empty())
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
        let Some(trouble) = self.recorder.iter_mut().chain(&mut self.bus_recorders).find_map(Recorder::trouble) else {
            let lost = self.recorder.iter().chain(&self.bus_recorders).map(Recorder::lost_ms).max().unwrap_or(0);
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
        let device = matches!(trouble, Trouble::Device(_) | Trouble::Reset(_));
        // A bus take can continue without the input device. A disk failure can still affect it.
        let recording = self.recording_audio() && (!device || self.take_plan.as_ref().is_none_or(|p| p.takes.iter().any(|t| !t.bus)));
        let playing = self.engine.transport.playing;
        if recording {
            self.stop_play_unasked();
            // What is said below goes by the take as it is placed, and a punch's tail would bring
            // it nothing more.
            self.end_take_tail();
        }
        // An input nobody uses (opened first with the output, writing no take, nothing armed or
        // monitored) that goes away, or whose device asks for it to be reopened, is closed without
        // a word: nothing was lost, and the next record or monitor opens an input again, as when
        // none opened with the output. Apply at another rate, another app changing the device's
        // rate (Core Audio reports that as a reset), or a driver's reset can end it so. The devices
        // are not reopened for it: an output that needs it asks for its own reopen. A chosen input
        // that is no longer there is said as before: the next open would take the default in its
        // place.
        if matches!(trouble, Trouble::Device(_) | Trouble::Reset(_)) && !recording && self.closes_quietly() {
            if let Some(r) = self.recorder.take() {
                if r.broke() {
                    log::warn!(
                        "audio input “{}” stopped on an internal error while unused; it opens again on the next record or monitor",
                        r.device_name
                    );
                } else if matches!(trouble, Trouble::Reset(_)) {
                    log::info!("audio input “{}” asked to be reopened while unused; it opens again on the next record or monitor", r.device_name);
                } else {
                    log::info!("audio input “{}” went away while unused; it opens again on the next record or monitor", r.device_name);
                }
            }
            self.input_width.reset();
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
                self.tuner_only_input |= tuner_only;
                self.input_width.reset();
                let then = crate::localization::text("Reconnect it, then use Reconnect audio device in Setup › Playback Engine.");
                reconnect = Some(then);
                (what, then)
            }
            Trouble::Reset(what) => {
                // The input of a resetting device is gone too, and the transport stops with it: the
                // devices are reopened on the next frame, the input first where it is the output's
                // own device; elsewhere it opens again with the next record or monitor.
                if self.is_playing() || self.engine.transport.recording {
                    self.stop_play_unasked();
                }
                self.end_take_tail();
                self.recorder = None;
                self.recorder_failed = true;
                self.input_width.reset();
                let then = self.reopen_after_reset(&what, ResetSide::Input, recording, playing);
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
            self.with_stop_note(input_status(true, self.last_take_kept, &what, then))
        } else {
            self.after_take_notice(input_status(false, false, &what, then))
        };
        if device {
            // As for the output: a lost input ends Record Ready for a pass that takes it in.
            let gone = reconnect.is_some();
            let said = gone.then(|| self.record_ready_cancelled(false, &what, then)).flatten().unwrap_or(said);
            self.say_audio_problem(said, recording);
        } else {
            // A disk or writer problem has nothing to do with the devices: it is said as any other line.
            self.ui.say(said);
        }
        if recording {
            self.say_again_once_placed(&what, reconnect);
        }
    }

    /// Whether the input is one opened first with the output that nothing uses: no take is written
    /// or finished, no track is armed or monitored, and the tuner is not shown.
    fn input_unused(&self) -> bool {
        let Some(r) = self.recorder.as_ref().filter(|r| r.opened_first) else { return false };
        !self.engine.transport.recording
            && !r.holds_take()
            && self.take_tail.is_none()
            && !wants_audio_input(self.engine.session())
            && !self.ui.show_tuner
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
            soundcraft_playback::record::input_listed(&self.ui.audio, self.player.as_ref().is_some_and(|p| p.input_on_output_device(&self.ui.audio)))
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
        self.take_unread && [true, false].into_iter().any(|in_media| self.ui.status.contains(super::playback::take_unread(in_media)))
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
    pub(super) fn stopped_with_take_unread(&mut self, cause: &str, reconnect: Option<&str>) -> String {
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
    pub(super) fn with_stop_note(&mut self, mut stopped: String) -> String {
        for (shown, said) in &self.stop_note {
            // (the cause of the stop is often the failure the writer met, which Stop reports too)
            if !stopped.contains(said.as_str()) {
                stopped = format!("{stopped} {shown}");
            }
        }
        self.stopped_take = Some(stopped.clone());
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
    /// the device runs at now, for the output and for the input, opened first with it as at launch
    /// or afterwards (see [`Player::reopened_after_reset`]), so that another application's rate
    /// change is not undone.
    fn reopen_devices(&mut self, after_reset: bool) {
        // A reopen pending after a device reset is done now.
        self.reopen_pending = None;
        if self.is_playing() || self.engine.transport.recording {
            self.stop_play_unasked();
        }
        self.settle_take_tail();
        self.recorder = None;
        self.recorder_failed = false;
        self.input_error = None;
        self.record_loss = None;
        // A loss that cancelled Record Ready was of the devices before.
        self.record_ready_lost = None;
        self.signal_measured_anew();
        self.open_output(None, reopening(after_reset));
        // Reconnecting an output that stopped asking for audio: if it stops again soon, the
        // status says Reconnect is not enough (see `stalled_text`).
        self.stall = reconnected(self.stall, web_time::Instant::now());
    }

    /// A player on the device of `ui.audio`, for [`Self::set_player`]: the output rebuilt after an
    /// input that failed to open took it down (see [`Self::input_open_failed`]), with no input
    /// opened first. The old one is retired first: [`reopen`] may drop it before the new device
    /// opens (ASIO), and `set_player` then has no old player left to close the editors of.
    /// `after_reset`: see `reopen_devices`.
    fn reopen_output(&mut self, after_reset: bool) -> Player {
        self.reopen_player_with(opening(after_reset, false))
    }

    /// The player of [`Self::open_output`] that opens on the spot, `how` it opens.
    fn reopen_player_with(&mut self, how: Opening) -> Player {
        // A plugin can give a state that a new instance of it refuses: note what the session holds
        // before anything is read, the editors included.
        let before = self.stored_plugin_states();
        // The new player makes its plugins from the stored states and parameters.
        self.apply_last_editor_edits();
        let polled = self.stored_plugin_states();
        let (_, unchanged) = self.capture_plugin_states_for_new_player(&polled);
        let captured = self.stored_plugin_states();
        let own = self.player.as_ref().map(Player::own_values).unwrap_or_default();
        self.retire_player();
        // The device opened here replaces one a device reset would have reopened, and answers the
        // stop a clock failure noted.
        self.reopen_pending = None;
        self.clock_stop = None;
        // A player that holds an ASIO driver closes before the new one opens, whatever the new
        // system is: the driver is loaded once per process (`reopen` does the same when the new
        // system is ASIO). An exclusive WASAPI stream holds its device too: it closes before any
        // other output opens, the same device in Shared mode included (Windows refuses that open
        // while it is held).
        if self.player.as_ref().is_some_and(|p| p.uses_asio() || p.wasapi_mode == Some(soundcraft_playback::devices::WasapiMode::Exclusive)) {
            drop(self.player.take());
        }
        // As playback hears it: a record-enabled audio track at its record level.
        let session = self.engine.audio_session_arc();
        #[cfg(test)]
        {
            self.opened_player_session = Some(std::sync::Arc::clone(&session));
        }
        let open = std::sync::Arc::clone(&self.output_opener.open);
        let player = reopen(&mut self.player, &self.ui.audio, || {
            open(std::sync::Arc::clone(&session), &self.ui.audio, how).started_in_place_of(own, session, self.engine.state_generations())
        });
        self.restore_refused_plugin_states(&player, &before, &polled, &captured);
        self.count_states_as_saved(&unchanged, &polled);
        self.attach_midi(&player);
        player
    }
}

/// Opens the output device for a configuration: the real device, or a fake in tests. It runs on a
/// thread of its own for an exclusive output, so it only opens the device: the session's plugins
/// are handed over by `output_opened`, on the UI thread.
pub(crate) type OpenFn = dyn Fn(std::sync::Arc<soundcraft_model::Session>, &soundcraft_playback::AudioConfig, Opening) -> Player + Send + Sync;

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
            open: std::sync::Arc::new(|session, cfg, how: Opening| how.open(session, cfg)),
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
    /// What the player it replaces had of its own ([`Player::own_values`]).
    own: OwnValues,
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
        let (unread, unchanged) = self.capture_plugin_states_for_new_player(&polled);
        let captured = self.stored_plugin_states();
        // As playback hears it: a record-enabled audio track at its record level.
        let session = self.engine.audio_session_arc();
        #[cfg(test)]
        {
            if self.player.as_ref().is_some_and(Player::output_answered) {
                self.opened_player_session = Some(std::sync::Arc::clone(&session));
            }
        }
        let Some(p) = &self.player else { return };
        let Some(player) = p.late_output(session, self.engine.state_generations()) else {
            self.count_states_as_saved(&unchanged, &polled);
            let Some(p) = &self.player else { return };
            if !p.output_pending() {
                self.ui.say(output_cannot_open().into());
            }
            return;
        };
        self.restore_refused_plugin_states(&player, &before, &polled, &captured);
        self.count_states_as_saved(&unchanged, &polled);
        let at = self.position();
        if self.is_playing() {
            self.stop_play();
        }
        // The input feeds the player it was opened for; it reopens on the next record or monitor, one
        // that failed too: it may have answered by now as well. On ASIO that one still waits for
        // Reconnect audio device: a shared capture that failed reopened this output (see
        // `input_open_failed`), and trying it again here would take the output down again, each time
        // a slow driver answers.
        // The late player brings the input it opened first, if any (`set_player` takes it up).
        self.recorder = None;
        self.recorder_failed &= one_driver_per_process(&self.ui.audio);
        if !self.recorder_failed {
            self.input_error = None;
        }
        self.attach_midi(&player);
        player.locate(at);
        let mut said = crate::localized_format!("Audio output: “{name}” has answered and is in use.", name = player.device_name);
        if let Some(lost) = unread_settings_status(&named_plugins(self.engine.session(), &unread)) {
            said = format!("{said} {lost}");
        }
        self.unasked.clear();
        if self.recorder_failed {
            // Why the input failed was on the status line only until the wait for the output was said there.
            let input =
                crate::localization::text("The audio input did not open: use Reconnect audio device in Setup › Playback Engine to try it again.");
            said = format!("{said} {input}");
        }
        self.ui.say(said);
        // The old player's plugin editors close with it, here on the main thread, and the engine's
        // live plugins follow the new one.
        self.set_player(Some(player));
        self.sync_live_audio();
    }

    /// Says which plugins save command `id` wrote with older settings, because the current ones of those in `unread`
    /// could not be read: on the status line, where screen readers hear it, and in the command's `reply`
    /// (`unread_plugins`, and a sentence in `warning`). Call only after a settings capture. Those that aren't asked at
    /// all are left to [`Self::tell_unasked_settings`].
    pub(crate) fn report_settings_not_saved(&mut self, id: &str, unread: &[(soundcraft_model::TrackId, usize)], reply: &mut serde_json::Value) {
        self.report_settings_from(id, &self.engine.session_arc(), unread, reply);
    }

    /// Resolve unread slots against the session used by the save or render.
    pub(crate) fn report_settings_from(
        &mut self,
        id: &str,
        session: &soundcraft_model::Session,
        unread: &[(soundcraft_model::TrackId, usize)],
        reply: &mut serde_json::Value,
    ) {
        let stems = id == soundcraft_engine::io::BOUNCE_STEMS_ID;
        if stems && self.stems_note.take().is_some_and(|(number, note)| number == self.ui.announcements && note == self.ui.status) {
            self.ui.status.clear();
        }
        // The note of a save before this one is out of date once the session file has the settings.
        if matches!(id, "session.save" | "session.save_as") && self.save_note.take().is_some_and(|note| note == self.ui.status) {
            self.ui.status.clear();
        }
        let unread: Vec<_> = unread.iter().copied().filter(|slot| !self.is_unanswering(*slot)).collect();
        let Some(said) = unread_settings_status(&named_plugins(session, &unread)) else { return };
        let plugins = plugins_in(session, &unread).into_iter().map(|(plugin, track)| serde_json::json!({"plugin": plugin, "track": track}));
        reply["unread_plugins"] = plugins.collect();
        // What the save itself had to leave out comes first, there and on the status line.
        let before = reply["warning"].as_str().map(str::to_owned);
        // Keep the localized render warnings of a render, including sentence breaks,
        // when adding the warning about unread settings to the status line.
        let rendered = crate::bounce::render_warning(id, reply);
        let prior = rendered.or_else(|| before.as_deref().map(crate::localization::error_text));
        let said = prior.into_iter().chain([said]).collect::<Vec<_>>().join(" ");
        // Replies are in English whatever the interface's language.
        let english = {
            let _english = crate::localization::enter(crate::localization::Language::English);
            unread_settings_status(&named_plugins(session, &unread))
        };
        reply["warning"] = before.into_iter().chain(english).collect::<Vec<_>>().join("\n").into();
        if id.starts_with("session.save") {
            self.save_note = Some(said.clone());
        }
        self.ui.say(said);
        if stems {
            self.stems_note = Some((self.ui.announcements, self.ui.status.clone()));
        }
    }

    /// Resolve names while the session being bounced is still current. A plugin that isn't asked any more is named by
    /// [`Self::tell_unasked_settings`] and its counterparts, not here.
    pub(crate) fn bounce_settings_warning(&self, unread: &[(soundcraft_model::TrackId, usize)]) -> Option<String> {
        let unread: Vec<_> = unread.iter().copied().filter(|slot| !self.is_unanswering(*slot)).collect();
        unread_settings_status(&named_plugins(self.engine.session(), &unread))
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
        self.send_session_to_player(auditions)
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

    /// Reads every live plugin into the session for a new player. Returns the slots that couldn't be
    /// read, and those nobody can have changed since the session held `polled`: what they gave is
    /// only written differently, for [`Self::count_states_as_saved`]. A plugin that said it changed
    /// isn't one, nor is one whose window was opened: not every plugin says so.
    fn capture_plugin_states_for_new_player(&mut self, polled: &StoredStates) -> (Vec<PluginSlot>, Vec<PluginSlot>) {
        let reported: Vec<_> = self.editor_states.iter().chain(&self.unstored_plugins).copied().collect();
        let unread = self.capture_plugin_states_checked();
        let captured = self.stored_plugin_states();
        let differ = captured.iter().filter(|(at, state)| polled.get(at) != Some(state)).map(|(at, _)| *at);
        let unchanged = differ.filter(|at| !reported.contains(at) && self.untouched(at.0, at.1)).collect();
        (unread, unchanged)
    }

    /// Storing the settings of plugins nobody changed isn't an edit: a song without other changes
    /// doesn't ask to be saved for it.
    fn count_states_as_saved(&mut self, unchanged: &[PluginSlot], polled: &StoredStates) {
        for at in unchanged {
            self.engine.count_state_as_saved(*at, polled.get(at).and_then(Option::as_deref));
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

/// How a player opens: `after_reset`, it replaces one that a device reset asked to be reopened
/// (`Player::reopened_after_reset`, at the rate the device runs at now); `input_first`, the input
/// opens before the output where it is the output's own device (`Player::with_input`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Opening {
    Plain,
    InputFirst,
    AfterReset,
    AfterResetInputFirst,
}

/// How Apply, Reconnect and the automatic reopen after a reset (`after_reset`) open the devices:
/// the input first where it is the output's own device, every time, as at launch.
fn reopening(after_reset: bool) -> Opening {
    opening(after_reset, true)
}

fn opening(after_reset: bool, input_first: bool) -> Opening {
    match (after_reset, input_first) {
        (false, false) => Opening::Plain,
        (false, true) => Opening::InputFirst,
        (true, false) => Opening::AfterReset,
        (true, true) => Opening::AfterResetInputFirst,
    }
}

impl Opening {
    /// Whether the new player replaces one that a device reset asked to be reopened.
    pub(crate) fn after_reset(self) -> bool {
        matches!(self, Opening::AfterReset | Opening::AfterResetInputFirst)
    }

    /// Whether the input opens before the output.
    pub(crate) fn input_first(self) -> bool {
        matches!(self, Opening::InputFirst | Opening::AfterResetInputFirst)
    }

    /// Open the output device for `session` this way: the player starts once it is handed to the
    /// UI thread ([`Player::started_in_place_of`]).
    pub(crate) fn open(self, session: std::sync::Arc<soundcraft_model::Session>, cfg: &soundcraft_playback::AudioConfig) -> Player {
        Player::open_device_with(session, cfg, self.after_reset(), self.input_first())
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
/// the transport was doing; a recording says whether its take is `kept` or nothing was recorded
/// yet ([`SoundApp::last_take_kept`]). The cause is a clause: the sentence ends after it, whether the cause
/// came with its full stop or not.
fn output_status(recording: bool, kept: bool, playing: bool, cause: &str, then: &str) -> String {
    let cause = cause.trim_end_matches('.');
    if recording && kept {
        crate::localized_format!("Recording stopped: {cause}. The take is kept up to there. {then}", cause = cause, then = then)
    } else if recording {
        crate::localized_format!("Recording stopped: {cause}. Nothing was recorded yet. {then}", cause = cause, then = then)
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
/// reconnect. The input comes back with the reopen where it opens first with the output (`input`:
/// one is open now); elsewhere it opens with the next record or monitor.
fn reset_reopen_status(pending: &PendingReopen, kept: bool, silent: bool, input: bool) -> String {
    let PendingReopen { cause, side, recording, playing } = pending;
    let then = match (silent, side) {
        (true, _) => crate::localization::text("Use Reconnect audio device in Setup › Playback Engine."),
        (false, ResetSide::Output) => crate::localization::text("SoundCraft reopened it."),
        (false, ResetSide::Input) if input => crate::localization::text("SoundCraft reopened the device and its input."),
        (false, ResetSide::Input) => crate::localization::text("SoundCraft reopened the device. The input opens again when you record or monitor."),
    };
    match side {
        ResetSide::Output => output_status(*recording, kept, *playing, cause, then),
        ResetSide::Input => input_status(*recording, kept, cause, then),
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
fn idle_recovery_status(outcome: soundcraft_playback::IdleRecovery, name: &str, stopped: Option<(bool, bool)>, kept: bool) -> Option<String> {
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
    Some(output_status(recording, kept, playing, &format!("“{name}” {cause}"), then))
}

/// The status line for an input problem `what`, with what to do about it (`then`), as
/// [`output_status`].
fn input_status(recording: bool, kept: bool, what: &str, then: &str) -> String {
    let what = what.trim_end_matches('.');
    if recording && kept {
        crate::localized_format!("Recording stopped: {what}. The take is kept up to there. {then}", what = what, then = then)
    } else if recording {
        crate::localized_format!("Recording stopped: {what}. Nothing was recorded yet. {then}", what = what, then = then)
    } else {
        crate::localized_format!("Audio input: {what}. {then}", what = what, then = then)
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

/// The plugins in `slots`, each by name and track.
pub(super) fn named_plugins(s: &soundcraft_model::Session, slots: &[(soundcraft_model::TrackId, usize)]) -> Vec<String> {
    plugins_in(s, slots).into_iter().map(|(name, track)| crate::localized_format!("{name} on {track}", name = name, track = track)).collect()
}

/// What to say about the plugins `named` (see [`named_plugins`]), whose current settings could not be read before they
/// were saved, rendered or made again. `None` when there are none.
pub(super) fn unread_settings_status(named: &[String]) -> Option<String> {
    if named.is_empty() {
        return None;
    }
    Some(crate::localized_format!(
        "The latest settings of these plugins could not be read, so they are as last saved: {plugins}.",
        plugins = named.join(", ")
    ))
}

/// Whether save `reply` warns of audio it had to leave out, and not only of the plugins
/// [`SoundApp::report_settings_not_saved`] adds, which come on a line of their own.
pub(crate) fn save_left_audio_out(reply: &serde_json::Value) -> bool {
    reply["warning"].as_str().is_some_and(|why| reply["unread_plugins"].is_null() || why.contains('\n'))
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
    pub(super) take_note: Option<String>,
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
                // An input opened first at launch that nothing uses yet says nothing: a playback-only
                // user has asked for no input, and zeros are all a microphone macOS does not let the
                // app use delivers. It speaks once a record, a monitor or the tuner uses it.
                if !self.input_unused() {
                    self.input_silent(here, channels);
                }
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

/// How far a meter falls in `dt` seconds: ~26 dB/s.
fn release(dt: f32) -> f32 {
    10f32.powf(-26.0 * dt / 20.0)
}

/// The inserts of `track` with an open window that are gates, one bit per slot.
pub(super) fn open_gates(s: &soundcraft_model::Session, windows: &[(TrackId, usize)], track: TrackId) -> u32 {
    let is_gate = |slot: usize| {
        let insert = s.track(track).and_then(|t| t.mixer.inserts.get(slot)?.as_ref());
        insert.is_some_and(|i| i.plugin == "expander_gate")
    };
    let slots = windows.iter().filter(|(t, slot)| *t == track && is_gate(*slot)).filter_map(|(_, slot)| u32::try_from(*slot).ok());
    slots.filter_map(|slot| 1u32.checked_shl(slot)).fold(0, |bits, bit| bits | bit)
}

/// Fold one reading of each insert into a strip's meter, falling as the strip's own does; `None` is silence. The
/// reduction of `gates` (one bit per slot) is the least since the last reading, and falls ten times as fast: a gate takes
/// off the most at rest, and the highest reading or a slow fall would hide that it opened for a short sound.
pub(super) fn feed_inserts(d: &mut MeterDisplay, reading: Option<&soundcraft_mix::StripMeter>, gates: u32, dt: f32) {
    let (fall, gate_fall) = (release(dt), release(10.0 * dt));
    // Below `least`, less than what a window shows, a value is at rest.
    let feed = |shown: &mut f32, now: f32, least: f32, fall: f32| {
        let next = if now.is_finite() { now } else { 0.0 }.max(*shown * fall);
        *shown = if next < least { 0.0 } else { next };
    };
    for (slot, (gr, levels)) in d.insert_gr.iter_mut().zip(&mut d.insert_levels).enumerate() {
        let is_gate = gates.checked_shr(u32::try_from(slot).unwrap_or(u32::MAX)).is_some_and(|bits| bits & 1 == 1);
        let least = reading.filter(|_| is_gate).and_then(|m| m.insert_least_reduction_db.as_ref());
        let now = least.or(reading.map(|m| &m.insert_gain_reduction_db)).and_then(|taken| taken.get(slot)).copied().unwrap_or(0.0);
        feed(gr, now, 0.05, if is_gate { gate_fall } else { fall });
        let now = reading.and_then(|m| m.insert_levels.get(slot)).copied().unwrap_or_default();
        for (shown, now) in levels.as_flattened_mut().iter_mut().zip(now.before.into_iter().chain(now.after)) {
            feed(shown, now, 1e-5, fall);
        }
    }
}

/// Fold one reading into a strip's meter. `peak` is the stereo pair (a mono strip repeats its one
/// channel), `peaks` every channel of the strip: channels from the third on read from `peaks`,
/// and the last bar takes the loudest of the channels that have none of their own.
pub(super) fn feed_meter(d: &mut MeterDisplay, peak: [f32; 2], peaks: &[f32], gr: f32, dt: f32) {
    // Instant attack, ~26 dB/s release, 2 s peak hold.
    let fall = release(dt);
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
    use super::{LowLatency, MeterDisplay, OutputTrouble, Trouble, feed_inserts, feed_meter};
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

    /// The message of a Separate that left a locked clip whole goes once a later Separate leaves nothing whole, also
    /// when Low Latency Monitoring's note was put behind it; the note stays.
    #[test]
    fn the_locked_clip_message_of_separate_goes_from_in_front_of_the_low_latency_note() {
        use soundcraft_model::{ChannelFormat, Clip, SourceId, TrackKind};
        let mut s = soundcraft_model::Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let mut c = Clip::audio(s.new_clip_id(), "c", SourceId(1), 0, 0, 48_000);
        c.time_locked = true;
        let id = c.id;
        s.track_mut(t).and_then(soundcraft_model::Track::playlist_mut).unwrap().clips.push(c);
        s.edit.selected_tracks = vec![t];
        s.edit.selection = soundcraft_time::Range::point(24_000);
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::new(s), None, crate::Services::default());
        app.run("edit.separate", serde_json::json!({})).unwrap();
        let said = app.ui.status.clone();
        assert!(said.starts_with("Separate left 1 locked clip whole"), "{said}");
        app.show_low_latency_monitoring(Some(LowLatency { direct: true, output: "UFX".into(), input: "UFX".into() }));
        let note = LowLatency { direct: true, output: "UFX".into(), input: "UFX".into() }.note();
        assert_eq!(app.ui.status, format!("{said} {note}"));
        app.run("clip.time_lock", serde_json::json!({"clips": [id.0]})).unwrap();
        assert_eq!(app.run("edit.separate", serde_json::json!({})).unwrap()["separated"], 1);
        assert_eq!(app.ui.status, note);
        assert!(app.document_command_status.is_none());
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

    /// A drum hit can open a gate and be over between two readings, which then hold both states.
    #[test]
    fn a_gate_shows_that_it_opened_between_two_readings() {
        let mut d = MeterDisplay::default();
        let (mut reading, mut open) = (soundcraft_mix::StripMeter::default(), soundcraft_mix::StripMeter::default());
        reading.insert_gain_reduction_db = [40.0; soundcraft_model::INSERT_SLOTS];
        reading.insert_least_reduction_db = Some(reading.insert_gain_reduction_db);
        feed_inserts(&mut d, Some(&reading), 0b10, 0.05);
        let closed = d.insert_gr;
        open.insert_least_reduction_db = Some(open.insert_gain_reduction_db);
        reading.accumulate(&open);
        feed_inserts(&mut d, Some(&reading), 0b10, 0.05);
        assert!(d.insert_gr[1] < closed[1], "the gate opened");
        assert_eq!(d.insert_gr[0], closed[0], "a compressor shows the most it took off");
    }

    #[test]
    fn unread_settings_are_reported_for_renders_and_presets() {
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", serde_json::json!({"name": "Vox"})).unwrap();
        let vox = app.engine.session().tracks.last().unwrap().id;
        app.run("mix.insert", serde_json::json!({"track": vox.0, "slot": 0, "plugin": "compressor"})).unwrap();
        let slots = [(vox, 0)];
        let warning = app.bounce_settings_warning(&slots).unwrap();
        for id in ["track.commit", "track.save_preset", "track.bounce", "file.bounce_mix", soundcraft_engine::io::BOUNCE_STEMS_ID] {
            let mut reply = serde_json::json!({});
            app.report_settings_not_saved(id, &slots, &mut reply);
            assert_eq!(reply["unread_plugins"][0]["track"], "Vox", "{id}");
            assert_eq!(app.ui.status, warning);
            assert!(app.save_note.is_none());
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
/// record-enabled or input-monitored ([`takes_audio_input`]), or an aux or folder on a hardware input.
pub(super) fn wants_audio_input(s: &soundcraft_model::Session) -> bool {
    s.tracks.iter().any(|t| takes_audio_input(t) && (t.mixer.input_monitor || t.mixer.record_arm) || soundcraft_mix::plays_live_input(t))
}

/// Whether what a track records and monitors comes from the audio input. A MIDI or instrument
/// track listens to MIDI devices, and one whose input is a bus or an instrument's output to the mix, so arming either does
/// not open an audio device or complain that there is none. A basic folder has no audio path, so a
/// Record or Input Monitor flag a session file left on one opens nothing either.
pub(super) fn takes_audio_input(t: &soundcraft_model::Track) -> bool {
    !t.kind.is_midi() && t.kind != soundcraft_model::TrackKind::BasicFolder && !soundcraft_mix::has_mix_input(t)
}

/// Why a record-enabled track can't record on the input `device`, opened as `input`: its input names channels the
/// device lacks, or the track has more channels than any input path of the device.
pub(super) fn missing_input_text(m: &soundcraft_engine::io::MissingInput, device: &str, input: &soundcraft_playback::record::InputInfo) -> String {
    // On WASAPI in shared mode, Exclusive mode is the fix to offer.
    if input.wasapi_mode == Some(soundcraft_playback::devices::WasapiMode::Shared) && !m.no_input_fits() {
        return crate::localized_format!(
            "“{track}” records {inputs}, but “{device}” has {n} input channel(s) in Shared mode. Choose Exclusive mode in Setup › Playback Engine, or set the device's format in Windows sound settings.",
            track = m.track,
            inputs = inputs_label(&m.missing),
            device = device,
            n = m.available
        );
    }
    if m.no_input_fits() {
        return crate::localized_format!(
            "“{track}” has {width} channels, but “{device}” has {n} input channel(s). Turn off the track's record enable, or use an input device with more channels.",
            track = m.track,
            width = m.width,
            device = device,
            n = m.available
        );
    }
    // The channels of one track follow each other.
    let (first, last) = (m.missing.first().map_or(1, |i| i + 1), m.missing.last().map_or(1, |i| i + 1));
    let inputs = if first == last { first.to_string() } else { format!("{first}-{last}") };
    crate::localized_format!(
        "“{track}” records {inputs}, but “{device}” has {n} input channel(s). Choose another input for the track.",
        track = m.track,
        inputs = crate::localized_format!("In {}", inputs),
        device = device,
        n = m.available
    )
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
    use super::{named_plugins, unread_settings_status};
    use serde_json::json;

    #[test]
    fn plugins_whose_settings_could_not_be_read_are_named_with_their_tracks() {
        let mut e = soundcraft_engine::Engine::default();
        let t = e.execute("track.new", &json!({"name": "Voice"})).unwrap()["tracks"][0].as_u64().unwrap();
        let effect = soundcraft_dsp::plugins().iter().find(|p| !p.is_instrument).unwrap();
        e.execute("mix.insert", &json!({"track": t, "slot": 2, "plugin": effect.id})).unwrap();
        let track = soundcraft_model::TrackId(t);
        assert_eq!(unread_settings_status(&named_plugins(e.session(), &[])), None);
        assert_eq!(unread_settings_status(&named_plugins(e.session(), &[(track, 0)])), None, "an empty slot has nothing to name");
        let said = unread_settings_status(&named_plugins(e.session(), &[(track, 2)])).unwrap();
        assert!(said.contains(&format!("{} on Voice", effect.name)), "{said}");
    }
}

#[cfg(test)]
mod reset_tests {
    use super::{
        AUTO_REOPEN_GAP, CLOCK_STOP_NOTICE, OutputTrouble, PendingReopen, ResetSide, idle_recovery_status, input_status,
        keeps_stop_for_idle_recovery, may_reopen, output_status, reset_reopen_status,
    };
    use super::{Opening, opening, reopening};
    use soundcraft_playback::IdleRecovery;
    use std::time::{Duration, Instant};

    fn pending(side: ResetSide, recording: bool, playing: bool) -> PendingReopen {
        PendingReopen { cause: "“Model Mixer ASIO” asked to be reopened".into(), side, recording, playing }
    }

    /// The automatic reopen after a reset opens the devices as launch, Apply and Reconnect do: the
    /// input first where it is the output's own device (on two devices, or with no input opened
    /// first, the player opens alone, as `Player::with_input` decides). Only the output rebuilt
    /// after a failed input opens none first.
    #[test]
    fn a_reset_reopen_opens_the_input_first_as_apply_does() {
        assert_eq!(reopening(true), Opening::AfterResetInputFirst, "the reset reopen keeps the launch order");
        assert_eq!(reopening(false), Opening::InputFirst, "Apply and Reconnect");
        assert_eq!(opening(true, false), Opening::AfterReset, "the output rebuilt after a failed input, after a reset");
        assert_eq!(opening(false, false), Opening::Plain);
        let flags = |how: Opening| (how.after_reset(), how.input_first());
        assert_eq!(flags(reopening(true)), (true, true), "the reset reopen's player opens the input first");
        assert_eq!(flags(reopening(false)), (false, true));
        assert_eq!(flags(opening(true, false)), (true, false));
    }

    #[test]
    fn a_reset_reopen_that_found_no_output_says_to_reconnect() {
        // The reopen falls back to the silent clock when no output stream starts: then nothing
        // plays, and the status line says to reconnect instead of "SoundCraft reopened it.".
        let idle = pending(ResetSide::Output, false, false);
        assert_eq!(reset_reopen_status(&idle, true, false, false), "Audio output: “Model Mixer ASIO” asked to be reopened. SoundCraft reopened it.");
        assert_eq!(
            reset_reopen_status(&idle, true, true, false),
            "Audio output: “Model Mixer ASIO” asked to be reopened. Use Reconnect audio device in Setup › Playback Engine."
        );
    }

    #[test]
    fn a_reset_reopen_keeps_what_it_stopped_and_which_side_asked() {
        assert_eq!(
            reset_reopen_status(&pending(ResetSide::Output, true, true), true, false, false),
            "Recording stopped: “Model Mixer ASIO” asked to be reopened. The take is kept up to there. SoundCraft reopened it."
        );
        assert_eq!(
            reset_reopen_status(&pending(ResetSide::Output, false, true), true, false, false),
            "Playback stopped: “Model Mixer ASIO” asked to be reopened. SoundCraft reopened it."
        );
        // An input's reset is not an output problem. Where the input does not open first with the
        // output (two devices), the reopen leaves it to open with the next record or monitor.
        let input = reset_reopen_status(&pending(ResetSide::Input, false, false), true, false, false);
        assert!(input.starts_with("Audio input: “Model Mixer ASIO” asked to be reopened."), "{input}");
        assert!(!input.contains("SoundCraft reopened it."), "{input}");
        assert!(input.ends_with("The input opens again when you record or monitor."), "{input}");
        // Where it opens first with the output, the reopen brought it back: nothing to do.
        let back = reset_reopen_status(&pending(ResetSide::Input, false, false), true, false, true);
        assert_eq!(back, "Audio input: “Model Mixer ASIO” asked to be reopened. SoundCraft reopened the device and its input.");
        let take = reset_reopen_status(&pending(ResetSide::Input, true, true), true, false, false);
        assert!(take.starts_with("Recording stopped: “Model Mixer ASIO” asked to be reopened. The take is kept up to there."), "{take}");
    }

    #[test]
    fn an_idle_recovery_says_whether_the_device_is_back() {
        // A device that goes away while idle (a Model 12 switched to its USB storage mode, or
        // unplugged) and comes back is reopened by SoundCraft on its own: the status line says
        // whether it is back instead of keeping the advice to reconnect.
        assert_eq!(idle_recovery_status(IdleRecovery::None, "Model Mixer ASIO", None, true), None, "a quiet frame keeps the status");
        assert_eq!(
            idle_recovery_status(IdleRecovery::Waiting, "Model Mixer ASIO", None, true).as_deref(),
            Some("Audio output: “Model Mixer ASIO” is unavailable. SoundCraft reopens it when it is back.")
        );
        assert_eq!(
            idle_recovery_status(IdleRecovery::Reopened, "Model Mixer ASIO", None, true).as_deref(),
            Some("Audio output: “Model Mixer ASIO” is available again. SoundCraft reopened it.")
        );
        // A driver still slow after the reopens allowed in a row is left to the user.
        assert_eq!(
            idle_recovery_status(IdleRecovery::GaveUp, "Model Mixer ASIO", None, true).as_deref(),
            Some(
                "Audio output: “Model Mixer ASIO” stopped providing audio at its configured rate. Use Reconnect audio device in Setup › Playback Engine."
            )
        );
    }

    #[test]
    fn an_idle_reopen_of_a_slow_stream_does_not_say_the_device_was_away() {
        // The stream was open the whole time: no “available again”, and a take a clock failure
        // stopped is still said to be kept.
        let quiet = idle_recovery_status(IdleRecovery::ReopenedSlow, "Model Mixer ASIO", None, true).unwrap();
        assert_eq!(quiet, "Audio output: “Model Mixer ASIO” stopped providing audio at its configured rate. SoundCraft reopened it.");
        let take = idle_recovery_status(IdleRecovery::ReopenedSlow, "Model Mixer ASIO", Some((true, true)), true).unwrap();
        assert_eq!(
            take,
            "Recording stopped: “Model Mixer ASIO” stopped providing audio at its configured rate. The take is kept up to there. SoundCraft reopened it."
        );
        let given_up = idle_recovery_status(IdleRecovery::GaveUp, "Model Mixer ASIO", Some((false, true)), true).unwrap();
        assert!(given_up.starts_with("Playback stopped: “Model Mixer ASIO” stopped providing audio at its configured rate."), "{given_up}");
        // A reopen that fails (the device is gone) or finds the device back does not replace the
        // notice of the stopped take either.
        let away = idle_recovery_status(IdleRecovery::Waiting, "Model Mixer ASIO", Some((true, true)), true).unwrap();
        assert_eq!(
            away,
            "Recording stopped: “Model Mixer ASIO” is unavailable. The take is kept up to there. SoundCraft reopens it when it is back."
        );
        let back = idle_recovery_status(IdleRecovery::Reopened, "Model Mixer ASIO", Some((true, true)), true).unwrap();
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

    /// The output still counts as running then, so nothing would say why playback stopped.
    #[test]
    fn a_clock_that_ran_too_slow_stays_on_the_status_line() {
        let mut app = super::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::services::Services::default());
        let mut player = soundcraft_playback::Player::new(app.engine.session_arc());
        player.silent = false;
        app.player = Some(player);
        app.output_failed(OutputTrouble::ClockTooSlow, "UFX");
        let said = app.ui.status.clone();
        app.watch_output();
        assert!(said.contains("UFX") && app.ui.status == said, "{said} / {}", app.ui.status);
        close(&mut app);
    }

    /// A device lost while no window draws, and replaced by none, is still said when a window is back.
    #[test]
    fn a_loss_no_window_drew_is_remembered_until_an_output_runs() {
        let mut app = super::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::services::Services::default());
        let mut other = soundcraft_playback::Player::new(app.engine.session_arc());
        app.player = Some(soundcraft_playback::Player::lost_for_tests(app.engine.session_arc(), "UFX", false));
        app.watch_output();
        for silent in [true, false] {
            other.silent = silent;
            std::mem::swap(app.player.as_mut().unwrap(), &mut other);
            app.watch_output();
            assert_eq!(app.lost_output, silent);
            std::mem::swap(app.player.as_mut().unwrap(), &mut other);
        }
        close(&mut app);
    }

    #[test]
    fn only_the_asio_system_drops_the_old_player_before_the_reopen() {
        use soundcraft_playback::AudioConfig;
        let on = |system: Option<&str>| super::one_driver_per_process(&AudioConfig { system: system.map(Into::into), ..AudioConfig::default() });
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
        assert_eq!(app.reopen_after_reset(CAUSE, ResetSide::Output, false, false), REOPENS);
        app.watch_output();
        assert!(app.reopen_pending.is_none(), "the pending reopen is done");
        app
    }

    fn close(app: &mut super::SoundApp) {
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    /// The automatic reopen after a device reset opens the player on the session as it is heard: an armed track at
    /// −20 dB stays at its record level, without its volume lane.
    #[test]
    fn a_reset_reopen_hears_an_armed_track_at_its_record_level() {
        use soundcraft_model::AutoParam;
        let mut app = super::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::services::Services::default());
        app.run("track.new", serde_json::json!({"name": "Vox", "kind": "audio", "format": "mono"})).unwrap();
        let vox = app.engine.session().track_by_name("Vox").unwrap().id;
        app.engine.session_mut().track_mut(vox).unwrap().lane_mut(&AutoParam::Volume).set_point(0, -3.0);
        app.run("mix.record_arm", serde_json::json!({"track": vox.0, "value": true})).unwrap();
        app.run("mix.volume", serde_json::json!({"track": vox.0, "db": -20.0})).unwrap();
        assert_eq!(app.reopen_after_reset(CAUSE, ResetSide::Output, false, false), REOPENS);
        app.watch_output();
        assert!(app.reopen_pending.is_none(), "the pending reopen is done");
        let s = app.opened_player_session.clone().expect("the reset reopened the player");
        let tr = s.track(vox).unwrap();
        assert_eq!((tr.mixer.volume_db, tr.lane(&AutoParam::Volume).is_some()), (-20.0, false));
        close(&mut app);
    }

    #[test]
    fn a_driver_that_resets_again_on_its_own_is_left_to_the_user() {
        let mut app = app_after_an_automatic_reopen();
        assert_eq!(app.reopen_after_reset(CAUSE, ResetSide::Output, false, false), LEFT_TO_USER);
        assert!(app.reopen_pending.is_none(), "no second automatic reopen within the gap");
        close(&mut app);
    }

    #[test]
    fn a_reset_after_a_user_open_is_reopened_automatically() {
        // ASIO4ALL asks for a reset about 500 ms after an Apply: a user's open ends the guard, so
        // that reset is reopened automatically even within `AUTO_REOPEN_GAP` of an automatic one.
        let mut app = app_after_an_automatic_reopen();
        app.apply_audio_config(app.ui.audio.clone()).unwrap();
        assert_eq!(app.reopen_after_reset(CAUSE, ResetSide::Output, false, false), REOPENS, "after Apply");
        app.watch_output();

        app.reconnect_audio();
        assert_eq!(app.reopen_after_reset(CAUSE, ResetSide::Output, false, false), REOPENS, "after Reconnect");
        app.watch_output();

        let mut cfg = app.ui.audio.clone();
        cfg.output = Some("Elsewhere".into());
        app.apply_audio_config(cfg).unwrap();
        assert_eq!(app.reopen_after_reset(CAUSE, ResetSide::Output, false, false), REOPENS, "after a device change");
        app.watch_output();

        // The automatic reopens themselves still count: the driver resetting on its own now is
        // left to the user.
        assert_eq!(app.reopen_after_reset(CAUSE, ResetSide::Output, false, false), LEFT_TO_USER);
        close(&mut app);
    }

    #[test]
    fn the_cause_and_the_advice_are_separate_sentences() {
        let (cause, then) = ("“UFX” asked to be reopened", "SoundCraft reopened it.");
        assert_eq!(output_status(false, true, true, cause, then), "Playback stopped: “UFX” asked to be reopened. SoundCraft reopened it.");
        assert_eq!(output_status(false, true, false, cause, then), "Audio output: “UFX” asked to be reopened. SoundCraft reopened it.");
        assert_eq!(
            output_status(true, true, true, cause, then),
            "Recording stopped: “UFX” asked to be reopened. The take is kept up to there. SoundCraft reopened it."
        );
        assert_eq!(input_status(false, true, "“Mic In” is unavailable", "Reconnect it."), "Audio input: “Mic In” is unavailable. Reconnect it.");
        assert_eq!(
            input_status(true, true, "“Mic In” is unavailable", "Reconnect it."),
            "Recording stopped: “Mic In” is unavailable. The take is kept up to there. Reconnect it."
        );
    }
}

/// The status line when there is no output device to play on.
fn output_cannot_open() -> &'static str {
    crate::localization::text("Audio output: the device cannot be opened. Check it, then use Reconnect audio device in Setup › Playback Engine.")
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

#[cfg(test)]
mod audio_input_tests {
    use super::{
        LowLatency, exclusive_input_config, input_failure_status, inputs_label, missing_input_text, one_driver_per_process, pass_warning_text, quiet,
        wants_audio_input,
    };
    use soundcraft_model::{ChannelFormat, Route, Session, TrackKind};
    use soundcraft_playback::devices::WasapiMode;
    use soundcraft_playback::record::{InputInfo, PassWarning, Recorder};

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
    fn a_track_on_a_missing_channel_offers_exclusive_mode_only_in_wasapi_shared() {
        let m = soundcraft_engine::io::MissingInput { track: "Gtr".into(), missing: vec![2, 3], available: 2, width: 2 };
        let shared = missing_input_text(&m, "Microphone (Model 12)", &wasapi(WasapiMode::Shared));
        assert!(shared.starts_with("“Gtr” records In 3–4, but “Microphone (Model 12)” has 2 input channel(s) in Shared mode."), "{shared}");
        assert!(shared.contains("Choose Exclusive mode"), "{shared}");
        let core = missing_input_text(&m, "UFX", &InputInfo { host: "CoreAudio".into(), ..InputInfo::default() });
        assert_eq!(core, "“Gtr” records In 3-4, but “UFX” has 2 input channel(s). Choose another input for the track.");
    }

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
    /// not listen to another device than the next take records. Checked once while it is shown; the
    /// first record's own check stays due.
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
        assert!(app.default_input_unchecked, "the record's check is not the tuner's");
        assert!(!app.input_wanted_now(), "once");
    }

    /// The tuner is opened and closed before the first track is armed, and the system default
    /// microphone is changed in between: the first record or monitor still finds the input moved
    /// and opens the default of that moment. The tuner's own look is not the record's check.
    #[test]
    fn a_default_input_change_between_closing_the_tuner_and_the_first_arm_is_found() {
        let (stays, moves) = (|_: &Recorder, _: &soundcraft_playback::AudioConfig| false, |_: &Recorder, _: &soundcraft_playback::AudioConfig| true);
        let mut app = app();
        let mut r = Recorder::detached("Interface", 48_000, 2);
        r.opened_first = true;
        app.adopt_input(Some(r));
        // The tuner is shown: the default is still the input's.
        app.ui.show_tuner = true;
        app.recheck_default_input_with(stays);
        assert!(app.recorder.is_some() && app.default_input_unchecked, "the tuner's look leaves the record's check due");
        // Shown again later, it looks again; the record's check is still due.
        app.ui.show_tuner = false;
        app.release_tuner_input();
        assert!(app.recorder.is_some(), "an input opened first stays with the tuner closed");
        app.ui.show_tuner = true;
        assert!(app.input_wanted_now(), "a tuner shown anew looks again");
        app.ui.show_tuner = false;
        // The system default changes, then the first track is armed.
        let s = app.engine.session_mut();
        let id = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        s.track_mut(id).unwrap().mixer.record_arm = true;
        app.recheck_default_input_with(moves);
        assert!(app.recorder.is_none(), "the first arm reopens the input on the default of the moment");
        assert!(!app.default_input_unchecked, "nothing is left to check");
    }

    /// A track armed while the tuner is shown and has looked already: the record's check is its own.
    #[test]
    fn a_track_armed_while_the_tuner_is_shown_still_checks_the_default_input() {
        let mut app = app();
        let mut r = Recorder::detached("Interface", 48_000, 2);
        r.opened_first = true;
        app.adopt_input(Some(r));
        app.ui.show_tuner = true;
        app.recheck_default_input_with(|_, _| false);
        let s = app.engine.session_mut();
        let id = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        s.track_mut(id).unwrap().mixer.record_arm = true;
        app.recheck_default_input_with(|_, _| true);
        assert!(app.recorder.is_none(), "the armed track's check found the move");
    }

    /// The tuner alone finding the default moved replaces the input it listens to: what opens next
    /// is the default of that moment, so nothing is left to check.
    #[test]
    fn the_tuner_finding_the_default_input_moved_leaves_no_check_due() {
        let mut app = app();
        let mut r = Recorder::detached("Interface", 48_000, 2);
        r.opened_first = true;
        app.adopt_input(Some(r));
        app.ui.show_tuner = true;
        app.recheck_default_input_with(|_, _| true);
        assert!(app.recorder.is_none());
        assert!(!app.default_input_unchecked);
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

    /// The input opened first with the output asks to be reopened (Core Audio reports another
    /// app's rate change so, and a driver's reset) while no track is armed or monitored: closed
    /// without a word, as when it goes away, and the devices are not reopened for it (an output
    /// that needs it asks on its own): nothing was lost, and no reopen loop can start from an input
    /// nobody uses.
    #[test]
    fn an_idle_input_opened_first_that_asks_to_be_reopened_is_closed_without_a_reopen() {
        let mut app = app();
        let mut r = Recorder::detached("Interface", 48_000, 1);
        r.opened_first = true;
        r.reset_for_test();
        app.adopt_input(Some(r));
        app.watch_input();
        assert!(app.recorder.is_none(), "the input is closed");
        assert!(!app.recorder_failed, "nobody used it: the next arm opens an input");
        assert!(app.reopen_pending.is_none(), "no reopen of the devices for an unused input");
        assert_eq!(app.ui.status, "", "nothing to act on");
    }

    /// An armed track's input that asks to be reopened still reopens the devices, as on `main`.
    #[test]
    fn a_used_input_that_asks_to_be_reopened_still_reopens_the_devices() {
        let mut app = app();
        let s = app.engine.session_mut();
        let id = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        s.track_mut(id).unwrap().mixer.record_arm = true;
        let mut r = Recorder::detached("Interface", 48_000, 1);
        r.opened_first = true;
        r.reset_for_test();
        app.adopt_input(Some(r));
        app.watch_input();
        assert!(app.recorder.is_none());
        assert!(app.reopen_pending.is_some(), "the reset reopens the devices: {}", app.ui.status);
    }

    /// An input opened first that is lost during a take is reported at once, as any input in use.
    #[test]
    fn an_input_opened_first_lost_during_a_take_is_reported() {
        let mut app = app();
        app.adopt_input(Some(gone("Interface")));
        app.engine.transport.recording = true;
        app.engine.transport.playing = true;
        app.watch_input();
        assert!(app.recorder.is_none() && app.recorder_failed);
        assert!(app.ui.status.starts_with("Recording stopped:"), "{}", app.ui.status);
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
            placed: Vec::new(),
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
        let s = app.engine.session_mut();
        let id = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        s.track_mut(id).unwrap().mixer.record_arm = true;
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
    use soundcraft_playback::record::InputOpenError;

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

    /// The output reopened after a failed shared capture is the one the engine asks for plugin text
    /// and values, as after Apply and Reconnect.
    #[test]
    fn the_output_reopened_after_a_failed_shared_capture_is_the_engines_plugin_source() {
        let engine = soundcraft_engine::Engine::default();
        let player = soundcraft_playback::Player::new(engine.session_arc());
        let mut app = crate::SoundApp::new(engine, Some(player), crate::Services::default());
        // Nothing installed now, so only the reopen can install a source.
        app.engine.set_live_plugins(None);
        app.input_open_failed(&InputOpenError { message: "duplex build refused".into(), rebuild_output: true }, |app| app.reopen_output(false));
        assert!(app.engine.has_live_plugins(), "the reopened player is the engine's plugin source");
    }

    /// The output a failed shared ASIO capture took down is reopened where the transport was, with
    /// the transport stopped; a capture that failed on its own leaves the output alone.
    #[test]
    fn a_shared_capture_that_took_the_output_down_reopens_it_where_it_was() {
        let engine = soundcraft_engine::Engine::default();
        let player = soundcraft_playback::Player::new(engine.session_arc());
        let mut app = crate::SoundApp::new(engine, Some(player), crate::Services::default());
        let mark = |app: &mut crate::SoundApp| app.player.as_mut().unwrap().device_name = "the player before".into();
        let name = |app: &crate::SoundApp| app.player.as_ref().unwrap().device_name.clone();
        app.engine.execute("edit.select", &serde_json::json!({"start": 96_000, "end": 96_000})).unwrap();
        mark(&mut app);
        app.input_open_failed(&InputOpenError { message: "no input".into(), rebuild_output: false }, |app| app.reopen_output(false));
        assert_eq!(name(&app), "the player before", "an input that failed alone keeps the output");
        app.recorder_failed = false;
        app.input_open_failed(&InputOpenError { message: "duplex build refused".into(), rebuild_output: true }, |app| app.reopen_output(false));
        assert_ne!(name(&app), "the player before", "the output is reopened");
        assert_eq!(app.player.as_ref().unwrap().position(), 96_000, "where the transport was");
        assert!(app.recorder_failed, "the input waits for Reconnect audio device");
        // While playing: the transport stops.
        app.recorder_failed = false;
        app.engine.execute("transport.play", &serde_json::json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert!(app.is_playing());
        mark(&mut app);
        app.input_open_failed(&InputOpenError { message: "duplex build refused".into(), rebuild_output: true }, |app| app.reopen_output(false));
        assert_ne!(name(&app), "the player before");
        assert!(!app.is_playing(), "the transport stops");
        assert!(app.ui.status.starts_with("Playback stopped"), "{}", app.ui.status);
        app.player.as_ref().unwrap().stop();
    }

    /// A failed shared ASIO capture that only the tuner asked for still waits for Reconnect audio device: closing the
    /// tuner doesn't forget it, so opening the tuner again or arming a track doesn't take the output down again.
    #[test]
    fn a_failed_shared_capture_the_tuner_asked_for_waits_for_reconnect() {
        let engine = soundcraft_engine::Engine::default();
        let player = soundcraft_playback::Player::new(engine.session_arc());
        let mut app = crate::SoundApp::new(engine, Some(player), crate::Services::default());
        (app.tuner_opened_input, app.tuner_only_input) = (true, true);
        app.input_open_failed(&InputOpenError { message: "duplex build refused".into(), rebuild_output: true }, |app| app.reopen_output(false));
        assert!(app.recorder_failed);
        app.release_tuner_input();
        assert!(app.recorder_failed, "closing the tuner keeps the failure");
        assert!(!app.tuner_only_input, "and a track that arms later doesn't forget it either");
        // A failure that took nothing down stays the tuner's own, as before.
        app.recorder_failed = false;
        app.tuner_only_input = true;
        app.input_open_failed(&InputOpenError { message: "no input".into(), rebuild_output: false }, |app| app.reopen_output(false));
        app.release_tuner_input();
        assert!(!app.recorder_failed);
    }

    /// Shows frames until the output that had not answered has, or can't be opened.
    fn wait_for_output(app: &mut crate::SoundApp) {
        let start = std::time::Instant::now();
        while app.player.as_ref().unwrap().output_pending() && start.elapsed() < std::time::Duration::from_secs(5) {
            app.await_output();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(!app.player.as_ref().unwrap().output_pending(), "the output has answered");
    }

    /// The output a failed shared ASIO capture took down can take longer than the time limit to
    /// reopen. Taking up its late answer must not try the input again: it would fail again and
    /// take the output down once more, over and over. On another audio system the input can't take
    /// the output down, and may be there by now as well: it is tried again.
    #[test]
    fn an_output_that_answers_late_retries_a_failed_input_except_on_asio() {
        for (system, still_failed) in [("ASIO", true), ("WASAPI", false)] {
            let engine = soundcraft_engine::Engine::default();
            let (answer, answered) = std::sync::mpsc::channel();
            let player = soundcraft_playback::Player::waiting_for_output(engine.session_arc(), answered);
            let mut app = crate::SoundApp::new(engine, Some(player), crate::Services::default());
            app.ui.audio.system = Some(system.into());
            app.recorder_failed = true;
            answer.send(true).unwrap();
            wait_for_output(&mut app);
            assert_eq!(app.player.as_ref().unwrap().device_name, "Late device", "the late output is taken up");
            assert_eq!(app.recorder_failed, still_failed, "{system}: the input waits for Reconnect audio device");
            assert_eq!(app.ui.status.contains("Reconnect audio device"), still_failed, "and the user is told: {}", app.ui.status);
        }
    }

    /// A pass that records only MIDI runs without the audio input. Arming an audio track meanwhile opens it, and a
    /// shared ASIO capture that fails then ends the pass: the status says that a recording stopped, not just playback.
    #[test]
    fn a_shared_capture_that_ends_a_midi_recording_says_the_recording_stopped() {
        let engine = soundcraft_engine::Engine::default();
        let player = soundcraft_playback::Player::new(engine.session_arc());
        let mut app = crate::SoundApp::new(engine, Some(player), crate::Services::default());
        app.engine.execute("transport.play", &serde_json::json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        app.engine.transport.recording = true;
        app.input_open_failed(&InputOpenError { message: "duplex build refused".into(), rebuild_output: true }, |app| app.reopen_output(false));
        assert!(!app.engine.transport.recording && !app.is_playing());
        assert!(app.ui.status.starts_with("Recording stopped: duplex build refused"), "{}", app.ui.status);
        assert!(app.ui.status.contains("The take is kept"), "{}", app.ui.status);
    }

    /// An output that can't be reopened at once leaves the silent clock with nothing pending: the status says that
    /// there is no output, not only that the input failed.
    #[test]
    fn a_failed_shared_capture_says_when_the_output_is_gone_too() {
        let engine = soundcraft_engine::Engine::default();
        let player = soundcraft_playback::Player::new(engine.session_arc());
        let mut app = crate::SoundApp::new(engine, Some(player), crate::Services::default());
        app.input_open_failed(&InputOpenError { message: "duplex build refused".into(), rebuild_output: true }, |app| {
            let (answer, answered) = std::sync::mpsc::channel();
            let player = soundcraft_playback::Player::waiting_for_output(app.engine.session_arc(), answered);
            answer.send(false).unwrap();
            while player.output_pending() {
                assert!(player.late_output(app.engine.session_arc(), app.engine.state_generations()).is_none());
            }
            player
        });
        assert!(app.player.as_ref().unwrap().silent);
        assert!(app.ui.status.starts_with("Audio input: duplex build refused"), "{}", app.ui.status);
        assert!(app.ui.status.contains("cannot be opened"), "{}", app.ui.status);
    }

    /// A shared ASIO capture that fails, and then an output that can't be reopened either: the
    /// transport is stopped where it was, the status says that there is no output and how to get it
    /// back, neither device is tried over and over, and Play still runs, silently.
    #[test]
    fn a_failed_shared_capture_whose_output_does_not_come_back_leaves_a_working_silent_transport() {
        let engine = soundcraft_engine::Engine::default();
        let player = soundcraft_playback::Player::new(engine.session_arc());
        let mut app = crate::SoundApp::new(engine, Some(player), crate::Services::default());
        app.ui.audio.system = Some("ASIO".into());
        app.engine.execute("edit.select", &serde_json::json!({"start": 96_000, "end": 96_000})).unwrap();
        app.engine.execute("transport.play", &serde_json::json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert!(app.is_playing());
        let (answer, answered) = std::sync::mpsc::channel();
        let failed = InputOpenError { message: "duplex build refused".into(), rebuild_output: true };
        app.input_open_failed(&failed, |app| soundcraft_playback::Player::waiting_for_output(app.engine.session_arc(), answered));
        answer.send(false).unwrap();
        wait_for_output(&mut app);
        let player = app.player.as_ref().unwrap();
        assert!(player.silent && !app.is_playing(), "stopped, with no output");
        assert!(player.position() >= 96_000, "where the transport was");
        assert!(app.ui.status.contains("cannot be opened") && app.ui.status.contains("Reconnect audio device"), "{}", app.ui.status);
        let said = app.ui.status.clone();
        app.ensure_input();
        assert!(app.recorder.is_none() && app.recorder_failed, "the input waits for Reconnect audio device");
        assert_eq!(app.ui.status, said, "and isn't tried again meanwhile");
        app.engine.execute("transport.play", &serde_json::json!({})).unwrap();
        app.handle_transport(1.0 / 60.0);
        assert!(app.is_playing(), "the silent clock runs");
        app.player.as_ref().unwrap().stop();
    }

    /// A track on a channel the input lacks is refused with the reason.
    #[test]
    fn a_track_on_a_missing_channel_is_refused_with_the_reason() {
        let m = soundcraft_engine::io::MissingInput { track: "Gtr".into(), missing: vec![2, 3], available: 2, width: 2 };
        let text = missing_input_text(&m, "UFX", &InputInfo::default());
        assert!(text.starts_with("“Gtr” records In 3-4, but “UFX” has 2 input channel(s)."), "{text}");
    }

    /// No input of a two-channel device fits a 5.1 track, so the refusal doesn't ask for another one. A one-channel
    /// input does record such a track, from In 1.
    #[test]
    fn a_track_wider_than_the_input_is_not_told_to_choose_another() {
        let mut m = soundcraft_engine::io::MissingInput { track: "Room".into(), missing: vec![2, 3, 4, 5], available: 2, width: 6 };
        let text = missing_input_text(&m, "UFX", &InputInfo::default());
        assert!(text.contains("record enable") && !text.contains("Choose another input"), "{text}");
        m.available = 1;
        let text = missing_input_text(&m, "UFX", &InputInfo::default());
        assert!(text.contains("Choose another input"), "{text}");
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

    /// It listens to the mix.
    #[test]
    fn an_audio_track_whose_input_is_a_bus_does_not_ask_for_the_audio_input() {
        let mut s = Session::default();
        let vox = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let bus = s.add_bus("Mix", ChannelFormat::Stereo);
        let mixer = &mut s.track_mut(vox).unwrap().mixer;
        (mixer.record_arm, mixer.input_monitor) = (true, true);
        assert!(wants_audio_input(&s));
        s.track_mut(vox).unwrap().mixer.input = Route::Bus(bus);
        assert!(!wants_audio_input(&s));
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

    #[cfg(not(target_arch = "wasm32"))]
    fn wait_for_width(width: &mut super::InputWidth, expected: Option<usize>) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while width.poll() != expected && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(width.poll(), expected);
    }

    /// Probing the input width runs off the caller's thread, never spawns a second probe while one
    /// is stalled, and caches the answer once it arrives.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn input_width_probe_never_blocks_and_caches_off_thread() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
            mpsc,
        };
        let cfg = soundcraft_playback::AudioConfig::default();
        let mut width = super::InputWidth::default();
        let calls = Arc::new(AtomicUsize::new(0));
        let (release_tx, release_rx) = mpsc::channel();
        let (started_tx, started_rx) = mpsc::channel();
        let calls_first = Arc::clone(&calls);
        assert_eq!(
            width.get_or_probe(&cfg, move |_| {
                calls_first.fetch_add(1, Ordering::SeqCst);
                let _ = started_tx.send(());
                (release_rx.recv().unwrap(), Vec::new())
            }),
            None
        );
        started_rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
        // A second request while the first is stalled returns immediately without spawning another thread.
        let calls_second = Arc::clone(&calls);
        assert_eq!(
            width.get_or_probe(&cfg, move |_| {
                calls_second.fetch_add(1, Ordering::SeqCst);
                (9, Vec::new())
            }),
            None
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        release_tx.send(1).unwrap();
        wait_for_width(&mut width, Some(1));
        let calls_third = Arc::clone(&calls);
        assert_eq!(
            width.get_or_probe(&cfg, move |_| {
                calls_third.fetch_add(1, Ordering::SeqCst);
                (4, Vec::new())
            }),
            Some(1)
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    /// Replacing the player (`reset`) discards an in-flight answer from the old device so the next
    /// request probes afresh once that thread ends.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn input_width_reset_discards_stale_probe_result() {
        use std::sync::mpsc;
        let cfg = soundcraft_playback::AudioConfig::default();
        let mut width = super::InputWidth::default();
        let (old_tx, old_rx) = mpsc::channel();
        let (started_tx, started_rx) = mpsc::channel();
        assert_eq!(
            width.get_or_probe(&cfg, move |_| {
                let _ = started_tx.send(());
                (old_rx.recv().unwrap(), Vec::new())
            }),
            None
        );
        started_rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
        width.reset();
        // Release the old device's answer; it must be discarded.
        old_tx.send(2).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while width.in_flight.is_some() && std::time::Instant::now() < deadline {
            assert_eq!(width.poll(), None);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(width.in_flight.is_none());
        assert_eq!(width.poll(), None);
        // The next request probes the new device and keeps its answer.
        assert_eq!(width.get_or_probe(&cfg, |_| (1, Vec::new())), None);
        wait_for_width(&mut width, Some(1));
    }

    /// Opening or running a session without creating an audio track never starts an input probe;
    /// `track.new` reads the open recorder for audio tracks without spawning a probe and leaves
    /// `device_inputs` untouched for MIDI tracks.
    #[test]
    fn input_width_is_not_probed_until_needed_and_applies_only_to_audio_tracks() {
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| app.logic(&ui.ctx().clone()));
        output.textures_delta.clear();
        assert!(app.input_width.known.is_none());
        #[cfg(not(target_arch = "wasm32"))]
        assert!(app.input_width.in_flight.is_none());
        app.run("track.new", serde_json::json!({"kind": "midi", "name": "Keys"})).unwrap();
        assert_eq!(app.engine.device_inputs, None);
        #[cfg(not(target_arch = "wasm32"))]
        assert!(app.input_width.in_flight.is_none());
        // With an open 1-channel recorder, audio tracks use its width immediately without probing,
        // so both mono audio tracks stay on In 1.
        app.recorder = Some(soundcraft_playback::record::Recorder::detached("Mic", 48_000, 1));
        app.run("track.new", serde_json::json!({"name": "Vox"})).unwrap();
        app.run("track.new", serde_json::json!({"name": "Gtr"})).unwrap();
        assert_eq!(app.engine.device_inputs, Some(1));
        #[cfg(not(target_arch = "wasm32"))]
        assert!(app.input_width.in_flight.is_none());
        let audio_inputs: Vec<_> = app.engine.session().tracks.iter().filter(|t| t.kind == TrackKind::Audio).map(|t| t.mixer.input.clone()).collect();
        assert_eq!(audio_inputs, vec![Route::Hardware("In 1".into()), Route::Hardware("In 1".into())]);
        app.engine.device_inputs = None;
        app.run("track.new", serde_json::json!({"kind": "midi", "name": "Synth"})).unwrap();
        assert_eq!(app.engine.device_inputs, None);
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
            open: Arc::new(move |session, cfg, how| {
                let _ = gate.lock().unwrap().recv_timeout(Duration::from_secs(3));
                let _ = done.lock().unwrap().send((Instant::now(), cfg.wasapi_mode));
                how.open(session, cfg)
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
            open: Arc::new(move |session, cfg, how| {
                at_open.store(Arc::strong_count(&session), std::sync::atomic::Ordering::Relaxed);
                how.open(session, cfg)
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
            open: Arc::new(move |session, cfg, how| {
                let _ = gate.lock().unwrap().recv_timeout(Duration::from_secs(3));
                how.open(session, cfg)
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

    /// An input opened first with the output, at launch, is open whether or not anything uses it:
    /// zeros from it say nothing to a user who only plays back, until a record or the tuner uses it.
    #[test]
    fn an_input_opened_first_that_nothing_uses_says_nothing_about_silence() {
        let mut app = app();
        let mut r = zeros(48_000, 1.0);
        r.opened_first = true;
        app.recorder = Some(r);
        app.watch_signal();
        assert_eq!(app.ui.status, "", "nothing uses the input");
        app.ui.show_tuner = true;
        app.watch_signal();
        assert!(app.ui.status.contains("delivers only silence"), "the tuner uses it: {}", app.ui.status);
        // Recording uses it too, and an input that opened later is always said.
        for (first, recording, said) in [(true, true, true), (false, false, true)] {
            let mut other = super::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::services::Services::default());
            let mut r = zeros(48_000, 1.0);
            r.opened_first = first;
            other.recorder = Some(r);
            other.engine.transport.recording = recording;
            other.watch_signal();
            assert_eq!(other.ui.status.contains("delivers only silence"), said, "opened first: {first}, recording: {recording}");
        }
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

    /// An output device that answers late is taken up with the session as it is heard: a record-enabled audio track at
    /// its record level, without its volume lane.
    #[test]
    fn a_late_output_hears_an_armed_track_at_its_record_level() {
        use soundcraft_model::AutoParam;
        let mut app = app();
        app.run("track.new", serde_json::json!({"name": "Vox", "kind": "audio", "format": "mono"})).unwrap();
        let vox = app.engine.session().track_by_name("Vox").unwrap().id;
        app.engine.session_mut().track_mut(vox).unwrap().lane_mut(&AutoParam::Volume).set_point(0, -3.0);
        app.run("mix.record_arm", serde_json::json!({"track": vox.0, "value": true})).unwrap();
        app.run("mix.volume", serde_json::json!({"track": vox.0, "db": -20.0})).unwrap();
        let (answer, answered) = std::sync::mpsc::channel();
        app.player = Some(soundcraft_playback::Player::waiting_for_output(app.engine.session_arc(), answered));
        answer.send(true).unwrap();
        let came = (0..1_000).any(|_| {
            std::thread::sleep(std::time::Duration::from_millis(5));
            app.player.as_ref().is_some_and(soundcraft_playback::Player::output_answered)
        });
        assert!(came, "the device did not answer");
        app.await_output();
        assert!(app.player.as_ref().is_some_and(|p| !p.silent), "the late device is taken up");
        let s = app.opened_player_session.clone().expect("the late device's player got a session");
        let tr = s.track(vox).unwrap();
        assert_eq!((tr.mixer.volume_db, tr.lane(&AutoParam::Volume).is_some()), (-20.0, false));
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }

    /// A device change (Apply) or Reconnect opens the player on the session as it is heard: a
    /// record-enabled audio track at its record level, without its volume lane, not at its play
    /// level until the next edit or Play.
    #[test]
    fn a_reopened_player_hears_an_armed_track_at_its_record_level() {
        use soundcraft_model::AutoParam;
        let mut app = app();
        app.run("track.new", serde_json::json!({"name": "Vox", "kind": "audio", "format": "mono"})).unwrap();
        let vox = app.engine.session().track_by_name("Vox").unwrap().id;
        app.run("mix.volume", serde_json::json!({"track": vox.0, "db": 0.0})).unwrap();
        app.engine.session_mut().track_mut(vox).unwrap().lane_mut(&AutoParam::Volume).set_point(0, -3.0);
        app.run("mix.record_arm", serde_json::json!({"track": vox.0, "value": true})).unwrap();
        app.run("mix.volume", serde_json::json!({"track": vox.0, "db": -20.0})).unwrap();
        let heard = |app: &super::SoundApp| {
            let s = app.opened_player_session.clone().expect("a player was opened");
            let tr = s.track(vox).unwrap();
            (tr.mixer.volume_db, tr.lane(&AutoParam::Volume).is_some())
        };
        app.apply_audio_config(app.ui.audio.clone()).unwrap();
        assert_eq!(heard(&app), (-20.0, false), "Apply");
        app.opened_player_session = None;
        app.reconnect_audio();
        assert_eq!(heard(&app), (-20.0, false), "Reconnect");
        app.run("mix.record_arm", serde_json::json!({"track": vox.0, "value": false})).unwrap();
        app.reconnect_audio();
        assert_eq!(heard(&app), (0.0, true), "disarmed: the play level and its automation");
        if let Some(p) = app.player.take() {
            p.stop();
        }
    }
}
