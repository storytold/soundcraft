use super::{HashMap, SoundApp, TrackId, Value, bounce, menus, midi_editor};
use soundcraft_engine::cmd::{send_level_target, send_slot_target};
use soundcraft_model::Session;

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
        let send_history = history_result.map(|result| (result, self.engine.session_arc()));
        // Undo, redo and a fret write (from the panel or the control channel) can move the edited
        // clip's notes under the piano roll's selection.
        let notes_move = matches!(id, "edit.undo" | "edit.redo" | "midi.fret_write");
        let before_history = (notes_move && self.midi.has_note_interaction()).then(|| self.engine.session_arc());
        let tool_before = (id == "midi.editor_tool").then(|| soundcraft_engine::cmd::MidiEditorTool::current(self.engine.session()));
        match self.engine.execute(id, &params) {
            Ok(mut v) => {
                // A note the engine sent to the host goes to the player now, if nothing has to go
                // before it; `sent` is true only when it is in the player's queue.
                if id == "midi.audition" && v["sent"] == true {
                    if !self.auditions_can_go_now() {
                        // A transport command or a session update is ahead of it: it goes after
                        // them, at the end of this frame ([`Self::logic`]).
                        v["sent"] = Value::Bool(false);
                        v["pending"] = Value::Bool(true);
                        v["reason"] = Value::from("pending");
                        v["message"] = Value::from("the note goes to the audio engine at the end of this frame, after the commands before it");
                    } else if !self.forward_auditions() {
                        v["sent"] = Value::Bool(false);
                        v["reason"] = Value::from("queue_full");
                        v["message"] = Value::from("too many notes were waiting to sound: this one was dropped, and every auditioned note released");
                    }
                }
                self.dialogs.session_changed(self.engine.session());
                if id == "midi.note_add"
                    && let (Some(clip), Some(index)) = (params["clip"].as_u64(), v["index"].as_u64())
                {
                    self.midi.fingering.note_added(self.engine.session(), soundcraft_model::ClipId(clip), index);
                }
                // A fret write remembers its string for every caller, panel or automation alike; the
                // parameter counts strings from 1 (high E), the store from 0.
                if id == "midi.fret_write"
                    && let (Some(clip), Some(string), Some(index)) = (params["clip"].as_u64(), params["string"].as_u64(), v["index"].as_u64())
                    && let Some(key) = crate::panels::midi_editor::Fingerings::added_key(self.engine.session(), soundcraft_model::ClipId(clip), index)
                    && let Some(string) = usize::try_from(string).ok().and_then(|s| s.checked_sub(1))
                {
                    self.midi.fingering.remember(key, string);
                }
                if let Some((target, before)) = pre_fader_before {
                    self.pending_send_pre_fader.entry(target).or_insert(before);
                }
                if let Some((result, before)) = send_history
                    && v[result] == true
                {
                    self.queue_restored_send_pre_fader(&before);
                }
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
                if tool_before.is_some_and(|t| t != soundcraft_engine::cmd::MidiEditorTool::current(self.engine.session())) {
                    // A gesture belongs to the tool it began with: drop it when the tool changes,
                    // also when two changes land before the editor draws again.
                    self.midi.erasing = None;
                    self.midi.drag = None;
                    self.midi.band = None;
                }
                if let Some(before) = before_history
                    && (v["undone"] == true || v["redone"] == true || id == "midi.fret_write")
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
