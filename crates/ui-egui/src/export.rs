//! File exports overlay existing live-state captures on a detached document.
//! Only captures for the current live slot generation are carried into an export.
use crate::SoundApp;
use serde_json::{Map, Value, json};
use soundcraft_engine::{Engine, io::BOUNCE_STEMS_ID};
use soundcraft_model::TrackId;

pub(crate) fn is_detached(id: &str) -> bool {
    matches!(id, "file.bounce_mix" | BOUNCE_STEMS_ID | "session.save_copy")
}

pub(crate) struct PendingEdit {
    pub(crate) edit: soundcraft_playback::EditorEdit,
    generation: u64,
    held: Option<f32>,
}

impl PendingEdit {
    pub(crate) fn current(&self, app: &SoundApp) -> bool {
        let (track, slot, ref param, _) = self.edit;
        self.generation == app.engine.state_generation(track, slot)
            && app.live_generation(track, slot).is_none_or(|g| g == self.generation)
            && self.held == held_value(&app.engine, track, slot, param)
    }
}

fn held_value(engine: &Engine, track: TrackId, slot: usize, param: &str) -> Option<f32> {
    let tr = engine.session().track(track)?;
    let insert = if slot == soundcraft_mix::INSTRUMENT_SLOT { tr.instrument.as_ref()? } else { tr.mixer.inserts.get(slot)?.as_ref()? };
    insert.params.get(param).copied()
}

impl SoundApp {
    fn editor_reports_for_export(&mut self) -> Vec<soundcraft_playback::EditorEdit> {
        #[cfg(test)]
        if let Some(poll) = self.editor_poll_fixture.as_mut() {
            return poll(&mut Vec::new()).0;
        }
        self.player.as_ref().map_or_else(Vec::new, |p| {
            p.service_every_window();
            p.idle()
        })
    }

    // idle drains native reports. Keep them until the normal poll can run the gesture
    // scheduler and update the open document, even if this export fails or is cancelled.
    pub(crate) fn take_editor_edits_for_export(&mut self) {
        let reports = self.editor_reports_for_export();
        for edit in reports {
            let (track, slot, ref param, value) = edit;
            let generation = self.engine.state_generation(track, slot);
            if !value.is_finite() || self.live_generation(track, slot).is_some_and(|g| g != generation) {
                continue;
            }
            let held = held_value(&self.engine, track, slot, param);
            self.export_edits.push(PendingEdit { edit, generation, held });
            self.editor_poll_due = true;
        }
    }

    pub(crate) fn take_export_edits(&mut self) -> Vec<soundcraft_playback::EditorEdit> {
        std::mem::take(&mut self.export_edits).into_iter().filter(|e| e.current(self)).map(|e| e.edit).collect()
    }

    #[cfg(test)]
    pub(crate) fn export_engine(&mut self) -> Engine {
        self.export_engine_checked().0
    }

    /// The engine an export runs on, and the slots whose live state it doesn't hold: their instance failed to give it,
    /// or it couldn't be stored.
    pub(crate) fn export_engine_checked(&mut self) -> (Engine, Vec<(TrackId, usize)>) {
        let (states, mut unread) = self.export_states();
        // The copy knows nothing of the live plugins, so it is told whose sound is still the frozen one.
        let same_sound = |t, slot, state: &[u8]| self.engine.plugin_state_keeps_freeze(t, slot, state, !self.untouched(t, slot));
        // The copy sounds as the live plugins do: what their states hold is not sent on top of them.
        let played = |t, slot| self.player.as_ref().map(|p| p.captured_values(t, slot)).unwrap_or_default();
        let own = |t, slot| self.player.as_ref().map(|p| p.captured_own(t, slot)).unwrap_or_default();
        let (mut copy, refused) = detached_engine(&self.engine, states, same_sound, played, own);
        unread.extend(refused);
        let mut instruments = Vec::new();
        for report in self.export_edits.iter().filter(|e| e.current(self)) {
            let (track, slot, ref param, value) = report.edit;
            if slot == soundcraft_mix::INSTRUMENT_SLOT {
                instruments.extend(self.editor_instrument_param(track, param.clone(), value));
            } else if held_value(&copy, track, slot, param) != Some(value) && !self.linked_echoes.is_echo(&(track, slot, param.clone()), value) {
                if self.untouched(track, slot) {
                    copy.keep_freeze_of(track, slot);
                }
                if let Err(error) = copy.execute("mix.insert_param", &json!({"track":track.0,"slot":slot,"param":param,"value":value})) {
                    log::warn!("export: editor value skipped: {error}");
                }
            }
        }
        self.overlay_held_params(&mut copy, &instruments);
        (copy, unread)
    }

    // The plugin state alone does not include parameters still held by the session: these
    // override the state on load. Overlay pending editor values on the copy, not the live
    // session, and use the same generation/value check as a normal save.
    fn overlay_held_params(&self, copy: &mut Engine, fresh: &[crate::QueuedInstrumentParam]) {
        let mut held: Vec<(TrackId, Map<String, Value>)> = Vec::new();
        for entry in self.editor_instrument_params.iter().chain(fresh).filter(|entry| self.queued_param_matches_session(entry)) {
            let value = (entry.param.clone(), json!(entry.value));
            match held.iter_mut().find(|(track, _)| *track == entry.track) {
                Some((_, values)) => values.extend([value]),
                None => held.push((entry.track, Map::from_iter([value]))),
            }
        }
        // One write per track, as a normal save makes: every write copies the session.
        for (track, values) in held {
            let mut write = |values: &Map<String, Value>| {
                if self.untouched(track, soundcraft_mix::INSTRUMENT_SLOT) {
                    copy.keep_freeze_of(track, soundcraft_mix::INSTRUMENT_SLOT);
                }
                copy.execute("mix.insert_params", &json!({"track": track.0, "slot": "instrument", "params": values}))
            };
            if write(&values).is_ok() {
                continue;
            }
            // One refused value must not drop the track's others.
            for value in values {
                if let Err(error) = write(&Map::from_iter([value])) {
                    log::warn!("export: held instrument value skipped; retaining saved value: {error}");
                }
            }
        }
    }

    /// The live plugins' states as a deliberate render or copy of the session stores them (a plain read of each
    /// live instance), and the slots whose instance failed to give one.
    fn export_states(&mut self) -> (soundcraft_playback::PluginStates, Vec<(TrackId, usize)>) {
        #[cfg(test)]
        if let Some(states) = &self.captured_states_for_test {
            // (the captures of a test, by the same rule as those of the live plugins)
            let made_for = |track, slot| self.captured_generation_for_test.filter(|&(t, s, _)| t == track && s == slot).map(|(_, _, g)| g);
            let mut states = states.clone();
            states.retain(|&(t, s, _)| crate::app::is_current(&self.engine, (t, s), made_for(t, s)));
            return (states, Vec::new());
        }
        let slots = self.player.as_ref().map(soundcraft_playback::Player::state_slots).unwrap_or_default();
        self.read_plugin_states(&slots, false)
    }

    pub(crate) fn run_detached_export(&mut self, id: &str, params: &serde_json::Value) -> Result<serde_json::Value, String> {
        let status_before = self.ui.status.clone();
        self.take_editor_edits_for_export();
        let (mut exporter, unread) = self.export_engine_checked();
        exporter.keep_saved_copy();
        let mut result = exporter.execute(id, params).map_err(|error| error.to_string());
        // A copy that failed can have written audio too.
        soundcraft_engine::io::follow_saved_copy(&mut self.engine, &mut exporter);
        match &mut result {
            Ok(reply) => {
                // (a copy that had to link an import's lost original says so)
                self.say_warning(id, reply);
                crate::bounce::explain_what_is_missing(self, id, reply);
                self.report_settings_not_saved(id, &unread, reply);
                self.tell_unasked_settings(id, &status_before, reply);
            }
            Err(error) => {
                self.unasked.clear();
                self.ui.say(crate::localization::error_text(error));
                log::warn!("{id}: {error}");
            }
        }
        result
    }
}

/// Values of a plugin's parameters as `mix.insert_state` takes them.
pub(crate) fn by_id(values: Vec<(&'static str, f32)>) -> Map<String, Value> {
    values.into_iter().map(|(id, v)| (id.to_string(), json!(v))).collect()
}

/// A copy of `original` with `states` stored in it, and the slots whose state couldn't be stored. `same_sound` says
/// whether a state is only the settings a freeze was made with, maybe written differently. `played` gives the stored values
/// the instance in a slot had played with when its state was read, and `own` its own ones of what automation drove.
fn detached_engine(
    original: &Engine,
    states: Vec<(TrackId, usize, Vec<u8>)>,
    same_sound: impl Fn(TrackId, usize, &[u8]) -> bool,
    played: impl Fn(TrackId, usize) -> Vec<(&'static str, f32)>,
    own: impl Fn(TrackId, usize) -> Vec<(&'static str, f32)>,
) -> (Engine, Vec<(TrackId, usize)>) {
    let mut refused = Vec::new();
    let mut copy = Engine::new(original.session().clone());
    copy.path = original.path.clone();
    #[cfg(any(unix, windows))]
    {
        copy.media_catalog = original.media_catalog.clone();
        copy.catalog_index.clone_from(&original.catalog_index);
        copy.defer_catalog = original.defer_catalog;
    }
    for (track, slot, bytes) in states {
        if bytes.len() > soundcraft_model::b64::MAX_DECODED_BYTES {
            log::warn!("export: oversized live plug-in state skipped; retaining saved state");
            refused.push((track, slot));
            continue;
        }
        if same_sound(track, slot, &bytes) {
            copy.keep_freeze_of(track, slot);
        }
        let key = (track, slot);
        let (values, own) = (by_id(played(track, slot)), by_id(own(track, slot)));
        let generation = copy.state_generation(track, slot);
        let slot = if slot == soundcraft_mix::INSTRUMENT_SLOT { json!("instrument") } else { json!(slot) };
        let state = soundcraft_model::b64::encode(&bytes);
        if let Err(error) = copy.execute(
            "mix.insert_state",
            &json!({"track": track.0, "slot": slot, "state": state, "generation": generation, "values": values, "own": own}),
        ) {
            log::warn!("export: live plug-in state skipped; retaining saved state: {error}");
            refused.push(key);
        }
    }
    (copy, refused)
}

#[cfg(test)]
mod tests;
