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

    /// Whether the meters are live: while playing, and while monitored inputs are heard (input-monitored
    /// tracks, and armed ones with Options > Monitor Input on Record-Enabled Tracks).
    pub(crate) fn meters_live(&self) -> bool {
        let s = self.engine.session();
        let armed_heard = soundcraft_mix::monitors_armed_input(s);
        self.engine.transport.playing
            || (self.recorder.is_some() && s.tracks.iter().any(|t| t.mixer.input_monitor || (t.mixer.record_arm && armed_heard)))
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
        // The input reopens on the next record or monitor with the new choice.
        self.recorder = None;
        self.recorder_failed = false;
        let player = self.reopen_player();
        player.locate(at);
        self.set_player(Some(player));
        self.output_wait_said = false;
        self.sync_live_audio();
        self.settle_lost_refusal();
        // A stall of the device chosen now is a first one.
        self.stall = None;
        Ok(())
    }

    /// Open the input device once (for recording and input monitoring) and feed the player.
    pub(super) fn ensure_input(&mut self) {
        if self.recorder.is_some() || self.recorder_failed || self.player.is_none() {
            return;
        }
        match soundcraft_playback::record::Recorder::open_with(&self.ui.audio) {
            Ok(r) => {
                if let Some(p) = &self.player {
                    p.set_input(std::sync::Arc::clone(&r.monitor));
                }
                self.recorder = Some(r);
            }
            Err(e) => {
                self.recorder_failed = true;
                self.ui.status = crate::localized_format!("No audio input: {e}", e = e);
            }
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
                let said = stalled_text(name, self.stall, std::time::Instant::now());
                self.stall = Some(Stall::Reported);
                said
            }
        };
        let (recording, playing) = (self.engine.transport.recording, self.engine.transport.playing);
        if recording || playing {
            self.stop_play_unasked();
        }
        self.ui.status = if recording && self.take_unread {
            self.stopped_with_take_unread(&cause, Some(then))
        } else if recording {
            let stopped = crate::localized_format!("Recording stopped: {cause} The take is kept up to there. {then}", cause = cause, then = then);
            self.with_stop_note(stopped)
        } else if playing {
            self.with_shown_stop_note(crate::localized_format!("Playback stopped: {cause} {then}", cause = cause, then = then))
        } else {
            self.with_shown_stop_note(self.after_take_notice(crate::localized_format!("Audio output: {cause} {then}", cause = cause, then = then)))
        };
        if recording && self.take_unread {
            self.ui.announce_status();
        }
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
        self.input_failed(trouble);
    }

    /// What [`Self::watch_input`] does once the input can't go on: ends a take whose input, disk or
    /// writer failed, keeping it, and says why.
    pub(super) fn input_failed(&mut self, trouble: Trouble) {
        let recording = self.engine.transport.recording;
        if recording {
            self.stop_play_unasked();
        }
        // How to get the device back: said after what Stop told about the take when quitting and
        // opening SoundCraft again, which reopens the devices too, isn't what recovers that take.
        let mut reconnect = None;
        let (what, then) = match trouble {
            Trouble::Device(what) => {
                self.recorder = None;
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
        self.ui.status = if recording && self.take_unread {
            self.stopped_with_take_unread(&what, reconnect)
        } else if recording {
            let stopped = crate::localized_format!("Recording stopped: {what} The take is kept up to there. {then}", what = what, then = then);
            self.with_stop_note(stopped)
        } else {
            self.after_take_notice(crate::localized_format!("Audio input: {what} {then}", what = what, then = then))
        };
        if recording && self.take_unread {
            self.ui.announce_status();
        }
    }

    /// Whether the status still shows what Stop said about the take it couldn't read back.
    pub(super) fn take_notice_shown(&self) -> bool {
        self.take_unread && self.ui.status.contains(crate::localization::text("A take couldn't be read from its Media Folder."))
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
        self.recorder = None;
        self.recorder_failed = false;
        let player = self.reopen_player();
        self.set_player(Some(player));
        self.output_wait_said = false;
        self.sync_live_audio();
        self.settle_lost_refusal();
        // Reconnecting an output that stopped asking for audio: if it stops again soon, the
        // status says Reconnect is not enough (see `stalled_text`).
        self.stall = reconnected(self.stall, std::time::Instant::now());
    }

    /// A player on the device of `ui.audio`, for [`Self::set_player`]. The old one is retired first:
    /// [`reopen`] may drop it before the new device opens (ASIO), and `set_player` then has no old
    /// player left to close the editors of.
    fn reopen_player(&mut self) -> Player {
        // A plugin can give a state that a new instance of it refuses: note what the session holds
        // before anything is read, the editors included.
        let before = self.stored_plugin_states();
        // The new player makes its plugins from the stored states and parameters.
        self.editor_poll_due = true;
        self.apply_editor_edits();
        let polled = self.stored_plugin_states();
        self.capture_plugin_states();
        let captured = self.stored_plugin_states();
        self.retire_player();
        let player = reopen(&mut self.player, &self.ui.audio, || {
            Player::with_generations(self.engine.session_arc(), self.engine.state_generations(), &self.ui.audio)
        });
        self.restore_refused_plugin_states(&player, &before, &polled, &captured);
        self.attach_midi(&player);
        player
    }

    /// While the output device has not answered (the player then runs its silent clock instead of
    /// holding the window up, #2222), say so once; when it answers, take it up. A take in progress
    /// is finished first: the player it runs on goes away with its clock.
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
        if self.engine.transport.recording {
            return;
        }
        if !p.output_answered() {
            return;
        }
        // The new player is built from the session: what a plugin editor changed and only the old
        // player's instances hold yet goes into the session first. A plugin that cannot give its
        // state now keeps what the session last stored for it, and the user is told which. A state
        // that its new instance refuses is taken back, as in `reopen_player`.
        let before = self.stored_plugin_states();
        self.editor_poll_due = true;
        self.apply_editor_edits();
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
            let slot = if slot == soundcraft_mix::INSTRUMENT_SLOT { serde_json::json!("instrument") } else { serde_json::json!(slot) };
            let state = was.as_deref().map(soundcraft_model::b64::encode);
            let params = serde_json::json!({"track": t.0, "slot": slot, "state": state});
            if let Err(e) = self.engine.execute("mix.insert_state", &params) {
                log::warn!("restoring plugin state (mix.insert_state): {e}");
            }
        }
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

/// Whether `cfg`'s audio system opens one driver per process (ASIO in cpal 0.18.2), so the device in
/// use must close before another (or the same one again) can be found.
fn one_driver_per_process(cfg: &soundcraft_playback::AudioConfig) -> bool {
    cfg.system.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("ASIO"))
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

/// Whether a track needs the audio input opened: an audio track (or an aux) that is
/// record-enabled or input-monitored. A MIDI or instrument track listens to MIDI devices, so
/// arming one does not open an audio device or complain that there is none.
pub(super) fn wants_audio_input(s: &soundcraft_model::Session) -> bool {
    s.tracks.iter().any(|t| !t.kind.is_midi() && (t.mixer.input_monitor || t.mixer.record_arm))
}

/// An output that stopped asking for audio, until a device choice: reported, then reopened by
/// the latest Reconnect at the instant held.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Stall {
    Reported,
    Reconnected(std::time::Instant),
}

/// The stall state after a Reconnect at `now`: no stall stays none; a stall, reported or
/// already reconnected, is reconnected at `now`, so "soon after Reconnect" counts from the latest.
fn reconnected(stall: Option<Stall>, now: std::time::Instant) -> Option<Stall> {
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
fn stalled_text(name: &str, stall: Option<Stall>, now: std::time::Instant) -> (String, &'static str) {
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
