use super::{SoundApp, midi_editor};

impl SoundApp {
    /// The open document was replaced outside [`Self::run`] (Recover, a session the browser read
    /// as bytes). Screenshot requests admitted for the old document must never receive the new
    /// one's pixels, so every replacement path bumps the epoch.
    pub(crate) fn document_replaced(&mut self) {
        self.audio_health_report = None;
        self.doc_epoch = self.doc_epoch.wrapping_add(1);
        self.pending_send_pre_fader.clear();
        self.editor_instrument_params.clear();
        self.replaced_states.clear();
        self.watched_plugins.clear();
        self.export_edits.clear();
        // What Undo changed, and where the last edit went, was the old session's too.
        self.history_moves.clear();
        self.instrument_panel_step = None;
        // Note indices and gestures belong to the old session's clips (#443); every document
        // replacement (run, Recover, a session the browser read) goes through here.
        self.midi = midi_editor::MidiEditorState::default();
        self.ops.identify_meter_sel = None;
        (self.edit_layout.press_view, self.edit_layout.stopped) = (None, None);
        self.stopped_volume_overrides.clear();
        self.stopped_send_overrides.clear();
        // The Output window shows a track of the old session: a track of the new one can have
        // the same id.
        self.ui.output_window = None;
        self.mix_find = crate::mix_window::MixFind::default();
        // Both plugin pickers may be aimed at a slot of the old session: the new one can reuse its track ids.
        self.plugin_browser.forget_targets();
        self.plugin_slot.forget_target();
        self.extra.insert_reveals.forget();
        self.pending_open = None;
        // Another session was opened while files waited for a crash notice: that later choice stands.
        self.open_after_crash_notice.clear();
        self.reopening.clear();
        self.pending_editors.clear();
        // A window not on screen has not taken its scroll request yet; the new session can reuse the track id.
        self.edit_scroll_into_view = None;
        self.mix_scroll_into_view = None;
        self.dialogs.session_replaced(self.doc_epoch);
        self.ops.clear_beat_analysis_range();
        // A Change Meter draft holds the old session's meter: Apply must not write it into the new one.
        if self.ops.discard_meter_draft() {
            self.ui.show_time_ops = false;
        }
        self.ops.forget_offset_drag();
        // A plan kept from a Stop that couldn't read a take is the old session's.
        self.take_plan = None;
        self.take_unread = false;
        self.take_notice = None;
        self.take_just_ended = false;
        self.take_unsaved = false;
        self.file_drops.forget_times();
        #[cfg(any(unix, windows))]
        {
            self.media.search_after_load();
            self.imports.cancel_links();
        }
        // A newer status, including a device warning, may have replaced the old command error.
        if self.document_command_status.take().is_some_and(|status| status == self.ui.status) {
            self.ui.status.clear();
        }
        // So is what the last save said about the old session's plugins.
        if self.save_note.take().is_some_and(|note| note == self.ui.status) {
            self.ui.status.clear();
        }
    }

    /// The session is modified, a plugin editor gesture still holds a state the session hasn't
    /// taken (see `editor_states_due`), or held instrument parameters are still queued outside
    /// the document. Closing must not discard that queue.
    pub(crate) fn has_unsaved_changes(&self) -> bool {
        self.engine.is_dirty() || !self.editor_states.is_empty() || !self.editor_instrument_params.is_empty()
    }

    /// Every two minutes, copy a modified session to the autosave folder (not while recording).
    /// Timed by the wall clock: egui's stands still while the window is hidden.
    pub(crate) fn autosave(&mut self) {
        let Some(dir) = self.autosave_dir.clone() else { return };
        let last = *self.last_autosave.get_or_insert_with(std::time::Instant::now);
        if last.elapsed().as_secs() < 120 || !self.has_unsaved_changes() || self.engine.transport.recording {
            return;
        }
        self.last_autosave = Some(std::time::Instant::now());
        self.capture_plugin_states();
        // Not waited for: writing a big session, or to a slow disk, would stop the window that long.
        // `autosave_changes` reports a failure.
        self.queue_autosave(dir);
    }

    /// Whether the status shows Stop's notice of a take it couldn't read and that the autosave
    /// failed: another failure has nothing to add to it.
    fn failed_autosave_said(&self) -> bool {
        self.take_unsaved && self.take_notice_shown()
    }

    /// Autosave a modified session within a second of every change, also while recording. The
    /// plugins' own state reaches the session when it changes in their windows (`apply_editor_edits`,
    /// `watch_plugin_windows`), and all of it every two minutes (`autosave`).
    pub(crate) fn autosave_changes(&mut self) {
        if self.autosaver.as_ref().is_some_and(soundcraft_engine::autosave::Autosaver::worked) {
            self.autosave_failure_heard = false;
            // (an older write that worked, while the one with the take's plan is still to come, saves no take)
            if self.autosaver.as_ref().is_some_and(soundcraft_engine::autosave::Autosaver::newest_saved) {
                self.waiting_take_saved();
            }
        }
        if let Some(e) = self.autosaver.as_ref().and_then(soundcraft_engine::autosave::Autosaver::failure) {
            // (Stop's notice says it already while it shows)
            if !self.failed_autosave_said() {
                self.say_autosave_failed(e);
            }
            self.take_unsaved |= self.take_plan.is_some();
        }
        if self.autosave_dir.is_none() || self.engine.revision == self.autosaved_rev {
            return;
        }
        self.autosaved_rev = self.engine.revision;
        // (a plan kept from a Stop that couldn't read a take is autosaved even with nothing else)
        if !self.engine.is_dirty() && self.take_plan.is_none() {
            // (an import Redo can bring back may have its autosave's copy as all that is left of it)
            if !self.engine.plays_unsaved_original() {
                self.release_autosave(false);
            }
        } else if let Some(root) = self.autosave_dir.clone() {
            self.queue_autosave(root);
        }
    }

    /// The plan of the take waiting to be placed is on disk after all, once an autosave worked after one that
    /// failed: Stop's notice, while it shows, no longer says to fix the autosave before quitting.
    fn waiting_take_saved(&mut self) {
        if self.take_plan.is_none() || !std::mem::take(&mut self.take_unsaved) || !self.take_notice_shown() {
            return;
        }
        let unread = super::playback::take_unread();
        let Some(notice) = self.take_notice.take() else { return };
        let Some(at) = notice.find(unread) else { return };
        let saved = format!("{} {}", &notice[..at + unread.len()], super::playback::take_waits());
        self.ui.status = self.ui.status.replacen(notice.as_str(), &saved, 1);
        self.take_notice = Some(saved);
        self.ui.announce_status();
    }

    /// Shows that autosave failed. Screen readers hear it once, until an autosave works again: a disk that stays
    /// unwritable fails again after every edit, and the reason can name another folder each time.
    fn say_autosave_failed(&mut self, e: impl std::fmt::Display) {
        let message = self.autosave_failure_status(e);
        if std::mem::replace(&mut self.autosave_failure_heard, true) {
            // The same words back on the status line would be published, and heard, again.
            if self.ui.announcement == message {
                self.ui.announcement.clear();
            }
            self.ui.status = message;
        } else {
            self.ui.say_for_sure(message);
        }
    }

    /// Hand the session to the autosaver for its folder under `root`.
    pub(super) fn queue_autosave(&mut self, root: std::path::PathBuf) {
        self.autosaved_rev = self.engine.revision;
        let w = self.autosaver.get_or_insert_with(|| soundcraft_engine::autosave::Autosaver::new(root));
        w.write(self.engine.session_arc(), self.engine.path.clone(), self.take_plan.clone());
    }

    /// Write the session to its own folder under `root` and wait for it, for ever without a `limit`;
    /// an error when that failed, or took longer than the limit (the write goes on in the background,
    /// and the take plan counts as not saved until a later write says it is).
    /// With a `limit`, the caller announces the status that says why it failed.
    fn autosave_to(&mut self, root: &std::path::Path, limit: Option<std::time::Duration>) -> Result<(), String> {
        // A background write that worked before this one says nothing of how this one goes.
        if let Some(w) = &self.autosaver {
            w.worked();
        }
        self.queue_autosave(root.to_path_buf());
        let Some(w) = &self.autosaver else { return Ok(()) };
        let written = limit.map_or_else(|| w.flush(), |limit| w.flush_within(limit)).map_err(|e| e.to_string());
        let worked = w.worked();
        self.take_unsaved = written.is_err() && self.take_plan.is_some();
        match &written {
            // It works again, so the next failure is news. (A write that only reported a failure, of the list of
            // take folders, didn't work: that failure is still to come.)
            Ok(()) if worked => self.autosave_failure_heard = false,
            Ok(()) => {}
            Err(e) => {
                if limit.is_some() {
                    self.autosave_failure_heard = true;
                    self.ui.status = self.autosave_failure_status(e);
                } else {
                    self.say_autosave_failed(e);
                }
            }
        }
        written
    }

    /// The status for an autosave that failed with `e`. While a take waits to be placed, its plan is
    /// what the autosave holds: the status says to fix it before quitting, as Stop did.
    fn autosave_failure_status(&self, e: impl std::fmt::Display) -> String {
        let failed = crate::localized_format!("Autosave failed: {e}", e = e);
        // (while it still records, Stop places the take without the autosave)
        if self.take_plan.is_none() || self.engine.transport.recording {
            return failed;
        }
        let fix = crate::localization::text(
            "Its place in the session couldn't be autosaved: fix that before you quit SoundCraft, or the take can't be recovered.",
        );
        format!("{fix} {failed}")
    }

    /// Autosave now, if the app has an autosave folder.
    pub(crate) fn write_autosave(&mut self) -> bool {
        self.autosave_dir.clone().is_some_and(|root| self.autosave_to(&root, None).is_ok())
    }

    /// [`Self::write_autosave`], giving up after `limit`: for a window that must keep answering
    /// while a disk that stalls instead of failing is waited on.
    pub(super) fn write_autosave_within(&mut self, limit: std::time::Duration) -> bool {
        self.autosave_dir.clone().is_some_and(|root| self.autosave_to(&root, Some(limit)).is_ok())
    }

    /// Prepare for the window and graphics device to be recreated: take plugin states out of any
    /// open editors, close those native editor windows, and write unsaved changes now rather than
    /// waiting for the next timed autosave. Playback, the engine and the session stay open.
    pub fn prepare_graphics_restart(&mut self) -> crate::GraphicsRestartSave {
        self.capture_plugin_states();
        if let Some(player) = &self.player {
            player.close_editors();
        }
        // The replacement window gets a fresh egui context: input queued for the dead one, texture
        // handles and context-bound panel state cannot carry over. Failing those control requests
        // is part of the restart contract; session state (including undo) stays open.
        crate::control::abort_window_bound_requests(self);
        self.video = Default::default();
        self.fonts_ready = false;
        self.fonts_installed = false;
        self.theme_applied = None;
        self.docking_context = None;
        self.sample_drop_targets.clear();
        self.pending_drops.clear();
        self.host_drops.clear();
        self.impulse_drop_targets.clear();
        self.sample_drop_fronts.clear();
        self.impulse_drop_fronts.clear();
        self.file_drops = Default::default();
        self.video_window = Default::default();
        self.host_geometry = None;
        self.frame_os_theme = None;
        if !self.has_unsaved_changes() {
            crate::GraphicsRestartSave::NoChanges
        } else if self.autosave_dir.is_none() {
            crate::GraphicsRestartSave::Unavailable
        } else if self.write_autosave() {
            crate::GraphicsRestartSave::Written
        } else {
            crate::GraphicsRestartSave::Failed
        }
    }

    /// Close this session for a replacement process, and say what that process opens: the unsaved
    /// work, or the session file when nothing was unsaved. `None` when the unsaved work could not
    /// be kept where that process finds it: only this one holds it then, so the session stays open.
    pub fn hand_over_session(&mut self) -> Option<crate::SessionHandover> {
        let keep = self.finish_take_for_close();
        if keep {
            self.capture_plugin_states();
            if !self.write_autosave() {
                return None;
            }
        }
        self.release_autosave(keep);
        if let Some(w) = &self.autosaver {
            let _ = w.flush();
        }
        if !keep {
            return Some(self.engine.path.as_ref().map_or(crate::SessionHandover::Nothing, |path| crate::SessionHandover::Open(path.into())));
        }
        let kept = self.autosaver.as_ref().and_then(soundcraft_engine::autosave::Autosaver::kept);
        let found = self.autosave_dir.as_deref().map(soundcraft_engine::autosave::leftovers).unwrap_or_default();
        if let Some(dir) = kept.filter(|dir| found.iter().any(|left| &left.dir == dir)) {
            return Some(crate::SessionHandover::Recover(dir));
        }
        // The next frame writes it to a new folder.
        self.autosaved_rev = 0;
        None
    }

    /// Copy the open session, unsaved changes included, into a new folder in `parent`, for a
    /// process that must end although its autosave can't be written. Returns the session file.
    pub fn save_unkept_session(&mut self, parent: &std::path::Path) -> Option<std::path::PathBuf> {
        self.capture_plugin_states();
        let root = soundcraft_engine::autosave::create_unique_folder(parent, "SoundCraft-unsaved")
            .inspect_err(|e| log::error!("{}: {e}", parent.display()))
            .ok()?;
        let w = soundcraft_engine::autosave::Autosaver::new(root);
        w.write(self.engine.session_arc(), self.engine.path.clone(), self.take_plan.clone());
        w.flush().inspect_err(|e| log::error!("the unsaved session could not be copied: {e}")).ok()?;
        w.close(true);
        w.flush().ok()?;
        w.kept().map(|dir| dir.join("session.scraft"))
    }

    /// With no autosave folder nothing can keep the plan of a take waiting to be placed, and no
    /// later launch could recover it: drop it, so a switch, Recover and Record aren't refused for
    /// good. Returns the note for the status when it dropped a plan.
    pub(crate) fn drop_plan_without_autosave(&mut self) -> Option<String> {
        if self.take_plan.is_none() || self.autosave_dir.is_some() {
            return None;
        }
        self.take_plan = None;
        Some(
            crate::localization::text(
                "There is no autosave folder to keep the unplaced recording in, so it won't be placed in the session. The audio stays where it was recorded.",
            )
            .to_owned(),
        )
    }

    /// Persist an unplaced take before the session holding its track IDs can be replaced.
    /// A failed write leaves the old session and plan in place; the caller must not switch.
    /// With no autosave folder nothing can keep the plan: it is dropped, with a status saying
    /// so, instead of refusing every switch. True when the plan was kept, and that status, for
    /// a switch that has something to say of its own.
    pub(crate) fn preserve_unplaced_take(&mut self) -> Result<(bool, Option<String>), String> {
        if self.take_plan.is_none() || self.engine.transport.recording {
            return Ok((false, None));
        }
        if let Some(note) = self.drop_plan_without_autosave() {
            self.ui.status.clone_from(&note);
            return Ok((false, Some(note)));
        }
        self.capture_plugin_states();
        if self.write_autosave() {
            return Ok((true, None));
        }
        let message = crate::localization::text("Could not preserve the unplaced recording. The session was not changed.").to_owned();
        self.ui.say(message.clone());
        Err(message)
    }

    /// Before the session is replaced: whether it is work a command recovered and nobody saved. Its
    /// autosave is the only copy, so it is brought up to date and stays.
    pub(super) fn keep_recovered(&mut self) -> bool {
        let keep = self.recovered_by_command && self.has_unsaved_changes();
        if keep {
            self.capture_plugin_states();
            self.write_autosave();
        }
        keep
    }

    /// Done with this session's autosave folder: keep it for the next launch, or delete it.
    pub(crate) fn release_autosave(&mut self, keep: bool) {
        if let Some(w) = &self.autosaver {
            w.close(keep);
        }
    }

    /// SoundCraft's Quit, from the command or the control channel: the window closes without
    /// asking. A take still recording or in its punch tail then is noted, so it stays (see
    /// `close_autosave`) even when its tail ends before the window closes.
    pub(crate) fn request_quit(&mut self) {
        self.take_at_quit |= self.engine.transport.recording || self.take_tail.is_some();
        self.quit_requested = true;
    }

    /// Done with the open session. Unsaved changes stay in its autosave folder for the next
    /// launch, unless the user quit with SoundCraft's Quit (one a script sent asks nobody, so it
    /// keeps them, see `control`); a take still recording, or still taking in its punch tail (when
    /// Quit was asked for, or now), is finished and always stays.
    /// The plan of a take Stop couldn't read always stays too, Quit or not: without it nothing
    /// knows where to place the take. So does work a command recovered, until it is saved. (With no
    /// autosave folder nothing stays: Stop and a session switch drop that plan,
    /// [`Self::drop_plan_without_autosave`].)
    pub fn close_autosave(&mut self) {
        let keep = self.finish_take_for_close();
        if keep {
            self.editor_poll_due = true;
            self.apply_editor_edits();
            self.capture_plugin_states();
            self.write_autosave();
        }
        self.release_autosave(keep);
        if let Some(w) = &self.autosaver {
            let _ = w.flush();
        }
    }

    /// Finish a take still recording before the session closes, and say whether the session's
    /// autosave has to stay (see [`Self::close_autosave`]).
    fn finish_take_for_close(&mut self) -> bool {
        let recording = self.take_at_quit || self.engine.transport.recording || self.take_tail.is_some();
        if self.engine.transport.recording {
            self.stop_play_unasked();
        }
        self.settle_take_tail();
        let asked_to_drop = self.quit_requested && !self.quit_keeps_work && !self.recovered_by_command;
        self.take_plan.is_some() || (self.has_unsaved_changes() && (recording || !asked_to_drop))
    }

    /// Run part of a frame. If it panics, the session is autosaved (once per change) and the app
    /// carries on instead of quitting.
    pub fn guarded(&mut self, f: impl FnOnce(&mut SoundApp)) {
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(self))).is_ok() || self.panic_rev == self.engine.revision {
            return;
        }
        self.panic_rev = self.engine.revision;
        let saved = self.engine.is_dirty() && self.write_autosave();
        self.ui.say(if saved {
            crate::localization::text(
                "SoundCraft hit an internal error (see the log). Your changes were autosaved: save them, then restart SoundCraft.",
            )
            .into()
        } else {
            crate::localization::text("SoundCraft hit an internal error (see the log). Restart SoundCraft to be safe.").into()
        });
    }

    /// `session.recovery.open` and `.discard` in the window: what the recovery question's buttons
    /// do, for the unsaved work `params` names, which the question then no longer offers.
    pub(super) fn run_recovery(&mut self, id: &str, params: &serde_json::Value) -> Option<Result<serde_json::Value, String>> {
        if !matches!(id, "session.recovery.open" | "session.recovery.discard") {
            return None;
        }
        // A punch still in its tail is unsaved work too: placed before anything asks for that.
        if id == "session.recovery.open" {
            self.settle_take_tail();
        }
        let left = soundcraft_engine::recovery::target(&self.engine, id, params, self.has_unsaved_changes());
        let done = left.map_err(|e| e.to_string()).and_then(|left| {
            let done = if id == "session.recovery.open" {
                self.try_recover(&left, true)?
            } else {
                self.engine.execute(id, params).map_err(|e| e.to_string())?
            };
            self.leftovers.retain(|l| *l != left);
            Ok(done)
        });
        if let Err(e) = &done {
            self.ui.say(crate::localization::error_text(e));
        }
        Some(done)
    }

    /// Replace the open session with unsaved work an earlier run left behind; the status line says
    /// how it went. Unsaved changes in the open one go to its autosave first; when they can't be
    /// written there, nothing is replaced. Work that wasn't recovered stays on offer.
    /// False when it was not recovered.
    pub fn recover(&mut self, left: &soundcraft_engine::autosave::Leftover) -> bool {
        if self.try_recover(left, false).is_err() {
            // The autosave is still there: it can be tried again without a restart.
            self.offer_again(left);
            return false;
        }
        true
    }

    /// [`Self::recover`], returning what `session.recovery.open` answers. `by_command`: that asked for
    /// it, so the recovery folder stays when some of its audio is missing.
    fn try_recover(&mut self, left: &soundcraft_engine::autosave::Leftover, by_command: bool) -> Result<serde_json::Value, String> {
        if self.engine.transport.recording {
            let message = crate::localization::text("Stop recording before recovering other work.").to_owned();
            self.ui.say(message.clone());
            return Err(message);
        }
        // Held until it is recovered and autosaved again, so no other SoundCraft opens it meanwhile.
        let claim = soundcraft_engine::autosave::claim(left).map_err(|e| {
            let status = crate::localized_format!("Couldn't recover “{name}”: {e}", name = left.name, e = e);
            self.ui.say(status.clone());
            status
        })?;
        self.settle_take_tail();
        let (mut keep_current, take_note) = self.preserve_unplaced_take()?;
        if !keep_current && self.autosave_dir.is_some() && self.has_unsaved_changes() {
            self.capture_plugin_states();
            keep_current = self.write_autosave();
            // A command only gets here when told to drop them (`replace`).
            if !keep_current && !by_command {
                let message = crate::localization::text(
                    "Couldn't keep the open session's unsaved changes, so nothing was recovered. Save the open session, then recover again.",
                )
                .to_owned();
                self.ui.say(message.clone());
                return Err(message);
            }
        }
        if !keep_current {
            self.close_autosave();
        }
        match soundcraft_engine::autosave::recover_with_status(&mut self.engine, left) {
            Ok((missing, keep_plan)) => {
                if keep_current {
                    self.release_autosave(true);
                }
                self.document_replaced();
                self.recovered_by_command = by_command;
                // One with a take on a drive that isn't connected, or with a plan that can't be read,
                // is kept to be recovered again.
                let autosaved = self.autosave_dir.clone().map(|root| self.autosave_to(&root, None));
                let incomplete = (by_command && !missing.is_empty()) || soundcraft_engine::autosave::holds_unread_audio(&self.engine, left);
                let removed = autosaved == Some(Ok(())) && keep_plan.is_none() && !incomplete && claim.discard();
                let mut answer = soundcraft_engine::recovery::opened(&self.engine, left, &missing, keep_plan, removed);
                let mut status = match missing.len() {
                    0 => crate::localized_format!("Recovered “{name}”. Save it to keep the changes.", name = left.name),
                    n => crate::localized_format!(
                        "Recovered “{name}”, but {n} audio file(s) are missing or cut off. Save it to keep the changes.",
                        name = left.name,
                        n = n
                    ),
                };
                if let Some(why) = keep_plan {
                    use soundcraft_engine::autosave::PlanKept;
                    let kept = match why {
                        PlanKept::CatalogOff => crate::localized_format!(
                            "A take recorded into a Media Folder stays on disk while the Media Catalog is off: save your work, turn the Media Catalog back on and restart SoundCraft, then recover “{name}” again to place it.",
                            name = left.name
                        ),
                        PlanKept::NotListed => crate::localized_format!(
                            "A take recorded into a folder that is no longer in the Media Folders list stays on disk: save your work, add that folder back to the Media Folders list in Preferences, then recover “{name}” again to place it.",
                            name = left.name
                        ),
                        PlanKept::Away => crate::localized_format!(
                            "A take recorded into a Media Folder that isn't connected stays on disk: save your work, reconnect that folder and restart SoundCraft, then recover “{name}” again to place it.",
                            name = left.name
                        ),
                        PlanKept::Unreadable => crate::localized_format!(
                            "The note about a take that was being recorded can't be read, so that take isn't placed. Its audio may be in {folder}. SoundCraft offers “{name}” again at every start until you discard it.",
                            folder = soundcraft_engine::autosave::takes_folder(left).display(),
                            name = left.name
                        ),
                    };
                    status = format!("{status} {kept}");
                }
                // The session file may have been saved since this autosave, so the recovery has no
                // file of its own and saving it can't replace that newer work.
                if left.origin.is_some() && self.engine.path.is_none() {
                    let elsewhere = crate::localization::text("Its session file may have changed since, so save this recovery as a new session.");
                    status = format!("{status} {elsewhere}");
                }
                if let Some(Err(e)) = autosaved {
                    let failed = crate::localized_format!("Autosave failed: {e}", e = e);
                    status = format!("{status} {failed}");
                    answer["autosave_error"] = e.into();
                }
                // The take of the session left behind won't be placed, and the user is told so too.
                if let Some(note) = take_note {
                    status = format!("{status} {note}");
                }
                self.ui.say(status);
                Ok(answer)
            }
            Err(e) => {
                let mut status = crate::localized_format!("Couldn't recover “{name}”: {e}", name = left.name, e = e);
                // The plan was dropped before the attempt, so the note holds whether or not it succeeded.
                if let Some(note) = take_note {
                    status = format!("{status} {note}");
                }
                self.ui.say(status.clone());
                Err(status)
            }
        }
    }

    /// Puts `left` back on the list it was taken off to be recovered, when nothing was recovered.
    fn offer_again(&mut self, left: &soundcraft_engine::autosave::Leftover) {
        if !self.leftovers.contains(left) {
            self.leftovers.insert(0, left.clone());
        }
    }

    /// The most recent autosave, if any.
    pub fn latest_autosave(&self) -> Option<std::path::PathBuf> {
        let dir = self.autosave_dir.as_ref()?;
        let mut best: Option<(std::time::SystemTime, std::path::PathBuf)> = None;
        for d in std::fs::read_dir(dir).ok()?.flatten() {
            for f in std::fs::read_dir(d.path()).into_iter().flatten().flatten() {
                let p = f.path();
                if p.extension().and_then(std::ffi::OsStr::to_str) == Some("scraft")
                    && let Ok(m) = f.metadata().and_then(|m| m.modified())
                    && best.as_ref().is_none_or(|(t, _)| m > *t)
                {
                    best = Some((m, p));
                }
            }
        }
        best.map(|(_, p)| p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A template saved over the open session's own file leaves the whole session only in the
    /// autosave, so one is written with the next frame.
    #[test]
    fn a_session_whose_file_was_replaced_is_autosaved_at_once() {
        let dir = std::env::temp_dir().join(format!("soundcraft-replaced-autosave-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        app.autosave_dir = Some(dir.join("Autosave"));
        let path = dir.join("Song").join("Song.scraft");
        app.run("session.save_as", serde_json::json!({"path": path})).unwrap();
        app.autosave_changes();
        assert!(app.latest_autosave().is_none());
        app.run("session.save_template", serde_json::json!({"path": path, "replace": true})).unwrap();
        app.autosave_changes();
        app.autosaver.as_ref().unwrap().flush().unwrap();
        assert!(app.latest_autosave().is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn work_to_recover_is_offered_again_when_an_unplaced_recording_can_not_be_kept() {
        use soundcraft_engine::{autosave, io};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Autosave");
        let edited = |folder: &std::path::Path| {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.autosave_dir = Some(folder.to_path_buf());
            app.run("track.new", serde_json::json!({"count": 1, "format": "mono", "name": "Vox"})).unwrap();
            app
        };
        edited(&root).close_autosave();
        let left = autosave::leftovers(&root);
        let blocked = dir.path().join("a file, not a folder");
        std::fs::write(&blocked, b"x").unwrap();
        let mut app = edited(&blocked);
        let take = io::Take { track: app.engine.session().tracks[0].id, path: "Vox_01.wav".into(), channels: 1 };
        app.take_plan =
            Some(io::Recording { start: 0, pass: None, punch: None, placement_offset: 0, record_offset: 0, rate: 48_000, takes: vec![take] });
        app.recover(&left[0]);
        assert!(app.take_plan.is_some(), "{}", app.ui.status);
        assert_eq!(app.leftovers, left);
        // Nor while a recording runs.
        app.leftovers.clear();
        app.engine.transport.recording = true;
        app.recover(&left[0]);
        assert_eq!(app.leftovers, left);
    }

    /// An autosave that can't be read just now stays on offer, and Recover works once it can be read again.
    #[test]
    fn work_that_could_not_be_recovered_is_offered_again() {
        use soundcraft_engine::autosave;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Autosave");
        let app = || {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.autosave_dir = Some(root.clone());
            app
        };
        let mut before = app();
        before.run("track.new", serde_json::json!({"count": 1, "format": "mono", "name": "Vox"})).unwrap();
        before.close_autosave();
        let left = autosave::leftovers(&root);
        let session = before.latest_autosave().unwrap();
        let away = dir.path().join("away.scraft");
        std::fs::rename(&session, &away).unwrap();
        let mut app = app();
        app.recover(&left[0]);
        assert!(app.engine.session().tracks.is_empty(), "{}", app.ui.status);
        assert_eq!(app.leftovers, left);
        std::fs::rename(&away, &session).unwrap();
        app.leftovers.clear();
        app.recover(&left[0]);
        assert_eq!(app.engine.session().tracks[0].name, "Vox", "{}", app.ui.status);
    }
}
