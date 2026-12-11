use super::{SoundApp, Value, bounce, menus};

impl SoundApp {
    /// Run a command; errors go to the status line, and leave it when the same command succeeds.
    /// Returns the result.
    pub fn run(&mut self, id: &str, params: Value) -> Result<Value, String> {
        let _language = crate::localization::enter(self.ui.language);
        if matches!(id, "session.new" | "session.open" | "session.close" | "session.revert") && bounce::refuses_session_switch(self) {
            return Err(self.ui.status.clone());
        }
        if let Some(r) = menus::run_ui_command(self, id, &params) {
            return r;
        }
        if id.starts_with("session.save") || id.starts_with("file.bounce") || id == "track.save_preset" {
            // Third-party plugins keep state the session can't see: store it first.
            self.capture_plugin_states();
        }
        let replacing = matches!(id, "session.new" | "session.open" | "session.close" | "session.revert");
        match self.engine.execute(id, &params) {
            Ok(v) => {
                self.clear_command_error(id);
                if replacing {
                    // Note indices and gestures belong to the old session's clips (#443).
                    self.document_replaced();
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
                if id == "track.clear_clip_indicators" {
                    self.meters.values_mut().chain([&mut self.main_meter]).for_each(|m| m.clip = false);
                }
                Ok(v)
            }
            Err(e) => {
                self.show_command_error(id, crate::localization::error_text(&e.to_string()));
                log::warn!("{id}: {e}");
                Err(e.to_string())
            }
        }
    }

    /// Shows `text`, why the command `id` failed, in the status line until another message
    /// replaces it or `id` next succeeds: an error that outlived the cause would say the command
    /// still fails.
    pub(crate) fn show_command_error(&mut self, id: &str, text: String) {
        self.ui.status.clone_from(&text);
        self.ui.status_error = Some((id.to_owned(), text));
    }

    /// The command `id` succeeded: takes its error off the status line if the line still shows it.
    /// Any other message stays.
    fn clear_command_error(&mut self, id: &str) {
        if let Some((failed, text)) = &self.ui.status_error
            && failed == id
        {
            if *text == self.ui.status {
                self.ui.status.clear();
            }
            self.ui.status_error = None;
        }
    }
}
