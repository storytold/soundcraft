use super::{HashMap, SoundApp, TrackId, Value, bounce, menus, midi_editor};
use soundcraft_engine::cmd::{INSERT_SECTIONS, groups_suspended, send_level_target, send_slot_target};
use soundcraft_model::Session;

/// Whether command `id` saves or renders what the plugins are set to.
fn stores_plugin_settings(id: &str) -> bool {
    id.starts_with("session.save")
        || id.starts_with("file.bounce")
        || matches!(id, "file.export_selected_tracks_as_session" | "track.save_preset" | "track.commit" | "track.bounce")
}

/// Which insert section opened for a plugin, and in which windows, from the reply of `mix.insert`; `None` when none did.
pub(crate) fn shown_section_text(inserted: &Value) -> Option<String> {
    let section = INSERT_SECTIONS.iter().find(|s| inserted["shown_section"] == s.id)?;
    let section = crate::localization::text(section.label);
    let windows: Vec<&str> = inserted["shown_in"].as_array()?.iter().filter_map(Value::as_str).collect();
    Some(match windows.as_slice() {
        ["mix"] => crate::localized_format!("{section} now shown in the Mix window", section = section),
        ["edit"] => crate::localized_format!("{section} now shown in the Edit window", section = section),
        _ => crate::localized_format!("{section} now shown in the Mix and Edit windows", section = section),
    })
}

/// Clear Special includes the reserved Trim lane in these two commands.
fn clears_trim_special(id: &str) -> bool {
    matches!(id, "edit.clear_all_automation" | "edit.clear_plugin_automation")
}

/// These automation edits can reach Trim via the shown lane or all existing lanes.
fn indirect_trim_writer(id: &str) -> bool {
    matches!(
        id,
        "automation.write_to_current"
            | "automation.write_to_all"
            | "edit.automation_trim_to_current"
            | "edit.automation_trim_to_all"
            | "edit.automation_glide_to_current"
            | "edit.automation_glide_to_all"
            | "automation.thin"
            | "automation.thin_all"
    )
}

impl SoundApp {
    pub(super) fn reset_trim_offset(&mut self, id: TrackId) {
        if let Some(db) = self.volume_trim.get_mut(&id) {
            *db = 0.0;
            self.trim_entries.remove(&id);
            self.trim_dirty = true;
        }
    }

    /// Resolve the same track selection as the command, before it can remove a lane.
    fn trim_targets(&self, id: &str, params: &Value) -> Result<Vec<TrackId>, String> {
        let clear = id == "track.clear_trim_automation";
        let fold = id == "track.coalesce_trim";
        let lane_clear = id == "automation.clear" && soundcraft_engine::cmd::clears_trim_lane(params);
        let special_clear = clears_trim_special(id);
        let copying = self.is_playing() && matches!(id, "track.split_into_mono" | "track.duplicate" | "track.commit" | "track.bounce");
        let preset = id == "track.load_preset";
        let writer = soundcraft_engine::cmd::edits_trim_lane(id, params);
        let indirect_writer = indirect_trim_writer(id);
        if !writer
            && !indirect_writer
            && !matches!(id, "mix.volume_trim" | "mix.automation_mode")
            && !clear
            && !fold
            && !lane_clear
            && !special_clear
            && !copying
            && !preset
        {
            return Ok(Vec::new());
        }
        let mut tracks = if id == "automation.thin_all" {
            // Thin All visits every track, irrespective of selection.
            self.engine.session().tracks.iter().map(|t| t.id).collect()
        } else {
            soundcraft_engine::cmd::tracks_required(&self.engine, id, params).map_err(|e| e.to_string())?
        };
        if copying {
            // A newly created Write Trim track would begin a new zero-offset
            // pass on the next tick, not inherit the source's held value.
            if tracks.iter().any(|id| {
                self.engine
                    .session()
                    .track(*id)
                    .is_some_and(|t| self.volume_trim_active(t) && t.mixer.automation_mode == soundcraft_model::AutomationMode::Write)
            }) {
                return Err(crate::localization::text("Stop playback or leave Write mode before copying this track").into());
            }
            return Ok(Vec::new());
        }
        if indirect_writer {
            tracks.retain(|track| self.engine.session().track(*track).is_some_and(|t| soundcraft_engine::cmd::writes_current_trim(id, t)));
        }
        if preset && tracks.iter().any(|t| self.volume_trim.contains_key(t) && self.trim_locked(*t)) {
            // A track preset replaces the mixer, including automation mode.
            // Do not change who owns a Trim pass by loading a preset.
            return Err(crate::localization::text("Finish the automation pass before changing this track").into());
        }
        if preset {
            return Ok(tracks);
        }
        if id == "mix.automation_mode" {
            tracks = tracks.into_iter().flat_map(|t| soundcraft_engine::cmd::grouped_ids(self.engine.session(), t, "automation_mode")).collect();
        }
        if clear || fold || lane_clear || special_clear {
            let range = (lane_clear || special_clear)
                .then(|| soundcraft_engine::cmd::range_param(&self.engine, id, params))
                .transpose()
                .map_err(|e| e.to_string())?;
            let param = super::volume_trim_param();
            // A live write or pending Touch return can own points which are
            // absent from the current lane but will be restored at Stop.
            // Check ownership before filtering by currently visible points.
            if (lane_clear || special_clear) && tracks.iter().any(|id| self.trim_lane_owned(*id)) {
                return Err(crate::localization::text("Finish the automation pass before changing this track").into());
            }
            tracks.retain(|id| {
                self.engine.session().track(*id).and_then(|t| t.lane(&param)).is_some_and(|lane| {
                    clear || lane.points.iter().any(|pt| range.is_none_or(|r| (lane_clear && r.is_empty()) || (r.start <= pt.at && pt.at < r.end)))
                })
            });
        }
        if tracks.iter().any(|t| {
            if writer || indirect_writer || clear || special_clear || (lane_clear && params["param"].is_string()) {
                self.trim_lane_owned(*t)
            } else {
                (id != "mix.automation_mode" || self.volume_trim.contains_key(t) || params["mode"] == "trim") && self.trim_locked(*t)
            }
        }) {
            return Err(crate::localization::text("Finish the automation pass before changing this track").into());
        }
        if id == "automation.remove_point" && writer {
            // Only reset the audition if an existing lane subsequently becomes empty.
            tracks.retain(|id| {
                self.engine.session().track(*id).and_then(|t| t.lane(&super::volume_trim_param())).is_some_and(|l| !l.points.is_empty())
            });
        }
        Ok(tracks)
    }

    fn refresh_trim_after_command(&mut self, id: &str, params: &Value, targets: Vec<TrackId>) {
        if soundcraft_engine::cmd::edits_trim_lane(id, params)
            || indirect_trim_writer(id)
            || matches!(id, "automation.clear" | "track.clear_trim_automation" | "track.coalesce_trim")
            || clears_trim_special(id)
        {
            // A finished return no longer owns the lane. Once it is edited explicitly,
            // a subsequent grab must not use the obsolete pre-edit curve as its baseline.
            self.write_pass.returning.retain(|((track, lane), _, _)| lane != "volume_trim" || !targets.contains(track));
        }
        if id == "automation.remove_point" {
            for &track in &targets {
                if self.engine.session().track(track).and_then(|t| t.lane(&super::volume_trim_param())).is_none_or(|l| l.points.is_empty()) {
                    self.reset_trim_offset(track);
                }
            }
        }
        if matches!(id, "track.coalesce_trim" | "track.clear_trim_automation" | "automation.clear") || clears_trim_special(id) {
            for &track in &targets {
                self.reset_trim_offset(track);
            }
        }
        if matches!(
            id,
            "mix.volume_trim"
                | "mix.automation_mode"
                | "edit.undo"
                | "edit.redo"
                | "track.delete"
                | "track.duplicate"
                | "track.split_into_mono"
                | "track.commit"
                | "track.bounce"
                | "file.import_session_data"
                | "track.load_preset"
        ) {
            if matches!(id, "edit.undo" | "edit.redo" | "track.delete") {
                // Undo can rewind the allocator. Retire missing participants now,
                // before a new track can claim their IDs on the next command.
                let s = self.engine.session();
                let alive = |id: TrackId| s.track(id).is_some();
                let pass = &mut self.write_pass;
                pass.writing.retain(|(id, _), _| alive(*id));
                pass.began.retain(|(id, _), _| alive(*id));
                pass.newest.retain(|(id, _), _| alive(*id));
                pass.levels.retain(|(id, _), _| alive(*id));
                pass.returning.retain(|((id, _), _, _)| alive(*id));
                pass.send_gens.retain(|(id, _), _| alive(*id));
                pass.restored_trim.retain(|id| alive(*id));
                pass.parked.retain(|(id, _, _), _| alive(*id));
                self.touched.retain(|id| alive(*id));
                self.touched_sends.retain(|(id, _)| alive(*id));
                if matches!(self.gesture, Some(crate::Gesture::Fader { track, .. } | crate::Gesture::SendFader { track, .. }) if !alive(track)) {
                    self.gesture = None;
                }
            }
            if matches!(id, "edit.undo" | "edit.redo") {
                // History has restored the saved curves. A previous Latch grab,
                // return glide or pending fold must not write into that snapshot.
                let pass = &mut self.write_pass;
                if self.engine.transport.playing {
                    pass.restored_trim.extend(pass.began.keys().filter(|(_, p)| p == "volume_trim").map(|(id, _)| *id));
                }
                pass.writing.retain(|(_, p), _| p != "volume_trim");
                pass.began.retain(|(_, p), _| p != "volume_trim");
                pass.newest.retain(|(_, p), _| p != "volume_trim");
                pass.returning.retain(|((_, p), _, _)| p != "volume_trim");
                self.touched.retain(|t| !self.volume_trim.contains_key(t));
                self.cancel_trim_audition();
                if matches!(self.gesture, Some(crate::Gesture::Fader { track, .. }) if self.volume_trim.contains_key(&track)) {
                    self.gesture = None;
                }
                self.trim_entries.clear();
                self.volume_trim.values_mut().for_each(|db| *db = 0.0);
            }
            let old: super::HashSet<_> = self.volume_trim.keys().copied().collect();
            self.reset_trim_pass();
            for track in targets {
                if matches!(id, "mix.automation_mode" | "track.load_preset") {
                    self.trim_entries.remove(&track);
                }
                if old.contains(&track) != self.volume_trim.contains_key(&track) {
                    self.touched.remove(&track);
                }
            }
            self.trim_dirty = true;
        }
    }

    /// Say on the status line, and through its live region, how many clips a move or copy
    /// placed, so a drop away from focus is heard, and how much automation didn't come along.
    fn announce_clip_move(&mut self, v: &Value) {
        let n = v["moved"].as_u64().unwrap_or(0);
        if n == 0 {
            return;
        }
        let copy = v["copy"] == true;
        let placed = match (copy, n) {
            (true, 1) => crate::localized_format!("Copied 1 clip"),
            (true, _) => crate::localized_format!("Copied {n} clips", n = n),
            (false, 1) => crate::localized_format!("Moved 1 clip"),
            (false, _) => crate::localized_format!("Moved {n} clips", n = n),
        };
        self.ui.say(match left_out_automation(v) {
            Some(left) => crate::localized_format!("{placed}; {left}", placed = placed, left = left),
            None => placed,
        });
    }

    /// Say on the status line, and through its live region, what a take gave the main playlist, which has neither the
    /// pointer nor the focus.
    fn announce_promotion(&mut self, v: &Value) {
        self.ui.say(match v["clips"].as_array().map_or(0, Vec::len) {
            0 => crate::localization::text("No clip there: the main playlist stays as it is").to_owned(),
            1 => crate::localized_format!("Copied 1 clip to the main playlist"),
            n => crate::localized_format!("Copied {n} clips to the main playlist", n = n),
        });
    }

    /// Say on the status line, and through its live region, that a paste left automation out. A
    /// paste that left nothing out says nothing.
    fn announce_paste(&mut self, v: &Value) {
        if let Some(left) = left_out_automation(v) {
            self.ui.say(left);
        }
    }

    /// Say on the status line, and through its live region, how many seams Heal Separation healed
    /// and how many it skipped.
    fn announce_heal(&mut self, v: &Value) {
        if let (Some(healed), Some(skipped)) = (v["healed"].as_u64(), v["skipped"].as_array()) {
            let count = skipped.len();
            self.ui.say(crate::localized_format!("Healed: {healed}. Skipped: {count}.", healed = healed, count = count));
        }
    }

    /// A punch still in its tail belongs to this document: it is placed before a save, a bounce or
    /// an export, which then hold it, before an edit, which then comes after it, and before the document is replaced (`replacing`; the
    /// control channel comes here with no `ask_to_save`), so it is neither dropped nor put into the
    /// new one.
    fn settle_take_tail_for(&mut self, id: &str, replacing: bool) {
        // Stop's take is a step of its own: an edit, Undo or Redo after it must find it placed. An
        // edit that took its track away would otherwise lose the take, and its file.
        let edits = matches!(id, "edit.undo" | "edit.redo") || soundcraft_engine::find_command(id).is_some_and(|c| c.undoable);
        if replacing || edits || ["session.save", "file.bounce", "file.export", "edit.copy"].iter().any(|p| id.starts_with(p)) {
            self.settle_take_tail();
        }
    }

    /// Shows the section of the slot a plugin went into (`inserted` is the reply of `mix.insert`), so a plugin put in
    /// the first free slot doesn't land out of sight. A window that shows no inserts at all stays that way. A section
    /// that opened is named on the status line and in the reply (`shown_section`, and `shown_in` for the windows it
    /// opened in), for the Plugin Browser's own note.
    fn show_insert_section(&mut self, inserted: &mut Value) {
        if inserted["inserted"].as_array().is_some_and(Vec::is_empty) {
            return;
        }
        let Some(slot) = inserted["slot"].as_u64().and_then(|s| usize::try_from(s).ok()) else { return };
        if self.ui.insert_slots == crate::mix_window::InsertLayout::List {
            // The lists have every slot: they only have to scroll to it.
            let one = inserted["track"].as_u64();
            let many = inserted["inserted"].as_array().into_iter().flatten().filter_map(|t| t["track"].as_u64());
            for track in one.into_iter().chain(many) {
                self.extra.insert_reveals.ask(TrackId(track), slot);
            }
            return;
        }
        let Some(section) = INSERT_SECTIONS.iter().rfind(|s| s.first <= slot) else { return };
        let hidden = |shown: &[&str]| INSERT_SECTIONS.iter().any(|s| shown.contains(&s.id)) && !shown.contains(&section.id);
        let mix: Vec<&str> = self.ui.mix_views.iter().map(String::as_str).collect();
        let mut windows = Vec::new();
        if hidden(&mix) {
            self.ui.mix_views.push(section.id.to_string());
            windows.push("mix");
        }
        let edit: Vec<&str> = crate::edit_window::edit_columns(self.engine.session()).iter().map(|c| c.0).collect();
        if hidden(&edit) {
            match self.engine.execute(&format!("view.edit_{}", section.id), &serde_json::json!({"value": true})) {
                Ok(_) => windows.push("edit"),
                Err(e) => log::warn!("showing {}: {e}", section.label),
            }
        }
        if !windows.is_empty() {
            inserted["shown_section"] = section.id.into();
            inserted["shown_in"] = windows.into();
            if let Some(said) = shown_section_text(inserted) {
                self.ui.say(said);
            }
        }
    }

    fn announce_block_trim(&mut self, v: &Value) {
        self.ui.status = match v["trimmed"].as_u64().unwrap_or(0) {
            0 => return,
            1 => crate::localized_format!("Trimmed 1 clip"),
            n => crate::localized_format!("Trimmed {n} clips", n = n),
        };
        self.ui.announce_status();
    }

    /// Keeps the Fretboard's fingerings in step with a note command that succeeded: an added note
    /// moves the stored fingerings of the same-pitch notes it sorts ahead of, and a fret write then
    /// remembers its string for every caller, panel or automation alike (the parameter counts
    /// strings from 1, high E; the store from 0).
    fn note_fingering(&mut self, id: &str, params: &Value, v: &Value) {
        if matches!(id, "midi.notes_paste" | "midi.notes_duplicate") {
            let added = v["indices"].as_array().into_iter().flatten().filter_map(Value::as_u64);
            if let Some(clip) = params["clip"].as_u64() {
                self.midi.fingering.notes_added(self.engine.session(), soundcraft_model::ClipId(clip), added);
            }
            return;
        }
        if !matches!(id, "midi.note_add" | "midi.fret_write") {
            return;
        }
        let (Some(clip), Some(index)) = (params["clip"].as_u64(), v["index"].as_u64()) else { return };
        let key = self.midi.fingering.note_added(self.engine.session(), soundcraft_model::ClipId(clip), index);
        if id == "midi.fret_write"
            && let Some(key) = key
            && let Some(string) = params["string"].as_u64().and_then(|s| usize::try_from(s).ok()).and_then(|s| s.checked_sub(1))
        {
            self.midi.fingering.remember(key, string);
        }
    }

    /// Say which record-enabled tracks can't be recorded.
    fn explain_refused_takes(&mut self, result: &Value) {
        if let Some(why) = result["warnings"].as_array() {
            self.ui.say(why.iter().filter_map(Value::as_str).map(crate::localization::error_text).collect::<Vec<_>>().join(". "));
        }
    }

    /// Hands a note `midi.audition` sent to the host to the player now, if nothing has to go before
    /// it; `sent` stays true only when it is in the player's queue.
    fn hand_off_audition(&mut self, id: &str, v: &mut Value) {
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
                // The note of a key held in the editor may be among those released.
                midi_editor::audition_dropped(self);
            }
        }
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

    /// Says where Send To wrote the score: without a `path` it picks the temporary folder itself.
    fn report_sent_score(&mut self, v: &Value) {
        if let Some(path) = v["path"].as_str() {
            self.ui.say(crate::localized_format!("MusicXML saved to {path}", path = path));
        }
    }

    /// Said aloud too: the groups list that shows the change may be out of view or focus. Names the
    /// mode, not every group: one can be turned on again during a suspension.
    fn announce_group_suspension(&mut self) {
        let message = if groups_suspended(self.engine.session()) { "Groups suspended" } else { "Groups resumed" };
        self.ui.status = crate::localization::text(message).into();
        self.ui.announce_status();
    }

    /// After Undo or Redo: says the groups' suspension when it isn't what it was in `before`.
    fn announce_restored_group_suspension(&mut self, before: &Session) {
        if groups_suspended(before) != groups_suspended(self.engine.session()) {
            self.announce_group_suspension();
        }
    }

    /// Say on the status line, and through its live region, how the session opened that replaced another one. The
    /// `take_note` is about a take of that one.
    fn announce_opened(&mut self, result: &Value, take_note: Option<String>) {
        if let Some(missing) = result["missing"].as_array() {
            self.ui.say(crate::dialogs::opened(&self.engine.session().name, missing.len(), take_note));
        }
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

    /// Say on the status line, and through its live region, that Write, Trim or Glide to Current left
    /// lanes alone: it would otherwise look like it worked, or like nothing happened.
    fn explain_skipped_lanes(&mut self, result: &Value) {
        let n = result["skipped"].as_u64().unwrap_or(0);
        if n == 0 {
            return;
        }
        self.ui.status = if n == 1 {
            crate::localization::text("1 plugin automation lane skipped: the session holds no current value for it").into()
        } else {
            crate::localized_format!("{n} plugin automation lanes skipped: the session holds no current value for them", n = n)
        };
        self.ui.announce_status();
    }

    /// After command `id` succeeded, say on the status line what its result alone doesn't show.
    fn explain_result(&mut self, id: &str, result: &Value) {
        match id {
            "automation.write_to_current" | "automation.write_to_all" => self.explain_skipped_lanes(result),
            c if c.starts_with("edit.automation_trim") || c.starts_with("edit.automation_glide") => self.explain_skipped_lanes(result),
            _ => {}
        }
    }

    /// Say on the status line, and through its live region, how many of the tracks have no such send. When all have one,
    /// the line is cleared if it still shows how an earlier copy went; any other message stays.
    fn announce_copy_to_send(&mut self, result: &Value) {
        let n = result["skipped"].as_array().map_or(0, Vec::len);
        let which = char::from(b'A' + result["slot"].as_u64().unwrap_or(0) as u8);
        let earlier = self.copy_to_send_status.take();
        match n {
            0 => {
                if earlier.is_some_and(|status| status == self.ui.status) {
                    self.ui.status.clear();
                }
                return;
            }
            1 => self.ui.say(crate::localized_format!("1 track skipped: it has no Send {which}", which = which)),
            _ => self.ui.say(crate::localized_format!("{n} tracks skipped: they have no Send {which}", n = n, which = which)),
        }
        self.copy_to_send_status = Some(self.ui.status.clone());
    }

    /// After command `id` succeeded, forget the plugin edits a save couldn't read, and let go of the
    /// autosave of a session it replaced (`replacing`; kept when `keep`), or of one a save made
    /// unneeded, unless a take Stop couldn't read still waits in its plan, or an import that plays
    /// its original and that Undo or Redo can bring back is not saved yet.
    fn release_autosave_after(&mut self, id: &str, replacing: bool, keep: bool) {
        // What a save couldn't take from a plugin was best effort: it isn't an unsaved change to ask about again.
        if matches!(id, "session.save" | "session.save_as") {
            self.editor_states_unread.clear();
            if !self.engine.is_dirty() && self.engine.needs_recovery_copy() {
                self.recovery_retention = crate::RecoveryRetention::PendingSave;
            }
        }
        if replacing {
            self.release_autosave(keep);
        } else if id.starts_with("session.save") && !self.engine.is_dirty() && !self.engine.needs_recovery_copy() && self.take_plan.is_none() {
            self.recovery_retention = crate::RecoveryRetention::Normal;
            // (an import Redo can bring back may have its autosave's copy as all that is left of it)
            if !self.engine.plays_unsaved_original() {
                self.release_autosave(false);
            }
        }
    }

    /// Says what an import or a save that went through could not do.
    pub(crate) fn say_warning(&mut self, id: &str, result: &Value) {
        let says =
            matches!(id, "file.import_audio" | "session.save" | "session.save_as" | "session.save_copy" | "file.export_selected_tracks_as_session");
        let mut warning = result["warning"].as_str().filter(|_| says).map(crate::localization::error_text);
        if let Some(folder) = result["recovery_folder"].as_str() {
            let notice = if result["recovery_acknowledged"] == true {
                crate::localized_format!("Saved with missing audio. Recovery files are still in {folder}.", folder = folder)
            } else {
                crate::localized_format!("Saved with missing audio. Recovery may appear again. Check {folder}.", folder = folder)
            };
            warning = Some(match warning {
                Some(why) => format!("{why}\n{notice}"),
                None => notice,
            });
        }
        if let Some(why) = warning {
            self.ui.say(why);
        }
    }

    /// After a command that would have replaced the session (`replacing`) failed: the open session stays, and so does
    /// the take `waiting` to be placed in it.
    fn keep_waiting_take(&mut self, replacing: bool, waiting: Option<soundcraft_engine::io::Recording>) {
        if replacing {
            self.take_plan = waiting;
        }
    }

    /// Puts a command's error on the status line, where screen readers hear it, and keeps its text when a session
    /// replacement should clear it.
    pub(crate) fn show_command_error(&mut self, id: &str, e: &soundcraft_engine::EngineError) {
        let refused = matches!(e, soundcraft_engine::EngineError::Disabled(_, why) if why == soundcraft_engine::record_safe::REFUSAL);
        let text = if refused { crate::solo_mute::record_safe_refusal().to_string() } else { crate::localization::error_text(&e.to_string()) };
        self.show_command_error_text(id, text);
        // Only track bad arguments to edit commands. Device, I/O, and replacement errors keep their own lifetime.
        let document_error =
            matches!(e, soundcraft_engine::EngineError::BadParams(..)) && soundcraft_engine::find_command(id).is_some_and(|spec| spec.undoable);
        self.document_command_status = document_error.then(|| self.ui.status.clone());
    }

    /// Shows `text`, why the command `id` failed, in the status line, where screen readers hear it, until another
    /// message replaces it or `id` next succeeds: an error that outlived the cause would say the command still fails.
    pub(crate) fn show_command_error_text(&mut self, id: &str, text: String) {
        self.ui.say(text.clone());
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

    /// Why `id` can't run while a session is being opened, if it can't.
    fn refused_while_opening(&mut self, id: &str) -> Option<String> {
        if !self.opening.pending() {
            return None;
        }
        // The new session would cut a take short, and a save could replace the file being read.
        // (the save before quitting goes ahead: the other session isn't opened after it)
        let quitting = self.dialogs.saves_to_quit() && !self.remote_request;
        let save = id.starts_with("session.save");
        if self.opening.busy() && (id == "transport.record" || (save && !quitting)) {
            self.ui.say(crate::opening::wait_for_it().into());
            return Some(self.ui.status.clone());
        }
        // An agent's edit would land in the session about to be replaced, whether it asks for it or
        // queued the input that does (a click in a dialog).
        // (some commands write to the session without an undo step)
        let agent = self.remote_request || crate::control::gesture_pending(self);
        let writes =
            ["session.", "track.", "clip.", "mix.", "midi.", "event.", "setup.", "options.", "video."].iter().any(|group| id.starts_with(group));
        let edits = matches!(id, "edit.undo" | "edit.redo" | "mix.insert_state" | "transport.record")
            || soundcraft_engine::find_command(id).is_some_and(|c| c.undoable || (c.journal && writes && !save));
        (agent && edits).then(|| "a session is being opened: wait until `ui.inspect` reports `opening` as null, or run `session.open.cancel`".into())
    }

    /// Stores the live settings of the plugins `id` makes again (moved, given a preset, or on a track it makes stereo).
    /// Says whether it makes any again, and refuses the command when settings can't be read.
    fn store_moved_plugin_states(&mut self, id: &str, params: &Value) -> Result<bool, String> {
        // A moved or copied plugin's new instance is made from its stored state. (Matched by the
        // part after `mix.`, so the command-reachability check, which looks for ids quoted in UI
        // code, doesn't take this list for a way to run them.)
        let moves_plugins =
            id.strip_prefix("mix.").is_some_and(|c| matches!(c, "insert_transfer" | "insert_move" | "instrument_transfer" | "load_plugin_preset"));
        // An insert that makes its track stereo has the track's other plugins made again too.
        let widens = id.strip_prefix("mix.") == Some("insert") && !self.engine.plugin_slots_moved(id, params).is_empty();
        if !moves_plugins && !widens {
            return Ok(false);
        }
        // A moved plugin takes its stored parameters and state with it: store the edits made in
        // its editor that the next poll would have stored, then its state. A plugin whose
        // state can't be read now would carry older settings, so it isn't moved; nor is one
        // dropped on it, as Undo would bring it back with those older settings.
        let before = if widens || id.ends_with(".insert_transfer") {
            self.plugin_states_in(&self.engine.plugin_slots_moved(id, params))
        } else {
            Default::default()
        };
        self.apply_last_editor_edits();
        let failed = self.capture_plugin_states_checked();
        self.keep_replaced_states(before);
        if self.engine.plugin_slots_moved(id, params).iter().any(|k| failed.contains(k)) {
            let why = if widens {
                "couldn't read the current settings of the track's plugins, so nothing was inserted"
            } else if id.ends_with("_preset") {
                "couldn't read the plugin's current settings, so the preset wasn't loaded"
            } else {
                "couldn't read the plugin's current settings, so it wasn't moved"
            };
            self.ui.say(crate::localization::text(why).to_string());
            return Err(why.to_string());
        }
        Ok(true)
    }

    /// Stores what a track's comments box holds now, in one undo step with what was typed there before. The box takes
    /// what a comment can hold and no more, so a pasted text can lose its end there: a full box says so.
    pub(crate) fn store_track_comments(&mut self, track: soundcraft_model::TrackId, comments: &str) {
        let max = soundcraft_model::MAX_COMMENT_CHARS;
        if comments.chars().count() >= max {
            self.ui.say(crate::localized_format!("Comments can hold {} characters", max));
        }
        // The box counts a key as a change also when it is full and takes none.
        if self.engine.session().track(track).is_none_or(|t| t.comments == comments) {
            return;
        }
        let params = serde_json::json!({"track": track.0, "comments": comments});
        let _ = self.engine.execute_merged("track.comments", &params, &format!("comments:{}", track.0));
    }

    /// Run a command; errors go to the status line, and screen readers hear them. Returns the result.
    pub fn run(&mut self, id: &str, params: Value) -> Result<Value, String> {
        let revision = self.engine.revision;
        let result = self.run_following(id, params, true);
        let result = match result {
            Ok(result) => {
                // A control request is told what Cancel Take did, not only that it was queued: with
                // nothing else waiting for the transport, it is carried out here (a keypress waits for the
                // frame's transport pass as before). Behind other requests it waits for that pass too, and
                // the reply says so.
                if id == "transport.cancel_take" && self.remote_request {
                    if self.engine.transport_requests == [soundcraft_engine::TransportRequest::CancelTake] {
                        self.engine.transport_requests.clear();
                        Ok(self.cancel_take_requested())
                    } else {
                        Ok(serde_json::json!({"result": "queued", "reason": "other transport requests were waiting; the cancel runs with them"}))
                    }
                } else {
                    Ok(result)
                }
            }
            err => err,
        };
        if revision != self.engine.revision {
            self.audio_health_report = None;
        }
        result
    }

    /// Run one of the MIDI Editor's own note edits. The editor knows what its edit did to the
    /// notes and moves its selection itself, so [`Self::run`]'s follow-up of the selection is left out; the note the
    /// piano roll's keyboard is on follows either way.
    /// An Erase drag still ends when the edit changed the notes: an arrow key pressed during the
    /// drag could otherwise put a note in its path (#2919).
    pub(crate) fn run_note_edit(&mut self, id: &str, params: Value) -> Result<Value, String> {
        let before = self.midi.erasing.is_some().then(|| self.engine.session_arc());
        let result = self.run_following(id, params, false);
        if let Some(before) = before {
            midi_editor::drop_erase_if_changed(self, &before);
        }
        result
    }

    /// A freeze from a script or an agent, while the window renders another: it would read the
    /// plugins' states, which the running one no longer compares with.
    fn refuse_second_freeze(&mut self, id: &str) -> Result<(), String> {
        if id != "track.freeze" || self.freeze.is_none() || self.freeze_storing {
            return Ok(());
        }
        let refused = crate::localization::text("Finish or cancel the freeze first").to_string();
        self.ui.say(refused.clone());
        Err(refused)
    }

    /// Before a freeze: `params` with the value it sets, and the plugins' states taken.
    fn ready_to_freeze(&mut self, id: &str, params: Value) -> Result<Value, String> {
        if id != "track.freeze" || self.freeze_storing {
            return Ok(params);
        }
        let params = soundcraft_engine::freeze::with_value(&self.engine, params);
        if let Err(e) = self.capture_plugin_states_to_freeze(&params) {
            self.ui.say(e.clone());
            return Err(e);
        }
        Ok(params)
    }

    /// Stores the live state of the plugins the command `id` copies, replaces, removes or makes again: a copy is made
    /// from the stored state, and Undo brings a plugin back with it. Refuses a width change whose plugins' state can't
    /// be read or stored, as those made for the new width would go back to older settings.
    pub(crate) fn store_taken_plugin_states(&mut self, id: &str, params: &Value) -> Result<(), String> {
        // An edit made in a plugin's editor that the next poll would commit becomes the newest step, which is the one
        // Undo takes back: settle it before the slots are chosen, or they would be those of another step.
        if id == "edit.undo" {
            self.apply_last_editor_edits();
        }
        let slots = self.engine.plugin_slots_taken(id, params);
        let rewidens = matches!(id, "track.change_width" | "setup.main_format");
        let before = if rewidens { self.plugin_states_in(&slots) } else { Default::default() };
        let unstored = self.capture_plugin_states_of(&slots, rewidens);
        // Also when the change is refused below: what was stored is then what the next try finds.
        self.keep_replaced_states(before);
        if rewidens && !unstored.is_empty() {
            let why = "couldn't store the plugins' current settings, so the width wasn't changed";
            self.ui.say(crate::localization::text(why).to_string());
            return Err(why.to_string());
        }
        Ok(())
    }

    /// Say that a Merge Markers left copied track markers out, on the status line and to screen
    /// readers, and take that warning back when a later paste skips none. It is its own function so
    /// the command dispatcher stays within its complexity budget.
    fn report_merge_marker_skips(&mut self, id: &str, v: &Value) {
        if id != "edit.paste_merge_markers" {
            return;
        }
        let skipped = v["skipped"].as_u64().unwrap_or(0);
        if skipped > 0 {
            let warning = if skipped == 1 {
                crate::localized_format!("1 copied track marker was skipped: its track is gone")
            } else {
                crate::localized_format!("{n} copied track markers were skipped: their tracks are gone", n = skipped)
            };
            self.ui.status = warning.clone();
            self.ui.announcement = warning.clone();
            self.ui.announcements += 1;
            self.ui.merge_markers_warning = warning;
        } else {
            // A later paste that skips nothing takes back its own warning, not another message.
            if self.ui.status == self.ui.merge_markers_warning {
                self.ui.status.clear();
            }
            self.ui.merge_markers_warning.clear();
        }
    }

    /// New tracks count their inputs up only as far as the interface goes, so `track.new` is told how many it has.
    /// The count is the open input's, or a cached answer probed off the UI thread (`input_width`): the audio driver
    /// is never asked synchronously on startup, device changes, or during an edit, as it can stall. While neither is
    /// known, a background probe starts and the command counts as without a device. Only audio tracks take a
    /// hardware input, so no other kind is told.
    fn count_device_inputs(&mut self, id: &str, params: &Value) {
        let audio = |row: &Value| {
            row.get("kind")
                .and_then(Value::as_str)
                .is_none_or(|kind| soundcraft_model::TrackKind::from_id(kind) == Some(soundcraft_model::TrackKind::Audio))
        };
        if id == "track.new" && params.get("rows").and_then(Value::as_array).map_or_else(|| audio(params), |rows| rows.iter().any(audio)) {
            let channels = self.probe_input_width();
            self.engine.device_inputs = (channels > 0).then_some(channels);
        }
    }

    fn run_following(&mut self, id: &str, mut params: Value, follow_notes: bool) -> Result<Value, String> {
        let _language = crate::localization::enter(self.ui.language);
        // Every direct control command takes this path. Do not let one adopt media or open
        // another writer onto the reserved destination while the modal's worker is publishing.
        // Releasing a sounding MIDI note is not a document edit or a file write. A timed
        // audition can expire while publication is holding the rest of the commands.
        let releasing_audition = id == "midi.audition" && params.get("on").and_then(Value::as_bool) == Some(false);
        if !releasing_audition && let Some(result) = bounce::publication_command(self, id) {
            return result;
        }
        self.add_timeline_width(id, &mut params);
        if matches!(id, "session.new" | "session.open" | "session.close" | "session.revert" | "session.recovery.open")
            && bounce::refuses_session_switch(self)
        {
            return Err(self.ui.status.clone());
        }
        self.refuse_second_freeze(id)?;
        if let Some(r) = self.run_recovery(id, &params).or_else(|| menus::run_ui_command(self, id, &params)) {
            if id == "ui.set" && r.is_ok() && params.get("status").is_some() {
                self.document_command_status = None;
            }
            return r;
        }
        if let Some(why) = self.refused_while_opening(id) {
            return Err(why);
        }
        if crate::export::is_detached(id) {
            self.settle_take_tail();
            return self.run_detached_export(id, &params);
        }
        self.count_device_inputs(id, &params);
        // Undo and Redo can change what a drag picked up in ways its snapshot doesn't see (the
        // automation that goes with it): a drag in progress drops nothing after either.
        if matches!(id, "edit.undo" | "edit.redo") {
            self.drag_origin = None;
            self.take_waiting_edits();
            // Undo can remove a track and a later one take its id: a MIDI Track Offset still being dragged is the
            // old track's.
            self.ops.forget_offset_drag();
        }
        let replacing = matches!(id, "session.new" | "session.open" | "session.close" | "session.revert");
        self.settle_take_tail_for(id, replacing);
        let stored = self.store_moved_plugin_states(id, &params)?;
        let mut unread = Vec::new();
        if !stored && stores_plugin_settings(id) {
            // Third-party plugins keep state the session can't see: store it first, so it is
            // saved and heard however the command was reached. An edit made in a plugin's editor
            // since the last poll is taken first, or a queued older value would be stored beside
            // the newer state.
            self.apply_last_editor_edits();
            unread = self.capture_plugin_states_checked();
        } else {
            self.store_taken_plugin_states(id, &params)?;
        }
        let mut params = self.ready_to_freeze(id, params)?;
        if id == "view.zoom_toggle" {
            crate::edit_window::leave_room_for_gutters(&self.engine, &mut params);
        }
        // The plan of a take still waiting to be placed: it goes with the open session, so it stays when that one does.
        let waiting_take = replacing.then(|| self.take_plan.clone()).flatten();
        let (keep_take, take_note) = replacing.then(|| self.preserve_unplaced_take()).transpose()?.unwrap_or_default();
        let keep_recovered = replacing && self.keep_recovered();
        let pre_fader_before = self.changed_send_pre_fader(id, &params);
        let history_result = match id {
            "edit.undo" => Some("undone"),
            "edit.redo" => Some("redone"),
            _ => None,
        };
        let send_history = history_result.map(|result| (result, self.engine.session_arc()));
        // The note and range edits (from their view or an agent) don't say where every note went: the selection then
        // stays on the notes it can still tell by value. The roll's own edits then select what the command returns.
        let by_value = matches!(
            id,
            "midi.notes_cut"
                | "midi.notes_paste"
                | "midi.notes_duplicate"
                | "midi.notes_split"
                | "midi.notes_join"
                | "midi.notes_fix_overlaps"
                | "midi.notes_set"
                | "midi.range_cut"
                | "midi.range_delete"
                | "midi.range_insert"
        );
        // A send moved or copied onto a used slot can change that slot's pre/post: announce it as
        // Undo and Redo of the same move do.
        let transfer_before = ["mix.send_transfer", "mix.headphone_mix"].contains(&id).then(|| self.engine.session_arc());
        // The MIDI Editor's selection and gestures name notes by index. Whatever the command is
        // and wherever it came from (a menu, a shortcut, another client), the editor has to
        // follow the notes if the command changes them (#2836).
        let notes_before = follow_notes.then(|| midi_editor::notes_in_use(self)).flatten();
        let focus_before = midi_editor::notes_under_focus(self);
        let tool_before = (id == "midi.editor_tool").then(|| soundcraft_engine::cmd::MidiEditorTool::current(self.engine.session()));
        #[cfg(any(unix, windows))]
        let sources_before = self.engine.session().sources.len();
        let trim_targets = self.trim_targets(id, &params).inspect_err(|message| self.ui.say(message.clone()))?;
        match self.engine.execute(id, &params) {
            Ok(mut v) => {
                self.clear_command_error(id);
                self.hand_off_audition(id, &mut v);
                self.refresh_trim_after_command(id, &params, trim_targets);
                self.dialogs.session_changed(self.engine.session());
                self.note_fingering(id, &params, &v);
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
                    self.show_restored_params(&before);
                    self.announce_restored_group_suspension(&before);
                    self.end_undone_rides();
                    crate::mix_window::follow_stopped_levels(self, result == "undone");
                }
                self.keep_engine_preferences(id);
                #[cfg(any(unix, windows))]
                if id == "media.configure" {
                    self.ui.media_catalog = self.engine.media_catalog.clone();
                    self.audio_health_report = None;
                    self.media.forget();
                    self.recent_changed = true;
                } else if id == "file.import_session_data" {
                    self.media.search_after_import(self.engine.session(), sources_before);
                }
                #[cfg(any(unix, windows))]
                if id == "file.import_aaf" && v["offline"].as_array().is_some_and(|o| !o.is_empty()) {
                    self.media.search_after_load();
                }
                if replacing {
                    // Note indices and gestures belong to the old session's clips (#443).
                    self.document_replaced();
                    self.announce_opened(&v, take_note);
                }
                if tool_before.is_some_and(|t| t != soundcraft_engine::cmd::MidiEditorTool::current(self.engine.session())) {
                    // A gesture belongs to the tool it began with: drop it when the tool changes,
                    // also when two changes land before the editor draws again.
                    self.midi.erasing = None;
                    self.midi.drag = None;
                    self.midi.band = None;
                }
                if let Some((clip, before)) = notes_before {
                    if by_value {
                        midi_editor::follow_notes_by_value(self, clip, before.as_deref());
                    } else {
                        midi_editor::follow_notes(self, clip, before.as_deref(), &v);
                    }
                }
                self.report_merge_marker_skips(id, &v);
                midi_editor::follow_focused_note(self, focus_before, &v);
                self.release_autosave_after(id, replacing, keep_take || keep_recovered);
                self.say_warning(id, &v);
                if id == "app.quit" {
                    self.request_quit();
                    // Only a quit sent by a request keeps unsaved work: `control` sets this again after.
                    self.quit_keeps_work = false;
                }
                if id == "options.scrolling" {
                    // Re-selecting a scrolling mode resumes the playhead follow.
                    self.edit_layout.follow_hold = false;
                }
                if id == "view.zoom_toggle_cancel" && v["canceled"] == true {
                    self.edit_layout.forget_zoom_back();
                }
                self.answer_direct_monitoring(id, &mut v);
                if id == "file.import_midi" && v["tempo_map_changed"] == true {
                    // #1702: say so when the file's tempo or meter replaced the session's, on the status
                    // line and through its live region, so a screen reader hears it too.
                    self.ui.say(crate::import::midi_tempo_replaced().to_owned());
                }
                if matches!(id, "edit.undo" | "edit.redo") {
                    self.dialogs.history_moved();
                    // Undo and Redo roll the id counter back too: a track made afterwards can take the id of one that went
                    // while a window not on screen still had a scroll request for it.
                    let s = self.engine.session();
                    self.edit_scroll_into_view = self.edit_scroll_into_view.filter(|t| s.track(*t).is_some());
                    self.mix_scroll_into_view = self.mix_scroll_into_view.filter(|t| s.track(*t).is_some());
                }
                bounce::explain_what_is_missing(self, &v);
                // Any other edit (or a replaced document) makes the next Undo something else.
                self.expire_song_start_warning();
                self.report_settings_not_saved(id, &unread, &mut v);
                match id {
                    "edit.move_clips" | "edit.move_clips_up" | "edit.move_clips_down" | "edit.move_block" => self.announce_clip_move(&v),
                    "edit.trim_block" => self.announce_block_trim(&v),
                    "mix.insert" => self.show_insert_section(&mut v),
                    "edit.paste" => self.announce_paste(&v),
                    "edit.heal" => self.announce_heal(&v),
                    "track.playlist_promote" => self.announce_promotion(&v),
                    "file.send_to_sibelius" => self.report_sent_score(&v),
                    "mix.load_plugin_preset" => self.reopen_loaded_editors(id, &params),
                    "edit.invert_clip_mute" => self.announce_clip_mute_inversion(&v),
                    "markers.recall" => self.show_marker_gone_to(&v),
                    "markers.next" | "markers.previous" => {
                        self.show_marker_gone_to(&v);
                        self.say_marker_gone_to(id == "markers.next", &v);
                    }
                    "track.scroll_to" => {
                        self.run("view.scroll_into_view", serde_json::json!({"track": v["track"], "reveal": true}))?;
                    }
                    "track.group_suspend_all" => self.announce_group_suspension(),
                    "edit.consolidate" => self.explain_video_only_consolidate(&params, &v),
                    "automation.copy_to_send" => self.announce_copy_to_send(&v),
                    "edit.fades_create" => self.report_fades(&v),
                    "track.merge_to_stereo" => self.report_merge(&v),
                    "mix.record_arm" => {
                        self.report_record_safe(&v);
                        self.explain_refused_takes(&v);
                    }
                    "mix.record_safe" => self.report_record_safe_switch(&v),
                    "event.move_song_start" => self.report_song_start(&v),
                    "edit.undo" | "edit.redo" => self.forget_song_start_warning(),
                    "track.split_into_mono" => self.report_split(&v),
                    "mix.headphone_mix" => self.report_headphone_mix(&params, &mut v),
                    _ => self.explain_result(id, &v),
                }
                if id == "track.clear_clip_indicators" {
                    self.meters.values_mut().chain([&mut self.main_meter]).for_each(|m| m.clip = false);
                }
                self.mix_find.follow(self.engine.session());
                Ok(v)
            }
            Err(e) => {
                self.keep_waiting_take(replacing, waiting_take);
                self.show_command_error(id, &e);
                log::warn!("{id}: {e}");
                Err(e.to_string())
            }
        }
    }

    /// The engine keeps the Sample Rate Conversion Quality, this computer's preference: keep the
    /// saved one with it however `setup.src_quality` was reached (Preferences, an agent, a script).
    fn keep_engine_preferences(&mut self, id: &str) {
        if id == "setup.src_quality" {
            self.ui.src_quality = self.engine.src_quality().id().into();
        }
    }

    /// [`Self::run`] for a caller with a live region of its own that says why the command was refused: the status line
    /// only shows it, so it isn't heard twice.
    pub(crate) fn run_quietly(&mut self, id: &str, params: Value) -> Result<Value, String> {
        let result = self.run(id, params);
        if result.is_err() {
            self.ui.announcement.clear();
        }
        result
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

    /// Recalls a marker clicked in the timeline. The view stays where it is, so the second press of
    /// a double-click lands on the marker the first one did.
    pub(crate) fn recall_clicked_marker(&mut self, params: Value) -> Result<Value, String> {
        let scroll = self.engine.session().edit.zoom.scroll;
        let went = self.run("markers.recall", params);
        self.marker_shown = None;
        if self.engine.session().edit.zoom.scroll != scroll {
            let _ = self.engine.execute("view.scroll", &serde_json::json!({ "to": scroll }));
        }
        went
    }

    /// Scrolls to the marker a command went to, if it is out of view. Playback has its own way of
    /// following the playhead.
    fn show_marker_gone_to(&mut self, result: &Value) {
        if !self.engine.will_play()
            && let Some(at) = result["at"].as_i64()
        {
            self.scroll_into_view(at, 0.25);
            self.marker_shown = Some(at);
        }
    }

    /// Says which marker Next or Previous Marker went to, or that there was none.
    fn say_marker_gone_to(&mut self, next: bool, result: &Value) {
        let s = self.engine.session();
        let marker = result["at"].as_i64().and_then(|at| s.markers.iter().find(|m| m.start == at));
        self.ui.status = match marker {
            Some(m) => crate::edit_window::position_line(s, m),
            None => crate::localization::text(if next { "No next marker" } else { "No previous marker" }).to_owned(),
        };
        self.ui.announce_status();
    }

    /// The zoom commands centre the playhead while playing, else the insertion point, on the timeline, whose width
    /// only the window knows.
    fn add_timeline_width(&self, id: &str, params: &mut Value) {
        let [x0, _, x1, _] = self.edit_layout.timeline;
        if matches!(id, "view.zoom_in" | "view.zoom_out" | "view.zoom_by")
            && x1 > x0
            && let Some(p) = params.as_object_mut()
        {
            p.entry("width_px").or_insert(serde_json::json!(x1 - x0));
        }
    }

    /// Says what Merge into Stereo couldn't take over from the two mono tracks, which can change how they sound.
    fn report_merge(&mut self, v: &Value) {
        let text = crate::localization::text;
        let names = v["started_fresh"].as_array().into_iter().flatten().filter_map(Value::as_str).map(|what| match what {
            "level" => text("level"),
            "pan" => text("pan"),
            "mute" => text("mute"),
            "solo" => text("solo"),
            "polarity" => text("polarity"),
            "trim" => text("trim"),
            "vca" => text("VCA"),
            "sends" => text("sends"),
            "send_pan" => text("send pan automation"),
            "automation" => text("automation mode"),
            "inactive" => text("inactive state"),
            _ => text("timebase"),
        });
        let fresh = names.collect::<Vec<_>>().join(", ");
        let plugins = v["plugins_left_out"].as_u64().unwrap_or(0) > 0;
        self.ui.say(match (fresh.is_empty(), plugins) {
            (true, false) => return,
            (true, true) => text("Merged into stereo without the plug-ins, which stay on the mono tracks").to_string(),
            (false, false) => crate::localized_format!("Merged into stereo. Not kept: {settings}", settings = fresh),
            (false, true) => {
                crate::localized_format!("Merged into stereo without the plug-ins. Not kept: {settings}", settings = fresh)
            }
        });
    }

    /// Says which way Record Safe was switched, in place of the hint a refused click may have left.
    fn report_record_safe_switch(&mut self, v: &Value) {
        let source = if v["value"] == true { "Record Safe on" } else { "Record Safe off" };
        self.ui.status = crate::localization::text(source).to_string();
        self.ui.announce_status();
    }

    /// Says how many tracks Record Safe kept from being record-enabled with the others.
    fn report_record_safe(&mut self, v: &Value) {
        self.ui.status = match v["record_safe"].as_array().map_or(0, Vec::len) {
            0 => {
                // Undo can have released the track the hint is about.
                if self.ui.status == crate::solo_mute::record_safe_refusal() {
                    self.ui.status.clear();
                }
                return;
            }
            1 => crate::localization::text("1 track in Record Safe was not record-enabled").to_string(),
            n => crate::localized_format!("{n} tracks in Record Safe were not record-enabled", n = n),
        };
        self.ui.announce_status();
    }

    /// Says that Split into Mono left the track's plug-ins out of the new tracks, which can change how they sound.
    fn report_split(&mut self, v: &Value) {
        match v["plugins_left_out"].as_u64().unwrap_or(0) {
            0 => {}
            1 => self.ui.say(crate::localized_format!("Split into mono tracks without its plug-in, which stays on the original track")),
            n => self.ui.say(crate::localized_format!("Split into mono tracks without the {n} plug-ins, which stay on the original track", n = n)),
        }
    }

    /// Says how many tracks a headphone mix has now, and which of the chosen ones it doesn't have and why. An
    /// output the device in use doesn't have plays nothing for now: the status line and the result (`available`) say so.
    fn report_headphone_mix(&mut self, params: &Value, v: &mut Value) {
        let output = params.get("output").and_then(Value::as_str).unwrap_or_default().trim();
        let count = v["sends"].as_array().map_or(0, Vec::len);
        let mut status = if count == 1 {
            crate::localized_format!("Headphone mix on {output}: 1 track", output = output)
        } else {
            crate::localized_format!("Headphone mix on {output}: {count} tracks", output = output, count = count)
        };
        let available = crate::mix_window::output_available(self, output);
        v["available"] = available.into();
        if !available {
            status = format!("{status}. {}", crate::localized_format!("{output} isn't available right now", output = output));
        }
        let left_out: Vec<String> = (v["left_out"].as_array().into_iter().flatten())
            .map(|l| format!("{} ({})", l["name"].as_str().unwrap_or_default(), crate::localization::text(l["why"].as_str().unwrap_or_default())))
            .collect();
        if !left_out.is_empty() {
            status = format!("{status}. {}", crate::localized_format!("Left out: {tracks}", tracks = left_out.join(", ")));
        }
        self.ui.say(status);
    }

    /// Says when Create Fades made a crossfade shorter than the selection, or left a boundary
    /// alone, because a clip has too little audio past it. The message is also heard through the
    /// status line's live region, as a repeat of it is.
    fn report_fades(&mut self, v: &Value) {
        let count = |key: &str| v.get(key).and_then(Value::as_u64).unwrap_or(0);
        if count("skipped") > 0 {
            self.ui.status = crate::localization::text("Some crossfades were not created: neither clip has audio past the boundary").to_string();
            self.ui.announce_status();
        } else if count("shortened") > 0 {
            self.ui.status = crate::localization::text("Crossfade shortened to the audio both clips have past the boundary").to_string();
            self.ui.announce_status();
        }
    }

    /// Says when moving the song start back took changes away with the time before the new start.
    fn report_song_start(&mut self, v: &Value) {
        if v["changes_lost"] == true {
            self.ui.status = song_start_changes_lost().to_string();
            self.song_start_warning_doc = Some(self.engine.session_arc());
            self.ui.announce_status();
        } else {
            self.forget_song_start_warning();
        }
    }

    /// Clears the changes-lost warning once the document is no longer the one the move left (another edit came after it).
    fn expire_song_start_warning(&mut self) {
        if self.song_start_warning_doc.as_ref().is_some_and(|doc| self.engine.edited_since(doc)) {
            self.forget_song_start_warning();
        }
    }

    /// Clears the changes-lost warning when it no longer applies (Undo or Redo moved the history, another edit
    /// came after the move, or a later move lost nothing), and leaves any other status alone.
    fn forget_song_start_warning(&mut self) {
        self.song_start_warning_doc = None;
        if self.ui.status == song_start_changes_lost() {
            self.ui.status.clear();
        }
    }
}

/// What the status line says when moving the song start back took changes away.
fn song_start_changes_lost() -> &'static str {
    crate::localization::text("The time taken away had tempo, meter, key or automation changes in it, and they went with it. Undo brings them back.")
}

/// What the status line says of the automation a paste, move or copy left out (`skipped_lanes`).
fn left_out_automation(v: &Value) -> Option<String> {
    match v["skipped_lanes"].as_u64().unwrap_or(0) {
        0 => None,
        1 => Some(crate::localized_format!("1 automation lane left out: its parameter can't be automated on that plugin")),
        n => Some(crate::localized_format!("{n} automation lanes left out: their parameters can't be automated on those plugins", n = n)),
    }
}
