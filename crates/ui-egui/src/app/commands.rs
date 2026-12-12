use super::{SoundApp, Value, bounce, menus};
use soundcraft_engine::Engine;

impl SoundApp {
    /// Run a command; errors go to the status line. Returns the result.
    pub fn run(&mut self, id: &str, params: Value) -> Result<Value, String> {
        let _language = crate::localization::enter(self.ui.language);
        if matches!(id, "session.new" | "session.open" | "session.close" | "session.revert") && bounce::refuses_session_switch(self) {
            return Err(self.ui.status.clone());
        }
        if let Some(r) = menus::run_ui_command(self, id, &params) {
            return r;
        }
        if id == "session.save_copy" {
            let states = self.player.as_ref().map(|player| player.capture_states_for_session(self.engine.session())).unwrap_or_default();
            let output = copy_with_plugin_states(&self.engine, &params, states);
            if let Err(e) = &output {
                self.ui.status = crate::localization::error_text(e);
                log::warn!("{id}: {e}");
            }
            return output;
        }
        let saves_live_document = matches!(id, "session.save" | "session.save_as");
        if saves_live_document || id == "session.save_template" || id.starts_with("file.bounce") || id == "track.save_preset" {
            // Third-party plugins keep state the session can't see: store it first.
            self.capture_plugin_states();
        }
        let replacing = matches!(id, "session.new" | "session.open" | "session.close" | "session.revert");
        match self.engine.execute(id, &params) {
            Ok(v) => {
                if replacing {
                    // Note indices and gestures belong to the old session's clips (#443).
                    self.document_replaced();
                }
                if replacing || (saves_live_document && !self.engine.is_dirty()) {
                    self.release_autosave(false);
                }
                if id == "app.quit" {
                    self.quit_requested = true;
                }
                if id == "options.scrolling" {
                    // Re-selecting a scrolling mode resumes the playhead follow.
                    self.edit_layout.follow_hold = false;
                }
                if id == "view.zoom_toggle_cancel" && v["canceled"] == true {
                    self.edit_layout.forget_zoom_back();
                }
                if matches!(id, "edit.undo" | "edit.redo") {
                    self.dialogs.history_moved();
                }
                if id == "track.clear_clip_indicators" {
                    self.meters.values_mut().chain([&mut self.main_meter]).for_each(|m| m.clip = false);
                }
                Ok(v)
            }
            Err(e) => {
                self.ui.status = crate::localization::error_text(&e.to_string());
                log::warn!("{id}: {e}");
                Err(e.to_string())
            }
        }
    }
}

fn copy_with_plugin_states(original: &Engine, params: &Value, states: soundcraft_playback::PluginStates) -> Result<Value, String> {
    use serde_json::json;
    let mut snapshot = Engine::new(original.session().clone());
    snapshot.path = original.path.clone();
    for (track, slot, bytes) in states {
        let slot = if slot == soundcraft_mix::INSTRUMENT_SLOT { json!("instrument") } else { json!(slot) };
        snapshot
            .execute("mix.insert_state", &json!({"track": track.0, "slot": slot, "state": soundcraft_model::b64::encode(&bytes)}))
            .map_err(|e| e.to_string())?;
    }
    snapshot.execute("session.save_copy", params).map_err(|e| e.to_string())
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::copy_with_plugin_states;
    use serde_json::json;
    use soundcraft_engine::Engine;
    use std::sync::Arc;

    #[test]
    fn successful_and_rejected_copy_do_not_dirty_the_open_session_or_store_plugin_state_in_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut e = Engine::default();
        e.execute("track.new", &json!({})).unwrap();
        let track = e.session().tracks[0].id;
        e.execute("mix.insert", &json!({"track": track.0, "slot": 0, "plugin": "gain"})).unwrap();
        let live = dir.path().join("Live.scraft");
        e.execute("session.save", &json!({"path": live})).unwrap();
        let before = e.session_arc();
        let revision = e.revision;
        let journal = e.journal.clone();
        let undo = e.can_undo();
        let copy = dir.path().join("Copy.scraft");
        let bytes = b"captured live settings".to_vec();
        let states = || vec![(track, 0, bytes.clone())];
        copy_with_plugin_states(&e, &json!({"path": copy}), states()).unwrap();
        assert!(copy_with_plugin_states(&e, &json!({"path": copy}), states()).is_err());

        assert!(Arc::ptr_eq(&before, &e.session_arc()));
        assert_eq!(revision, e.revision);
        assert_eq!(journal, e.journal);
        assert_eq!(undo, e.can_undo());
        assert!(!e.is_dirty());
        assert_eq!(e.path.as_deref(), live.to_str());
        assert!(e.session().track(track).unwrap().mixer.inserts[0].as_ref().unwrap().state_bytes().is_none());
        let mut reopened = Engine::default();
        soundcraft_engine::io::open_session(&mut reopened, &copy).unwrap();
        let actual = reopened.session().track(track).unwrap().mixer.inserts[0].as_ref().unwrap().state_bytes().unwrap();
        assert_eq!(bytes, actual);
    }
}
