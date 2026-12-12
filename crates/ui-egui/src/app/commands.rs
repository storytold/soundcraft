use super::{HashMap, SoundApp, TrackId, Value, bounce, menus};
use soundcraft_engine::cmd::{send_level_target, send_slot_target};
use soundcraft_model::Session;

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
        if id.starts_with("session.save") || id.starts_with("file.bounce") || id == "track.save_preset" {
            // Third-party plugins keep state the session can't see: store it first.
            self.capture_plugin_states();
        }
        let replacing = matches!(id, "session.new" | "session.open" | "session.close" | "session.revert");
        let pre_fader_before = self.changed_send_pre_fader(id, &params);
        let history_result = match id {
            "edit.undo" => Some("undone"),
            "edit.redo" => Some("redone"),
            _ => None,
        };
        let before_history = history_result.map(|result| (result, self.engine.session_arc()));
        match self.engine.execute(id, &params) {
            Ok(v) => {
                if let Some((target, before)) = pre_fader_before {
                    self.pending_send_pre_fader.entry(target).or_insert(before);
                }
                if let Some((result, before)) = before_history
                    && v[result] == true
                {
                    self.queue_restored_send_pre_fader(&before);
                }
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

    fn changed_send_pre_fader(&self, id: &str, params: &Value) -> Option<((TrackId, usize), bool)> {
        let requested = params.get("pre_fader")?.as_bool()?;
        let (track, slot) = match id {
            "mix.send_level" => send_level_target(&self.engine, params).ok()?,
            "mix.send" => {
                let (track, explicit) = send_slot_target(&self.engine, params).ok()?;
                (track, explicit?)
            }
            _ => return None,
        };
        let before = self.engine.session().track(track)?.mixer.sends.get(slot)?.as_ref()?.pre_fader;
        (before != requested).then_some(((track, slot), before))
    }

    fn queue_restored_send_pre_fader(&mut self, before: &Session) {
        let before_tracks: HashMap<_, _> = before.tracks.iter().map(|track| (track.id, &track.mixer.sends)).collect();
        for track in &self.engine.session().tracks {
            let Some(before_sends) = before_tracks.get(&track.id) else { continue };
            for (slot, (before, after)) in before_sends.iter().zip(&track.mixer.sends).enumerate() {
                if let (Some(before), Some(after)) = (before, after)
                    && before.pre_fader != after.pre_fader
                {
                    self.pending_send_pre_fader.entry((track.id, slot)).or_insert(before.pre_fader);
                }
            }
        }
    }
}
