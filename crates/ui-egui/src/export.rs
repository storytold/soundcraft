//! File exports overlay existing live-state captures on a detached document.
//! Only captures for the current live slot generation are carried into an export.
use crate::SoundApp;
use serde_json::json;
use soundcraft_engine::{Engine, io::BOUNCE_STEMS_ID};
use soundcraft_model::TrackId;

pub(crate) fn is_detached(id: &str) -> bool {
    matches!(id, "file.bounce_mix" | BOUNCE_STEMS_ID | "session.save_copy")
}

impl SoundApp {
    pub(crate) fn export_engine(&self) -> Engine {
        #[cfg(test)]
        if let Some(states) = &self.captured_states_for_test {
            let states = current_states(&self.engine, states.clone(), |track, slot| {
                self.captured_generation_for_test.filter(|&(t, s, _)| t == track && s == slot).map(|(_, _, generation)| generation)
            });
            return detached_engine(&self.engine, states);
        }
        let states = self.player.as_ref().map_or_else(Vec::new, |player| {
            current_states(&self.engine, player.capture_states(), |track, slot| player.state_generation(track, slot))
        });
        detached_engine(&self.engine, states)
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
