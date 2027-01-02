use super::audio::{named_plugins, unread_settings_status};
use super::{Engine, SoundApp, TrackId, Value, json, mix_window};
use crate::QueuedInstrumentParam;
use crate::plugin_windows::slot_plugin;
use soundcraft_engine::autosave::SettingsRead;
use soundcraft_playback::PluginTrouble;
use std::cell::{OnceCell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// The transport command for a Space press made in a plugin's editor: the one these keys run in the main window, if any
/// (see [`crate::shortcuts::editor_space_command`]).
pub(crate) fn editor_key_command(key: soundcraft_vst3_host::EditorTransportKey) -> Option<&'static str> {
    crate::shortcuts::editor_space_command(key.shift, key.command)
}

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

/// Puts `entry` in the place of an older edit of the same parameter.
fn keep_newest(edits: &mut Vec<QueuedInstrumentParam>, entry: QueuedInstrumentParam) {
    edits.retain(|e| e.track != entry.track || e.param != entry.param);
    edits.push(entry);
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
        self.store_untouched_states();
        if let Some(slots) = self.player.as_ref().map(soundcraft_playback::Player::state_slots) {
            let states;
            (states, failed) = self.read_plugin_states(&slots, false);
            failed.extend(self.store_plugin_states(states));
            // Of the slots that failed, those with a change are remembered, as the poll forgets them.
            let changed: Vec<_> = self.editor_states.iter().chain(&self.unstored_plugins).copied().collect();
            self.unstored_plugins = failed.iter().filter(|k| changed.contains(k)).copied().collect();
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
    /// (One that isn't asked any more is rendered with its last known settings, which the status line says.)
    pub(crate) fn capture_plugin_states_to_freeze(&mut self, params: &Value) -> Result<(), String> {
        // What editors reported since the last frame, or still will, belongs to the states read here.
        self.apply_last_editor_edits();
        let unread = self.capture_plugin_states_checked();
        let Some(p) = &self.player else { return Ok(()) };
        let plays = soundcraft_engine::freeze::plays_plugins_of(&self.engine, params);
        if let Some((t, _)) = unread.iter().find(|(t, slot)| plays.contains(t) && p.touched(*t, *slot) && !self.is_unanswering((*t, *slot))) {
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
        if self.player.is_some() {
            let (states, unread) = self.read_plugin_states(slots, false);
            // Some plugins never give their settings: one the session holds none for has none to lose.
            // One that isn't asked any more goes with its last known settings if nobody touched it, and the reply says so.
            let stored = all_or_none.then(|| self.plugin_states_in(&unread));
            unstored.extend(
                unread
                    .into_iter()
                    .filter(|at| stored.as_ref().is_none_or(|s| s.get(at).is_some_and(Option::is_some) && !self.goes_as_last_known(*at))),
            );
            if all_or_none {
                let too_large = states.iter().filter(|(_, _, data)| data.len() > soundcraft_model::b64::MAX_DECODED_BYTES);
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

    /// Asks the live plugins in `slots` for their settings: what they gave, and the slots of those that gave none though
    /// the session's may be out of date. (An instance the slot has since been given another state for holds nothing the
    /// session needs.) A plugin may never come back from this, and nothing can call it off, so meanwhile the autosaver
    /// watches: it copies the session for recovery when one takes too long. `looked`: these are read because something
    /// may have changed in them, which counts as a look ([`soundcraft_playback::Player::take_settled`]).
    pub(crate) fn read_plugin_states(
        &mut self,
        slots: &[(TrackId, usize)],
        looked: bool,
    ) -> (soundcraft_playback::PluginStates, Vec<(TrackId, usize)>) {
        self.read_plugin_states_after(slots, looked, &Vec::new(), &[])
    }

    /// As [`Self::read_plugin_states`], for a caller that holds `states` and `reports` of plugin windows it stores
    /// only afterwards: a recovery copy has them.
    pub(crate) fn read_plugin_states_after(
        &mut self,
        slots: &[(TrackId, usize)],
        looked: bool,
        states: &soundcraft_playback::PluginStates,
        reports: &[soundcraft_playback::EditorEdit],
    ) -> (soundcraft_playback::PluginStates, Vec<(TrackId, usize)>) {
        if slots.is_empty() || self.player.is_none() {
            return (Vec::new(), Vec::new());
        }
        self.ready_to_read_settings();
        let watch = self.watch_settings_read(states, reports);
        let (mut states, mut failed) = (Vec::new(), Vec::new());
        let mut unasked = Vec::new();
        let Some(p) = &self.player else { return (states, failed) };
        for &(t, slot) in slots {
            let current = is_current(&self.engine, (t, slot), p.state_generation(t, slot));
            // The live plugin counts, not the session's: a command can have put another there since.
            let id = p.live_plugin(t, slot).unwrap_or_default();
            let mut missed = false;
            let state = if self.unanswering.as_ref().is_some_and(|ids| ids.contains(&id)) {
                // (by name now: the command can move or remove it)
                unasked.extend(named_plugins(self.engine.session(), &[(t, slot)]));
                missed = true;
                None
            } else {
                ask_for_settings(watch.as_ref(), (t, slot), &id, &mut || {
                    let mut read = if looked {
                        p.capture_states_of(&[(t, slot)])
                    } else {
                        let (read, unread) = p.capture_states_of_checked(&[(t, slot)]);
                        missed = !unread.is_empty();
                        read
                    };
                    read.pop().map(|(_, _, state)| state)
                })
            };
            if missed && current {
                failed.push((t, slot));
            }
            let state = state.filter(|_| current);
            match (&watch, state) {
                (Some(w), state) => w.answered(state.map(|state| {
                    let same_sound = self.engine.plugin_state_keeps_freeze(t, slot, &state, p.touched(t, slot));
                    (state, same_sound)
                })),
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

    /// The state of the live plugin in `slot`, read only to see whether it changed: one that isn't asked is passed over.
    /// `states`: as in [`Self::read_plugin_states_after`].
    pub(super) fn look_at_plugin(&mut self, slot: (TrackId, usize), states: &soundcraft_playback::PluginStates) -> Option<(TrackId, usize, Vec<u8>)> {
        if self.is_unanswering(slot) {
            return None;
        }
        self.read_plugin_states_after(&[slot], true, states, &[]).0.pop()
    }

    /// The watched read is over: what the plugins gave.
    pub(crate) fn settings_read(&mut self, watch: SettingsRead) -> soundcraft_playback::PluginStates {
        let (states, late) = watch.finish();
        if !late.is_empty() {
            // The recovery copy is of no use any more: the next frame writes over it, or removes it with nothing unsaved.
            self.autosaved_rev = u64::MAX;
            self.late_copy = crate::LateCopy::Stands;
        }
        if let Some(w) = &self.autosaver {
            late.iter().for_each(|id| w.answers(id));
        }
        states
    }

    /// Hands the player the session as it is now. It may ask plugins for their settings, to make them again for a new
    /// track width. False when there is no player to take it, or its output is gone or failed.
    pub(super) fn send_session_to_player(&mut self, auditions: Option<soundcraft_mix::Auditions>) -> bool {
        if self.player.is_none() {
            return false;
        }
        self.ready_to_read_settings();
        let session = self.session_to_play();
        let (mut watch, mut unasked) = (None, Vec::new());
        let taken = self.player.as_ref().is_some_and(|p| {
            // A command during playback can put audio not read from disk yet under the playhead: a
            // new render, one Redo or unmuting brings back, or the copies Save As plays from.
            if self.engine.transport.playing {
                soundcraft_mix::prime_streams(&session, self.engine.transport.position, self.play_loop.map(|l| l.start));
            }
            p.update_session_with(session, self.engine.state_generations(), auditions, &mut |slot, read| {
                if self.is_unanswering(slot) {
                    unasked.push(slot);
                    return None;
                }
                if watch.is_none() {
                    watch = self.watch_settings_read(&Vec::new(), &[]);
                }
                let state = ask_for_settings(watch.as_ref(), slot, &slot_plugin(self, slot).unwrap_or_default(), read);
                if let Some(w) = &watch {
                    w.answered(state.as_ref().map(|state| {
                        let same_sound = self.engine.plugin_state_keeps_freeze(slot.0, slot.1, state, !self.untouched(slot.0, slot.1));
                        (state.clone(), same_sound)
                    }));
                }
                state
            })
        });
        if let Some(w) = watch {
            self.settings_read(w);
        }
        self.unasked.extend(named_plugins(self.engine.session(), &unasked));
        taken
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

    /// Whether the plugin in `slot` can be made again from what the session has: it isn't asked any more, and nobody can
    /// have changed it since it got those settings. One somebody touched may hold a preset that is nowhere else.
    pub(super) fn goes_as_last_known(&self, slot: (TrackId, usize)) -> bool {
        self.is_unanswering(slot) && self.untouched(slot.0, slot.1)
    }

    /// Why a command that makes the plugins in `slots` again isn't done, when one of them isn't asked for its settings.
    pub(super) fn refused_unasked(&self, slots: &[(TrackId, usize)]) -> Option<String> {
        let slot = *slots.iter().find(|slot| self.is_unanswering(**slot))?;
        let plugin = named_plugins(self.engine.session(), &[slot]).pop()?;
        Some(crate::localized_format!(
            "Nothing was changed: {plugin} may have newer settings, and they would be lost. Choose Ask Again in its window first.",
            plugin = plugin
        ))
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
        self.leave_unanswering_alone();
        if let Some(w) = &self.autosaver {
            w.answers(&id);
        }
        // Should one never come back again, that is news.
        self.stayed_open_for.clear();
        let (states, _) = self.read_plugin_states(&slots, false);
        let read = states.iter().any(|(t, s, _)| (*t, *s) == slot);
        !self.store_plugin_states(states).contains(&slot) && read
    }

    /// The autosaver, which watches the reads, and the plugins it found never to answer.
    pub(super) fn ready_to_read_settings(&mut self) {
        let Some(root) = &self.autosave_dir else { return };
        if self.unanswering.is_none() {
            self.unanswering = Some(soundcraft_engine::autosave::unanswering(root));
        }
        if self.autosaver.is_none() {
            self.autosaver = Some(soundcraft_engine::autosave::Autosaver::new(root.clone()));
        }
        self.leave_unanswering_alone();
    }

    /// The player asks some plugins by itself, as when a window opens on a frozen track: not these.
    fn leave_unanswering_alone(&self) {
        if let (Some(p), Some(ids)) = (&self.player, &self.unanswering) {
            p.leave_alone(ids.clone());
        }
    }

    /// How long a plugin may take to give its settings before the session is copied for recovery (10 seconds unless set
    /// here). For tests; before the first autosave.
    #[doc(hidden)]
    pub fn set_plugin_answer_time(&mut self, time: std::time::Duration) {
        self.autosaver = self.autosave_dir.clone().map(|root| soundcraft_engine::autosave::Autosaver::with_answer_time(root, time));
    }

    /// Has the autosaver watch the read of the plugins' settings; `None` without an autosave folder. `states` and
    /// `reports` as in [`Self::read_plugin_states_after`].
    pub(crate) fn watch_settings_read(
        &self,
        states: &soundcraft_playback::PluginStates,
        reports: &[soundcraft_playback::EditorEdit],
    ) -> Option<SettingsRead> {
        let known = self.known_settings(states, reports);
        let stopped = self.take_plan_stopped && !self.engine.transport.recording;
        let recording = self.take_plan.clone().map(|plan| (plan, stopped));
        Some(self.autosaver.as_ref()?.watch(self.engine.session_arc(), self.engine.path.clone(), recording, known))
    }

    /// The settings of plugins that the session is still to take: `states` read before, what is queued, and what
    /// plugin windows reported (`reports`, and those kept for an export), by the rules they are stored by.
    fn known_settings(
        &self,
        states: &soundcraft_playback::PluginStates,
        reports: &[soundcraft_playback::EditorEdit],
    ) -> soundcraft_engine::autosave::KnownSettings {
        let current = |t, slot| self.live_generation(t, slot).is_none_or(|g| g == self.engine.state_generation(t, slot));
        let states = states.iter().filter(|(t, slot, _)| current(*t, *slot)).map(|(t, slot, state)| {
            let same_sound = self.engine.plugin_state_keeps_freeze(*t, *slot, state, !self.untouched(*t, *slot));
            ((*t, *slot), state.clone(), same_sound)
        });
        let instrument = soundcraft_mix::INSTRUMENT_SLOT;
        let queued = self.editor_instrument_params.iter().chain(&self.unheld_instrument_edits).filter(|e| self.belongs_in_session(e));
        let queued = queued.map(|e| ((e.track, instrument), e.param.clone(), e.value));
        let now = self.clock_now();
        let kept = self.export_edits.iter().filter(|e| e.current(self)).map(|e| &e.edit);
        let mut taken = Reported::default();
        let mut params: Vec<_> = queued.map(|(at, param, value)| (at, param, value, self.untouched(at.0, at.1))).collect();
        for (t, slot, param, value) in kept.chain(reports) {
            // An instrument's own state has its values, unless it keeps none. Only one the session holds too would undo that on opening.
            let kept_beside_state = *slot != instrument || self.keeps_no_state(*t, *slot) || self.session_instrument_param(*t, param).is_some();
            if value.is_finite() && kept_beside_state && current(*t, *slot) && self.would_take(&taken, *t, *slot, param, *value, now) {
                let same_sound = self.untouched(*t, *slot);
                params.push(((*t, *slot), param.clone(), *value, same_sound));
                taken.edited.insert((*t, *slot, param.clone()));
                if *slot != instrument {
                    taken.held.insert((*t, *slot, param.clone()), *value);
                    for follower in self.engine.insert_followers(*t, *slot, same_sound) {
                        params.push(((follower, *slot), param.clone(), *value, false));
                        taken.held.insert((follower, *slot, param.clone()), *value);
                        taken.linked.entry((follower, *slot, param.clone())).or_default().push(*value);
                    }
                }
            }
        }
        soundcraft_engine::autosave::KnownSettings { states: states.collect(), params }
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
            if let Some(p) = &self.player {
                params["values"] =
                    p.captured_values(key.0, key.1).into_iter().map(|(id, v)| (id.to_string(), json!(v))).collect::<serde_json::Map<_, _>>().into();
            }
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
            } else if instrument && !before_opening {
                // The state has what was turned in the window and the session doesn't hold beside it.
                self.unheld_instrument_edits.retain(|e| e.track != t);
                self.turned_from.retain(|from| from.0 != t);
            }
        }
        failed
    }

    /// Tracks that still have instrument parameters waiting to be stored on their own.
    fn queued_instrument_tracks(&mut self) -> Vec<TrackId> {
        self.queue_edits_of_stateless_instruments();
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

    /// An edit made in the instrument's own window. A second edit of the same parameter replaces
    /// `value` and keeps the session value recorded the first time, as long as the instrument has
    /// not been replaced since (same state generation). After a replacement the old entry is
    /// dropped and the new one records the current session value.
    pub(crate) fn editor_instrument_param(&self, track: TrackId, param: String, value: f32) -> QueuedInstrumentParam {
        let current = self.session_instrument_param(track, &param);
        let generation = self.engine.state_generation(track, soundcraft_mix::INSTRUMENT_SLOT);
        let queued = self.editor_instrument_params.iter().find(|e| e.track == track && e.param == param && e.generation == generation);
        let session_at_queue = current.and(queued.map_or(current, |e| e.session_at_queue));
        QueuedInstrumentParam { track, param, value, session_at_queue, generation }
    }

    fn queue_editor_instrument_param(&mut self, track: TrackId, param: String, value: f32) {
        let held = self.session_instrument_param(track, &param).is_some();
        let entry = self.editor_instrument_param(track, param, value);
        if !held && let Some(p) = &self.player {
            // The session doesn't send it, so the plugin's window has to.
            p.editor_pass_on(track, soundcraft_mix::INSTRUMENT_SLOT, &entry.param, value);
        }
        // What the session doesn't hold waits for the state to be read, which has it too, or to be missing.
        keep_newest(if held { &mut self.editor_instrument_params } else { &mut self.unheld_instrument_edits }, entry);
    }

    /// Remembers what a parameter of `track`'s instrument was before it was turned in its window, when the session holds
    /// no value for it. The first one counts, until the edit is stored or found in the instrument's state.
    pub(crate) fn note_turned_from(&mut self, track: TrackId, param: &str, before: f32) {
        let generation = self.engine.state_generation(track, soundcraft_mix::INSTRUMENT_SLOT);
        self.turned_from.retain(|from| from.0 != track || from.1 == generation);
        if self.session_instrument_param(track, param).is_none() && !self.turned_from.iter().any(|from| from.0 == track && from.2 == param) {
            self.turned_from.push((track, generation, param.to_owned(), before));
        }
    }

    /// Tells the playing instrument what the values in `edits` were before they were turned, as they are stored now: it
    /// has the new ones from its window already, and Undo is to give the old ones back.
    fn tell_turned_from(&mut self, track: TrackId, edits: &[QueuedInstrumentParam]) {
        let (told, rest): (Vec<_>, _) =
            std::mem::take(&mut self.turned_from).into_iter().partition(|from| from.0 == track && edits.iter().any(|e| e.param == from.2));
        self.turned_from = rest;
        let slot = soundcraft_mix::INSTRUMENT_SLOT;
        for (_, generation, param, before) in told {
            let unheld = edits.iter().any(|e| e.param == param && e.generation == generation && e.session_at_queue.is_none());
            let Some(id) = self.param_id((track, slot), &param).filter(|_| unheld) else { continue };
            #[cfg(test)]
            self.told_own.push((track, slot, id, before));
            if let Some(p) = &self.player {
                p.own_param_was(track, slot, id, before);
            }
        }
    }

    /// Whether this slot's live instance keeps no state, as far as anyone asked it.
    fn keeps_no_state(&self, track: TrackId, slot: usize) -> bool {
        self.player.as_ref().is_some_and(|p| p.keeps_no_state(track, slot))
    }

    /// Whether the session is to hold this edit itself: it held the parameter before, or the instrument has no state to
    /// keep it in. Not one that a later command or another instrument took the place of.
    pub(crate) fn belongs_in_session(&self, entry: &QueuedInstrumentParam) -> bool {
        let stored_by_value = entry.session_at_queue.is_some() || self.keeps_no_state(entry.track, soundcraft_mix::INSTRUMENT_SLOT);
        stored_by_value && self.queued_param_matches_session(entry)
    }

    /// Queues what was turned in the windows of instruments that turned out to keep no state, like the values the
    /// session already holds.
    fn queue_edits_of_stateless_instruments(&mut self) {
        let (queued, rest): (Vec<_>, _) = std::mem::take(&mut self.unheld_instrument_edits).into_iter().partition(|e| self.belongs_in_session(e));
        self.unheld_instrument_edits = rest;
        for entry in queued {
            keep_newest(&mut self.editor_instrument_params, entry);
        }
    }

    /// Stores queued held parameters for `tracks` with `mix.insert_params` (slot `"instrument"`).
    /// A failed command puts the values back. Never sends `mix.insert_state` with a null state:
    /// that would clear the blob the plugin already has.
    fn persist_queued_instrument_params(&mut self, tracks: &[TrackId]) {
        self.queue_edits_of_stateless_instruments();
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
            self.tell_turned_from(t, &edited);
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

    /// Carries out the pick of `plugin` for `slot` (`None` when it goes in no slot named yet): at once, or, when a helper
    /// process has to try the plugin first, once that is done, with the window working meanwhile.
    pub(crate) fn pick_tried(&mut self, plugin: &str, slot: Option<(TrackId, usize)>, run: impl FnOnce(&mut Self) + 'static) {
        if self.begin_try(plugin, slot, None) {
            self.queue_pick(plugin, slot, Box::new(run));
        } else {
            run(self);
        }
    }

    /// [`Self::pick_tried`] for `slot` on several tracks: `run` gets those that are still there and still wait for it.
    pub(crate) fn pick_tried_on(
        &mut self,
        plugin: &str,
        slot: (TrackId, usize),
        tracks: Vec<TrackId>,
        run: impl FnOnce(&mut Self, Vec<TrackId>) + 'static,
    ) {
        if !self.begin_try(plugin, Some(slot), Some(&tracks)) {
            return run(self, tracks);
        }
        let tracks = Rc::new(RefCell::new(tracks));
        let left = Rc::clone(&tracks);
        let run = move |app: &mut Self| {
            let tracks = left.borrow().clone();
            run(app, tracks);
        };
        self.queue_pick(plugin, Some(slot), Box::new(run));
        if let Some(pick) = self.waiting_picks.last_mut() {
            pick.tracks = Some(tracks);
        }
    }

    /// Whether `plugin` is being tried first: `run` then carries out its pick once that is done.
    pub(crate) fn wait_for_try(&mut self, plugin: &str, slot: Option<(TrackId, usize)>, run: impl FnOnce(&mut Self) + 'static) -> bool {
        let waits = self.begin_try(plugin, slot, None);
        if waits {
            self.queue_pick(plugin, slot, Box::new(run));
        }
        waits
    }

    /// Whether `plugin` is being tried in a helper process, started now when it is due. A pick still waiting for `slot`
    /// gives way to this one, and one for several tracks does on those this one is for (`tracks`, or the slot's own).
    fn begin_try(&mut self, plugin: &str, slot: Option<(TrackId, usize)>, tracks: Option<&[TrackId]>) -> bool {
        self.waiting_picks.retain(|p| {
            let taken = |t: TrackId, index: usize| slot.is_some_and(|(own, s)| s == index && tracks.map_or(t == own, |tracks| tracks.contains(&t)));
            let stays = match (&p.tracks, p.slot) {
                (Some(left), Some((_, index))) => {
                    left.borrow_mut().retain(|t| !taken(*t, index));
                    !left.borrow().is_empty()
                }
                (None, Some((t, index))) => !taken(t, index),
                (_, None) => true,
            };
            if !stays {
                // What was asked for after it was meant to have it.
                let _ = p.lost.set(slot_changed_note().to_string());
            }
            stays
        });
        self.settle_try_notes("");
        due_a_try(plugin)
    }

    pub(crate) fn queue_pick(&mut self, plugin: &str, slot: Option<(TrackId, usize)>, run: Box<dyn FnOnce(&mut Self)>) {
        let held = slot.and_then(|at| crate::plugin_windows::slot_plugin(self, at));
        self.waiting_picks.push(crate::WaitingPick {
            plugin: plugin.to_string(),
            slot,
            tracks: None,
            held,
            generation: slot.map_or(0, |(t, s)| self.engine.state_generation(t, s)),
            roots: soundcraft_engine::file_access::current(),
            epoch: self.doc_epoch,
            step: self.engine.undo_step(),
            render: false,
            bounce: None,
            lost: Default::default(),
            after: self.picks_so_far(),
            window: self.reusable_plugin_window(),
            run,
        });
        self.ui.say(trying_note().to_string());
    }

    fn picks_so_far(&self) -> Vec<Rc<OnceCell<String>>> {
        self.waiting_picks.iter().filter(|p| !p.render && p.epoch == self.doc_epoch).map(|p| Rc::clone(&p.lost)).collect()
    }

    /// Leaves out every pick that still waits, as going back in Undo History does.
    pub(crate) fn drop_waiting_picks(&mut self) {
        self.waiting_picks.clear();
        self.settle_try_notes(taken_back_note());
    }

    /// The next new track gets the id of one that Undo took away: nothing that still waits may reach it.
    pub(super) fn drop_picks_of_undone_tracks(&mut self, command: &str, before: &soundcraft_model::Session) {
        let gone = |t: &soundcraft_model::Track| self.engine.session().track(t.id).is_none();
        if command == "edit.undo" && !self.waiting_picks.is_empty() && before.tracks.iter().any(gone) {
            self.drop_waiting_picks();
            self.ui.say(taken_back_note().to_string());
        }
    }

    /// Once no pick (or no render) waits any more, a status line or plugin panel that still says one does says `outcome`
    /// instead.
    pub(super) fn settle_try_notes(&mut self, outcome: &str) {
        for (render, waits) in [(false, trying_note()), (true, render_waits_note())] {
            if self.waiting_picks.iter().any(|p| p.render == render && p.epoch == self.doc_epoch) {
                continue;
            }
            for note in [&mut self.ui.status, &mut self.plugin_browser.note, &mut self.plugin_slot.note] {
                if note == waits {
                    outcome.clone_into(note);
                }
            }
        }
    }

    /// Runs a command the user chose in the window. Undo takes back a plugin that waits for its try, when nothing was
    /// done since. A command that renders the session's plugins at once (Commit, say) waits while one of them is being
    /// tried, or is still to go in, with the window working meanwhile.
    pub(crate) fn run_chosen(&mut self, id: &str, params: Value) {
        if id == "edit.undo" && self.take_back_pick() {
            return;
        }
        let trying = if RENDERING.contains(&id) { self.awaited_plugin() } else { None };
        self.run_after(id, params, trying);
    }

    /// The plugin a render has to wait for: one of the session, or one picked for it that isn't in yet.
    fn awaited_plugin(&self) -> Option<String> {
        let picked = self.waiting_picks.iter().rev().find(|p| p.epoch == self.doc_epoch).map(|p| p.plugin.clone());
        picked.or_else(|| trying_in(self.engine.session()))
    }

    /// Whether `run`, the bounce to a file called `name`, waits for a plugin picked before it that isn't in the session yet.
    pub(crate) fn bounce_after_picks(&mut self, file: PathBuf, run: impl FnOnce(&mut Self) + 'static) -> bool {
        let picked = self.waiting_picks.iter().rev().find(|p| p.epoch == self.doc_epoch).map(|p| p.plugin.clone());
        let waits = picked.is_some();
        if let Some(plugin) = picked {
            self.wait_for_plugin(plugin, Some(file), Box::new(run));
        }
        waits
    }

    /// Has the picks that still wait go in now when command `id` renders the session, since it answers with how that
    /// went. This thread stands still for their tries. What the user started after a pick goes on waiting. An error when
    /// one of them doesn't go in: the render would be without it.
    pub(crate) fn finish_picks_for(&mut self, id: &str) -> Result<(), String> {
        if !renders(id) {
            return Ok(());
        }
        let picks = self.picks_so_far();
        let plugins: Vec<String> = self.waiting_picks.iter().filter(|p| !p.render && p.epoch == self.doc_epoch).map(|p| p.plugin.clone()).collect();
        if plugins.is_empty() {
            return Ok(());
        }
        let _wait = soundcraft_mix::TryWaiting::set(true);
        for id in plugins.iter().filter(|id| soundcraft_mix::plugin_trying(id)) {
            if soundcraft_clap_host::plugin_info(id).is_none() {
                soundcraft_vst3_host::plugin_info(id);
            }
        }
        self.run_tried_picks(|p| p.render);
        picks.iter().find_map(|p| p.get()).map_or(Ok(()), |why| Err(not_rendered(why)))
    }

    fn run_after(&mut self, id: &str, mut params: Value, trying: Option<String>) {
        let Some(plugin) = trying else {
            let _ = crate::opening::run(self, id, params);
            return;
        };
        // The tracks chosen now, whatever is selected by then.
        if params.get("tracks").is_none()
            && let Some(p) = params.as_object_mut()
        {
            p.insert("tracks".into(), json!(self.engine.target_tracks()));
        }
        let command = id.to_string();
        let run = move |app: &mut Self| {
            // Without the tracks that were deleted meanwhile.
            if let Some(tracks) = params.get_mut("tracks").and_then(Value::as_array_mut) {
                tracks.retain(|t| t.as_u64().is_none_or(|t| app.engine.session().track(TrackId(t)).is_some()));
                if tracks.is_empty() {
                    app.ui.say(crate::localization::text("Not rendered: the tracks it was for were deleted meanwhile").to_string());
                    return;
                }
            }
            app.run_chosen(&command, params);
        };
        self.wait_for_plugin(plugin, None, Box::new(run));
    }

    /// Has `run` wait until `plugin` has been tried.
    fn wait_for_plugin(&mut self, plugin: String, bounce: Option<PathBuf>, run: Box<dyn FnOnce(&mut Self)>) {
        self.waiting_picks.push(crate::WaitingPick {
            plugin,
            slot: None,
            tracks: None,
            held: None,
            generation: 0,
            roots: soundcraft_engine::file_access::current(),
            epoch: self.doc_epoch,
            step: self.engine.undo_step(),
            render: true,
            bounce,
            lost: Default::default(),
            after: self.picks_so_far(),
            window: None,
            run,
        });
        self.ui.say(render_waits_note().to_string());
    }

    /// The bounce that waits for a plugin picked before it: that plugin, and its file.
    pub(crate) fn waiting_bounce(&self) -> Option<(&str, &Path)> {
        self.waiting_picks.iter().filter(|p| p.epoch == self.doc_epoch).find_map(|p| Some((p.plugin.as_str(), p.bounce.as_deref()?)))
    }

    /// Leaves out the bounce that waits ([`Self::waiting_bounce`]).
    pub(crate) fn cancel_waiting_bounce(&mut self) {
        self.waiting_picks.retain(|p| p.bounce.is_none());
    }

    /// Undo with a pick waiting that nothing was done after takes back that pick, or the render asked for last that waits
    /// for one: the edits before it, and Redo, stay as they are. False when there is none.
    pub(crate) fn take_back_pick(&mut self) -> bool {
        let waited = self.undo_takes_back_pick();
        if waited {
            let render = self.waiting_picks.pop().is_some_and(|p| p.render);
            let note = if render { crate::localization::text("Cancelled: the command was waiting for a plugin") } else { taken_back_note() };
            self.ui.say(note.to_string());
            self.settle_try_notes(note);
        }
        waited
    }

    /// Whether [`Self::take_back_pick`] has something to take back.
    pub(crate) fn undo_takes_back_pick(&self) -> bool {
        self.waiting_picks.last().is_some_and(|p| p.epoch == self.doc_epoch && p.step == self.engine.undo_step())
    }

    /// The player's plugins that aren't loaded yet: whether one of them can be made now, and how many there are.
    fn unloaded_plugins(&self) -> (bool, usize) {
        let waiting = self.player.as_ref().map(soundcraft_playback::Player::waiting_plugins).unwrap_or_default();
        (waiting.iter().any(|id| !soundcraft_mix::plugin_trying(id)), waiting.len())
    }

    /// Keeps count of the plugins a session full of them still has to load, and has the next one loaded in the next
    /// frame: the window answers in between.
    pub(crate) fn note_loading_plugins(&mut self, ctx: &egui::Context) {
        let (due, left) = self.unloaded_plugins();
        let total = self.loading_plugins.map_or(left, |(_, total)| total.max(left));
        self.loading_plugins = (left > 0).then_some((total - left, total));
        if due || soundcraft_dsp::load_turn::next().is_some() {
            ctx.request_repaint();
        }
    }

    /// What the status line says: the last message, after how far loading a session's plugins is.
    pub(crate) fn status_shown(&self) -> std::borrow::Cow<'_, str> {
        let status = self.ui.status.as_str();
        match self.loading_plugins {
            // Beside the message, which may be about something that went wrong.
            Some((done, total)) if total > 1 && !status.is_empty() => {
                crate::localized_format!("Loading plugins: {done} of {total} | {status}", done = done, total = total, status = status).into()
            }
            Some((done, total)) if total > 1 => crate::localized_format!("Loading plugins: {done} of {total}", done = done, total = total).into(),
            _ => status.into(),
        }
    }

    /// Carries out the picks whose plugin has been tried, and has the player make the plugins it was missing meanwhile.
    pub(crate) fn follow_tries(&mut self, ctx: &egui::Context) {
        if self.unloaded_plugins().0 {
            self.player_due = true;
        } else {
            soundcraft_mix::load_put_off_plugin();
        }
        let (running, ended) = soundcraft_mix::plugin_tries();
        if running > 0 {
            ctx.request_repaint_after_secs(0.1);
        }
        if std::mem::replace(&mut self.tries_ended, ended) != ended {
            self.player_due = true;
            self.picks_due = true;
        }
        if !self.picks_due {
            return;
        }
        // Going in during a drag, a pick would cut the drag's Undo step in two.
        let in_mix_window = self.ui.mix_separate && crate::mix_window::gesture_under_way(ctx, &self.engine);
        if self.pointer_down || in_mix_window {
            ctx.request_repaint_after_secs(0.1);
            return;
        }
        self.picks_due = false;
        // Asked again rather than only looked up: a rescan during the try has the plugin tried anew, and its pick would
        // otherwise wait for that in here, with the window standing still.
        self.run_tried_picks(|p| due_a_try(&p.plugin));
    }

    pub(crate) fn run_tried_picks(&mut self, waits: impl Fn(&crate::WaitingPick) -> bool) {
        let epoch = self.doc_epoch;
        // One of a session that is closed by now is dropped below, without looking its plugin up.
        let (wait, ready): (Vec<_>, Vec<_>) = std::mem::take(&mut self.waiting_picks).into_iter().partition(|p| p.epoch == epoch && waits(p));
        self.waiting_picks = wait;
        if ready.is_empty() {
            return;
        }
        let mut outcome = "";
        for pick in ready {
            if pick.epoch != self.doc_epoch {
                continue;
            }
            if let Some(why) = pick.after.iter().filter(|_| pick.render).find_map(|p| p.get()) {
                self.ui.say(not_rendered(why));
                continue;
            }
            // Something else was put in the slot, or taken out of it, since: that stays.
            let changed = |(t, s): (TrackId, usize)| {
                crate::plugin_windows::slot_plugin(self, (t, s)) != pick.held
                    || (pick.held.is_some() && self.engine.state_generation(t, s) != pick.generation)
            };
            let lost = match &pick.tracks {
                // It only fills empty slots: a track that got another plugin meanwhile keeps that, and the others get this one.
                Some(tracks) => {
                    tracks.borrow_mut().retain(|t| self.engine.session().track(*t).is_some());
                    tracks.borrow().is_empty()
                }
                None => pick.slot.is_some_and(changed),
            };
            if lost {
                outcome = slot_changed_note();
                self.ui.say(outcome.to_string());
                let _ = pick.lost.set(outcome.to_string());
                continue;
            }
            let asked = self.engine.undo_step();
            // A knob turned in the old plugin's own window since the last poll makes a step of its own: taken first,
            // it can't pass for the pick's.
            self.capture_plugin_states_of(pick.slot.as_slice(), false);
            let before = self.engine.undo_step();
            // With the folders it was picked with, whoever's turn it is now.
            match &pick.roots {
                Some(roots) => soundcraft_engine::file_access::confine(Some(roots), || (pick.run)(self)),
                None => soundcraft_engine::file_access::unconfined(|| (pick.run)(self)),
            }
            let now = self.engine.undo_step();
            let has = |t: TrackId, slot: usize| crate::plugin_windows::slot_plugin(self, (t, slot)).as_ref() == Some(&pick.plugin);
            // Still missed: not where the slot has that plugin already, or its track was deleted.
            let missed = pick.slot.is_none_or(|(t, slot)| match &pick.tracks {
                Some(tracks) => !tracks.borrow().iter().any(|t| has(*t, slot)),
                None => self.engine.session().track(t).is_some() && !has(t, slot),
            });
            if asked != now {
                // For Undo, what was asked for after this pick stays newer than it.
                for p in &mut self.waiting_picks {
                    if p.step == asked && p.after.iter().any(|a| Rc::ptr_eq(a, &pick.lost)) {
                        p.step = now;
                    }
                }
            }
            if before == now && !pick.render && missed {
                let _ = pick.lost.set(self.ui.status.clone());
            }
            // The window opens late: beside a plugin window opened since, not in its place.
            let other = self.reusable_plugin_window().filter(|w| Some(*w) != pick.window);
            if let Some(d) = self.pending_open.as_mut().filter(|d| Some(d.key) == pick.slot) {
                d.late = true;
                d.kept |= other.is_some_and(|w| w != d.key);
            }
        }
        self.settle_try_notes(outcome);
    }

    /// Opens `key`'s window (a kept one when `kept`), or with `window` false only its hosted
    /// plugin's own editor, once the audio engine has the instance the command just run gave the
    /// slot; dropped if the slot is given another first (see [`crate::DeferredOpen`]).
    pub(crate) fn defer_open(&mut self, key: (TrackId, usize), window: bool, kept: bool) {
        self.pending_open = Some(self.deferred(key, window, kept));
    }

    pub(crate) fn deferred(&self, key: (TrackId, usize), window: bool, kept: bool) -> crate::DeferredOpen {
        let (epoch, generation) = (self.doc_epoch, self.engine.state_generation(key.0, key.1));
        crate::DeferredOpen { key, window, kept, late: false, epoch, generation }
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
                && let Err(e) = self.open_own_editor((track, slot))
            {
                self.ui.say(crate::localization::error_text(&e));
            }
            return;
        }
        if crate::plugin_windows::slot_plugin(self, (track, slot)).is_none() {
            return;
        }
        // Its window, or the plugin's own, would take the keyboard from the field the user types in by now.
        if d.late && self.typing {
            self.ui.say(crate::localized_format!("The plugin is in: {place}", place = self.slot_place((track, slot))));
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
        // The plugins of an opened session come in one after the other: they are named once the last one is in, or each
        // frame's message would take the place of the one before it.
        if self.player.as_ref().is_some_and(|p| !p.waiting_plugins().is_empty()) {
            return;
        }
        let mut trouble = self.player.as_ref().map(|p| p.take_plugin_trouble(self.engine.session())).unwrap_or_default();
        // The crash notice and the slot name a switched-off plugin: it isn't one that failed to load.
        trouble.retain(|((track, slot), _)| {
            let plugin = crate::plugin_windows::slot_plugin(self, (*track, *slot));
            plugin.and_then(|id| crate::mix_window::held_name(&id)).is_none()
        });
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

    /// Space typed in a plugin's editor, which has the keyboard to itself, plays or stops just as it does in this window:
    /// for VST3 and CLAP, and for an editor in a window of its own or in SoundCraft's plugin window.
    pub(super) fn apply_editor_keys(&mut self) {
        if self.player.as_ref().is_some_and(soundcraft_playback::Player::any_editor_open) {
            soundcraft_vst3_host::watch_editor_keys();
        }
        if let Some(id) = soundcraft_vst3_host::take_editor_transport_key().and_then(editor_key_command) {
            let _ = self.run(id, json!({}));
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
            self.unstored_plugins.clear();
            self.unheld_instrument_edits.clear();
            self.turned_from.clear();
            self.panel_corrections.clear();
            self.note_editor_gestures(Vec::new());
            return;
        };
        reports.extend(p.idle());
        let gestures = p.gestures();
        let mut changed = p.changed_states();
        // Read only in case something changed: one of these that gives no state left no edit that anyone knows of.
        let known = |k: &(TrackId, usize)| changed.contains(k) || self.editor_states.contains(k) || reports.iter().any(|e| (e.0, e.1) == *k);
        let settled: Vec<_> = p.take_settled().into_iter().filter(|k| !known(k)).collect();
        changed.extend(&settled);
        let reported = reports.iter().map(|e| (e.0, e.1)).chain(changed.iter().copied());
        let closed: Vec<_> = self.editor_states.iter().copied().chain(reported).filter(|&(t, slot)| !p.editor_open(t, slot)).collect();
        let mut pending = std::mem::take(&mut self.editor_states);
        let told = self.unasked.len();
        let mut asked = Vec::new();
        let reported = reports.clone();
        let (edits, states, missed) = editor_changes(
            &mut pending,
            reports,
            changed,
            |k| closed.contains(&k),
            |due| {
                asked.extend_from_slice(due);
                self.read_plugin_states_after(due, true, &Vec::new(), &reported).0
            },
        );
        if self.unasked.len() > told {
            // Changed in the editor of a plugin that isn't asked: its window says so, and closing the session asks first.
            self.unasked.truncate(told);
            self.engine.changed_outside();
        }
        self.editor_states = pending;
        // (one read only in case keeps the change it couldn't give before)
        self.unstored_plugins.retain(|k| !asked.contains(k) || settled.contains(k));
        // One that keeps no state has none to miss: the session gets what its window reported, value by value.
        asked.retain(|k| !self.keeps_no_state(k.0, k.1));
        // A gesture that ended is read once: a plugin that gave no state leaves its edit out of the session.
        // One that can't give a state at all has nothing to read: what its editor reported is all there is.
        asked.retain(|k| {
            let answered = states.iter().any(|(t, slot, _)| (*t, *slot) == *k);
            !answered && !settled.contains(k) && !self.is_unanswering(*k) && self.player.as_ref().is_some_and(|p| p.reads_state(k.0, k.1))
        });
        self.note_editor_gestures(gestures);
        self.finish_editor_capture(edits, states, &missed, asked);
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
            if !stored_instead && !self.unstored_plugins.contains(&k) {
                self.unstored_plugins.push(k);
            }
        }
    }

    /// Drops the echoes no report can be of any more: call before asking [`LinkEchoes::is_echo`].
    pub(crate) fn prune_linked_echoes(&mut self) {
        let now = self.clock_now();
        let session = self.engine.session();
        self.linked_echoes.prune(now, |(t, slot, param)| insert_value(session, *t, *slot, param));
    }

    /// Returns the slots whose state couldn't be stored.
    pub(crate) fn store_editor_changes(
        &mut self,
        edits: Vec<soundcraft_playback::EditorEdit>,
        states: soundcraft_playback::PluginStates,
    ) -> Vec<(TrackId, usize)> {
        self.prune_linked_echoes();
        let now = self.clock_now();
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
        self.unstored_plugins.retain(|k| !stored.contains(k));
        for k in &failed {
            if !self.unstored_plugins.contains(k) {
                self.unstored_plugins.push(*k);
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
                match self.held_param(key, id) {
                    Some(held) if self.show_restored_param(key, id, held) => {}
                    Some(_) => self.resend_param(key, id),
                    None => self.give_own_param(key, id),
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
        let Some(id) = self.param_id((t, slot), param) else { return };
        #[cfg(test)]
        self.resent_params.push((t, slot, id));
        if let Some(p) = &self.player {
            p.resend_param(t, slot, id);
        }
    }

    /// The first move of a knob was undone, so no value is stored any more: the plugin, which may have
    /// the undone one from its own window, gets the value it had itself.
    fn give_own_param(&mut self, (t, slot): (TrackId, usize), param: &str) {
        let Some(id) = self.param_id((t, slot), param) else { return };
        #[cfg(test)]
        self.given_own.push((t, slot, id));
        if let Some(p) = &self.player {
            p.give_own_param(t, slot, id);
        }
    }

    fn param_id(&self, (t, slot): (TrackId, usize), param: &str) -> Option<&'static str> {
        let track = self.engine.session().track(t)?;
        let insert =
            if slot == soundcraft_mix::INSTRUMENT_SLOT { track.instrument.as_ref() } else { track.mixer.inserts.get(slot).and_then(Option::as_ref) };
        insert.and_then(|i| crate::mix_window::plugin_info(&i.plugin)?.param(param)).map(|p| p.id)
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
        let Some(left) = self.left_by_history(t, slot, param, value, now) else { return false };
        let Some(held) = self.held_param((t, slot), param) else { return left };
        if same_value(held, value) || self.show_restored_param((t, slot), param, held) {
            return true;
        }
        if left {
            self.resend_param((t, slot), param);
        }
        left
    }

    /// Whether [`Self::store_editor_changes`] would store this report after those in `taken`, without showing or sending
    /// the plugin anything.
    fn would_take(&self, taken: &Reported, t: TrackId, slot: usize, param: &str, value: f32, now: web_time::Instant) -> bool {
        let key = (t, slot, param.to_owned());
        let held = taken.held.get(&key).copied().or_else(|| self.held_param((t, slot), param));
        let shows = self.editor_shows_values(t, slot);
        // Once one report of a value is an edit, the next ones are none of Undo's.
        if !taken.edited.contains(&key)
            && let Some(left) = self.left_by_history(t, slot, param, value, now)
            && (left || held.is_some_and(|held| same_value(held, value) || shows))
        {
            return false;
        }
        if slot == soundcraft_mix::INSTRUMENT_SLOT {
            return true;
        }
        let stored = insert_value(self.engine.session(), t, slot, param);
        let echo = self.linked_echoes.is_pending(&key, value, stored, now)
            || taken.linked.get(&key).is_some_and(|linked| linked.iter().any(|v| same_value(*v, value)));
        !(echo && held.is_none_or(|held| same_value(held, value) || shows)) && held != Some(value)
    }

    /// `None` unless Undo or Redo changed the parameter a moment ago; then whether `value` is one it was changed from.
    fn left_by_history(&self, t: TrackId, slot: usize, param: &str, value: f32, now: web_time::Instant) -> Option<bool> {
        // Every step taken back or brought back a moment ago counts, not only the last.
        let recent = self.history_moves.iter().filter(|m| m.plugin == (t, slot) && now.saturating_duration_since(m.at) < HISTORY_ECHO);
        let mut lefts = recent.filter_map(|m| m.left.get(param)).peekable();
        lefts.peek()?;
        Some(lefts.any(|left| left.is_some_and(|was| same_value(was, value))))
    }

    fn editor_shows_values(&self, t: TrackId, slot: usize) -> bool {
        #[cfg(test)]
        if self.editor_corrections.is_some() {
            return true;
        }
        self.player.as_ref().is_some_and(|p| p.editor_shows_values(t, slot))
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

/// What the reports gone through so far would leave in the session, for a recovery copy made before it takes them.
#[derive(Default)]
struct Reported {
    /// Taken as edits.
    edited: std::collections::HashSet<EchoKey>,
    /// The values held after them, and after what links took along.
    held: std::collections::HashMap<EchoKey, f32>,
    /// What links gave each insert, which its editor may report back.
    linked: std::collections::HashMap<EchoKey, Vec<f32>>,
}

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

/// The commands that render the session's plugins before they return.
const RENDERING: [&str; 2] = ["track.commit", "track.bounce"];

/// Whether command `id` renders the session's plugins before it returns, also one the window itself renders in steps.
fn renders(id: &str) -> bool {
    RENDERING.contains(&id) || matches!(id, "file.bounce_mix" | soundcraft_engine::io::BOUNCE_STEMS_ID)
}

/// What the status line and the plugin panels say while a pick waits for its plugin's try.
pub(crate) fn trying_note() -> &'static str {
    crate::localization::text("Trying the plugin before its first use: it goes in when that's done")
}

/// What the status line says while a render waits for a plugin's try.
fn render_waits_note() -> &'static str {
    crate::localization::text("Trying a plugin before its first use: the command runs when that's done")
}

/// What is said of a render that isn't done, since a plugin picked before it didn't go in.
fn not_rendered(why: &str) -> String {
    crate::localized_format!("Not rendered, because a plugin picked before it didn't go in: {why}", why = why)
}

fn slot_changed_note() -> &'static str {
    crate::localization::text("The slot changed while the plugin was tried: choose the plugin again")
}

/// What they say once such a pick was taken back.
fn taken_back_note() -> &'static str {
    crate::localization::text("Taken back before it was done: the plugin is still being tried")
}

/// Whether a helper process is trying `plugin`, started now when it is due.
fn due_a_try(plugin: &str) -> bool {
    soundcraft_mix::is_third_party(plugin) && mix_window::plugin_info(plugin).is_none() && soundcraft_mix::plugin_trying(plugin)
}

/// The name of a plugin of `s` that a helper process is trying, started now when it is due.
pub(crate) fn trying_in(s: &soundcraft_model::Session) -> Option<String> {
    // Of inactive tracks too: a render makes those as well.
    let mut ids = s.tracks.iter().flat_map(|t| t.mixer.inserts.iter().flatten().chain(&t.instrument)).map(|i| i.plugin.as_str());
    ids.find(|id| due_a_try(id)).map(str::to_string)
}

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

    /// As [`Self::is_echo`] once [`Self::prune`] had dropped what is over, for a parameter the session holds as `held`.
    fn is_pending(&self, key: &EchoKey, value: f32, held: Option<f32>, now: web_time::Instant) -> bool {
        self.0.get(key).is_some_and(|q| {
            let mut pending = q.iter().filter(|(_, at)| now.saturating_duration_since(*at) < ECHO_TTL).peekable();
            pending.peek().is_some() && q.back().map(|(v, _)| *v) == held && pending.any(|(v, _)| same_value(*v, value))
        })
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

#[cfg(test)]
mod editor_key_tests {
    use super::editor_key_command;
    use crate::{Services, SoundApp};
    use soundcraft_vst3_host::EditorTransportKey;

    /// Space, Shift+Space and Ctrl+Space in an editor window each run their own transport command,
    /// and every one of them is a command the app knows.
    #[test]
    fn each_editor_space_press_runs_its_own_registered_transport_command() {
        let keys = [(false, false), (true, false), (false, true)]
            .map(|(shift, command)| editor_key_command(EditorTransportKey { shift, command }).expect("a command"));
        assert!(keys[0] != keys[1] && keys[1] != keys[2] && keys[0] != keys[2], "{keys:?}");
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        for id in keys {
            let result = app.run(id, serde_json::json!({}));
            assert!(result.as_ref().is_ok_and(|_| true) || !format!("{result:?}").to_lowercase().contains("unknown"), "{id}: {result:?}");
        }
    }

    /// Keys the person gave to another transport command run that one from an editor too, and keys taken away run nothing.
    #[test]
    fn editor_space_presses_follow_the_keys_the_person_set() {
        use crate::keymap::{Rebinds, sync};
        let key = |shift| editor_key_command(EditorTransportKey { shift, command: false });
        let mut mine = Rebinds::default();
        mine.set("transport.half_speed", None).expect("half speed without keys");
        sync(&mine);
        assert_eq!(key(true), None);
        mine.set("transport.record", Some("Shift+Space")).expect("record on Shift+Space");
        sync(&mine);
        let after = (key(true), key(false));
        sync(&Rebinds::default());
        assert_eq!(after, (Some("transport.record"), Some("transport.toggle")));
    }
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

    /// A pick whose plugin is tried first goes in after that, but never over what the slot was given meanwhile, nor in
    /// another session.
    #[test]
    fn a_pick_that_waited_goes_in_only_where_it_was_made_for() {
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        let t = soundcraft_model::TrackId(app.run("track.new", json!({"kind": "audio"})).unwrap()["tracks"][0].as_u64().unwrap());
        let held = |app: &crate::SoundApp, slot: usize| crate::plugin_windows::slot_plugin(app, (t, slot));
        let pick = |app: &mut crate::SoundApp, slot: usize, plugin: &'static str| {
            app.run("mix.insert_remove", json!({"track": t.0, "slot": slot})).ok();
            let run = move |app: &mut crate::SoundApp| drop(app.run("mix.insert", json!({"track": t.0, "slot": slot, "plugin": plugin})));
            app.queue_pick("clap:tried", Some((t, slot)), Box::new(run));
        };
        pick(&mut app, 0, "gain");
        pick(&mut app, 1, "gain");
        app.run_tried_picks(|_| true);
        assert_eq!(held(&app, 0), None, "still being tried");
        app.run("mix.insert", json!({"track": t.0, "slot": 1, "plugin": "chorus"})).unwrap();
        app.run_tried_picks(|_| false);
        assert_eq!(held(&app, 0).as_deref(), Some("gain"));
        assert_eq!(held(&app, 1).as_deref(), Some("chorus"), "what the slot got meanwhile stays");

        pick(&mut app, 2, "gain");
        app.pick_tried("compressor", Some((t, 2)), move |app| drop(app.run("mix.insert", json!({"track": t.0, "slot": 2, "plugin": "compressor"}))));
        app.run_tried_picks(|_| false);
        assert_eq!(held(&app, 2).as_deref(), Some("compressor"), "a later pick for the slot replaces the one that waits");

        pick(&mut app, 3, "gain");
        app.doc_epoch += 1;
        app.run_tried_picks(|_| false);
        assert_eq!(held(&app, 3), None, "another session is open");
    }

    /// A pick for several tracks goes on those that are still there, and not on one that got another plugin or a later
    /// pick meanwhile. A bounce behind it isn't refused for that.
    #[test]
    fn a_pick_for_several_tracks_goes_on_those_that_are_left() {
        for change in ["delete", "replace", "pick", "pick for all"] {
            let mut app = crate::SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
            let audio = |t: &&soundcraft_model::Track| t.kind == soundcraft_model::TrackKind::Audio;
            let tracks: Vec<_> = app.engine.session().tracks.iter().filter(audio).map(|t| t.id).take(3).collect();
            let (clicked, others) = (tracks[0], &tracks[1..]);
            let insert = |plugin: &'static str| {
                move |app: &mut crate::SoundApp, tracks: Vec<soundcraft_model::TrackId>| {
                    let tracks: Vec<u64> = tracks.iter().map(|t| t.0).collect();
                    app.run("mix.insert", json!({"tracks": tracks, "slot": 4, "plugin": plugin})).unwrap();
                }
            };
            let queue = |app: &mut crate::SoundApp, plugin: &'static str, slot: Option<_>, tracks: &[soundcraft_model::TrackId]| {
                let tracks = std::rc::Rc::new(std::cell::RefCell::new(tracks.to_vec()));
                let (left, run) = (std::rc::Rc::clone(&tracks), insert(plugin));
                app.queue_pick(plugin, slot, Box::new(move |app| run(app, left.borrow().clone())));
                app.waiting_picks.last_mut().unwrap().tracks = Some(tracks);
            };
            queue(&mut app, "gain", Some((clicked, 4)), &tracks);
            crate::bounce::start(&mut app, &json!({"path": std::env::temp_dir().join("Several.wav"), "start": 0, "end": 64}));
            match change {
                "delete" => drop(app.run("track.delete", json!({"tracks": [clicked.0]})).unwrap()),
                "replace" => drop(app.run("mix.insert", json!({"track": clicked.0, "slot": 4, "plugin": "chorus"})).unwrap()),
                "pick" => app.pick_tried("chorus", Some((clicked, 4)), move |app| insert("chorus")(app, vec![clicked])),
                _ => app.pick_tried_on("chorus", (clicked, 4), tracks.clone(), insert("chorus")),
            }
            app.run_tried_picks(|_| false);
            let held = |t| crate::plugin_windows::slot_plugin(&app, (t, 4));
            assert_eq!(held(clicked).as_deref(), (change != "delete").then_some("chorus"), "{change}");
            let expected = if change == "pick for all" { "chorus" } else { "gain" };
            assert!(others.iter().all(|t| held(*t).as_deref() == Some(expected)), "{change}");
            assert_eq!(app.bounce.is_some(), change != "pick for all", "{change}: the bounce was for the pick that gave way");
        }
    }

    /// A pick made in a session that is closed by now is dropped without looking its plugin up, which could load it.
    #[test]
    fn a_pick_of_a_closed_session_isnt_looked_up() {
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.queue_pick("clap:tried", None, Box::new(|_| panic!("carried out in another session")));
        app.doc_epoch += 1;
        app.run_tried_picks(|_| panic!("looked up"));
        assert!(app.waiting_picks.is_empty());
    }

    /// A surround panner in the separate Mix window that keeps the focus after an arrow key holds no pick back. A drag of
    /// it does.
    #[test]
    fn a_pick_waits_for_a_drag_in_the_mix_window_but_not_for_its_focus() {
        let mix = crate::mix_window::separate_viewport();
        for dragging in [false, true] {
            let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            let t = soundcraft_model::TrackId(app.run("track.new", json!({"kind": "audio"})).unwrap()["tracks"][0].as_u64().unwrap());
            app.ui.mix_separate = true;
            app.engine.execute_merged("mix.surround_pan", &json!({"track": t.0, "x": 0.1}), &format!("span:{}", t.0)).unwrap();
            let insert = move |app: &mut crate::SoundApp| drop(app.run("mix.insert", json!({"track": t.0, "slot": 0, "plugin": "gain"})));
            app.queue_pick("gain", Some((t, 0)), Box::new(insert));
            app.picks_due = true;
            let ctx = egui::Context::default();
            let mut input = egui::RawInput { viewport_id: mix, ..Default::default() };
            input.viewports.insert(mix, egui::ViewportInfo::default());
            if dragging {
                let (pos, modifiers) = (egui::pos2(5.0, 5.0), egui::Modifiers::NONE);
                input.events.push(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, modifiers });
            }
            ctx.run_ui(input, |_| {}).textures_delta.clear();
            assert_eq!(ctx.input_for(mix, |i| i.pointer.any_down()), dragging);
            app.follow_tries(&ctx);
            assert_eq!(crate::plugin_windows::slot_plugin(&app, (t, 0)).is_none(), dragging);
        }
    }

    /// Undo while a pick waits takes back the pick, not the edit before it, and Redo survives.
    #[test]
    fn undo_while_a_pick_waits_takes_back_the_pick() {
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        let t = soundcraft_model::TrackId(app.run("track.new", json!({"kind": "audio"})).unwrap()["tracks"][0].as_u64().unwrap());
        for db in [-6.0, -12.0] {
            app.run("mix.volume", json!({"track": t.0, "db": db})).unwrap();
        }
        app.run("edit.undo", json!({})).unwrap();
        let volume = |app: &crate::SoundApp| app.engine.session().track(t).unwrap().mixer.volume_db;
        let before = volume(&app);
        let insert = move |app: &mut crate::SoundApp| drop(app.run("mix.insert", json!({"track": t.0, "slot": 0, "plugin": "gain"})));
        app.queue_pick("clap:tried", Some((t, 0)), Box::new(insert));
        app.run_chosen("mix.volume", json!({"track": t.0, "db": -20.0}));
        app.run_chosen("edit.undo", json!({}));
        assert_eq!((app.waiting_picks.len(), volume(&app)), (1, before), "a newer edit goes first");
        app.run("mix.volume", json!({"track": t.0, "db": -12.0})).unwrap();
        app.run_chosen("edit.undo", json!({}));
        app.run_chosen("edit.undo", json!({}));
        assert!(app.waiting_picks.is_empty());
        app.run_tried_picks(|_| false);
        assert_eq!((crate::plugin_windows::slot_plugin(&app, (t, 0)), volume(&app)), (None, before));
        app.run("edit.redo", json!({})).unwrap();
        assert!(volume(&app) < before, "Redo is still there");
        app.run_chosen("edit.undo", json!({}));
        assert_eq!(volume(&app), before, "with no pick waiting, Undo takes back an edit again");

        app.queue_pick("clap:tried", Some((t, 0)), Box::new(insert));
        crate::shortcuts::commands_focus(&mut app, egui::Key::Z, false);
        assert_eq!((app.waiting_picks.len(), volume(&app)), (0, before), "Z in Commands Keyboard Focus does the same");
    }

    /// A bounce asked for by a script right after a pick has the plugin in it. One the user started keeps waiting.
    #[test]
    fn a_bounce_command_has_the_plugin_picked_before_it() {
        let mut app = crate::SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        let t = app.engine.session().tracks[0].id;
        let insert = move |app: &mut crate::SoundApp| drop(app.run("mix.insert", json!({"track": t.0, "slot": 4, "plugin": "gain"})));
        app.queue_pick("clap:tried", Some((t, 4)), Box::new(insert));
        assert!(app.bounce_after_picks("Mix.wav".into(), |_| {}));
        let path = std::env::temp_dir().join(format!("soundcraft-pick-command-{}.wav", std::process::id()));
        app.run("file.bounce_mix", json!({"path": path, "start": 0, "end": 64, "replace": true})).unwrap();
        assert!(app.engine.session().track(t).unwrap().mixer.inserts[4].is_some());
        assert_eq!(app.waiting_picks.len(), 1);
        let _ = std::fs::remove_file(path);
    }

    /// Commit waits for a plugin being tried, and then renders the tracks that were chosen.
    #[test]
    fn commit_waits_for_a_plugin_being_tried() {
        let mut app = crate::SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        // (the commit finishes before this returns, however busy the computer is)
        app.work.wait = std::time::Duration::from_secs(60);
        let audio = |t: &&soundcraft_model::Track| t.kind == soundcraft_model::TrackKind::Audio && !t.clips().is_empty();
        let tracks: Vec<_> = app.engine.session().tracks.iter().filter(audio).map(|t| (t.id, t.name.clone())).take(2).collect();
        let count = app.engine.session().tracks.len();
        app.engine.session_mut().edit.selected_tracks = vec![tracks[0].0];
        app.run_after("track.commit", json!({}), Some("clap:tried".into()));
        app.run_tried_picks(|_| true);
        assert_eq!(app.engine.session().tracks.len(), count, "still being tried");
        app.engine.session_mut().edit.selected_tracks = vec![tracks[1].0];
        app.run_tried_picks(|_| false);
        let made: Vec<_> = app.engine.session().tracks.iter().filter(|t| t.name.ends_with(".cm")).map(|t| t.name.clone()).collect();
        assert_eq!(made, [format!("{}.cm", tracks[0].1)]);
    }

    /// A bounce chosen right after a plugin that is still being tried has that plugin in it.
    #[test]
    fn a_render_waits_for_a_plugin_picked_before_it() {
        let mut app = crate::SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        let t = app.engine.session().tracks[0].id;
        let insert = move |app: &mut crate::SoundApp| drop(app.run("mix.insert", json!({"track": t.0, "slot": 4, "plugin": "gain"})));
        app.queue_pick("clap:tried", Some((t, 4)), Box::new(insert));
        let path = std::env::temp_dir().join(format!("soundcraft-pick-first-{}.wav", std::process::id()));
        crate::bounce::start(&mut app, &json!({"path": path, "start": 0, "end": 64}));
        assert!(app.bounce.is_none());
        app.run_tried_picks(|_| false);
        let job = app.bounce.as_ref().expect("the bounce starts once the plugin is in");
        assert!(job.session().track(t).unwrap().mixer.inserts[4].is_some());
    }

    /// A bounce that waits for a pick is under way for everything else: no second one, no other session. Undo cancels it
    /// first, and the pick only after that.
    #[test]
    fn a_bounce_that_waits_can_be_cancelled_and_holds_back_a_second_one() {
        let mut app = crate::SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        let t = app.engine.session().tracks[0].id;
        let insert = move |app: &mut crate::SoundApp| drop(app.run("mix.insert", json!({"track": t.0, "slot": 4, "plugin": "gain"})));
        app.queue_pick("clap:tried", Some((t, 4)), Box::new(insert));
        let params = json!({"path": std::env::temp_dir().join("Waits.wav"), "start": 0, "end": 64});
        assert!(crate::bounce::start(&mut app, &params));
        assert_eq!(app.waiting_bounce().map(|(plugin, _)| plugin), Some("clap:tried"));
        crate::import::start(&mut app, json!({"path": params["path"]}));
        assert!(!app.imports.busy(), "a file the bounce will write was queued for import");
        assert!(!crate::bounce::start(&mut app, &params) && app.waiting_picks.len() == 2);
        assert!(app.run("session.new", json!({})).is_err());
        app.run_chosen("edit.undo", json!({}));
        assert!(app.waiting_bounce().is_none() && app.waiting_picks.len() == 1, "the pick still goes in");
        app.run_tried_picks(|_| false);
        assert!(app.engine.session().track(t).unwrap().mixer.inserts[4].is_some() && app.bounce.is_none());
        assert_ne!(app.ui.status, super::render_waits_note());
    }

    /// A render doesn't go out without a plugin that was picked for it and didn't go in.
    #[test]
    fn a_render_isnt_done_when_the_pick_before_it_fails() {
        let mut app = crate::SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        let t = app.engine.session().tracks[0].id;
        app.queue_pick("clap:tried", Some((t, 4)), Box::new(|app| app.ui.status = "it crashed".into()));
        crate::bounce::start(&mut app, &json!({"path": std::env::temp_dir().join("Fails.wav"), "start": 0, "end": 64}));
        app.run_tried_picks(|_| false);
        assert!(app.bounce.is_none() && app.waiting_picks.is_empty());
        assert!(app.ui.status.contains("it crashed"), "{}", app.ui.status);

        app.queue_pick("clap:tried", Some((t, 4)), Box::new(|_| {}));
        crate::bounce::start(&mut app, &json!({"path": std::env::temp_dir().join("Replaced.wav"), "start": 0, "end": 64}));
        app.pick_tried("gain", Some((t, 4)), move |app| drop(app.run("mix.insert", json!({"track": t.0, "slot": 4, "plugin": "gain"}))));
        app.run_tried_picks(|_| false);
        assert!(app.bounce.is_none(), "another plugin was picked for the slot since");
        assert!(app.engine.session().track(t).unwrap().mixer.inserts[4].is_some());
    }

    /// A knob turned in the old plugin's own window right before a pick goes in is a step of its own: a pick that fails
    /// still holds back the bounce behind it, and one that goes in stays older for Undo than the pick made after it.
    #[test]
    fn a_knob_turned_just_before_a_pick_goes_in_isnt_taken_for_it() {
        for plugin in ["clap:not-there", "gain"] {
            let mut app = crate::SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
            let t = app.engine.session().tracks[0].id;
            app.run("mix.insert", json!({"track": t.0, "slot": 4, "plugin": "compressor"})).unwrap();
            let insert = move |app: &mut crate::SoundApp| {
                if let Err(e) = app.run("mix.insert", json!({"track": t.0, "slot": 4, "plugin": plugin})) {
                    app.ui.status = e;
                }
            };
            app.queue_pick("clap:tried", Some((t, 4)), Box::new(insert));
            if plugin == "gain" {
                app.queue_pick("clap:later", Some((t, 3)), Box::new(|_| {}));
            } else {
                crate::bounce::start(&mut app, &json!({"path": std::env::temp_dir().join("Knob.wav"), "start": 0, "end": 64}));
            }
            let mut edits = vec![(t, 4, "threshold".to_string(), -31.0)];
            app.editor_poll_fixture = Some(Box::new(move |_| (std::mem::take(&mut edits), Vec::new(), Vec::new())));
            let steps = app.engine.undo_history().len();
            app.run_tried_picks(|p| p.plugin == "clap:later");
            if plugin == "gain" {
                assert_eq!(app.engine.undo_history().len(), steps + 2, "the knob and the pick");
                assert!(app.undo_takes_back_pick(), "the later pick is undone first");
            } else {
                assert_eq!(app.engine.undo_history().len(), steps + 1, "the knob's change is kept");
                assert!(app.bounce.is_none() && app.waiting_picks.is_empty(), "a bounce without the plugin picked for it");
            }
        }
    }

    /// Undo from a script can take a track away while a command waits for it, and the next new track gets its id.
    #[test]
    fn a_waiting_render_never_gets_a_later_track() {
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        let new_track = |app: &mut crate::SoundApp| app.run("track.new", json!({"kind": "audio"})).unwrap()["tracks"][0].clone();
        let first = new_track(&mut app);
        app.run_after("track.commit", json!({"tracks": [first]}), Some("clap:tried".into()));
        app.ui.status = "Something else since".into();
        app.run("edit.undo", json!({})).unwrap();
        assert_eq!(app.ui.status, super::taken_back_note(), "it says that the command won't come");
        assert_eq!(new_track(&mut app), first, "the id is used again");
        assert!(app.waiting_picks.is_empty());
    }

    /// A pick is carried out with the folders of whoever made it, whoever has the turn when its plugin is ready.
    #[test]
    fn a_pick_keeps_the_folders_it_was_made_with() {
        use soundcraft_engine::file_access::{AutomationRoots, confine, current};
        let dir = std::env::temp_dir();
        let roots = AutomationRoots::new(&[dir.as_path()], &[dir.as_path()]).unwrap().unwrap();
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        let note = |app: &mut crate::SoundApp| app.ui.status = format!("confined: {}", current().is_some());
        confine(Some(&roots), || app.queue_pick("clap:tried", None, Box::new(note)));
        app.run_tried_picks(|_| false);
        assert_eq!(app.ui.status, "confined: true");
        app.queue_pick("clap:tried", None, Box::new(note));
        confine(Some(&roots), || app.run_tried_picks(|_| false));
        assert_eq!(app.ui.status, "confined: false", "the user's own pick isn't");
    }

    /// The slot got another instance of the plugin it held: that one stays too.
    #[test]
    fn a_pick_leaves_a_plugin_that_was_put_in_anew() {
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        let t = soundcraft_model::TrackId(app.run("track.new", json!({"kind": "audio"})).unwrap()["tracks"][0].as_u64().unwrap());
        let gain = json!({"track": t.0, "slot": 0, "plugin": "gain"});
        app.run("mix.insert", gain.clone()).unwrap();
        let insert = move |app: &mut crate::SoundApp| drop(app.run("mix.insert", json!({"track": t.0, "slot": 0, "plugin": "chorus"})));
        app.queue_pick("clap:tried", Some((t, 0)), Box::new(insert));
        crate::bounce::start(&mut app, &json!({"path": std::env::temp_dir().join("Changed.wav"), "start": 0, "end": 64}));
        app.run("mix.insert_remove", json!({"track": t.0, "slot": 0})).unwrap();
        app.run("mix.insert", gain).unwrap();
        app.run_tried_picks(|_| false);
        assert_eq!(crate::plugin_windows::slot_plugin(&app, (t, 0)).as_deref(), Some("gain"));
        assert!(app.bounce.is_none(), "a bounce without the plugin picked for it");
    }

    /// The window of a plugin that was tried first opens late: not while the user types, and beside another one opened
    /// since, not in its place.
    #[test]
    fn a_late_plugin_window_takes_neither_the_keyboard_nor_another_window() {
        for typing in [true, false] {
            let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            let t = soundcraft_model::TrackId(app.run("track.new", json!({"kind": "audio"})).unwrap()["tracks"][0].as_u64().unwrap());
            app.run("mix.insert", json!({"track": t.0, "slot": 1, "plugin": "gain"})).unwrap();
            let insert = move |app: &mut crate::SoundApp| {
                app.run("mix.insert", json!({"track": t.0, "slot": 0, "plugin": "gain"})).unwrap();
                app.defer_open((t, 0), true, false);
            };
            app.queue_pick("clap:tried", Some((t, 0)), Box::new(insert));
            app.show_plugin_window((t, 1), false);
            app.typing = typing;
            app.run_tried_picks(|_| false);
            app.open_inserted();
            assert!(app.plugin_window_role((t, 1)).is_some(), "the window opened since stays");
            assert_eq!(app.plugin_window_role((t, 0)).is_some(), !typing);
        }
    }

    /// Undo takes back the pick made last, whichever of two is ready first.
    #[test]
    fn two_picks_are_undone_in_the_order_they_were_made() {
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        let t = soundcraft_model::TrackId(app.run("track.new", json!({"kind": "audio"})).unwrap()["tracks"][0].as_u64().unwrap());
        for slot in [0, 1] {
            let insert = move |app: &mut crate::SoundApp| drop(app.run("mix.insert", json!({"track": t.0, "slot": slot, "plugin": "gain"})));
            app.queue_pick(&format!("clap:tried{slot}"), Some((t, slot)), Box::new(insert));
        }
        app.run_tried_picks(|p| p.plugin == "clap:tried1");
        app.run_chosen("edit.undo", json!({}));
        assert!(app.waiting_picks.is_empty() && crate::plugin_windows::slot_plugin(&app, (t, 0)).is_some(), "the later one is taken back");
    }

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
        /// What the knob was before, when the plugin says so.
        before: Option<f32>,
        gestures: Vec<soundcraft_dsp::ParamGesture>,
    }

    impl SlowWindow {
        fn new(turned: &std::sync::Arc<std::sync::atomic::AtomicBool>, edit: (&'static str, f32)) -> Box<Self> {
            Box::new(Self { turned: turned.clone(), edit, report: Vec::new(), before: None, gestures: Vec::new() })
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
                let (id, value) = (self.edit.0.to_string(), self.edit.1);
                self.gestures.extend(self.before.map(|before| soundcraft_dsp::ParamGesture { id, value, before: Some(before), held: false }));
            }
        }
        fn idle(&mut self) -> Vec<(String, f32)> {
            std::mem::take(&mut self.report)
        }
        fn gestures(&mut self) -> Vec<soundcraft_dsp::ParamGesture> {
            std::mem::take(&mut self.gestures)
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

    /// Nor does a freeze render without it.
    #[test]
    fn a_freeze_takes_the_last_edit_of_a_window_still_waiting_for_its_turn() {
        for edited in 0..2 {
            let (mut app, t, _) = app_with_editors();
            let track = soundcraft_model::TrackId(t);
            let player = app.player.as_ref().unwrap();
            let turned = [(); 2].map(|()| std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)));
            for (slot, turned) in turned.iter().enumerate() {
                player.set_editor(track, slot, SlowWindow::new(turned, ("threshold", -12.0)));
            }
            assert!(player.idle().is_empty(), "a frame before any knob is turned");
            turned[edited].store(true, std::sync::atomic::Ordering::Relaxed);
            app.capture_plugin_states_to_freeze(&json!({"tracks": [t], "value": true})).unwrap();
            assert_eq!(knob_of(&app.engine, track, edited, "threshold"), Some(-12.0), "insert {edited}");
        }
    }

    /// Closing the session is the last time its plugins are read: a change in a window still waiting for its turn is
    /// asked about, wherever that window stands in the queue.
    #[test]
    fn closing_asks_about_the_last_edit_of_a_window_still_waiting_for_its_turn() {
        for changed in 0..2 {
            let (mut app, t, _) = app_with_editors();
            let track = soundcraft_model::TrackId(t);
            let player = app.player.as_ref().unwrap();
            let turned = [(); 2].map(|()| std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)));
            for (slot, turned) in turned.iter().enumerate() {
                player.set_editor(track, slot, SlowWindow::new(turned, ("threshold", -12.0)));
            }
            assert!(player.idle().is_empty(), "a frame before any knob is turned");
            app.engine.mark_clean();
            turned[changed].store(true, std::sync::atomic::Ordering::Relaxed);
            assert!(crate::dialogs::ask_to_save(&mut app, "app.quit", &json!({})), "insert {changed}");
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

    /// Gives `state` whenever it is asked; with `None` it is the reader of a plugin that keeps no state.
    struct Gives(Option<Vec<u8>>);

    impl soundcraft_dsp::PluginStateReader for Gives {
        fn save_state(&mut self) -> Option<Vec<u8>> {
            self.0.clone()
        }
        fn has_no_state(&self) -> bool {
            self.0.is_none()
        }
    }

    /// An app, its track, a knob, and what turns the knob to its maximum in the plugin's window. (Boxed: a test has several
    /// at once, which is too much for its stack on Windows.)
    type AppWithAWindow =
        (Box<crate::SoundApp>, soundcraft_model::TrackId, &'static soundcraft_dsp::ParamInfo, std::sync::Arc<std::sync::atomic::AtomicBool>);

    /// An app with one plugin window open, on an effect (slot 0) or an instrument. The session has the knob's minimum
    /// when `held`, else no value. Call [`windows_settle`] before the knob is turned.
    fn app_with_a_window(slot: usize, held: bool, state: Option<Vec<u8>>) -> AppWithAWindow {
        let app = app_with_a_window_only(slot, held);
        app.0.player.as_ref().unwrap().set_state_reader(app.1, slot, Box::new(Gives(state)));
        app
    }

    /// The same for a plugin nothing asks for a state, as a CLAP plugin without the state extension.
    fn app_with_a_window_only(slot: usize, held: bool) -> AppWithAWindow {
        let mut app = Box::new(crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default()));
        let t = app.run("track.new", json!({"name": "Keys", "kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap();
        let track = soundcraft_model::TrackId(t);
        app.run("mix.insert", json!({"track": t, "slot": 0, "plugin": "compressor"})).unwrap();
        let tr = app.engine.session_mut().track_mut(track).unwrap();
        let insert = if slot == 0 { tr.mixer.inserts[0].as_mut() } else { tr.instrument.as_mut() }.unwrap();
        let knob = &soundcraft_dsp::plugin_info(&insert.plugin).unwrap().params[0];
        insert.params.clear();
        if held {
            insert.params.insert(knob.id.into(), knob.min);
        }
        let player = soundcraft_playback::Player::with_generations(app.engine.session_arc(), app.engine.state_generations(), &Default::default());
        let turned = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        player.set_editor(track, slot, SlowWindow::new(&turned, (knob.id, knob.max)));
        app.player = Some(player);
        (app, track, knob, turned)
    }

    /// What a window reports in its first moment isn't the user's: waits until that is over.
    fn windows_settle(apps: &[AppWithAWindow]) {
        let frame = || assert!(apps.iter().all(|(app, ..)| app.player.as_ref().unwrap().idle().is_empty()));
        frame();
        std::thread::sleep(std::time::Duration::from_millis(600));
        frame();
    }

    fn knob_of(engine: &soundcraft_engine::Engine, track: soundcraft_model::TrackId, slot: usize, knob: &str) -> Option<f32> {
        let tr = engine.session().track(track).unwrap();
        let insert = if slot == soundcraft_mix::INSTRUMENT_SLOT { tr.instrument.as_ref() } else { tr.mixer.inserts[slot].as_ref() };
        insert.unwrap().params.get(knob).copied()
    }

    /// A plugin that keeps no state is no warning (#4784), and what was turned in its window is in the session by value:
    /// in a save, in a copy and in what a bounce renders, also when the session had no value for it.
    #[test]
    fn what_was_turned_in_a_plugin_that_keeps_no_state_is_saved_by_value() {
        let dir = tempfile::tempdir().unwrap();
        let instrument = soundcraft_mix::INSTRUMENT_SLOT;
        // The slot, whether its knob is turned, and whether the session has a value for it. The first five plugins say that
        // they keep no state, the others aren't asked.
        let cases = [(0, true, false), (0, true, true), (instrument, false, false), (instrument, true, true), (instrument, true, false)];
        let apps = |&(slot, _, held)| app_with_a_window(slot, held, None);
        let only = |&(slot, _, held)| app_with_a_window_only(slot, held);
        let apps: Vec<_> = (0..2).flat_map(|_| cases.iter().map(apps).chain(cases.iter().map(only))).collect();
        let cases = [cases, cases].concat();
        windows_settle(&apps);
        let mut apps = apps.into_iter();
        let (to_save, to_copy): (Vec<_>, Vec<_>) = (apps.by_ref().take(cases.len()).collect(), apps.collect());
        for (n, ((slot, turn, _), (to_save, to_copy))) in cases.into_iter().zip(to_save.into_iter().zip(to_copy)).enumerate() {
            let path = |name: &str| dir.path().join(format!("{n}-{name}.scraft")).to_string_lossy().into_owned();
            let want = |knob: &soundcraft_dsp::ParamInfo| turn.then_some(knob.max);
            let turn_it = |turned: &std::sync::atomic::AtomicBool| turned.store(turn, std::sync::atomic::Ordering::Relaxed);
            let saved_in = |path: &str, track, knob: &str| {
                let mut opened = soundcraft_engine::Engine::default();
                opened.execute("session.open", &json!({"path": path})).unwrap();
                knob_of(&opened, track, slot, knob)
            };

            // Saved, twice.
            let (mut app, track, knob, turned) = to_save;
            turn_it(&turned);
            let told = [app.run("session.save_as", json!({"path": path("saved")})).unwrap(), app.run("session.save", json!({})).unwrap()];
            assert_eq!(saved_in(&path("saved"), track, knob.id), want(knob), "case {n}: saved");
            assert!(told.iter().all(|told| told["unread_plugins"].is_null()), "case {n}: {told:?}");
            assert!(!app.has_unsaved_changes() && app.unstored_plugins.is_empty(), "case {n}: nothing is left over");

            // In a copy made right away, which changes nothing in the open session, and after a frame.
            let (mut app, track, knob, turned) = to_copy;
            turn_it(&turned);
            for name in ["at once", "a frame later"] {
                let before = knob_of(&app.engine, track, slot, knob.id);
                let told = app.run("session.save_copy", json!({"path": path(name)})).unwrap();
                assert_eq!(saved_in(&path(name), track, knob.id), want(knob), "case {n}: {name}");
                assert!(told["unread_plugins"].is_null(), "case {n}: {told}");
                assert_eq!(knob_of(&app.engine, track, slot, knob.id), before, "case {n}: {name}");
                app.editor_poll_due = true;
                app.apply_editor_edits();
            }
            assert_eq!(knob_of(&app.export_engine(), track, slot, knob.id), want(knob), "case {n}: what a bounce renders");
            let mix = dir.path().join(format!("{n}.wav")).to_string_lossy().into_owned();
            let told = app.run("file.bounce_mix", json!({"path": mix, "start": 0, "end": 64})).unwrap();
            assert!(told["unread_plugins"].is_null(), "case {n}: {told}");
        }
    }

    /// The knob's turn is an edit like one of an effect's: the session has it once the gesture is over, as one undo step.
    /// A command that sets the value afterwards keeps it, and another instrument in the slot has nothing of it.
    #[test]
    fn a_knob_of_an_instrument_without_a_state_is_an_edit_of_the_session() {
        let slot = soundcraft_mix::INSTRUMENT_SLOT;
        let dir = tempfile::tempdir().unwrap();
        let apps = [(); 3].map(|()| app_with_a_window(slot, false, None));
        windows_settle(&apps);
        let [undone, set, replaced] = apps.map(|(mut app, track, knob, turned)| {
            turned.store(true, std::sync::atomic::Ordering::Relaxed);
            let steps = app.engine.undo_history().len();
            app.apply_last_editor_edits();
            (app, track, knob, steps)
        });
        let save = |app: &mut crate::SoundApp, name: &str| {
            let told = app.run("session.save_as", json!({"path": dir.path().join(name).to_string_lossy()})).unwrap();
            assert!(told["unread_plugins"].is_null(), "{name}: {told}");
        };

        let (mut app, track, knob, steps) = undone;
        save(&mut app, "turned.scraft");
        assert_eq!(knob_of(&app.engine, track, slot, knob.id), Some(knob.max));
        assert_eq!(app.engine.undo_history().len(), steps + 1);
        app.run("edit.undo", json!({})).unwrap();
        assert_eq!(knob_of(&app.engine, track, slot, knob.id), None);

        let (mut app, track, knob, _) = set;
        app.run("mix.instrument_param", json!({"track": track.0, "param": knob.id, "value": knob.min})).unwrap();
        save(&mut app, "set.scraft");
        assert_eq!(knob_of(&app.engine, track, slot, knob.id), Some(knob.min));

        let (mut app, track, knob, _) = replaced;
        let plugin = app.engine.session().track(track).unwrap().instrument.as_ref().unwrap().plugin.clone();
        for other in ["drum_synth", plugin.as_str()] {
            app.engine.execute("mix.instrument", &json!({"track": track.0, "plugin": other})).unwrap();
        }
        let fresh = knob_of(&app.engine, track, slot, knob.id);
        save(&mut app, "replaced.scraft");
        assert_eq!(knob_of(&app.engine, track, slot, knob.id), fresh);
    }

    /// Undo is to give the instrument the value from before the turn, and it has the new one from its window already: it
    /// is told what that was as the edit is stored. One that the session held before, or a state has, needs none of it.
    #[test]
    fn an_instrument_without_a_state_is_told_what_a_knob_was() {
        let slot = soundcraft_mix::INSTRUMENT_SLOT;
        let cases = [(false, None), (true, None), (false, Some(vec![7]))];
        let apps: Vec<_> = cases.iter().map(|(held, state)| app_with_a_window(slot, *held, state.clone())).collect();
        for (app, track, knob, turned) in &apps {
            let mut window = SlowWindow::new(turned, (knob.id, knob.max));
            window.before = Some(knob.default);
            app.player.as_ref().unwrap().set_editor(*track, slot, window);
        }
        windows_settle(&apps);
        for ((held, state), (mut app, track, knob, turned)) in cases.into_iter().zip(apps) {
            turned.store(true, std::sync::atomic::Ordering::Relaxed);
            app.apply_last_editor_edits();
            app.capture_plugin_states();
            let told = if held || state.is_some() { vec![] } else { vec![(track, slot, knob.id, knob.default)] };
            assert_eq!(app.told_own, told, "held {held}, state {state:?}");
            assert!(app.turned_from.is_empty());
            if !told.is_empty() {
                app.run("edit.undo", json!({})).unwrap();
                assert_eq!(app.given_own, [(track, slot, knob.id)]);
            }
        }
    }

    /// An instrument's state has what was turned in its window: the session holds no value beside it, which would go
    /// over a preset picked there later.
    #[test]
    fn a_knob_of_an_instrument_with_a_state_stays_in_the_state() {
        let slot = soundcraft_mix::INSTRUMENT_SLOT;
        let app = [app_with_a_window(slot, false, Some(vec![7]))];
        windows_settle(&app);
        let [(mut app, track, knob, turned)] = app;
        turned.store(true, std::sync::atomic::Ordering::Relaxed);
        app.take_editor_edits_for_export();
        assert_eq!(knob_of(&app.export_engine(), track, slot, knob.id), None, "in a copy");
        app.capture_plugin_states();
        app.apply_last_editor_edits();
        app.capture_plugin_states();
        assert_eq!(knob_of(&app.engine, track, slot, knob.id), None);
        assert!(app.unheld_instrument_edits.is_empty() && app.editor_instrument_params.is_empty());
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

    /// A plugin editor that can't open while `.0` is set.
    struct Stuck(std::sync::Arc<std::sync::atomic::AtomicBool>, bool);

    impl soundcraft_dsp::PluginEditor for Stuck {
        fn open(&mut self) -> Result<(), String> {
            if self.0.load(std::sync::atomic::Ordering::Relaxed) {
                return Err("no room on this screen".into());
            }
            self.1 = true;
            Ok(())
        }
        fn close(&mut self) {
            self.1 = false;
        }
        fn is_open(&self) -> bool {
            self.1
        }
        fn idle(&mut self) -> Vec<(String, f32)> {
            Vec::new()
        }
    }

    /// A plugin that only says it has no view once it is asked for one.
    struct NoView(bool);

    impl soundcraft_dsp::PluginEditor for NoView {
        fn open(&mut self) -> Result<(), String> {
            self.0 = true;
            Err("it has no view".into())
        }
        fn close(&mut self) {}
        fn is_open(&self) -> bool {
            false
        }
        fn has_window(&self) -> bool {
            !self.0
        }
        fn idle(&mut self) -> Vec<(String, f32)> {
            Vec::new()
        }
    }

    #[test]
    fn window_plugin_says_what_became_of_the_plugins_own_editor() {
        use std::sync::atomic::Ordering::Relaxed;
        let (mut app, t, open) = app_with_editors();
        let track = soundcraft_model::TrackId(t);
        app.run("mix.insert", json!({"track": t, "slot": 2, "plugin": "compressor"})).unwrap();
        let ask = |app: &mut crate::SoundApp, slot: usize| {
            let r = app.run("window.plugin", json!({"track": t, "slot": slot, "keep": true})).unwrap();
            (r["editor"].as_str().unwrap_or("missing").to_string(), r["editor_reason"].as_str().map(str::to_string))
        };
        assert_eq!(ask(&mut app, 2).0, "none", "a built-in effect never gets an editor, so there is none to wait for");
        ask(&mut app, 0);
        let insert = |app: &mut crate::SoundApp, slot: usize, plugin: &str| {
            app.engine.session_mut().tracks[0].mixer.inserts[slot].as_mut().unwrap().plugin = plugin.into();
        };
        insert(&mut app, 0, "au:no.such.plugin");
        assert_eq!(app.editor_report((track, 0)).0, "pending", "the player hasn't taken the new insert yet");
        insert(&mut app, 0, "compressor");
        assert_eq!(app.editor_report((track, 0)).0, "none", "the player still holds the replaced plugin's editor");
        let player = soundcraft_playback::Player::new(std::sync::Arc::new(app.engine.session().clone()));
        player.set_editor(track, 0, Box::new(Editor(open[0].clone())));
        app.player = Some(player);
        (app.last_rev, app.last_gen_count) = (app.engine.revision, app.engine.state_generation_count());
        app.open_inserted();
        assert_eq!(ask(&mut app, 0), ("open".into(), None));
        open[0].store(false, Relaxed);
        assert_eq!(ask(&mut app, 0), ("closed".into(), None), "the user closed it");

        let (editor, reason) = ask(&mut app, 2);
        assert_eq!(editor, "none", "a built-in effect has no editor of its own");
        assert!(reason.unwrap().contains("no editor"));

        let stuck = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        app.player.as_ref().unwrap().set_editor(track, 1, Box::new(Stuck(stuck.clone(), false)));
        assert_eq!(ask(&mut app, 1), ("failed".into(), Some("no room on this screen".into())));
        assert_eq!(ask(&mut app, 1).0, "failed", "asking again still says why it isn't there");
        stuck.store(false, Relaxed);
        app.player.as_ref().unwrap().open_editor(track, 1).unwrap();
        assert_eq!(ask(&mut app, 1), ("open".into(), None));
        app.player.as_ref().unwrap().close_editor(track, 1);
        assert_eq!(ask(&mut app, 1), ("closed".into(), None), "the old failure is forgotten once it opened");

        app.run("window.plugin_close", json!({"track": t, "slot": 1})).unwrap();
        app.player.as_ref().unwrap().set_state_refused(track, 1);
        assert_eq!(ask(&mut app, 1).0, "held");
        stuck.store(true, Relaxed);
        app.player.as_ref().unwrap().open_editor(track, 1).unwrap_err();
        let (editor, reason) = ask(&mut app, 1);
        assert_eq!(editor, "held", "a failed try doesn't lift the hold");
        assert!(reason.unwrap().contains("no room on this screen"), "and the reply says why it failed");

        let player = app.player.as_ref().unwrap();
        player.set_editor(track, 1, Box::new(NoView(false)));
        player.open_editor(track, 1).unwrap_err();
        let (editor, reason) = ask(&mut app, 1);
        assert_eq!(editor, "held", "having no view doesn't lift the hold either");
        assert!(reason.unwrap().contains("it has no view"));

        app.engine.session_mut().tracks[0].mixer.inserts[2].as_mut().unwrap().plugin = "au:no.such.plugin".into();
        assert_eq!(app.editor_report((track, 2)).0, "unavailable", "a hosted plugin that didn't load");
        app.player = None;
        assert_eq!(ask(&mut app, 0).0, "unavailable");
    }

    /// A drag in SoundCraft's own sliders and a knob in an instrument's window both reach the plugin
    /// before the next block, so Undo and Redo have to as well.
    #[test]
    fn undo_and_redo_show_the_value_that_is_back_to_the_plugin() {
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"name": "Keys", "kind": "instrument", "instrument": "subtractive_synth"})).unwrap();
        app.run("mix.insert", json!({"track": "Keys", "slot": 0, "plugin": "gain", "params": {"gain": -3.0}})).unwrap();
        app.run("mix.instrument_param", json!({"track": "Keys", "param": "cutoff", "value": 40.0})).unwrap();
        let (track, instrument) = (app.engine.session().tracks[0].id, soundcraft_mix::INSTRUMENT_SLOT);
        app.edit_insert_param(track, 0, "gain", -9.0, "drag", true).unwrap();
        app.engine.end_merge();
        app.run("mix.instrument_param", json!({"track": "Keys", "param": "cutoff", "value": 60.0})).unwrap();
        for (command, slot, param, back) in [
            ("edit.undo", instrument, "cutoff", 40.0),
            ("edit.undo", 0, "gain", -3.0),
            ("edit.redo", 0, "gain", -9.0),
            ("edit.redo", instrument, "cutoff", 60.0),
        ] {
            app.editor_corrections = Some(Vec::new());
            app.run(command, json!({})).unwrap();
            assert_eq!(app.editor_corrections.as_deref(), Some(&[(track, slot, param.to_string(), back)][..]), "{command}: only {param}");
        }
    }

    /// Undo of the first move of a knob leaves no value to show: the plugin is given its own again, and
    /// only for that parameter.
    #[test]
    fn undo_of_a_first_move_gives_the_plugin_its_own_value() {
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({"name": "A"})).unwrap();
        app.run("mix.insert", json!({"track": "A", "slot": 0, "plugin": "gain"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        let stored = |app: &crate::SoundApp| app.engine.session().tracks[0].mixer.inserts[0].as_ref().unwrap().params.contains_key("gain");
        // A built-in plugin stores all its values from the start; one of someone else's stores none.
        app.engine.session_mut().tracks[0].mixer.inserts[0].as_mut().unwrap().params.clear();
        app.edit_insert_param(track, 0, "gain", -9.0, "drag", true).unwrap();
        app.engine.end_merge();
        assert!(stored(&app) && app.given_own.is_empty());
        app.run("edit.undo", json!({})).unwrap();
        assert!(!stored(&app));
        assert_eq!(app.given_own, [(track, 0, "gain")]);
        app.run("edit.redo", json!({})).unwrap();
        assert_eq!(app.given_own.len(), 1, "Redo has a value to show");
    }

    /// An instrument whose editor reports back the value Undo gave it (rounded, maybe) made no edit:
    /// stored as one, it would be a new undo step and take Redo away. A later move of the knob is an edit.
    #[test]
    fn an_instrument_reporting_what_undo_gave_it_keeps_redo() {
        for (reported, with_state) in [(40.0, false), (40.000_01, false), (40.0, true), (40.000_01, true)] {
            let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.run("track.new", json!({"name": "Keys", "kind": "instrument", "instrument": "subtractive_synth"})).unwrap();
            for cutoff in [40.0, 60.0] {
                app.run("mix.instrument_param", json!({"track": "Keys", "param": "cutoff", "value": cutoff})).unwrap();
            }
            let (track, slot) = (app.engine.session().tracks[0].id, soundcraft_mix::INSTRUMENT_SLOT);
            app.editor_corrections = Some(Vec::new());
            app.run("edit.undo", json!({})).unwrap();
            let report = |app: &mut crate::SoundApp, value: f32| {
                let states = if with_state { vec![(track, slot, value.to_le_bytes().to_vec())] } else { Vec::new() };
                app.store_editor_changes(vec![(track, slot, "cutoff".to_string(), value)], states);
                app.persist_queued_instrument_params(&[track]);
                app.engine.session().tracks[0].instrument.as_ref().unwrap().params["cutoff"]
            };
            assert_eq!(report(&mut app, reported), 40.0);
            assert!(app.engine.redo_label().is_some(), "{reported} reported, state {with_state}: Redo is still there");
            app.advance_test_clock(std::time::Duration::from_secs(1));
            assert_eq!(report(&mut app, 50.0), 50.0, "the user's own move is stored");
        }
    }

    /// A saved and reopened song with Apple's unit `id` in insert A, which played with `value` stored for `param`.
    #[cfg(target_os = "macos")]
    fn reopened_with_apple_unit(dir: &std::path::Path, id: &str, param: &str, value: f32) -> crate::SoundApp {
        let mut e = soundcraft_engine::Engine::default();
        e.execute("track.new", &json!({"name": "A", "format": "stereo"})).unwrap();
        e.execute("mix.insert", &json!({"track": "A", "slot": "a", "plugin": id, "params": {param: value}})).unwrap();
        e.execute("session.save_as", &json!({"path": dir.join("song.scraft").to_string_lossy()})).unwrap();
        let player = soundcraft_playback::Player::with_generations(e.session_arc(), e.state_generations(), &Default::default());
        let mut app = crate::SoundApp::new(e, Some(player), crate::Services::default());
        play_save_reopen(&mut app, dir);
        app
    }

    #[cfg(target_os = "macos")]
    fn play_a_moment(app: &crate::SoundApp) {
        let p = app.player.as_ref().unwrap();
        p.update_session(app.engine.session_arc(), app.engine.state_generations());
        p.play(0, None, None);
        std::thread::sleep(std::time::Duration::from_millis(400));
        p.stop();
        std::thread::sleep(std::time::Duration::from_millis(100));
    }

    #[cfg(target_os = "macos")]
    fn play_save_reopen(app: &mut crate::SoundApp, dir: &std::path::Path) {
        play_a_moment(app);
        app.run("session.save", json!({})).unwrap();
        app.run("session.open", json!({"path": dir.join("song.scraft").to_string_lossy()})).unwrap();
        app.player.as_ref().unwrap().update_session(app.engine.session_arc(), app.engine.state_generations());
    }

    /// The value the playing unit has, read from its settings.
    #[cfg(target_os = "macos")]
    fn unit_has(app: &crate::SoundApp, id: &str, param: &str) -> f32 {
        let mut unit = soundcraft_au_host::create(id).unwrap();
        assert!(unit.load_state(&app.player.as_ref().unwrap().capture_states()[0].2));
        unit.editor().unwrap().param(param).unwrap().round()
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_value_an_apple_unit_resets_is_back_after_opening() {
        let (id, param, dir) = ("au:aufx:tmpt:appl", "24", tempfile::tempdir().unwrap());
        let app = reopened_with_apple_unit(dir.path(), id, param, 0.0);
        play_a_moment(&app);
        assert_eq!(unit_has(&app, id, param), 0.0);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn undo_while_stopped_reaches_an_apple_unit() {
        let (id, param) = ("au:aufx:lpas:appl", "0");
        let seen = [false, true].map(|played_first| {
            let dir = tempfile::tempdir().unwrap();
            let mut app = reopened_with_apple_unit(dir.path(), id, param, 500.0);
            if played_first {
                play_a_moment(&app);
            }
            let track = app.engine.session().tracks[0].id;
            app.edit_insert_param(track, 0, param, 5000.0, "drag", true).unwrap();
            app.engine.end_merge();
            app.run("edit.undo", json!({})).unwrap();
            play_a_moment(&app);
            let after_undo = unit_has(&app, id, param);
            play_save_reopen(&mut app, dir.path());
            play_a_moment(&app);
            assert_eq!(app.engine.session().tracks[0].mixer.inserts[0].as_ref().unwrap().params[param], 500.0);
            (played_first, after_undo, unit_has(&app, id, param))
        });
        assert_eq!(seen, [(false, 500.0, 500.0), (true, 500.0, 500.0)], "(played first, after Undo and Play, after opening again)");
    }
}
