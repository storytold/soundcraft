use super::{SoundApp, Value, bounce, menus, midi_editor};

impl SoundApp {
    /// Run a command; errors go to the status line. Returns the result.
    pub fn run(&mut self, id: &str, mut params: Value) -> Result<Value, String> {
        let _language = crate::localization::enter(self.ui.language);
        self.add_timeline_width(id, &mut params);
        if matches!(id, "session.new" | "session.open" | "session.close" | "session.revert") && bounce::refuses_session_switch(self) {
            return Err(self.ui.status.clone());
        }
        if let Some(r) = menus::run_ui_command(self, id, &params) {
            return r;
        }
        // Undo and Redo can change what a drag picked up in ways its snapshot doesn't see (the
        // automation that goes with it): a drag in progress drops nothing after either.
        if matches!(id, "edit.undo" | "edit.redo") {
            self.drag_origin = None;
        }
        // A moved or copied plugin's new instance is made from its stored state. (Matched by the
        // part after `mix.`, so the command-reachability check, which looks for ids quoted in UI
        // code, doesn't take this list for a way to run them.)
        let moves_plugins = id.strip_prefix("mix.").is_some_and(|c| matches!(c, "insert_transfer" | "insert_move" | "instrument_transfer"));
        if moves_plugins {
            // A moved plugin takes its stored parameters and state with it: store the edits made in
            // its editor that the next poll would have stored, then its state. A plugin whose
            // state can't be read now would carry older settings, so it isn't moved; nor is one
            // dropped on it, as Undo would bring it back with those older settings.
            self.editor_poll_due = true;
            self.apply_editor_edits();
            let failed = self.capture_plugin_states_checked();
            if self.engine.plugin_slots_moved(id, &params).iter().any(|k| failed.contains(k)) {
                let why = "couldn't read the plugin's current settings, so it wasn't moved";
                self.ui.status = crate::localization::text(why).to_string();
                return Err(why.to_string());
            }
        } else if id.starts_with("session.save") || id.starts_with("file.bounce") || id == "track.save_preset" {
            // Third-party plugins keep state the session can't see: store it first, so it is
            // saved however the command was reached.
            self.capture_plugin_states();
        }
        let replacing = matches!(id, "session.new" | "session.open" | "session.close" | "session.revert");
        let before_history = (matches!(id, "edit.undo" | "edit.redo") && self.midi.has_note_interaction()).then(|| self.engine.session_arc());
        match self.engine.execute(id, &params) {
            Ok(v) => {
                #[cfg(any(unix, windows))]
                if id == "media.configure" {
                    self.ui.media_catalog = self.engine.media_catalog.clone();
                    self.media.forget();
                } else if id == "file.import_session_data" && v["missing"].as_array().is_some_and(|files| !files.is_empty()) {
                    self.media.search_after_load();
                }
                #[cfg(any(unix, windows))]
                if id == "file.import_aaf" && v["offline"].as_array().is_some_and(|o| !o.is_empty()) {
                    self.media.search_after_load();
                }
                if replacing {
                    // Note indices and gestures belong to the old session's clips (#443).
                    self.document_replaced();
                }
                if let Some(before) = before_history
                    && (v["undone"] == true || v["redone"] == true)
                {
                    midi_editor::reconcile_note_history(self, &before);
                }
                if replacing || (id.starts_with("session.save") && !self.engine.is_dirty()) {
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

    /// Zoom In / Out centre the insertion point on the timeline, whose width only the window knows.
    fn add_timeline_width(&self, id: &str, params: &mut Value) {
        let [x0, _, x1, _] = self.edit_layout.timeline;
        if matches!(id, "view.zoom_in" | "view.zoom_out")
            && x1 > x0
            && let Some(p) = params.as_object_mut()
        {
            p.entry("width_px").or_insert(serde_json::json!(x1 - x0));
        }
    }
}
