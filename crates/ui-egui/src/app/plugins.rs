use super::{SoundApp, TrackId, Value, json, mix_window};
use crate::QueuedInstrumentParam;
use soundcraft_playback::PluginTrouble;

/// The plugins whose state the session takes this frame, out of those changed in their editors
/// (`pending`, kept across frames). A plugin editor doesn't say when a gesture ends: a plugin's
/// gesture lasts while its editor reports a change every frame, and its state is read on the first
/// frame its editor reports none, or as soon as the editor is closed. A drag reads and stores the
/// state once, not every frame, and a plugin that keeps changing doesn't hold back the others.
pub(crate) fn editor_states_due(
    pending: &mut Vec<(TrackId, usize)>,
    edits: &[soundcraft_playback::EditorEdit],
    changed: Vec<(TrackId, usize)>,
    closed: impl Fn((TrackId, usize)) -> bool,
) -> Vec<(TrackId, usize)> {
    let instruments = edits.iter().filter(|e| e.1 == soundcraft_mix::INSTRUMENT_SLOT).map(|e| (e.0, e.1));
    let reported: Vec<(TrackId, usize)> = instruments.chain(changed).collect();
    for k in &reported {
        if !pending.contains(k) {
            pending.push(*k);
        }
    }
    let (due, rest) = std::mem::take(pending).into_iter().partition(|&k| !reported.contains(&k) || closed(k));
    *pending = rest;
    due
}

/// Collect one admitted editor poll. Both native hosting and the lifecycle test fixture use
/// this same gesture scheduler/state-capture route. The third value is each due instrument track
/// whose capture returned no state (the plugin refused `getState()`, or it has no state reader).
pub(crate) fn editor_changes(
    pending: &mut Vec<(TrackId, usize)>,
    edits: Vec<soundcraft_playback::EditorEdit>,
    changed: Vec<(TrackId, usize)>,
    closed: impl Fn((TrackId, usize)) -> bool,
    capture: impl FnOnce(&[(TrackId, usize)]) -> soundcraft_playback::PluginStates,
) -> (Vec<soundcraft_playback::EditorEdit>, soundcraft_playback::PluginStates, Vec<TrackId>) {
    let due = editor_states_due(pending, &edits, changed, closed);
    let states = if due.is_empty() { Vec::new() } else { capture(&due) };
    let missed = instrument_tracks_without_state(&due, &states);
    (edits, states, missed)
}

/// Due instrument tracks that are absent from `states`. A capture that returns `None` omits the
/// slot, and the held parameters queued for that track still have to reach the session.
fn instrument_tracks_without_state(due: &[(TrackId, usize)], states: &soundcraft_playback::PluginStates) -> Vec<TrackId> {
    let mut missed = Vec::new();
    for &(track, slot) in due {
        if slot != soundcraft_mix::INSTRUMENT_SLOT {
            continue;
        }
        if states.iter().any(|(t, s, _)| *t == track && *s == slot) {
            continue;
        }
        if !missed.contains(&track) {
            missed.push(track);
        }
    }
    missed
}

impl SoundApp {
    /// Reads every live third-party plugin's state and stores it on its insert
    /// (`mix.insert_state`), so saves and bounces include it. Held instrument parameters whose
    /// plugin returned no state are stored on their own (`mix.insert_params`), not dropped.
    pub fn capture_plugin_states(&mut self) {
        let _ = self.capture_plugin_states_checked();
    }

    /// As [`Self::capture_plugin_states`], returning the slots whose live state the session doesn't
    /// now hold: their instance failed to give it, or it couldn't be stored (too large, say). A
    /// state not stored because the slot was given another since isn't a failure.
    pub(crate) fn capture_plugin_states_checked(&mut self) -> Vec<(soundcraft_model::TrackId, usize)> {
        self.capture_plugin_states_with(false)
    }

    /// As [`Self::capture_plugin_states_checked`] for a deliberate save of the session or a render of it: where
    /// automation holds a plugin's parameter under a lane the session doesn't store, the state stored is the one the
    /// parameter returns to, not the lane's value at the playhead. That makes another instance of the plugin, which
    /// can take a second or more with a big one: autosave, the window watch, a move and a freeze read the plain state.
    pub(crate) fn capture_plugin_states_for_save(&mut self) -> Vec<(soundcraft_model::TrackId, usize)> {
        self.capture_plugin_states_with(true)
    }

    fn capture_plugin_states_with(&mut self, base: bool) -> Vec<(soundcraft_model::TrackId, usize)> {
        #[cfg(test)]
        if let Some(states) = &self.captured_states_for_test {
            let failed = self.store_plugin_states(states.clone());
            let queued = self.queued_instrument_tracks();
            self.persist_queued_instrument_params(&queued);
            return failed;
        }
        let mut failed = Vec::new();
        self.store_untouched_states();
        if let Some(p) = &self.player {
            let (states, mut unread) = if base { p.capture_base_states_checked() } else { p.capture_states_checked() };
            // An instance the slot has since been given another state for holds nothing the session
            // needs: a failed read of it doesn't hold the slot's move back.
            unread.retain(|&(t, slot)| p.state_generation(t, slot).is_none_or(|g| g == self.engine.state_generation(t, slot)));
            failed = unread;
            failed.extend(self.store_plugin_states(states));
            // A slot that now reads and stores holds nothing back any more.
            self.editor_states_unread.retain(|k| failed.contains(k));
        }
        // Anything still queued belongs to a track the capture did not return. A save must not
        // write the session without those values, and `state: null` would clear a stored blob.
        let queued = self.queued_instrument_tracks();
        self.persist_queued_instrument_params(&queued);
        failed
    }

    /// Stores what every plugin holds for the `track.freeze` of `params`. A closed editor changes the
    /// tracks it renders no more after that. Fails when a plugin that may have changed can't be read:
    /// the render would hold its old sound.
    pub(crate) fn capture_plugin_states_to_freeze(&mut self, params: &Value) -> Result<(), String> {
        // What editors reported since the last frame belongs to the states read here.
        self.editor_poll_due = true;
        self.apply_editor_edits();
        let unread = self.capture_plugin_states_checked();
        let Some(p) = &self.player else { return Ok(()) };
        let plays = soundcraft_engine::freeze::plays_plugins_of(&self.engine, params);
        if let Some((t, _)) = unread.iter().find(|(t, slot)| plays.contains(t) && p.touched(*t, *slot)) {
            let track = self.engine.session().track(*t).map_or("", |t| t.name.as_str());
            return Err(crate::localized_format!("Couldn't read the settings of a plugin on {}, so nothing was frozen. Try again.", track));
        }
        p.forget_touched(&soundcraft_engine::freeze::renders_anew(&self.engine, params), &unread);
        Ok(())
    }

    /// Stores what plugins on frozen tracks held before they were touched, so what they hold
    /// later is compared with that.
    fn store_untouched_states(&mut self) {
        let states = self.player.as_ref().map(soundcraft_playback::Player::take_untouched_states).unwrap_or_default();
        self.store_states(states, true);
    }

    /// Whether what this slot's instance reports can't be an edit: nobody touched it.
    pub(crate) fn untouched(&self, t: TrackId, slot: usize) -> bool {
        self.player.as_ref().is_some_and(|p| !p.touched(t, slot))
    }

    /// As [`Self::capture_plugin_states`], for `slots` only, with the edits made in their editors
    /// that the next poll would have stored. Returns the slots whose live state the session doesn't now hold, as
    /// [`Self::capture_plugin_states_checked`] does. With `all_or_none`, none is stored when one of them is too large, or
    /// can't be read while the session holds a state for it.
    pub(crate) fn capture_plugin_states_of(&mut self, slots: &[(TrackId, usize)], all_or_none: bool) -> Vec<(TrackId, usize)> {
        if slots.is_empty() {
            return Vec::new();
        }
        self.apply_last_editor_edits();
        let mut unstored = Vec::new();
        if let Some(p) = &self.player {
            let (states, unread) = p.capture_states_of_checked(slots);
            let held = |t, slot| p.state_generation(t, slot).is_none_or(|g| g == self.engine.state_generation(t, slot));
            let unread: Vec<(TrackId, usize)> = unread.into_iter().filter(|(t, slot)| held(*t, *slot)).collect();
            // Some plugins never give their settings: one the session holds none for has none to lose.
            let stored = all_or_none.then(|| self.plugin_states_in(&unread));
            unstored.extend(unread.into_iter().filter(|at| stored.as_ref().is_none_or(|s| s.get(at).is_some_and(Option::is_some))));
            if all_or_none {
                let too_large = states.iter().filter(|(t, slot, data)| data.len() > soundcraft_model::b64::MAX_DECODED_BYTES && held(*t, *slot));
                unstored.extend(too_large.map(|(t, slot, _)| (*t, *slot)));
                if !unstored.is_empty() {
                    return unstored;
                }
            }
            unstored.extend(self.store_plugin_states(states));
        }
        let queued: Vec<TrackId> = slots.iter().filter(|(_, slot)| *slot == soundcraft_mix::INSTRUMENT_SLOT).map(|(t, _)| *t).collect();
        self.persist_queued_instrument_params(&queued);
        unstored
    }

    /// Stores states read from live instances, returning the slots whose state couldn't be stored.
    pub(crate) fn store_plugin_states(&mut self, states: soundcraft_playback::PluginStates) -> Vec<(TrackId, usize)> {
        self.store_states(states, false)
    }

    fn store_states(&mut self, states: soundcraft_playback::PluginStates, before_opening: bool) -> Vec<(TrackId, usize)> {
        let mut failed = Vec::new();
        for (t, slot, data) in states {
            let key = (t, slot);
            // A state read from an instance the slot has since been given another state for isn't
            // the session's to keep: it is dropped unsent, so it can't fail the slot (by its size,
            // say). Each other state is stored as its instance's.
            let generation = self.player.as_ref().and_then(|p| p.state_generation(t, slot));
            if generation.is_some_and(|g| g != self.engine.state_generation(t, slot)) {
                continue;
            }
            let generation = generation.unwrap_or_else(|| self.engine.state_generation(t, slot));
            let instrument = slot == soundcraft_mix::INSTRUMENT_SLOT;
            let changed = !before_opening && !self.untouched(t, slot);
            let slot = if instrument { json!("instrument") } else { json!(slot) };
            let mut params =
                json!({"track": t.0, "slot": slot, "state": soundcraft_model::b64::encode(&data), "generation": generation, "edited": changed});
            let mut edited = Vec::new();
            if instrument && !before_opening {
                edited = self.take_track_instrument_params(t);
                // A later command owns a parameter whose session value moved since the queue.
                edited.retain(|e| self.queued_param_matches_session(e));
                if !edited.is_empty() {
                    // Same command as the state, so the gesture is one document revision. A value
                    // that moved is one undo step inside that command.
                    let values: serde_json::Map<String, Value> = edited.iter().map(|e| (e.param.clone(), json!(e.value))).collect();
                    params["params"] = json!(values);
                }
            }
            let stored = match edited.first().map(|e| e.param.clone()) {
                Some(param) => self.store_instrument_turn("mix.insert_state", &params, t, &param),
                None => self.execute_in_gesture("mix.insert_state", &params),
            };
            if !stored {
                self.requeue_held_instrument_params(edited);
                failed.push(key);
            }
        }
        failed
    }

    /// Tracks that still have held instrument parameters waiting to be stored.
    fn queued_instrument_tracks(&self) -> Vec<TrackId> {
        let mut tracks = Vec::new();
        for entry in &self.editor_instrument_params {
            if !tracks.contains(&entry.track) {
                tracks.push(entry.track);
            }
        }
        tracks
    }

    /// Takes every queued parameter for `track` out of the queue.
    fn take_track_instrument_params(&mut self, track: TrackId) -> Vec<QueuedInstrumentParam> {
        let (taken, rest) = std::mem::take(&mut self.editor_instrument_params).into_iter().partition(|e| e.track == track);
        self.editor_instrument_params = rest;
        taken
    }

    /// The value the session stores for this instrument parameter, if the map holds it.
    fn session_instrument_param(&self, track: TrackId, param: &str) -> Option<f32> {
        self.engine.session().track(track).and_then(|tr| tr.instrument.as_ref()).and_then(|i| i.params.get(param).copied())
    }

    /// The session still holds the instrument and the value recorded when `entry` was queued. A
    /// mismatch means a later command replaced the instrument or wrote the parameter; flushing the
    /// editor value would overwrite that command.
    pub(crate) fn queued_param_matches_session(&self, entry: &QueuedInstrumentParam) -> bool {
        self.engine.state_generation(entry.track, soundcraft_mix::INSTRUMENT_SLOT) == entry.generation
            && self.session_instrument_param(entry.track, &entry.param) == entry.session_at_queue
    }

    /// Puts held editor values back after a store command failed. Drops an entry whose instrument
    /// is gone or does not list the parameter (asking the plugin's parameter list, as
    /// `mix.insert_params` does: a hosted instrument stores only the values set so far), and one
    /// whose instrument was replaced since it was queued (another state generation), and one
    /// whose stored value moved since it was queued (a later command owns that parameter). Stale
    /// entries would keep the session unsaved and be retried on every poll.
    pub(crate) fn requeue_held_instrument_params(&mut self, entries: Vec<QueuedInstrumentParam>) {
        let still: Vec<_> = entries
            .into_iter()
            .filter(|e| {
                let listed = self
                    .engine
                    .session()
                    .track(e.track)
                    .and_then(|tr| tr.instrument.as_ref())
                    .and_then(|i| mix_window::plugin_info(&i.plugin))
                    .is_some_and(|info| info.params.iter().any(|p| p.id == e.param.as_str()));
                listed && self.queued_param_matches_session(e)
            })
            .collect();
        self.editor_instrument_params.extend(still);
    }

    /// The state generation the live instance in this slot was made for.
    pub(crate) fn live_generation(&self, track: TrackId, slot: usize) -> Option<u64> {
        #[cfg(test)]
        if let Some(live) = self.live_generation_fixture {
            return Some(live);
        }
        self.player.as_ref().and_then(|p| p.state_generation(track, slot))
    }

    /// Remember an editor edit for a parameter the session also holds. A second edit of the same
    /// parameter replaces `value` and keeps the session value recorded the first time, as long as
    /// the instrument has not been replaced since (same state generation). After a replacement the
    /// old entry is dropped and the new one records the current session value.
    pub(crate) fn editor_instrument_param(&self, track: TrackId, param: String, value: f32) -> Option<QueuedInstrumentParam> {
        let current = self.session_instrument_param(track, &param)?;
        let generation = self.engine.state_generation(track, soundcraft_mix::INSTRUMENT_SLOT);
        let session_at_queue = self
            .editor_instrument_params
            .iter()
            .find(|e| e.track == track && e.param == param && e.generation == generation)
            .map_or(Some(current), |e| e.session_at_queue);
        Some(QueuedInstrumentParam { track, param, value, session_at_queue, generation })
    }

    fn queue_editor_instrument_param(&mut self, track: TrackId, param: String, value: f32) {
        if let Some(entry) = self.editor_instrument_param(track, param.clone(), value) {
            self.editor_instrument_params.retain(|e| e.track != track || e.param != entry.param);
            self.editor_instrument_params.push(entry);
        } else if let Some(p) = &self.player {
            // The session doesn't send it, so the plugin's window has to.
            p.editor_pass_on(track, soundcraft_mix::INSTRUMENT_SLOT, &param, value);
        }
    }

    /// Stores queued held parameters for `tracks` with `mix.insert_params` (slot `"instrument"`).
    /// A failed command puts the values back. Never sends `mix.insert_state` with a null state:
    /// that would clear the blob the plugin already has.
    fn persist_queued_instrument_params(&mut self, tracks: &[TrackId]) {
        for &t in tracks {
            let mut edited = self.take_track_instrument_params(t);
            if edited.is_empty() {
                continue;
            }
            // The instrument is gone: retrying cannot succeed, and the values belong to the old track.
            if !self.engine.session().track(t).is_some_and(|tr| tr.instrument.is_some()) {
                continue;
            }
            edited.retain(|e| self.queued_param_matches_session(e));
            let Some(param) = edited.first().map(|e| e.param.clone()) else { continue };
            let values: serde_json::Map<String, Value> = edited.iter().map(|e| (e.param.clone(), json!(e.value))).collect();
            let params = json!({"track": t.0, "slot": "instrument", "params": values});
            if self.untouched(t, soundcraft_mix::INSTRUMENT_SLOT) {
                self.engine.keep_freeze_of(t, soundcraft_mix::INSTRUMENT_SLOT);
            }
            if !self.store_instrument_turn("mix.insert_params", &params, t, &param) {
                self.requeue_held_instrument_params(edited);
            }
        }
    }

    /// Runs a command that stores what a plugin editor changed. While a knob is dragged (or a pass
    /// recorded) it joins that gesture, so it stays one undo step. A velocity lane drag is not a
    /// gesture it belongs to: the write is its own undo step, and ends the drag's. False when the
    /// command failed (the caller still holds whatever it took out of a queue).
    fn execute_in_gesture(&mut self, id: &str, params: &Value) -> bool {
        let key = self.engine.merge_key().filter(|key| *key != crate::panels::VELOCITY_GESTURE).map(str::to_string);
        self.store_plugin_edit(id, params, key.as_deref())
    }

    /// As [`Self::execute_in_gesture`], for values of `t`'s instrument turned in its own window, `param` one of them.
    /// They belong to that turn, unless a gesture in SoundCraft's own window is going on.
    fn store_instrument_turn(&mut self, id: &str, params: &Value, t: TrackId, param: &str) -> bool {
        // A step open only because a control has the keyboard has nothing to do with it. The instrument's own panel does:
        // turning a knob there can move other values, which are part of that step.
        // While a track may write automation every step has the same key, and only its number tells.
        let own_key = format!("instrument_param:{}:", t.0);
        let own_step = self.engine.merge_step().is_some_and(|step| self.instrument_panel_step == Some((t, step)));
        let own_panel = own_step || self.engine.merge_key().is_some_and(|key| key.starts_with(&own_key));
        if !self.pointer_down && !own_panel {
            self.end_idle_merge();
        }
        let in_window = || self.plugin_turn.as_ref().is_some_and(|turn| turn.in_window && self.holds_step(turn));
        if own_panel || (self.engine.merge_key().is_some() && !in_window()) {
            return self.execute_in_gesture(id, params);
        }
        let now = self.clock_now();
        let key = self.plugin_turn_key(t, soundcraft_mix::INSTRUMENT_SLOT, param, now);
        self.store_plugin_edit(id, params, Some(&key))
    }

    fn store_plugin_edit(&mut self, id: &str, params: &Value, key: Option<&str>) -> bool {
        let stored = match key {
            Some(key) => self.engine.execute_merged(id, params, key),
            None => self.engine.execute(id, params),
        };
        if let Err(e) = stored {
            log::warn!("storing plugin state ({id}): {e}");
            false
        } else {
            true
        }
    }

    /// Opens `key`'s window (a kept one when `kept`), or with `window` false only its hosted
    /// plugin's own editor, once the audio engine has the instance the command just run gave the
    /// slot; dropped if the slot is given another first (see [`crate::DeferredOpen`]).
    pub(crate) fn defer_open(&mut self, key: (TrackId, usize), window: bool, kept: bool) {
        self.pending_open = Some(self.deferred(key, window, kept));
    }

    pub(crate) fn deferred(&self, key: (TrackId, usize), window: bool, kept: bool) -> crate::DeferredOpen {
        let (epoch, generation) = (self.doc_epoch, self.engine.state_generation(key.0, key.1));
        crate::DeferredOpen { key, window, kept, epoch, generation }
    }

    /// Whether the slot still has the instance `d` was queued for.
    pub(crate) fn still_holds(&self, d: &crate::DeferredOpen) -> bool {
        (d.epoch, d.generation) == (self.doc_epoch, self.engine.state_generation(d.key.0, d.key.1))
    }

    /// Opens the insert just picked from its menu in the reusable plugin window, and a hosted
    /// plugin's own editor with it (`show_plugin_window` opens it). The editor belongs to that
    /// window (#2242): it closes when the window moves on to another insert or closes. Editors of
    /// windows shown before the player had the session open first.
    pub(crate) fn open_inserted(&mut self) {
        self.open_pending_editors();
        self.reopen_editors();
        let Some(d) = self.pending_open.take() else { return };
        if !self.still_holds(&d) {
            return;
        }
        let ((track, slot), keep) = (d.key, d.kept);
        // An inactive track's plugins can't be opened: neither their window nor their own editor.
        if self.engine.session().track(track).is_none_or(|t| t.inactive) {
            return;
        }
        if !d.window {
            if let Some(p) = &self.player
                && p.has_editor(track, slot)
                && !p.editor_open(track, slot)
                && let Err(e) = p.open_editor(track, slot)
            {
                self.ui.say(crate::localization::error_text(&e));
            }
            return;
        }
        if crate::plugin_windows::slot_plugin(self, (track, slot)).is_none() {
            return;
        }
        let was_open = self.plugin_window_role((track, slot)).is_some();
        self.show_plugin_window((track, slot), keep);
        // A replaced insert in an open window has a new, closed editor, which the window does not open.
        if was_open && self.player.as_ref().is_some_and(|p| !p.editor_open(track, slot)) {
            self.open_slot_editor((track, slot));
        }
    }

    /// Says which third-party plugins the player couldn't start as the session has them, behind what the status line was
    /// given since the last frame: how the session opened, or that an audio device is gone, is said only once too.
    pub(crate) fn tell_plugin_trouble(&mut self) {
        let trouble = self.player.as_ref().map(|p| p.take_plugin_trouble(self.engine.session())).unwrap_or_default();
        if let Some(message) = plugin_trouble_status(self.engine.session(), &trouble) {
            let (line, announcements) = &self.status_seen;
            let new = !self.ui.status.is_empty() && (self.ui.status != *line || self.ui.announcements != *announcements);
            let said = if new { format!("{}. {message}", self.ui.status.trim_end_matches('.')) } else { message.clone() };
            // The reason of an edit that was just refused is about this session, too.
            let all_of_it = self.document_command_status.as_ref() == Some(&self.ui.status);
            self.document_command_status = Some(if all_of_it { said.clone() } else { message });
            self.ui.say(said);
        }
        if self.status_seen.0 != self.ui.status {
            self.status_seen.0.clone_from(&self.ui.status);
        }
        self.status_seen.1 = self.ui.announcements;
    }

    /// Parameter edits made in plugin editors go into the session (one undo step per gesture).
    /// Hosted instruments keep their parameters in their own state, which the session takes
    /// instead (a parameter the session also holds, set by command, is kept in step), as it does for plugins that said their state changed: either way the session is
    /// modified, so it is autosaved and asks to be saved. The state is read once per gesture (see
    /// `editor_states_due`).
    pub(crate) fn apply_editor_edits(&mut self) {
        if !std::mem::take(&mut self.editor_poll_due) {
            return;
        }
        let mut reports = self.take_export_edits();
        #[cfg(test)]
        if let Some(poll) = self.editor_poll_fixture.as_mut() {
            let (edits, states, missed) = poll(&mut self.editor_states);
            let unread = missed.iter().map(|&t| (t, soundcraft_mix::INSTRUMENT_SLOT)).collect();
            reports.extend(edits);
            self.finish_editor_capture(reports, states, &missed, unread);
            return;
        }
        self.store_untouched_states();
        let Some(p) = &self.player else {
            if !reports.is_empty() {
                self.store_editor_changes(reports, Vec::new());
            }
            // No live plugin left to read. The queued values are still edits the session holds.
            let queued = self.queued_instrument_tracks();
            self.persist_queued_instrument_params(&queued);
            self.editor_states.clear();
            self.editor_states_unread.clear();
            self.panel_corrections.clear();
            return;
        };
        reports.extend(p.idle());
        let mut changed = p.changed_states();
        // Read only in case something changed: one of these that gives no state left no edit that anyone knows of.
        let known = |k: &(TrackId, usize)| changed.contains(k) || self.editor_states.contains(k) || reports.iter().any(|e| (e.0, e.1) == *k);
        let settled: Vec<_> = p.take_settled().into_iter().filter(|k| !known(k)).collect();
        changed.extend(&settled);
        let mut read = Vec::new();
        let (edits, states, missed) = editor_changes(
            &mut self.editor_states,
            reports,
            changed,
            |(t, slot)| !p.editor_open(t, slot),
            |due| {
                read = due.to_vec();
                p.capture_states_of(due)
            },
        );
        // A gesture that ended is read once: a plugin that gave no state leaves its edit out of the session.
        // One that can't give a state at all has nothing to read: what its editor reported is all there is.
        read.retain(|k| !states.iter().any(|(t, slot, _)| (*t, *slot) == *k) && !settled.contains(k) && p.reads_state(k.0, k.1));
        self.finish_editor_capture(edits, states, &missed, read);
    }

    /// As [`Self::apply_editor_edits`], now and with every open window given its turn first: for a
    /// caller that reads the plugins' settings next, after which their instances may be gone.
    pub(crate) fn apply_last_editor_edits(&mut self) {
        if let Some(p) = &self.player {
            p.service_every_window();
        }
        self.editor_poll_due = true;
        self.apply_editor_edits();
    }

    /// Stores a finished capture. Due instrument tracks missing from `states` (the plugin returned
    /// no state) persist their queued parameters without touching the stored blob. `unread` are the
    /// slots whose plugin gave no state, and whose edit the session doesn't hold in its parameters either:
    /// opening a session asks about those.
    fn finish_editor_capture(
        &mut self,
        edits: Vec<soundcraft_playback::EditorEdit>,
        states: soundcraft_playback::PluginStates,
        missed: &[TrackId],
        unread: Vec<(TrackId, usize)>,
    ) {
        self.store_editor_changes(edits, states);
        let queued = self.queued_instrument_tracks();
        self.persist_queued_instrument_params(missed);
        let left = self.queued_instrument_tracks();
        for k in unread {
            // An instrument's queued parameters stored instead of its state are the edit, in the session.
            let stored_instead = k.1 == soundcraft_mix::INSTRUMENT_SLOT && queued.contains(&k.0) && !left.contains(&k.0);
            if !stored_instead && !self.editor_states_unread.contains(&k) {
                self.editor_states_unread.push(k);
            }
        }
    }

    /// Returns the slots whose state couldn't be stored.
    pub(crate) fn store_editor_changes(
        &mut self,
        edits: Vec<soundcraft_playback::EditorEdit>,
        states: soundcraft_playback::PluginStates,
    ) -> Vec<(TrackId, usize)> {
        let now = self.clock_now();
        let session = self.engine.session();
        self.linked_echoes.prune(now, |(t, slot, param)| insert_value(session, *t, *slot, param));
        for (t, slot, param, value) in edits {
            // A plugin can report NaN or infinity. JSON has no such number, so the value would be
            // sent as null: an insert command fails, and a queued instrument value would fail on
            // every store and stay queued for good. Drop it here; the state blob still holds it.
            if !value.is_finite() {
                continue;
            }
            // Made in the editor of an instance the slot has since been given a new one for (the
            // player not yet told): the value belongs to the plugin that was there, not this one.
            if self.live_generation(t, slot).is_some_and(|g| g != self.engine.state_generation(t, slot)) {
                continue;
            }
            if self.is_history_echo(t, slot, &param, value, now) {
                continue;
            }
            if slot == soundcraft_mix::INSTRUMENT_SLOT {
                // The instrument's state carries its edits. A value the session holds as well (set
                // by command) follows the editor when the state is stored, or it would undo the edit
                // on top of the state when the session is opened again. A command that changes the
                // stored value after the queue owns the parameter instead.
                // An edit now, as in `edit_insert_param`: what is reported of it next is no echo of Undo.
                for m in self.history_moves.iter_mut().filter(|m| m.plugin == (t, slot)) {
                    m.left.remove(&param);
                }
                self.queue_editor_instrument_param(t, param, value);
                self.keep_instrument_turn(t, now);
                continue;
            }
            // A member's editor reporting a value a linked edit just gave it is that link's echo.
            let echo_key = (t, slot, param);
            let (_, _, param) = &echo_key;
            if self.linked_echoes.is_echo(&echo_key, value) {
                // A report the guard takes for an echo but that the session no longer holds is a
                // late echo, or an edit back to a value just linked, which no report can tell
                // apart. Show the editor the held value again, so the plugin never keeps one the
                // session dropped. An editor that can't be shown a value (CLAP) keeps what it
                // reported, so take that as the edit: plugin and session must agree.
                match insert_value(self.engine.session(), t, slot, param).filter(|h| !same_value(*h, value)) {
                    None => continue,
                    Some(held) if self.correct_editor(t, slot, param, held) => continue,
                    Some(_) => {}
                }
            }
            // A report of exactly the value the session holds changes nothing; linking it would
            // only bounce it between members' editors.
            if insert_value(self.engine.session(), t, slot, param) == Some(value) {
                continue;
            }
            let key = self.plugin_turn_key(t, slot, param, now);
            if self.untouched(t, slot) {
                self.engine.keep_freeze_of(t, slot);
            }
            // A VST3 edit can already be queued when the panel sets the source controller.
            // Show the accepted edit there too, but only on the poll that drains that queue.
            if let Some((held, _)) = self.edit_insert_param(t, slot, param, value, &key, false)
                && self.panel_corrections.contains(&echo_key)
            {
                self.correct_editor(t, slot, param, held);
            }
        }
        self.panel_corrections.clear();
        // What is stored holds nothing back; what couldn't be stored (too large, say) does.
        let stored: Vec<(TrackId, usize)> = states.iter().map(|(t, slot, _)| (*t, *slot)).collect();
        let failed = self.store_plugin_states(states);
        self.editor_states_unread.retain(|k| !stored.contains(k));
        for k in &failed {
            if !self.editor_states_unread.contains(k) {
                self.editor_states_unread.push(*k);
            }
        }
        failed
    }
}

impl SoundApp {
    /// A panel edit also reaches the source editor. An edit from the editor itself only needs
    /// to reach its siblings. The command decides both the value and which siblings took it.
    pub(crate) fn edit_insert_param(
        &mut self,
        t: TrackId,
        slot: usize,
        param: &str,
        value: f32,
        key: &str,
        from_panel: bool,
    ) -> Option<(f32, Vec<TrackId>)> {
        let args = json!({"track": t.0, "slot": slot, "param": param, "value": value});
        let reply = self.engine.execute_merged("mix.insert_param", &args, key).ok()?;
        // This one is an edit now. What the plugin still reports of the others Undo changed isn't.
        for m in self.history_moves.iter_mut().filter(|m| m.plugin == (t, slot)) {
            m.left.remove(param);
        }
        if from_panel {
            self.plugin_turn = Some(PluginTurn { key: key.to_string(), at: self.clock_now(), in_window: false });
        }
        let held = reply["value"].as_f64()? as f32;
        let linked = reply["linked"].as_array().map(Vec::as_slice).unwrap_or_default();
        let siblings = linked.iter().filter_map(serde_json::Value::as_u64).map(TrackId);
        // Only a sibling received a link. Guarding the source would discard a fresh edit
        // in its own editor back to a value the panel just passed through.
        if from_panel && self.correct_editor(t, slot, param, held) {
            self.panel_corrections.insert((t, slot, param.to_string()));
        }
        let mut shown = Vec::new();
        for track in siblings {
            self.show_linked_value(track, slot, param, held);
            if from_panel {
                shown.push(track);
            }
        }
        Some((held, shown))
    }

    /// Cancelling a scrub can restore a different value on each member. Read them back without
    /// issuing another command, which would link them again and change the undo history.
    pub(crate) fn restore_linked_editors(&mut self, siblings: Vec<TrackId>, slot: usize, param: &soundcraft_dsp::ParamInfo) {
        for track in siblings {
            if let Some(i) = self.engine.session().track(track).and_then(|t| t.mixer.inserts.get(slot)?.as_ref()) {
                let held = i.params.get(param.id).copied().unwrap_or(param.default);
                self.show_linked_value(track, slot, param.id, held);
            }
        }
    }

    /// Setting a plugin's value doesn't reach a VST3 editor's controls by itself. Its report of
    /// the value we show it is an echo, including when Escape restores a scrubbed parameter.
    fn show_linked_value(&mut self, t: TrackId, slot: usize, param: &str, held: f32) {
        self.linked_echoes.record((t, slot, param.to_string()), held, self.clock_now());
        self.correct_editor(t, slot, param, held);
    }

    /// A value of `t`'s instrument was set in SoundCraft's own panel: the others the plugin reports
    /// as a result are edits (inserts say so through [`Self::correct_editor`]).
    pub(crate) fn instrument_value_set(&mut self, t: TrackId) {
        self.instrument_panel_step = self.engine.merge_step().map(|step| (t, step));
        // A turn in a plugin's window before it is over.
        self.plugin_turn = None;
        if let Some(p) = self.player.as_ref() {
            p.value_set(t, soundcraft_mix::INSTRUMENT_SLOT);
        }
    }

    /// Shows `held` in the editor of insert `slot` on `t`. False when that editor can't show it.
    pub(crate) fn correct_editor(&mut self, t: TrackId, slot: usize, param: &str, held: f32) -> bool {
        #[cfg(test)]
        if let Some(log) = self.editor_corrections.as_mut() {
            log.push((t, slot, param.to_string(), held));
            return true;
        }
        self.player.as_ref().is_some_and(|p| p.editor_set_param(t, slot, param, held))
    }

    /// Shows the values Undo or Redo changed since `before` in the plugins' own editors, and expects
    /// their echoes: a plugin that still showed the other value would report it, which would bring
    /// back what was just undone, as a new edit that also clears Redo.
    pub(crate) fn show_restored_params(&mut self, before: &soundcraft_model::Session) {
        let mut moved: Vec<((TrackId, usize), ChangedParams)> = Vec::new();
        for track in &self.engine.session().tracks {
            let Some(was) = before.track(track.id) else { continue };
            let inserts = track.mixer.inserts.iter().zip(&was.mixer.inserts).enumerate();
            let instrument = (soundcraft_mix::INSTRUMENT_SLOT, (&track.instrument, &was.instrument));
            for (slot, plugins) in inserts.chain([instrument]) {
                let (Some(now), Some(was)) = plugins else { continue };
                // A plugin made again starts from what the session stores.
                let made_again = self.live_generation(track.id, slot).is_some_and(|g| g != self.engine.state_generation(track.id, slot));
                if now.plugin != was.plugin || made_again || now.params == was.params {
                    continue;
                }
                let ids: std::collections::BTreeSet<&String> = now.params.keys().chain(was.params.keys()).collect();
                let changed = ids.into_iter().filter(|id| now.params.get(*id) != was.params.get(*id));
                moved.push(((track.id, slot), changed.map(|id| (id.clone(), was.params.get(id).copied())).collect()));
            }
        }
        let at = self.clock_now();
        self.history_moves.retain(|m| at.saturating_duration_since(m.at) < HISTORY_ECHO);
        for (key, left) in moved {
            for id in left.keys() {
                if let Some(held) = self.held_param(key, id)
                    && !self.show_restored_param(key, id, held)
                {
                    self.resend_param(key, id);
                }
            }
            self.history_moves.push(HistoryMove { plugin: key, at, left });
        }
    }

    fn show_restored_param(&mut self, (t, slot): (TrackId, usize), param: &str, held: f32) -> bool {
        #[cfg(test)]
        if let Some(log) = self.editor_corrections.as_mut() {
            log.push((t, slot, param.to_string(), held));
            return true;
        }
        self.player.as_ref().is_some_and(|p| p.editor_show_param(t, slot, param, held))
    }

    /// Gives a plugin the session's value again: one turned in its own window and undone before the
    /// player heard of it has another value than the session, which didn't change for the player.
    fn resend_param(&mut self, (t, slot): (TrackId, usize), param: &str) {
        let Some(track) = self.engine.session().track(t) else { return };
        let insert =
            if slot == soundcraft_mix::INSTRUMENT_SLOT { track.instrument.as_ref() } else { track.mixer.inserts.get(slot).and_then(Option::as_ref) };
        let Some(id) = insert.and_then(|i| crate::mix_window::plugin_info(&i.plugin)?.param(param)).map(|p| p.id) else { return };
        #[cfg(test)]
        self.resent_params.push((t, slot, id));
        if let Some(p) = &self.player {
            p.resend_param(t, slot, id);
        }
    }

    fn held_param(&self, (t, slot): (TrackId, usize), param: &str) -> Option<f32> {
        if slot == soundcraft_mix::INSTRUMENT_SLOT {
            self.session_instrument_param(t, param)
        } else {
            insert_value(self.engine.session(), t, slot, param)
        }
    }

    /// Whether this report comes from Undo or Redo changing the parameter a moment ago. An editor
    /// that shows the values it is given is shown the session's value again. For one that doesn't
    /// (CLAP) only the values before and after the step are echoes, and the plugin gets its value again.
    fn is_history_echo(&mut self, t: TrackId, slot: usize, param: &str, value: f32, now: web_time::Instant) -> bool {
        // Every step taken back or brought back a moment ago counts, not only the last.
        let recent = self.history_moves.iter().filter(|m| m.plugin == (t, slot) && now.saturating_duration_since(m.at) < HISTORY_ECHO);
        let mut lefts = recent.filter_map(|m| m.left.get(param)).peekable();
        if lefts.peek().is_none() {
            return false;
        }
        let left = lefts.any(|left| left.is_some_and(|was| same_value(was, value)));
        let Some(held) = self.held_param((t, slot), param) else { return left };
        if same_value(held, value) || self.show_restored_param((t, slot), param, held) {
            return true;
        }
        if left {
            self.resend_param((t, slot), param);
        }
        left
    }

    /// Takes what plugins' windows reported and the session doesn't have yet, before Undo or Redo: the
    /// last bit of a knob's turn is part of what Undo takes back.
    pub(crate) fn take_waiting_edits(&mut self) {
        self.apply_last_editor_edits();
        let queued = self.queued_instrument_tracks();
        self.persist_queued_instrument_params(&queued);
    }

    /// The gesture an edit made in a plugin's own editor belongs to. One knob can move several values,
    /// which the plugin reports in turns: they are one turn, and one undo step.
    fn plugin_turn_key(&mut self, t: TrackId, slot: usize, param: &str, now: web_time::Instant) -> String {
        let slot_key = format!("param:{}:{slot}:", t.0);
        let last = self.plugin_turn.take();
        let same = |turn: &PluginTurn| turn.key.starts_with(&slot_key) && self.is_newest_turn(turn, now);
        // The step of a finished turn, or of another plugin's, can still be open: no frame came since, or a control has
        // the keyboard, which keeps that control's own gesture open but has nothing to do with a plugin's window.
        if last.as_ref().is_some_and(|turn| turn.in_window && !same(turn) && self.holds_step(turn)) && !self.write_pass.wrote {
            self.engine.end_merge();
        }
        let going_on = last.filter(|turn| turn.key.starts_with(&slot_key) && self.is_newest_turn(turn, now));
        let turn = match going_on {
            Some(turn) => PluginTurn { at: now, ..turn },
            None => {
                // The last turn's step can still be open when no frame came since.
                if !self.pointer_down {
                    self.end_idle_merge();
                }
                PluginTurn { key: format!("{slot_key}{param}"), at: now, in_window: true }
            }
        };
        let key = turn.key.clone();
        self.plugin_turn = Some(turn);
        key
    }

    /// The instrument on `t` reported a value, which is stored once it stops for a moment: until then its turn, if one is
    /// going on, goes on.
    fn keep_instrument_turn(&mut self, t: TrackId, now: web_time::Instant) {
        let instrument = format!("param:{}:{}:", t.0, soundcraft_mix::INSTRUMENT_SLOT);
        if self.plugin_turn.as_ref().is_some_and(|turn| turn.key.starts_with(&instrument) && self.is_newest_turn(turn, now))
            && let Some(turn) = self.plugin_turn.as_mut()
        {
            turn.at = now;
        }
    }

    /// The pointer was pressed in one of SoundCraft's own windows: a turn in a plugin's window is over, and what is dragged now is
    /// a step of its own. While a track may write automation both would have the same merge key.
    pub(crate) fn end_plugin_turn(&mut self) {
        if let Some(turn) = self.plugin_turn.take_if(|turn| turn.in_window)
            && self.holds_step(&turn)
            && !self.write_pass.wrote
        {
            self.engine.end_merge();
        }
    }

    /// Whether the open undo step is the one of `turn`. While a track may write automation every gesture has the key of
    /// the pass (see `hold_merge`).
    fn holds_step(&self, turn: &PluginTurn) -> bool {
        self.engine.merge_key().is_some_and(|key| key == turn.key || key == super::playback::PASS)
    }

    fn is_newest_turn(&self, turn: &PluginTurn, now: web_time::Instant) -> bool {
        self.holds_step(turn) && now.saturating_duration_since(turn.at) < ONE_TURN
    }

    /// Whether a knob in a plugin's own window is being turned: only its reports tell.
    pub(crate) fn plugin_turn_goes_on(&self) -> bool {
        self.plugin_turn.as_ref().is_some_and(|turn| turn.in_window && self.is_newest_turn(turn, self.clock_now()))
    }
}

/// How long after Undo or Redo a plugin's reports are about the values it was given back.
const HISTORY_ECHO: std::time::Duration = std::time::Duration::from_millis(500);
/// Values of one plugin reported with less than this between them moved with one knob.
const ONE_TURN: std::time::Duration = std::time::Duration::from_millis(500);

/// The parameters of one plugin that Undo or Redo changed, with the values they left (`None` for one
/// the session didn't hold).
type ChangedParams = std::collections::BTreeMap<String, Option<f32>>;

/// A plugin whose values one Undo or Redo changed.
pub(crate) struct HistoryMove {
    plugin: (TrackId, usize),
    at: web_time::Instant,
    left: ChangedParams,
}

/// A turn of a plugin's knob: the merge key of its undo step, and when it last moved a value.
pub(crate) struct PluginTurn {
    key: String,
    at: web_time::Instant,
    /// Made in the plugin's own window, not in SoundCraft's panel.
    in_window: bool,
}

/// Whether a plugin's report of `b` is the value `a`, give or take its own rounding.
fn same_value(a: f32, b: f32) -> bool {
    (a - b).abs() <= 1e-4 * (1.0 + a.abs())
}

/// The value of `param` in insert `slot` of track `t`, as the session holds it.
fn insert_value(s: &soundcraft_model::Session, t: TrackId, slot: usize, param: &str) -> Option<f32> {
    s.track(t)?.mixer.inserts.get(slot)?.as_ref()?.params.get(param).copied()
}

type EchoKey = (TrackId, usize, String);

/// How long a linked value waits for its echo from a member's plugin editor.
const ECHO_TTL: std::time::Duration = std::time::Duration::from_millis(1500);
/// Linked values kept per parameter, oldest dropped first.
const ECHOES_PER_KEY: usize = 8;
/// Parameters with pending echoes; past this, expired echoes go first, then the parameter whose newest echo is oldest.
const ECHO_KEYS: usize = 256;

/// Values linked plugin-control edits just gave other group members, oldest first, per (track,
/// slot, parameter). A member's editor reports such a value back once the plugin takes it, maybe
/// late, maybe more than once, maybe rounded: that report is the link's echo, not the user's edit,
/// and must neither link again nor undo a newer link. Echoes are kept only briefly, and only while
/// the session still holds the last value linked to that parameter: once undo, a command or any
/// other edit changes it, a report of an old value is the user's again.
#[derive(Default)]
pub(crate) struct LinkEchoes(std::collections::HashMap<EchoKey, std::collections::VecDeque<(f32, web_time::Instant)>>);

impl LinkEchoes {
    pub(crate) fn record(&mut self, key: EchoKey, value: f32, now: web_time::Instant) {
        if self.0.len() >= ECHO_KEYS && !self.0.contains_key(&key) {
            // Expired echoes go first; if the map is still full, the parameter whose newest echo is oldest.
            self.0.retain(|_, q| q.back().is_some_and(|(_, at)| now.saturating_duration_since(*at) < ECHO_TTL));
            if self.0.len() >= ECHO_KEYS {
                let oldest = self.0.iter().filter_map(|(k, q)| q.back().map(|(_, at)| (*at, k.clone()))).min_by_key(|(at, _)| *at).map(|(_, k)| k);
                if let Some(oldest) = oldest {
                    self.0.remove(&oldest);
                }
            }
        }
        let q = self.0.entry(key).or_default();
        if q.len() >= ECHOES_PER_KEY {
            q.pop_front();
        }
        q.push_back((value, now));
    }

    /// Drops expired echoes, and every echo of a parameter whose value `held` is no longer the last
    /// one linked to it.
    fn prune(&mut self, now: web_time::Instant, held: impl Fn(&EchoKey) -> Option<f32>) {
        self.0.retain(|key, q| {
            q.retain(|(_, at)| now.saturating_duration_since(*at) < ECHO_TTL);
            q.back().is_some_and(|(v, _)| held(key) == Some(*v))
        });
    }

    /// Whether `value` is the echo of a pending link to `key`. Matching drops nothing: a plugin
    /// may report a value again, and may report an older link's value after a newer one's, so
    /// each pending value stays until it expires or the session moves off the last one linked.
    pub(crate) fn is_echo(&self, key: &EchoKey, value: f32) -> bool {
        self.0.get(key).is_some_and(|q| q.iter().any(|(v, _)| same_value(*v, value)))
    }
}

/// The names of the plugin in `slot` (an insert index or [`soundcraft_mix::INSTRUMENT_SLOT`]) and of its track.
fn plugin_and_track(s: &soundcraft_model::Session, track: TrackId, slot: usize) -> Option<(&str, &str)> {
    let t = s.track(track)?;
    let ins = if slot == soundcraft_mix::INSTRUMENT_SLOT { t.instrument.as_ref() } else { t.mixer.inserts.get(slot)?.as_ref() }?;
    Some((crate::mix_window::plugin_info(&ins.plugin).map_or(ins.plugin.as_str(), |p| p.name), t.name.as_str()))
}

/// The status line naming the plugin in `slot`, which the engine took out of the signal path.
pub(crate) fn failed_plugin_status(s: &soundcraft_model::Session, track: TrackId, slot: usize) -> Option<String> {
    let (name, track) = plugin_and_track(s, track, slot)?;
    Some(crate::localized_format!(
        "{name} on {track} put out invalid audio, so it is bypassed until playback stops or starts again.",
        name = name,
        track = track
    ))
}

/// The status line naming the plugins that didn't start as the session has them.
fn plugin_trouble_status(s: &soundcraft_model::Session, trouble: &[((TrackId, usize), PluginTrouble)]) -> Option<String> {
    let named = |of: PluginTrouble| -> Vec<String> {
        let slots = trouble.iter().filter(|(_, t)| *t == of).filter_map(|((track, slot), _)| plugin_and_track(s, *track, *slot));
        slots.map(|(name, track)| crate::localized_format!("{plugin} on {track}", plugin = name, track = track)).collect()
    };
    let not_loaded = match named(PluginTrouble::NotLoaded).as_slice() {
        [] => None,
        [one] => Some(crate::localized_format!("{plugin} isn't installed or didn't load, so the session plays without it.", plugin = one)),
        all => Some(crate::localized_format!(
            "The session plays without {count} plugins that aren't installed or didn't load ({plugins}).",
            count = all.len(),
            plugins = first_few(all)
        )),
    };
    let refused = match named(PluginTrouble::SettingsRefused).as_slice() {
        [] => None,
        [one] => Some(crate::localized_format!("{plugin} didn't accept its saved settings and plays with its defaults.", plugin = one)),
        all => Some(crate::localized_format!(
            "{count} plugins didn't accept their saved settings and play with their defaults ({plugins}).",
            count = all.len(),
            plugins = first_few(all)
        )),
    };
    let said: Vec<String> = not_loaded.into_iter().chain(refused).collect();
    (!said.is_empty()).then(|| said.join(" "))
}

/// The first three of `names`, and an ellipsis when there are more.
fn first_few(names: &[String]) -> String {
    let shown = names.iter().take(3).map(String::as_str);
    shown.chain((names.len() > 3).then_some("…")).collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn a_pick_replaced_before_the_next_update_doesnt_open_the_replacement() {
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        let t = app.run("track.new", json!({"name": "Voice"})).unwrap()["tracks"][0].as_u64().unwrap();
        let track = soundcraft_model::TrackId(t);
        let effects: Vec<&str> = soundcraft_dsp::plugins().iter().filter(|p| !p.is_instrument).map(|p| p.id).take(2).collect();
        // Picked the first; a command replaced it with the second before the update that opens it.
        app.run("mix.insert", json!({"track": t, "slot": 0, "plugin": effects[0]})).unwrap();
        app.defer_open((track, 0), true, false);
        app.run("mix.insert", json!({"track": t, "slot": 0, "plugin": effects[1]})).unwrap();
        app.open_inserted();
        assert!(!app.ui.plugin_windows.contains(&(track, 0)), "the replacement isn't opened as if it were the pick");
        app.defer_open((track, 0), true, false);
        app.open_inserted();
        assert!(app.ui.plugin_windows.contains(&(track, 0)), "the insert picked still opens");
    }

    /// A plugin editor's stored change joins a gesture it belongs to, but not a velocity lane drag's undo step.
    #[test]
    fn a_plugin_edit_joins_a_gesture_but_not_a_velocity_drag() {
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        let t = app.run("track.new", json!({"name": "Voice"})).unwrap()["tracks"][0].as_u64().unwrap();
        app.run("mix.insert", json!({"track": t, "slot": 0, "plugin": "compressor"})).unwrap();
        let params = |threshold: f64| json!({"track": t, "slot": 0, "params": {"threshold": threshold}});
        let fader = |app: &mut crate::SoundApp, db: f64, key: &str| {
            app.engine.execute_merged("mix.volume", &json!({"track": t, "db": db}), key).unwrap();
        };
        fader(&mut app, -3.0, "fader:1");
        let steps = app.engine.undo_history().len();
        assert!(app.execute_in_gesture("mix.insert_params", &params(-20.0)));
        assert_eq!(app.engine.undo_history().len(), steps, "a knob drag's gesture takes the write in");
        app.engine.end_merge();
        fader(&mut app, -4.0, crate::panels::VELOCITY_GESTURE);
        let steps = app.engine.undo_history().len();
        assert!(app.execute_in_gesture("mix.insert_params", &params(-25.0)));
        assert_eq!(app.engine.undo_history().len(), steps + 1, "the write is an undo step of its own");
        assert_eq!(app.engine.merge_key(), None, "and the velocity drag's step is closed");
    }

    /// A fake plugin editor that only records being open.
    struct Editor(std::sync::Arc<std::sync::atomic::AtomicBool>);

    impl soundcraft_dsp::PluginEditor for Editor {
        fn open(&mut self) -> Result<(), String> {
            self.0.store(true, std::sync::atomic::Ordering::Relaxed);
            Ok(())
        }
        fn close(&mut self) {
            self.0.store(false, std::sync::atomic::Ordering::Relaxed);
        }
        fn is_open(&self) -> bool {
            self.0.load(std::sync::atomic::Ordering::Relaxed)
        }
        fn idle(&mut self) -> Vec<(String, f32)> {
            Vec::new()
        }
    }

    #[test]
    fn a_pick_leaves_the_editor_of_a_plugin_that_refused_its_state_closed() {
        for refused in [false, true] {
            let mut engine = soundcraft_engine::Engine::default();
            engine.execute("track.new", &json!({"name": "Voice"})).unwrap();
            let track = engine.session().tracks[0].id;
            engine.execute("mix.insert", &json!({"track": track.0, "slot": 0, "plugin": "gain"})).unwrap();
            engine.session_mut().tracks[0].mixer.inserts[0].as_mut().unwrap().plugin = "au:no.such.plugin".into();
            let player = soundcraft_playback::Player::with_generations(engine.session_arc(), engine.state_generations(), &Default::default());
            player.set_editor(track, 0, Box::new(Editor(Default::default())));
            if refused {
                player.set_state_refused(track, 0);
            }
            let mut app = crate::SoundApp::new(engine, Some(player), crate::Services::default());
            (app.last_rev, app.last_gen_count) = (app.engine.revision, app.engine.state_generation_count());
            app.defer_open((track, 0), true, false);
            app.open_inserted();
            assert!(app.ui.plugin_windows.contains(&(track, 0)), "refused: {refused}");
            let player = app.player.as_ref().unwrap();
            assert_eq!(player.editor_open(track, 0), !refused, "refused: {refused}");
            assert_eq!(player.state_refused(track, 0), refused, "the stored state stays protected");
        }
    }

    /// An app whose track has the compressor in inserts A and B, each with a fake editor, and
    /// whether each editor is open.
    fn app_with_editors() -> (crate::SoundApp, u64, Vec<std::sync::Arc<std::sync::atomic::AtomicBool>>) {
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        let t = app.run("track.new", json!({"name": "Voice"})).unwrap()["tracks"][0].as_u64().unwrap();
        let track = soundcraft_model::TrackId(t);
        for slot in 0..2 {
            app.run("mix.insert", json!({"track": t, "slot": slot, "plugin": "compressor"})).unwrap();
        }
        let player = soundcraft_playback::Player::new(std::sync::Arc::new(app.engine.session().clone()));
        let open: Vec<_> = (0..2).map(|_| std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false))).collect();
        for (slot, flag) in open.iter().enumerate() {
            player.set_editor(track, slot, Box::new(Editor(flag.clone())));
        }
        app.player = Some(player);
        (app, t, open)
    }

    /// An open window that takes long over its turn; its plugin reports a knob turned in it only once it had one.
    struct SlowWindow {
        turned: std::sync::Arc<std::sync::atomic::AtomicBool>,
        edit: (&'static str, f32),
        report: Vec<(String, f32)>,
    }

    impl SlowWindow {
        fn new(turned: &std::sync::Arc<std::sync::atomic::AtomicBool>, edit: (&'static str, f32)) -> Box<Self> {
            Box::new(Self { turned: turned.clone(), edit, report: Vec::new() })
        }
    }

    impl soundcraft_dsp::PluginEditor for SlowWindow {
        fn open(&mut self) -> Result<(), String> {
            Ok(())
        }
        fn close(&mut self) {}
        fn is_open(&self) -> bool {
            true
        }
        fn service_window(&mut self) {
            std::thread::sleep(std::time::Duration::from_millis(20));
            if self.turned.swap(false, std::sync::atomic::Ordering::Relaxed) {
                self.report.push((self.edit.0.into(), self.edit.1));
            }
        }
        fn idle(&mut self) -> Vec<(String, f32)> {
            std::mem::take(&mut self.report)
        }
    }

    /// Slow plugin windows take turns, but a plugin that is made again has no next turn: what was just changed in its
    /// window goes with it, wherever its window stands in the queue.
    #[test]
    fn a_moved_plugin_keeps_the_last_edit_of_a_window_still_waiting_for_its_turn() {
        for moved in 0..2 {
            let (mut app, t, _) = app_with_editors();
            let track = soundcraft_model::TrackId(t);
            let player = app.player.as_ref().unwrap();
            let turned = [(); 2].map(|()| std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)));
            for (slot, turned) in turned.iter().enumerate() {
                player.set_editor(track, slot, SlowWindow::new(turned, ("threshold", -12.0)));
            }
            assert!(player.idle().is_empty(), "a frame before any knob is turned");
            turned[moved].store(true, std::sync::atomic::Ordering::Relaxed);
            app.run("mix.insert_transfer", json!({"track": t, "slot": moved, "to_track": t, "to_slot": 3})).unwrap();
            let moved_to = app.engine.session().track(track).unwrap().mixer.inserts[3].clone().unwrap();
            assert_eq!(moved_to.params.get("threshold"), Some(&-12.0), "insert {moved}");
        }
    }

    /// Undo takes back a knob just turned in an instrument's window, not the step before it, wherever the window stands
    /// in the queue of slow ones.
    #[test]
    fn undo_takes_back_an_instruments_turn_from_a_window_still_waiting_for_its_turn() {
        for frames in 1..=2 {
            let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            let t = app.run("track.new", json!({"name": "Keys", "kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
            let track = soundcraft_model::TrackId(t);
            app.run("mix.insert", json!({"track": t, "slot": 0, "plugin": "compressor"})).unwrap();
            let plugin = app.engine.session().track(track).unwrap().instrument.clone().unwrap().plugin;
            let param = &soundcraft_dsp::plugin_info(&plugin).unwrap().params[0];
            app.run("mix.insert_param", json!({"track": t, "slot": "instrument", "param": param.id, "value": param.min})).unwrap();
            app.run("track.rename", json!({"track": t, "name": "Piano"})).unwrap();
            let player = soundcraft_playback::Player::new(std::sync::Arc::new(app.engine.session().clone()));
            let turned = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            player.set_editor(track, 0, SlowWindow::new(&Default::default(), ("threshold", -12.0)));
            player.set_editor(track, soundcraft_mix::INSTRUMENT_SLOT, SlowWindow::new(&turned, (param.id, param.max)));
            for _ in 0..frames {
                assert!(player.idle().is_empty(), "a frame before the knob is turned");
            }
            app.player = Some(player);
            turned.store(true, std::sync::atomic::Ordering::Relaxed);
            app.run("edit.undo", json!({})).unwrap();
            let now = app.engine.session().track(track).unwrap();
            assert_eq!(now.name, "Piano", "after {frames} frames");
            assert_eq!(now.instrument.as_ref().unwrap().params[param.id], param.min, "after {frames} frames");
        }
    }

    #[test]
    fn window_commands_right_after_inserts_open_the_editors_once_the_player_has_them() {
        let (mut app, t, open) = app_with_editors();
        let is_open = |slot: usize| open[slot].load(std::sync::atomic::Ordering::Relaxed);
        // Both slots are given another plugin and their windows asked for in the same batch.
        for slot in 0..2 {
            app.run("mix.insert", json!({"track": t, "slot": slot, "plugin": "chorus"})).unwrap();
            app.run("window.plugin", json!({"track": t, "slot": slot, "keep": true})).unwrap();
            assert!(app.plugin_window_role((soundcraft_model::TrackId(t), slot)).is_some());
        }
        assert!(!is_open(0) && !is_open(1), "the player still holds the old instances");
        app.open_inserted();
        assert!(is_open(0) && is_open(1), "the editors open once the player has caught up");
    }

    #[test]
    fn a_window_shown_after_a_width_change_opens_its_editor_once_the_player_has_caught_up() {
        let (mut app, t, open) = app_with_editors();
        // The player is up to date; a change that leaves every state generation as it is follows.
        app.last_rev = app.engine.revision;
        app.last_gen_count = app.engine.state_generation_count();
        // A new audio track is mono, so this is a real width change: it moves the revision, not the generations.
        assert_eq!(app.engine.session().track(soundcraft_model::TrackId(t)).unwrap().format, soundcraft_model::ChannelFormat::Mono);
        app.run("track.change_width", json!({"tracks": [t], "format": "stereo"})).unwrap();
        assert_ne!(app.last_rev, app.engine.revision, "the width change reached the document");
        assert_eq!(app.last_gen_count, app.engine.state_generation_count());
        app.run("window.plugin", json!({"track": t, "slot": 0})).unwrap();
        assert!(app.plugin_window_role((soundcraft_model::TrackId(t), 0)).is_some());
        assert!(!open[0].load(std::sync::atomic::Ordering::Relaxed), "the editor of the instance the player is about to replace stays closed");
        app.open_inserted();
        assert!(open[0].load(std::sync::atomic::Ordering::Relaxed), "the editor opens once the player has caught up");
    }

    #[test]
    fn an_open_window_doesnt_reopen_a_closed_editor_for_a_change_elsewhere() {
        let (mut app, t, open) = app_with_editors();
        let is_open = |slot: usize| open[slot].load(std::sync::atomic::Ordering::Relaxed);
        app.run("window.plugin", json!({"track": t, "slot": 0, "keep": true})).unwrap();
        app.open_inserted();
        assert!(is_open(0));
        // The user closes the editor; the player is up to date, then a change unrelated to the slot is pending.
        open[0].store(false, std::sync::atomic::Ordering::Relaxed);
        app.last_rev = app.engine.revision;
        app.last_gen_count = app.engine.state_generation_count();
        app.run("track.rename", json!({"track": t, "name": "Lead"})).unwrap();
        app.run("window.plugin", json!({"track": t, "slot": 0})).unwrap();
        app.open_inserted();
        assert!(!is_open(0), "the closed editor stays closed");
    }

    #[test]
    fn an_editor_waiting_for_the_player_stays_closed_when_its_window_closes_first() {
        let (mut app, t, open) = app_with_editors();
        app.run("mix.insert", json!({"track": t, "slot": 0, "plugin": "chorus"})).unwrap();
        app.run("window.plugin", json!({"track": t, "slot": 0})).unwrap();
        app.run("window.plugin_close", json!({"track": t, "slot": 0})).unwrap();
        app.open_inserted();
        assert!(!open[0].load(std::sync::atomic::Ordering::Relaxed), "no editor opens without its window");
    }
}
