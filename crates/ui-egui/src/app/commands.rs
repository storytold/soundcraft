use super::{HashMap, SoundApp, TrackId, Value, bounce, menus, midi_editor};
use soundcraft_engine::cmd::{send_level_target, send_slot_target};
use soundcraft_model::Session;

impl SoundApp {
    #[cfg(any(unix, windows))]
    fn start_paste(&mut self, id: &str, params: &Value) -> Option<Result<Value, String>> {
        // Scoped commands run synchronously under the caller's file authority.
        // Only local background verification competes for this slot.
        if !matches!(id, "edit.paste" | "edit.paste_merge_midi" | "edit.paste_repeat_to_fill") || soundcraft_engine::file_access::current().is_some()
        {
            return None;
        }
        let result = if self.pending_paste.is_some() {
            Err(crate::localization::text("Paste already in progress").to_owned())
        } else {
            match soundcraft_engine::cmd::waveform::PendingPaste::start(&self.engine, id, params) {
                Ok(Some(rx)) => {
                    self.pending_paste = Some(rx);
                    Ok(serde_json::json!({"pending":true}))
                }
                Ok(None) => return None,
                Err(err) => Err(err),
            }
        };
        self.ui.status = match &result {
            Ok(_) => crate::localization::text("Checking clipboard audio…").to_owned(),
            Err(err) => err.clone(),
        };
        self.ui.announce_status();
        Some(result)
    }

    #[cfg(any(unix, windows))]
    pub(super) fn poll_paste(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.pending_paste else { return };
        if soundcraft_engine::file_access::current().is_some() {
            ctx.request_repaint();
            return;
        }
        let message = match rx.try_recv() {
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
                return;
            }
            Err(_) => crate::localization::text("Paste interrupted").to_owned(),
            Ok(job) => match job.install(&mut self.engine) {
                Ok(_) => {
                    self.dialogs.session_changed(self.engine.session());
                    crate::localization::text("Paste complete").to_owned()
                }
                Err(err) => err.to_string(),
            },
        };
        self.pending_paste = None;
        self.ui.status = message;
        self.ui.announce_status();
    }
    fn execute_from_project(&mut self, id: &str, params: &Value) -> Result<Value, soundcraft_engine::EngineError> {
        if self.wave_origin.is_some() && matches!(id, "transport.rewind" | "transport.fast_forward") {
            self.stop_play();
            if self.wave_was_running && params.get("from").is_none() {
                // Start at the parked playhead, but make this a stopped step so
                // another bar step can continue inside a retained selection.
                let mut step = serde_json::json!({"from": self.engine.transport.position});
                if let Some(seconds) = params.get("seconds") {
                    step["seconds"] = seconds.clone();
                }
                return self.engine.execute(id, &step);
            }
        }
        self.engine.execute(id, params)
    }

    /// Say on the status line, and through its live region, how many clips a move or copy
    /// placed, so a drop away from focus is heard.
    fn announce_clip_move(&mut self, v: &Value) {
        let n = v["moved"].as_u64().unwrap_or(0);
        if n == 0 {
            return;
        }
        let copy = v["copy"] == true;
        self.ui.status = match (copy, n) {
            (true, 1) => crate::localized_format!("Copied 1 clip"),
            (true, _) => crate::localized_format!("Copied {n} clips", n = n),
            (false, 1) => crate::localized_format!("Moved 1 clip"),
            (false, _) => crate::localized_format!("Moved {n} clips", n = n),
        };
        self.ui.announce_status();
    }

    fn announce_clip_mute_inversion(&mut self, result: &Value) {
        let count = result["clips"].as_u64().unwrap_or(0);
        if count == 0 {
            return;
        }
        self.ui.status = if count == 1 {
            crate::localized_format!("Inverted mute on 1 clip")
        } else {
            crate::localized_format!("Inverted mute on {count} clips", count = count)
        };
        self.ui.announce_status();
    }

    /// Say on the status line, and through its live region, why Consolidate did nothing when every
    /// track it was asked for is video.
    fn explain_video_only_consolidate(&mut self, params: &Value, result: &Value) {
        if result["consolidated"] == 0
            && let Ok(tracks) = soundcraft_engine::cmd::tracks_required(&self.engine, "edit.consolidate", params)
            && tracks.iter().all(|&id| self.engine.session().track(id).is_some_and(|track| track.kind == soundcraft_model::TrackKind::Video))
        {
            self.ui.status = crate::localization::text("Video tracks cannot be consolidated.").into();
            self.ui.announce_status();
        }
    }

    /// After command `id` succeeded, let go of the autosave of a session it replaced (`replacing`;
    /// kept when `keep_take`), or of one a save made unneeded, unless a take Stop couldn't read
    /// still waits in its plan.
    fn release_autosave_after(&mut self, id: &str, replacing: bool, keep_take: bool) {
        if replacing {
            self.release_autosave(keep_take);
        } else if id.starts_with("session.save") && !self.engine.is_dirty() && self.take_plan.is_none() {
            self.release_autosave(false);
        }
    }

    /// Run a command; errors go to the status line. Returns the result.
    pub fn run(&mut self, id: &str, mut params: Value) -> Result<Value, String> {
        let _language = crate::localization::enter(self.ui.language);
        self.add_timeline_width(id, &mut params);
        if id == "app.quit" && self.wait_for_master_delivery() {
            return Err(self.ui.status.clone());
        }
        #[cfg(any(unix, windows))]
        if let Some(result) = self.start_paste(id, &params) {
            return result;
        }
        #[cfg(any(unix, windows))]
        if id == "clip.remove_warp"
            && let Some(result) = self.start_remove_warp(&params)
        {
            return result;
        }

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
        let mut params = params;
        if id == "view.zoom_toggle" {
            crate::edit_window::leave_room_for_gutters(&self.engine, &mut params);
        }
        let replacing = matches!(id, "session.new" | "session.open" | "session.close" | "session.revert");
        let keep_take = replacing && self.preserve_unplaced_take()?;
        let pre_fader_before = self.changed_send_pre_fader(id, &params);
        let history_result = match id {
            "edit.undo" => Some("undone"),
            "edit.redo" => Some("redone"),
            _ => None,
        };
        let send_history = history_result.map(|result| (result, self.engine.session_arc()));
        // A send moved or copied onto a used slot can change that slot's pre/post: announce it as
        // Undo and Redo of the same move do.
        let transfer_before = (id == "mix.send_transfer").then(|| self.engine.session_arc());
        // The piano roll selects notes by index: an undo, a redo or a step edit (from the grid or an agent) can move them.
        let before_history =
            (matches!(id, "edit.undo" | "edit.redo" | "midi.step_set") && self.midi.has_note_interaction()).then(|| self.engine.session_arc());
        let tool_before = (id == "midi.editor_tool").then(|| soundcraft_engine::cmd::MidiEditorTool::current(self.engine.session()));
        match self.execute_from_project(id, &params) {
            Ok(v) => {
                self.dialogs.session_changed(self.engine.session());
                if let Some((target, before)) = pre_fader_before {
                    self.pending_send_pre_fader.entry(target).or_insert(before);
                }
                if let Some(before) = transfer_before {
                    self.queue_restored_send_pre_fader(&before);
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
                    && (v["undone"] == true || v["redone"] == true || id == "midi.step_set")
                {
                    midi_editor::reconcile_note_history(self, &before);
                }
                self.release_autosave_after(id, replacing, keep_take);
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
                match id {
                    "edit.move_clips" => self.announce_clip_move(&v),
                    "edit.invert_clip_mute" => self.announce_clip_mute_inversion(&v),
                    "edit.consolidate" => self.explain_video_only_consolidate(&params, &v),
                    _ => {}
                }
                if id == "track.clear_clip_indicators" {
                    self.meters.values_mut().chain([&mut self.main_meter]).for_each(|m| m.clip = false);
                }
                Ok(v)
            }
            Err(e) => {
                self.ui.status = crate::localization::error_text(&e.to_string());
                if id == "edit.move_clips" {
                    // A refused drop is heard, like one that lands.
                    self.ui.announce_status();
                }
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
