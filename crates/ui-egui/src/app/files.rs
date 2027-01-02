use super::{SoundApp, midi_editor};
use crate::RecoveryRetention;

/// What an autosave failure says while a take is waiting to be placed.
fn take_plan_unsaved() -> &'static str {
    crate::localization::text("Its place in the session couldn't be autosaved: fix that before you quit SoundCraft, or the take can't be recovered.")
}

impl SoundApp {
    /// The open document was replaced outside [`Self::run`] (Recover, a session the browser read
    /// as bytes). Screenshot requests admitted for the old document must never receive the new
    /// one's pixels, so every replacement path bumps the epoch.
    pub(crate) fn document_replaced(&mut self) {
        self.recovery_retention = RecoveryRetention::Normal;
        self.audio_health_report = None;
        self.doc_epoch = self.doc_epoch.wrapping_add(1);
        // Pending plug-in edits belong to the previous document, even when the new one reuses its track IDs.
        self.editor_states.clear();
        self.unstored_plugins.clear();
        self.settle_try_notes("");
        self.pending_send_pre_fader.clear();
        self.editor_instrument_params.clear();
        self.touched_params.clear();
        // The marker a command went to was the old session's.
        self.marker_shown = None;
        self.replaced_states.clear();
        self.watched_plugins.clear();
        self.export_edits.clear();
        // What Undo changed, and where the last edit went, was the old session's too.
        self.history_moves.clear();
        self.instrument_panel_step = None;
        // They name plugins of the old session.
        self.unasked.clear();
        self.stayed_open_for.clear();
        // Note indices and gestures belong to the old session's clips (#443); every document
        // replacement (run, Recover, a session the browser read) goes through here.
        self.midi = midi_editor::MidiEditorState::default();
        self.midi_moves.clear();
        self.touched_pans.clear();
        self.reset_midi_learn();
        self.ops.identify_meter_sel = None;
        self.edit_layout.forget_presses();
        self.stopped_volume_overrides.clear();
        self.stopped_send_overrides.clear();
        // The Output window shows a track of the old session: a track of the new one can have
        // the same id.
        self.ui.output_window = None;
        // What was played belongs to the old session: its tracks and tempo, not the new one's.
        self.collect_retro();
        self.retro.clear();
        self.mix_find = crate::mix_window::MixFind::default();
        // Both plugin pickers may be aimed at a slot of the old session: the new one can reuse its track ids.
        self.plugin_browser.forget_targets();
        self.plugin_slot.forget_target();
        self.extra.insert_reveals.forget();
        self.pending_open = None;
        self.loading_plugins = None;
        if let Some(p) = &self.player {
            p.session_replaced();
        }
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
        self.finishing = None;
        self.file_drops.forget_times();
        #[cfg(any(unix, windows))]
        {
            self.media.search_after_load();
            self.imports.cancel_links();
        }
        // A newer status, including a device warning, may have replaced what was said about the old session, or stand in
        // front of it, and Low Latency Monitoring's own note behind it.
        if let Some(old) = self.document_command_status.take()
            && let (said, note) = self.before_note()
            && let Some(newer) = said.strip_suffix(old.as_str())
        {
            self.ui.status = format!("{} {note}", newer.trim_end()).trim().to_owned();
            self.status_seen.0.clone_from(&self.ui.status);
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
        self.engine.is_dirty() || !self.editor_states.is_empty() || !self.editor_instrument_params.is_empty() || self.finishing.is_some()
    }

    /// Try again to read the plugins whose last change couldn't be read, so one that can be read by
    /// now counts as a change. One that still can't leaves the session as it is.
    pub(crate) fn retry_unstored_plugins(&mut self) {
        if !self.unstored_plugins.is_empty() {
            self.capture_plugin_states();
        }
    }

    /// Every two minutes, copy a modified session, or one with a take waiting to be placed, to the
    /// autosave folder (not while recording).
    /// Timed by the wall clock: egui's stands still while the window is hidden.
    pub(crate) fn autosave(&mut self) {
        let Some(dir) = self.autosave_dir.clone() else { return };
        let last = *self.last_autosave.get_or_insert_with(std::time::Instant::now);
        // A freeze under way renders the settings read when it began, and is refused when they change: they
        // are read once it is over. What else changes is still saved within a second ([`Self::autosave_changes`]).
        let busy = self.engine.transport.recording || self.freeze.is_some();
        // A take plan waiting for recovery is written again too, in case its last write failed.
        let work = self.has_unsaved_changes() || self.take_plan.is_some() || !self.unstored_plugins.is_empty();
        // So is what should replace a recovery copy.
        let replacing = self.late_copy == crate::LateCopy::Replacing;
        if last.elapsed().as_secs() < 120 || !(work || replacing) || busy {
            return;
        }
        // Set also when there turns out to be nothing to save: reading every plugin can take long, so a
        // plugin that still can't be read waits two minutes for its next try too.
        self.last_autosave = Some(std::time::Instant::now());
        // (what replaces a recovery copy is all there)
        if work {
            self.capture_plugin_states();
            // (the next save says it: not every two minutes)
            self.unasked.clear();
        }
        if self.has_unsaved_changes() || self.take_plan.is_some() || replacing {
            // Not waited for: writing a big session, or to a slow disk, would stop the window that long.
            // `autosave_changes` reports a failure.
            self.queue_autosave(dir);
        }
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
        if self.late_copy == crate::LateCopy::Replacing && self.autosaver.as_ref().is_some_and(soundcraft_engine::autosave::Autosaver::newest_saved) {
            self.late_copy = crate::LateCopy::None;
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
            if !self.engine.plays_unsaved_original() && !self.engine.needs_recovery_copy() {
                self.release_autosave(false);
            } else if self.late_copy != crate::LateCopy::None
                && let Some(root) = self.autosave_dir.clone()
            {
                // The folder stays, but not with older settings and a note about a plugin that has answered.
                self.queue_autosave(root);
            }
        } else if let Some(root) = self.autosave_dir.clone() {
            self.queue_autosave(root);
        }
    }

    /// Write what a Stop the user asked for left, and wait for it: the autosave of the pass holds
    /// its plan with no Stop's mark, and a crash before the next write would recover the take as
    /// one cut off. With nothing to keep, the folder goes.
    pub(super) fn autosave_after_stop(&mut self) {
        let Some(root) = self.autosave_dir.clone() else { return };
        if self.engine.is_dirty() || self.take_plan.is_some() {
            self.queue_autosave(root);
        } else {
            self.autosaved_rev = self.engine.revision;
            self.release_autosave(false);
        }
        if let Some(Err(e)) = self.autosaver.as_ref().map(soundcraft_engine::autosave::Autosaver::flush) {
            self.ui.status = crate::localized_format!("{status} Autosave failed: {e}", status = self.ui.status, e = e);
        }
    }

    /// The plan of the take waiting to be placed is on disk after all, once an autosave worked after one that
    /// failed: Stop's notice, while it shows, no longer says to fix the autosave before quitting.
    fn waiting_take_saved(&mut self) {
        if self.take_plan.is_none() || !std::mem::take(&mut self.take_unsaved) || !self.take_notice_shown() {
            return;
        }
        let in_media = self.take_plan.as_ref().is_none_or(|plan| plan.in_media_folder());
        let unread = super::playback::take_unread(in_media);
        let Some(notice) = self.take_notice.take() else { return };
        let Some(at) = notice.find(unread) else { return };
        let saved = format!("{} {}", &notice[..at + unread.len()], super::playback::take_waits(in_media));
        let mut status = self.ui.status.replacen(notice.as_str(), &saved, 1);
        if let Some(at) = status.find(&saved) {
            let end = at + saved.len();
            if status[end..].trim_start().starts_with(take_plan_unsaved()) {
                status.truncate(end);
            }
        }
        self.ui.status = status;
        if let Some(stopped) = &mut self.stopped_take {
            *stopped = stopped.replacen(notice.as_str(), &saved, 1);
        }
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
        if self.late_copy == crate::LateCopy::Stands {
            self.late_copy = crate::LateCopy::Replacing;
        }
        let w = self.autosaver.get_or_insert_with(|| soundcraft_engine::autosave::Autosaver::new(root));
        let stopped = self.take_plan_stopped && !self.engine.transport.recording;
        w.write_plan(self.engine.session_arc(), self.engine.path.clone(), self.take_plan.clone(), stopped);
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
    /// The disk that ended a take is often the autosave's too, so the failure can follow within a second: while the
    /// status still says that recording stopped and where the take was kept, that stays in front of it.
    fn autosave_failure_status(&self, e: impl std::fmt::Display) -> String {
        let failed = crate::localized_format!("Autosave failed: {e}", e = e);
        // (while it still records, Stop places the take without the autosave)
        let said = if self.take_plan.is_none() || self.engine.transport.recording {
            failed
        } else {
            let fix = take_plan_unsaved();
            format!("{fix} {failed}")
        };
        match self.stopped_take.as_ref().filter(|stopped| self.ui.status.starts_with(stopped.as_str())) {
            Some(stopped) => format!("{stopped} {said}"),
            None => said,
        }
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
        self.finish_waiting_pass();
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

    /// Discarding later edits does not confirm the destination of a scoped save.
    /// Keep the existing checkpoint without writing the discarded edits to it.
    fn keep_recovery_copy(&self) -> bool {
        self.engine.needs_recovery_copy() && (self.recovery_retention == RecoveryRetention::PendingSave || !self.engine.is_dirty())
    }

    /// Keep a recovered session's only copy across a switch.
    pub(super) fn keep_recovered(&mut self) -> bool {
        if self.recovery_retention == RecoveryRetention::UnsavedCommand && self.has_unsaved_changes() {
            self.capture_plugin_states();
            self.write_autosave();
            return true;
        }
        self.replace_late_copy();
        self.keep_recovery_copy()
    }

    /// Before the folder of a session with nothing unsaved is left for the next launch: the copy made while a plugin was
    /// late goes there too, when no frame came since.
    fn replace_late_copy(&mut self) {
        if self.late_copy != crate::LateCopy::None
            && !self.engine.is_dirty()
            && self.keep_recovery_copy()
            && let Some(root) = self.autosave_dir.clone()
        {
            self.queue_autosave(root);
        }
    }

    /// Done with this session's autosave folder: keep it for the next launch, or delete it.
    pub(crate) fn release_autosave(&mut self, keep: bool) {
        self.late_copy = crate::LateCopy::None;
        if let Some(w) = &self.autosaver {
            w.close(keep);
        }
    }

    /// SoundCraft's Quit, from the command or the control channel: the window closes without
    /// asking. A take still recording, in its punch tail or being finished then is noted, so it stays (see
    /// `close_autosave`) even when its tail ends before the window closes.
    pub(crate) fn request_quit(&mut self) {
        self.take_at_quit |= self.engine.transport.recording || self.take_tail.is_some() || self.finishing.is_some();
        #[cfg(not(target_arch = "wasm32"))]
        {
            if self.clip_export.needs_quit_snapshot() {
                self.apply_last_editor_edits();
            }
            self.quit_requested = !self.clip_export.defer_approved_quit(&self.engine, self.doc_epoch);
        }
        #[cfg(target_arch = "wasm32")]
        {
            self.quit_requested = true;
        }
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
        let recording = self.take_at_quit || self.engine.transport.recording || self.take_tail.is_some() || self.finishing.is_some();
        if self.engine.transport.recording {
            self.stop_play_unasked();
        }
        self.settle_take_tail();
        self.finish_waiting_pass();
        let asked_to_drop = self.quit_requested && !self.quit_keeps_work && self.recovery_retention != RecoveryRetention::UnsavedCommand;
        let keeps = recording || !asked_to_drop;
        if keeps {
            self.retry_unstored_plugins();
        }
        let write = self.take_plan.is_some() || (self.has_unsaved_changes() && keeps);
        if write {
            self.editor_poll_due = true;
            self.apply_editor_edits();
            self.capture_plugin_states();
            self.write_autosave();
        } else {
            self.replace_late_copy();
        }
        self.release_autosave(write || self.keep_recovery_copy());
        if let Some(w) = &self.autosaver {
            let _ = w.flush();
        }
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
            self.finish_waiting_pass();
            if !self.engine.transport.recording {
                // So is a plugin's change that couldn't be read and may be readable by now.
                self.retry_unstored_plugins();
            }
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
    pub fn recover(&mut self, left: &soundcraft_engine::autosave::Leftover) {
        if self.try_recover(left, false).is_err() {
            // The autosave is still there: it can be tried again without a restart.
            self.offer_again(left);
        }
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
        self.recover_claimed(left, claim, by_command)
    }

    /// Recover `left`, which `claim` holds until it is recovered and autosaved again, so no other
    /// SoundCraft opens it meanwhile. The caller has made sure that nothing is being recorded.
    pub(crate) fn recover_claimed(
        &mut self,
        left: &soundcraft_engine::autosave::Leftover,
        claim: soundcraft_engine::autosave::Claim,
        by_command: bool,
    ) -> Result<serde_json::Value, String> {
        self.settle_take_tail();
        // A plugin's change that couldn't be read may be readable by now. Before the take is kept, which writes the autosave.
        self.retry_unstored_plugins();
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
        // A failed recovery leaves the current document open. Saving it still
        // needs the live writer to confirm the previous save's directories.
        keep_current |= self.engine.needs_recovery_copy();
        if keep_current {
            self.replace_late_copy();
        } else {
            self.close_autosave();
        }
        match claim.recover(&mut self.engine) {
            Ok(soundcraft_engine::autosave::Recovered { missing, keep_plan, midi_unread, midi_gaps, midi_dropped }) => {
                if keep_current {
                    self.release_autosave(true);
                }
                self.document_replaced();
                if by_command {
                    self.recovery_retention = RecoveryRetention::UnsavedCommand;
                }
                // One with a take on a drive that isn't connected, or with a plan that can't be read,
                // is kept to be recovered again.
                let autosaved = self.autosave_dir.clone().map(|root| self.autosave_to(&root, None));
                let incomplete = (by_command && !missing.is_empty()) || soundcraft_engine::autosave::holds_unread_audio(&self.engine, left);
                let removed = autosaved == Some(Ok(()))
                    && keep_plan.is_none()
                    && !incomplete
                    && missing.is_empty()
                    && ((!left.is_copy() && self.engine.path == left.origin) || (left.recording && left.is_latest()))
                    && claim.retire_replaced(&mut self.engine, self.autosaver.as_ref().map(|writer| writer.replacement()));
                let mut answer = soundcraft_engine::recovery::opened(&self.engine, left, &missing, keep_plan, removed);
                // A movie that is away is among `missing` too, once.
                let movies = self.engine.session().videos.iter().filter(|v| v.offline.is_some()).count();
                let audio = missing.len().saturating_sub(movies);
                let mut status = match missing.len() {
                    0 if self.engine.path.is_none() => crate::localization::text("Recovered as a copy. Use Save As to keep it.").into(),
                    0 => crate::localized_format!("Recovered “{name}”. Save it to keep the changes.", name = left.name),
                    n if movies == 0 => crate::localized_format!(
                        "Recovered “{name}”, but {n} audio file(s) are missing or cut off. Save it to keep the changes.",
                        name = left.name,
                        n = n
                    ),
                    _ if audio == 0 => crate::localized_format!(
                        "Recovered “{name}”, but {n} movie(s) are missing. Save it to keep the changes.",
                        name = left.name,
                        n = movies
                    ),
                    _ => crate::localized_format!(
                        "Recovered “{name}”, but {audio} audio file(s) are missing or cut off, and {movies} movie(s) are missing. Save it to keep the changes.",
                        name = left.name,
                        audio = audio,
                        movies = movies
                    ),
                };
                if let Some(u) = left.unanswered() {
                    status = format!("{status} {}", super::unanswered_note(u));
                }
                if let Some(why) = keep_plan {
                    let kept = plan_kept_notice(left, why);
                    status = format!("{status} {kept}");
                }
                if !midi_unread.is_empty() && keep_plan != Some(soundcraft_engine::autosave::PlanKept::MidiUnread) {
                    let lost = crate::localization::text("Some of the recorded MIDI couldn't be read.");
                    status = format!("{status} {lost}");
                }
                if let Some(gap) = super::midi::midi_take_problem(midi_gaps, &midi_dropped, 0, true, 0) {
                    status = format!("{status} {gap}.");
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
                // A take of the unfinished pass was held over an edit-locked clip: say so, and ask.
                if !self.engine.locked_takes.held.is_empty() {
                    let held = super::playback::held_takes_status(&self.engine.locked_takes);
                    status = format!("{status} {held}");
                    self.dialogs.ask_place_takes();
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

    /// An earlier version is already offered with its parent. Keep the whole
    /// history available when a recovery attempt fails.
    fn offer_again(&mut self, left: &soundcraft_engine::autosave::Leftover) {
        if !self.leftovers.iter().any(|offer| offer == left || offer.earlier().contains(left)) {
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

fn plan_kept_notice(left: &soundcraft_engine::autosave::Leftover, why: soundcraft_engine::autosave::PlanKept) -> String {
    use soundcraft_engine::autosave::PlanKept;
    match why {
        PlanKept::CatalogOff => crate::localized_format!(
            "A take recorded into a Media Folder stays on disk while the Media Catalog is off: save your work, turn the Media Catalog back on and restart SoundCraft, then recover “{name}” again to place it.",
            name = left.name
        ),
        PlanKept::NotListed => crate::localized_format!(
            "A take recorded into a folder that is no longer in the Media Folders list stays on disk: save your work, add that folder back to the Media Folders list in Settings, then recover “{name}” again to place it.",
            name = left.name
        ),
        PlanKept::SessionAway => crate::localized_format!(
            "A take in the session's folder couldn't be read, and stays on disk: save your work, reconnect the drive it is on and restart SoundCraft, then recover “{name}” again to place it.",
            name = left.name
        ),
        PlanKept::Away => crate::localized_format!(
            "A take recorded into a Media Folder that isn't connected stays on disk: save your work, reconnect that folder and restart SoundCraft, then recover “{name}” again to place it.",
            name = left.name
        ),
        PlanKept::MidiUnread => crate::localized_format!(
            "Recorded MIDI that couldn't be read stays on disk: save your work and restart SoundCraft, then recover “{name}” again to place it.",
            name = left.name
        ),
        PlanKept::Unreadable => crate::localized_format!(
            "The note about a take that was being recorded can't be read, so that take isn't placed. Its audio may be in {folder}. SoundCraft offers “{name}” again at every start until you discard it.",
            folder = soundcraft_engine::autosave::takes_folder(left).display(),
            name = left.name
        ),
    }
}

#[test]
fn recovery_waits_for_the_open_sessions_unplaced_take_even_if_the_session_is_clean() {
    use serde_json::json;
    use soundcraft_engine::{
        Engine, autosave,
        io::{Recording, Take},
    };
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Autosave");
    let writer = autosave::Autosaver::new(root.clone());
    writer.write(Engine::default().session_arc(), None, None);
    writer.flush().unwrap();
    drop(writer);
    let left = autosave::leftovers(&root).remove(0);

    let mut app = SoundApp::new(Engine::default(), None, crate::Services::default());
    app.run("track.new", json!({"name":"Vocal","format":"mono"})).unwrap();
    app.run("session.save_as", json!({"path":dir.path().join("Song.scraft")})).unwrap();
    assert!(!app.has_unsaved_changes());
    let track = app.engine.session().tracks[0].id;
    let take = Take { track, path: dir.path().join("Vocal_01.wav"), channels: 1, bus: false, input_offset: 0 };
    app.take_plan = Some(Recording {
        start: 0,
        pass: None,
        punch: None,
        placement_offset: 0,
        record_offset: 0,
        rate: 48_000,
        new_playlists: false,
        takes: vec![take],
        placed: Vec::new(),
    });
    let blocked = dir.path().join("Blocked");
    std::fs::write(&blocked, b"file, not a folder").unwrap();
    app.autosave_dir = Some(blocked);
    let before = app.doc_epoch;
    app.recover(&left);
    assert_eq!(app.doc_epoch, before);
    assert!(app.engine.session().track(track).is_some());
    assert!(app.take_plan.is_some());
    assert!(app.ui.status.contains("Could not preserve"), "{}", app.ui.status);
    assert!(left.dir.exists());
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

    /// A full disk ends a take, and the autosave on it fails right after: the status still says that recording stopped
    /// and that the take is kept, with one failure behind it however often the autosave fails.
    #[test]
    fn a_failed_autosave_leaves_the_message_about_a_stopped_take() {
        let dir = tempfile::tempdir().unwrap();
        let blocked = dir.path().join("a file, not a folder");
        std::fs::write(&blocked, b"x").unwrap();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.autosave_dir = Some(blocked);
        app.engine.transport.recording = true;
        app.input_failed(crate::app::Trouble::Disk("The disk is full.".into()));
        let stopped = app.ui.status.clone();
        assert!(stopped.starts_with("Recording stopped"), "{stopped}");
        for _ in 0..2 {
            assert!(!app.write_autosave());
            let status = &app.ui.status;
            assert!(status.starts_with(&stopped) && status.matches("Autosave failed").count() == 1, "{status}");
        }
        // Once the user has gone on to something else, the failure is all there is to say.
        app.ui.status = "Something else".into();
        assert!(!app.write_autosave());
        assert!(app.ui.status.starts_with("Autosave failed"), "{}", app.ui.status);
        // Starting another pass clears it even while the status line hasn't changed yet.
        app.run("track.new", serde_json::json!({"name": "Keys", "kind": "instrument", "format": "mono"})).unwrap();
        app.run("mix.record_arm", serde_json::json!({"value": true})).unwrap();
        app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Keys".to_string()]));
        app.engine.transport.recording = true;
        app.input_failed(crate::app::Trouble::Disk("The disk is full.".into()));
        let stopped = app.ui.status.clone();
        assert!(stopped.starts_with("Recording stopped"), "{stopped}");
        app.start_recording(None);
        assert!(app.engine.transport.recording, "{}", app.ui.status);
        assert_eq!(app.ui.status, stopped);
        assert!(!app.write_autosave());
        assert!(app.ui.status.starts_with("Autosave failed"), "{}", app.ui.status);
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
        let take = io::Take { track: app.engine.session().tracks[0].id, path: "Vox_01.wav".into(), channels: 1, bus: false, input_offset: 0 };
        app.take_plan = Some(io::Recording {
            start: 0,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![take],
            new_playlists: false,
            placed: Vec::new(),
        });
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
        // Take away the verified document selected by Recover, not its flat mirror.
        let session = left[0].dir.join(format!("version-{:016}", left[0].number())).join("session.scraft");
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
