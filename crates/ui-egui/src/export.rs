//! File exports overlay existing live-state captures on a detached document.
//! Only captures for the current live slot generation are carried into an export.
use crate::SoundApp;
use serde_json::{Map, Value, json};
use soundcraft_engine::{Engine, io::BOUNCE_STEMS_ID};
use soundcraft_model::TrackId;

pub(crate) fn is_detached(id: &str) -> bool {
    matches!(id, "file.bounce_mix" | BOUNCE_STEMS_ID | "session.save_copy")
}

impl SoundApp {
    pub(crate) fn export_engine(&self) -> Engine {
        let states = self.export_states();
        let mut copy = detached_engine(&self.engine, states);
        self.overlay_held_params(&mut copy);
        copy
    }

    // The plugin state alone does not include parameters still held by the session: these
    // override the state on load. Overlay pending editor values on the copy, not the live
    // session, and use the same generation/value check as a normal save.
    fn overlay_held_params(&self, copy: &mut Engine) {
        let mut held: Vec<(TrackId, Map<String, Value>)> = Vec::new();
        for entry in self.editor_instrument_params.iter().filter(|entry| self.queued_param_matches_session(entry)) {
            let value = (entry.param.clone(), json!(entry.value));
            match held.iter_mut().find(|(track, _)| *track == entry.track) {
                Some((_, values)) => values.extend([value]),
                None => held.push((entry.track, Map::from_iter([value]))),
            }
        }
        // One write per track, as a normal save makes: every write copies the session.
        for (track, values) in held {
            let mut write =
                |values: &Map<String, Value>| copy.execute("mix.insert_params", &json!({"track": track.0, "slot": "instrument", "params": values}));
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

    fn export_states(&self) -> soundcraft_playback::PluginStates {
        #[cfg(test)]
        if let Some(states) = &self.captured_states_for_test {
            return current_states(&self.engine, states.clone(), |track, slot| {
                self.captured_generation_for_test.filter(|&(t, s, _)| t == track && s == slot).map(|(_, _, generation)| generation)
            });
        }
        self.player
            .as_ref()
            .map_or_else(Vec::new, |player| current_states(&self.engine, player.capture_states(), |track, slot| player.state_generation(track, slot)))
    }

    /// An edit made in a plugin's editor since the last poll is taken before a copy is made, as
    /// for any other save: the copy would otherwise hold the newer state under an older queued
    /// value. The poll is the one the frame makes anyway. Without a player there is nothing to
    /// read, and the queued values stay queued.
    pub(crate) fn take_editor_edits_for_export(&mut self) {
        #[cfg(test)]
        let polling = self.player.is_some() || self.editor_poll_fixture.is_some();
        #[cfg(not(test))]
        let polling = self.player.is_some();
        if polling {
            self.editor_poll_due = true;
            self.apply_editor_edits();
        }
    }

    pub(crate) fn run_detached_export(&mut self, id: &str, params: &serde_json::Value) -> Result<serde_json::Value, String> {
        self.take_editor_edits_for_export();
        let result = self.export_engine().execute(id, params).map_err(|error| error.to_string());
        if let Err(error) = &result {
            self.ui.status = crate::localization::error_text(error);
            log::warn!("{id}: {error}");
        }
        result
    }
}

// Compare against the open engine: the detached copy starts with fresh generations.
fn current_states(
    engine: &Engine,
    mut states: soundcraft_playback::PluginStates,
    generation: impl Fn(TrackId, usize) -> Option<u64>,
) -> soundcraft_playback::PluginStates {
    states.retain(|&(track, slot, _)| generation(track, slot).is_none_or(|g| g == engine.state_generation(track, slot)));
    states
}

fn detached_engine(original: &Engine, states: Vec<(TrackId, usize, Vec<u8>)>) -> Engine {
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
            continue;
        }
        let slot = if slot == soundcraft_mix::INSTRUMENT_SLOT { json!("instrument") } else { json!(slot) };
        if let Err(error) = copy.execute("mix.insert_state", &json!({"track": track.0, "slot": slot, "state": soundcraft_model::b64::encode(&bytes)}))
        {
            log::warn!("export: live plug-in state skipped; retaining saved state: {error}");
        }
    }
    copy
}

#[cfg(test)]
mod tests;
