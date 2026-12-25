use super::audio::{named_plugins, unread_settings_status};
use super::{Engine, SoundApp, TrackId, Value, json, mix_window};
use crate::QueuedInstrumentParam;
use crate::plugin_windows::slot_plugin;
use soundcraft_engine::autosave::SettingsRead;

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

/// Whether an instance made for `generation` of its slot's state is the one the open session has there now. (`None`
/// isn't known to be another.)
pub(crate) fn is_current(e: &Engine, (track, slot): (TrackId, usize), generation: Option<u64>) -> bool {
    generation.is_none_or(|g| g == e.state_generation(track, slot))
}

/// Asks the plugin `id` in `slot` for its settings with `read`, watched.
fn ask_for_settings(watch: Option<&SettingsRead>, slot: (TrackId, usize), id: &str, read: &mut dyn FnMut() -> Option<Vec<u8>>) -> Option<Vec<u8>> {
    if let Some(w) = watch {
        // Looking up its name can load the plugin, which it may not come back from either.
        w.asking(slot, id, id);
        if let Some(info) = mix_window::plugin_info(id) {
            w.asking(slot, id, info.name);
        }
    }
    read()
}

/// What to say about a recovery copy that a plugin which didn't give its settings made necessary.
pub(crate) fn unanswered_note(u: &soundcraft_engine::autosave::Unanswered) -> String {
    let missing = if u.others {
        crate::localized_format!(
            "{plugin} on {track} stopped answering while SoundCraft read its settings. The newest changes to them, and to those of other plugins, may be missing from this copy.",
            plugin = u.plugin,
            track = u.track
        )
    } else {
        crate::localized_format!(
            "{plugin} on {track} stopped answering while SoundCraft read its settings. The newest changes to them may be missing from this copy.",
            plugin = u.plugin,
            track = u.track
        )
    };
    let next = crate::localization::text("SoundCraft won't ask that plugin again until you choose Ask Again in its window.");
    format!("{missing} {next}")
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
        #[cfg(test)]
        if let Some(states) = &self.captured_states_for_test {
            let failed = self.store_plugin_states(states.clone());
            let queued = self.queued_instrument_tracks();
            self.persist_queued_instrument_params(&queued);
            return failed;
        }
        let mut failed = Vec::new();
        if let Some(slots) = self.player.as_ref().map(soundcraft_playback::Player::state_slots) {
            let states;
            (states, failed) = self.read_plugin_states(&slots);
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

    /// As [`Self::capture_plugin_states`], for `slots` only, with the edits made in their editors
    /// that the next poll would have stored.
    pub(crate) fn capture_plugin_states_of(&mut self, slots: &[(TrackId, usize)]) {
        if slots.is_empty() {
            return;
        }
        self.editor_poll_due = true;
        self.apply_editor_edits();
        let (states, _) = self.read_plugin_states(slots);
        let _ = self.store_plugin_states(states);
        let queued: Vec<TrackId> = slots.iter().filter(|(_, slot)| *slot == soundcraft_mix::INSTRUMENT_SLOT).map(|(t, _)| *t).collect();
        self.persist_queued_instrument_params(&queued);
    }

    /// Asks the live plugins in `slots` for their settings: what they gave, and the slots of those that gave none though
    /// the session's may be out of date. (An instance the slot has since been given another state for holds nothing the
    /// session needs.) A plugin may never come back from this, and nothing can call it off, so meanwhile the autosaver
    /// watches: it copies the session for recovery when one takes too long.
    pub(crate) fn read_plugin_states(&mut self, slots: &[(TrackId, usize)]) -> (soundcraft_playback::PluginStates, Vec<(TrackId, usize)>) {
        let (mut states, mut failed) = (Vec::new(), Vec::new());
        if slots.is_empty() || self.player.is_none() {
            return (states, failed);
        }
        self.ready_to_read_settings();
        let watch = self.watch_settings_read();
        let mut unasked = Vec::new();
        let Some(p) = &self.player else { return (states, failed) };
        for &(t, slot) in slots {
            let current = is_current(&self.engine, (t, slot), p.state_generation(t, slot));
            // The live plugin counts, not the session's: a command can have put another there since.
            let id = p.live_plugin(t, slot).unwrap_or_default();
            let state = if self.unanswering.as_ref().is_some_and(|ids| ids.contains(&id)) {
                // (by name now: the command can move or remove it)
                unasked.extend(named_plugins(self.engine.session(), &[(t, slot)]));
                None
            } else {
                ask_for_settings(watch.as_ref(), (t, slot), &id, &mut || p.capture_state(t, slot))
            };
            if state.is_none() && current {
                failed.push((t, slot));
            }
            let state = state.filter(|_| current);
            match (&watch, state) {
                (Some(w), state) => w.answered(state),
                (None, Some(state)) => states.push((t, slot, state)),
                (None, None) => {}
            }
        }
        self.unasked.extend(unasked);
        if let Some(w) = watch {
            states = self.settings_read(w);
        }
        (states, failed)
    }

    /// The watched read is over: what the plugins gave.
    fn settings_read(&mut self, watch: SettingsRead) -> soundcraft_playback::PluginStates {
        let (states, late) = watch.finish();
        if !late.is_empty() {
            // The recovery copy is of no use any more: the next frame writes over it, or removes it with nothing unsaved.
            self.autosaved_rev = u64::MAX;
        }
        if let Some(w) = &self.autosaver {
            late.iter().for_each(|id| w.answers(id));
        }
        states
    }

    /// Hands the player the session as it is now. It may ask plugins for their settings, to make them again for a new
    /// track width.
    pub(super) fn send_session_to_player(&mut self, auditions: Option<soundcraft_mix::Auditions>) {
        if self.player.is_none() {
            return;
        }
        self.ready_to_read_settings();
        let (mut watch, mut unasked) = (None, Vec::new());
        if let Some(p) = &self.player {
            p.update_session_with(self.engine.session_arc(), self.engine.state_generations(), auditions, &mut |slot, read| {
                if self.is_unanswering(slot) {
                    unasked.push(slot);
                    return None;
                }
                if watch.is_none() {
                    watch = self.watch_settings_read();
                }
                let state = ask_for_settings(watch.as_ref(), slot, &slot_plugin(self, slot).unwrap_or_default(), read);
                if let Some(w) = &watch {
                    w.answered(state.clone());
                }
                state
            });
        }
        if let Some(w) = watch {
            self.settings_read(w);
        }
        self.unasked.extend(named_plugins(self.engine.session(), &unasked));
    }

    /// Says on the status line, after what is there, which plugins weren't asked for their settings, when no command has
    /// said it: a new track width and a new audio device make plugins again.
    pub(super) fn say_unasked_settings(&mut self) {
        // (once: a few changes of width in a row would say it as often)
        if let Some(old) = self.unasked_settings_status().filter(|old| !self.ui.status.contains(old.as_str())) {
            self.ui.say(if self.ui.status.is_empty() { old } else { format!("{} {old}", self.ui.status) });
        }
    }

    /// Whether the plugin in `slot` never came back when it was asked for its settings, so it isn't asked again until
    /// the user wants it ([`Self::ask_plugin_again`]).
    pub(crate) fn is_unanswering(&self, slot: (TrackId, usize)) -> bool {
        self.unanswering.as_ref().is_some_and(|ids| !ids.is_empty() && slot_plugin(self, slot).is_some_and(|id| ids.contains(&id)))
    }

    /// What to say about the plugins that weren't asked for their settings since the last call, if any.
    pub(crate) fn unasked_settings_status(&mut self) -> Option<String> {
        unread_settings_status(&self.take_unasked())
    }

    /// The plugins that weren't asked for their settings since the last call, each named once.
    pub(super) fn take_unasked(&mut self) -> Vec<String> {
        let mut named = std::mem::take(&mut self.unasked);
        named.sort_unstable();
        named.dedup();
        named
    }

    /// Asks the plugin in `slot` for its settings although it never came back from that before, and every other instance
    /// of it. It can hold the app up again: the session is copied for recovery then, as the first time.
    pub(crate) fn ask_plugin_again(&mut self, slot: (TrackId, usize)) -> bool {
        let Some(id) = slot_plugin(self, slot) else { return false };
        let mut slots = self.player.as_ref().map(soundcraft_playback::Player::state_slots).unwrap_or_default();
        if !slots.contains(&slot) {
            // Nothing live to ask: it stays as it is.
            return false;
        }
        slots.retain(|(t, s)| self.player.as_ref().and_then(|p| p.live_plugin(*t, *s)).as_ref() == Some(&id));
        self.ready_to_read_settings();
        if let Some(ids) = &mut self.unanswering {
            ids.remove(&id);
        }
        if let Some(w) = &self.autosaver {
            w.answers(&id);
        }
        // Should one never come back again, that is news.
        self.stayed_open_for.clear();
        let (states, _) = self.read_plugin_states(&slots);
        let read = states.iter().any(|(t, s, _)| (*t, *s) == slot);
        !self.store_plugin_states(states).contains(&slot) && read
    }

    /// The autosaver, which watches the reads, and the plugins it found never to answer.
    fn ready_to_read_settings(&mut self) {
        let Some(root) = &self.autosave_dir else { return };
        if self.unanswering.is_none() {
            self.unanswering = Some(soundcraft_engine::autosave::unanswering(root));
        }
        if self.autosaver.is_none() {
            self.autosaver = Some(soundcraft_engine::autosave::Autosaver::new(root.clone()));
        }
    }

    /// How long a plugin may take to give its settings before the session is copied for recovery (10 seconds unless set
    /// here). For tests; before the first autosave.
    #[doc(hidden)]
    pub fn set_plugin_answer_time(&mut self, time: std::time::Duration) {
        self.autosaver = self.autosave_dir.clone().map(|root| soundcraft_engine::autosave::Autosaver::with_answer_time(root, time));
    }

    /// Has the autosaver watch the read of the plugins' settings; `None` without an autosave folder.
    fn watch_settings_read(&self) -> Option<SettingsRead> {
        let held = self.editor_instrument_params.iter().filter(|e| self.queued_param_matches_session(e));
        let held = held.map(|e| (e.track, e.param.clone(), e.value)).collect();
        Some(self.autosaver.as_ref()?.watch(self.engine.session_arc(), self.engine.path.clone(), self.take_plan.clone(), held))
    }

    /// Stores states read from live instances, returning the slots whose state couldn't be stored.
    pub(crate) fn store_plugin_states(&mut self, states: soundcraft_playback::PluginStates) -> Vec<(TrackId, usize)> {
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
            let slot = if instrument { json!("instrument") } else { json!(slot) };
            let mut params = json!({"track": t.0, "slot": slot, "state": soundcraft_model::b64::encode(&data), "generation": generation});
            let mut edited = Vec::new();
            if instrument {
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
            if !self.execute_in_gesture("mix.insert_state", &params) {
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
        if let Some(entry) = self.editor_instrument_param(track, param, value) {
            self.editor_instrument_params.retain(|e| e.track != track || e.param != entry.param);
            self.editor_instrument_params.push(entry);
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
            if edited.is_empty() {
                continue;
            }
            let values: serde_json::Map<String, Value> = edited.iter().map(|e| (e.param.clone(), json!(e.value))).collect();
            let params = json!({"track": t.0, "slot": "instrument", "params": values});
            if !self.execute_in_gesture("mix.insert_params", &params) {
                self.requeue_held_instrument_params(edited);
            }
        }
    }

    /// Runs a command that stores what a plugin editor changed. While a knob is dragged (or a pass
    /// recorded) it joins that gesture, so it stays one undo step. A velocity lane drag is not a
    /// gesture it belongs to: the write is its own undo step, and ends the drag's. False when the
    /// command failed (the caller still holds whatever it took out of a queue).
    fn execute_in_gesture(&mut self, id: &str, params: &Value) -> bool {
        let stored = match self.engine.merge_key().map(str::to_string) {
            Some(key) if key != crate::panels::VELOCITY_GESTURE => self.engine.execute_merged(id, params, &key),
            _ => self.engine.execute(id, params),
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
        if !d.window {
            if let Some(p) = &self.player
                && p.has_editor(track, slot)
                && !p.editor_open(track, slot)
                && let Err(e) = p.open_editor(track, slot)
            {
                self.ui.status = crate::localization::error_text(&e);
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

    /// Parameter edits made in plugin editors go into the session (one undo step per gesture).
    /// Hosted instruments keep their parameters in their own state, which the session takes
    /// instead (a parameter the session also holds, set by command, is kept in step), as it does for plugins that said their state changed: either way the session is
    /// modified, so it is autosaved and asks to be saved. The state is read once per gesture (see
    /// `editor_states_due`).
    pub(crate) fn apply_editor_edits(&mut self) {
        if !std::mem::take(&mut self.editor_poll_due) {
            return;
        }
        // Here rather than in the player: the one that let go of them may be gone itself.
        soundcraft_engine::release_dropped_plugins();
        let mut reports = self.take_export_edits();
        #[cfg(test)]
        if let Some(poll) = self.editor_poll_fixture.as_mut() {
            let (edits, states, missed) = poll(&mut self.editor_states);
            let unread = missed.iter().map(|&t| (t, soundcraft_mix::INSTRUMENT_SLOT)).collect();
            reports.extend(edits);
            self.finish_editor_capture(reports, states, &missed, unread);
            return;
        }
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
        let changed = p.changed_states();
        let reported = reports.iter().map(|e| (e.0, e.1)).chain(changed.iter().copied());
        let closed: Vec<_> = self.editor_states.iter().copied().chain(reported).filter(|&(t, slot)| !p.editor_open(t, slot)).collect();
        let mut pending = std::mem::take(&mut self.editor_states);
        let told = self.unasked.len();
        let mut unread = Vec::new();
        let (edits, states, missed) = editor_changes(
            &mut pending,
            reports,
            changed,
            |k| closed.contains(&k),
            |due| {
                let states;
                (states, unread) = self.read_plugin_states(due);
                states
            },
        );
        if self.unasked.len() > told {
            // Changed in the editor of a plugin that isn't asked: its window says so, and closing the session asks first.
            self.unasked.truncate(told);
            self.engine.changed_outside();
        }
        self.editor_states = pending;
        // A gesture that ended is read once: a plugin that gave no state leaves its edit out of the session.
        // One that can't give a state at all has nothing to read: what its editor reported is all there is.
        unread.retain(|&(t, slot)| self.player.as_ref().is_some_and(|p| p.reads_state(t, slot)));
        self.finish_editor_capture(edits, states, &missed, unread);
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

    pub(crate) fn store_editor_changes(&mut self, edits: Vec<soundcraft_playback::EditorEdit>, states: soundcraft_playback::PluginStates) {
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
            if slot == soundcraft_mix::INSTRUMENT_SLOT {
                // The instrument's state carries its edits. A value the session holds as well (set
                // by command) follows the editor when the state is stored, or it would undo the edit
                // on top of the state when the session is opened again. A command that changes the
                // stored value after the queue owns the parameter instead.
                self.queue_editor_instrument_param(t, param, value);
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
            let key = format!("param:{}:{slot}:{param}", t.0);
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
        for k in failed {
            if !self.editor_states_unread.contains(&k) {
                self.editor_states_unread.push(k);
            }
        }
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

    /// Shows `held` in the editor of insert `slot` on `t`. False when that editor can't show it.
    pub(crate) fn correct_editor(&mut self, t: TrackId, slot: usize, param: &str, held: f32) -> bool {
        #[cfg(test)]
        if let Some(log) = self.editor_corrections.as_mut() {
            log.push((t, slot, param.to_string(), held));
            return true;
        }
        self.player.as_ref().is_some_and(|p| p.editor_set_param(t, slot, param, held))
    }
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

/// The status line naming the plugin in `slot` (an insert index or
/// [`soundcraft_mix::INSTRUMENT_SLOT`]), which the engine took out of the signal path.
pub(crate) fn failed_plugin_status(s: &soundcraft_model::Session, track: TrackId, slot: usize) -> Option<String> {
    let t = s.track(track)?;
    let ins = if slot == soundcraft_mix::INSTRUMENT_SLOT { t.instrument.as_ref() } else { t.mixer.inserts.get(slot)?.as_ref() }?;
    let name = crate::mix_window::plugin_info(&ins.plugin).map_or(ins.plugin.as_str(), |p| p.name);
    Some(crate::localized_format!(
        "{name} on {track} put out invalid audio, so it is bypassed until playback stops or starts again.",
        name = name,
        track = t.name
    ))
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
        app.run("track.change_width", json!({"tracks": [t], "format": "mono"})).unwrap();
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
