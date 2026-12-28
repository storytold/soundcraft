use super::{HashMap, SoundApp, TrackId, Value, bounce, menus, midi_editor};
use soundcraft_engine::cmd::{send_level_target, send_slot_target};
use soundcraft_model::{ClipContent, ClipId, Session};
use std::collections::{HashSet, VecDeque};

impl SoundApp {
    /// Run a command; errors go to the status line. Returns the result.
    pub fn run(&mut self, id: &str, mut params: Value) -> Result<Value, String> {
        let _language = crate::localization::enter(self.ui.language);
        // Quantize can re-sort notes, so the piano roll's selection must follow them.
        let quant_selection = (id == "event.quantize").then(|| NoteSelection::before(self, &params)).flatten();
        // A note added to the editor's clip sorts in among the others, so the selected indices would name other notes.
        // Any command may turn out to add one; Undo and Redo reconcile the selection themselves.
        let held_selection = (!matches!(id, "edit.undo" | "edit.redo")).then(|| NoteSelection::unchanged(self)).flatten();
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
        let before_history = (matches!(id, "edit.undo" | "edit.redo") && self.midi.has_note_interaction()).then(|| self.engine.session_arc());
        let tool_before = (id == "midi.editor_tool").then(|| soundcraft_engine::cmd::MidiEditorTool::current(self.engine.session()));
        match self.engine.execute(id, &params) {
            Ok(v) => {
                if let Some(selection) = quant_selection.or_else(|| held_selection.filter(|selection| selection.gained_notes(self))) {
                    selection.after(self);
                }
                self.dialogs.session_changed(self.engine.session());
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

/// The values that tell a note from its neighbours: pitch, velocity, release velocity, channel, start and length.
type NoteKey = (u8, u8, u8, u8, i64, i64);

fn note_key(note: &soundcraft_midi::Note) -> NoteKey {
    (note.pitch, note.velocity, note.release_velocity, note.channel, note.start, note.length)
}

/// Whether each note of the piano roll's clip was selected, in the order the notes will have after a command
/// changed them but before the clip is sorted again. Quantize and adding a note re-sort the clip, so the selected
/// indices would otherwise name other notes afterwards.
struct NoteSelection {
    clip: ClipId,
    notes: Vec<(NoteKey, bool)>,
}

impl NoteSelection {
    /// The piano roll's selection and where Quantize with `params` will put those notes, or `None` when the
    /// command does not touch the editor's clip, nothing is selected or the parameters are not usable (the
    /// command then reports its own error).
    fn before(app: &SoundApp, params: &Value) -> Option<Self> {
        let clip = app.midi.clip?;
        if app.midi.selected.is_empty() {
            return None;
        }
        let indices = if let Some(list) = params.get("indices") {
            if params.get("clip").and_then(Value::as_u64) != Some(clip.0) {
                return None;
            }
            let list = list.as_array()?.iter().map(|i| i.as_u64().and_then(|i| usize::try_from(i).ok())).collect::<Option<Vec<_>>>()?;
            Some(list)
        } else if soundcraft_engine::cmd::clip_ids_param(&app.engine, params).contains(&clip) {
            None
        } else {
            return None;
        };
        let (_, c) = app.engine.session().find_clip(clip)?;
        let ClipContent::Midi { sequence } = &c.content else { return None };
        let projected = soundcraft_engine::cmd::project_quantize_notes(&sequence.notes, params, indices.as_deref()).ok()?;
        let selected: HashSet<usize> = app.midi.selected.iter().copied().collect();
        Some(Self { clip, notes: projected.iter().enumerate().map(|(i, note)| (note_key(note), selected.contains(&i))).collect() })
    }

    /// The piano roll's selection as the notes are now: for a command that adds notes and leaves the others as they are.
    fn unchanged(app: &SoundApp) -> Option<Self> {
        let clip = app.midi.clip?;
        if app.midi.selected.is_empty() {
            return None;
        }
        let (_, c) = app.engine.session().find_clip(clip)?;
        let ClipContent::Midi { sequence } = &c.content else { return None };
        let selected: HashSet<usize> = app.midi.selected.iter().copied().collect();
        Some(Self { clip, notes: sequence.notes.iter().enumerate().map(|(i, note)| (note_key(note), selected.contains(&i))).collect() })
    }

    /// Whether the clip now has more notes than are held here.
    fn gained_notes(&self, app: &SoundApp) -> bool {
        app.engine
            .session()
            .find_clip(self.clip)
            .is_some_and(|(_, c)| matches!(&c.content, ClipContent::Midi { sequence } if sequence.notes.len() > self.notes.len()))
    }

    /// Points the piano roll's selection at the selected notes' places in the sorted clip. A gesture begun on the
    /// old order (a trim, a rubber band, an erase) names notes by their old positions, so it ends here.
    fn after(self, app: &mut SoundApp) {
        let Some((_, c)) = app.engine.session().find_clip(self.clip) else { return };
        let ClipContent::Midi { sequence } = &c.content else { return };
        // A queue per key keeps notes that share all six values apart: the n-th such note stays the n-th.
        let mut flags: HashMap<NoteKey, VecDeque<bool>> = HashMap::new();
        for (key, selected) in self.notes {
            flags.entry(key).or_default().push_back(selected);
        }
        let selected = sequence
            .notes
            .iter()
            .enumerate()
            .filter_map(|(i, note)| flags.get_mut(&note_key(note)).and_then(VecDeque::pop_front).filter(|selected| *selected).map(|_| i))
            .collect();
        app.midi.selected = selected;
        app.midi.drag = None;
        app.midi.band = None;
        app.midi.erasing = None;
    }
}
