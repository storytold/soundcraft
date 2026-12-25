use super::{SoundApp, midi_editor};

impl SoundApp {
    /// The open document was replaced outside [`Self::run`] (Recover, a session the browser read
    /// as bytes). Screenshot requests admitted for the old document must never receive the new
    /// one's pixels, so every replacement path bumps the epoch.
    pub(crate) fn document_replaced(&mut self) {
        self.doc_epoch = self.doc_epoch.wrapping_add(1);
        self.pending_send_pre_fader.clear();
        self.editor_instrument_params.clear();
        self.export_edits.clear();
        // Note indices and gestures belong to the old session's clips (#443); every document
        // replacement (run, Recover, a session the browser read) goes through here.
        self.midi = midi_editor::MidiEditorState::default();
        self.stopped_volume_overrides.clear();
        // The Output window shows a track of the old session: a track of the new one can have
        // the same id.
        self.ui.output_window = None;
        // Both plugin pickers may be aimed at a slot of the old session: the new one can reuse its track ids.
        self.plugin_browser.forget_targets();
        self.plugin_slot.forget_target();
        self.pending_open = None;
        self.reopening.clear();
        self.pending_editors.clear();
        self.dialogs.session_replaced(self.doc_epoch);
        self.ops.clear_beat_analysis_range();
        self.ops.forget_offset_drag();
        // A plan kept from a Stop that couldn't read a take is the old session's.
        self.take_plan = None;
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

    /// Autosave a modified session within a second of every change, also while recording. The
    /// plugins' own state reaches the session every two minutes (`autosave`).
    pub(super) fn autosave_changes(&mut self) {
        if let Some(e) = self.autosaver.as_ref().and_then(soundcraft_engine::autosave::Autosaver::failure) {
            self.ui.status = crate::localized_format!("Autosave failed: {e}", e = e);
        }
        if self.autosave_dir.is_none() || self.engine.revision == self.autosaved_rev {
            return;
        }
        self.autosaved_rev = self.engine.revision;
        // (a plan kept from a Stop that couldn't read a take is autosaved even with nothing else)
        if !self.engine.is_dirty() && self.take_plan.is_none() {
            self.release_autosave(false);
        } else if let Some(root) = self.autosave_dir.clone() {
            self.queue_autosave(root);
        }
    }

    /// Hand the session to the autosaver for its folder under `root`.
    pub(super) fn queue_autosave(&mut self, root: std::path::PathBuf) {
        self.autosaved_rev = self.engine.revision;
        let w = self.autosaver.get_or_insert_with(|| soundcraft_engine::autosave::Autosaver::new(root));
        w.write(self.engine.session_arc(), self.engine.path.clone(), self.take_plan.clone());
    }

    /// Write the session to its own folder under `root` and wait for it; the status line says when
    /// that failed.
    fn autosave_to(&mut self, root: &std::path::Path) -> Result<(), String> {
        self.queue_autosave(root.to_path_buf());
        let written = self.autosaver.as_ref().map_or(Ok(()), |w| w.flush().map_err(|e| e.to_string()));
        if let Err(e) = &written {
            self.ui.status = crate::localized_format!("Autosave failed: {e}", e = e);
        }
        written
    }

    /// Autosave now, if the app has an autosave folder.
    fn write_autosave(&mut self) -> bool {
        self.autosave_dir.clone().is_some_and(|root| self.autosave_to(&root).is_ok())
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

    /// Done with the open session. Unsaved changes stay in its autosave folder for the next
    /// launch, unless the user quit with SoundCraft's Quit; a take still recording is finished
    /// and always stays. The plan of a take Stop couldn't read always stays too, Quit or not:
    /// without it nothing knows where to place the take. So does work a command recovered, until it is
    /// saved. (With no autosave folder nothing stays:
    /// Stop and a session switch drop that plan, [`Self::drop_plan_without_autosave`].)
    pub fn close_autosave(&mut self) {
        let recording = self.engine.transport.recording;
        if recording {
            self.stop_play_unasked();
        }
        // (work a command recovered stays until it is saved, as its autosave is the only copy)
        let keep = self.take_plan.is_some() || (self.has_unsaved_changes() && (recording || !self.quit_requested || self.recovered_by_command));
        if keep {
            self.capture_plugin_states();
            self.write_autosave();
        }
        self.release_autosave(keep);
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
        self.ui.status = if saved {
            crate::localization::text(
                "SoundCraft hit an internal error (see the log). Your changes were autosaved: save them, then restart SoundCraft.",
            )
            .into()
        } else {
            crate::localization::text("SoundCraft hit an internal error (see the log). Restart SoundCraft to be safe.").into()
        };
    }

    /// `session.recovery.open` and `.discard` in the window: what the recovery question's buttons
    /// do, for the unsaved work `params` names, which the question then no longer offers.
    pub(super) fn run_recovery(&mut self, id: &str, params: &serde_json::Value) -> Option<Result<serde_json::Value, String>> {
        if !matches!(id, "session.recovery.open" | "session.recovery.discard") {
            return None;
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
            self.ui.status = crate::localization::error_text(e);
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
            self.ui.status = crate::localization::text("Stop recording before recovering other work.").into();
            return Err(self.ui.status.clone());
        }
        // Held until it is recovered and autosaved again, so no other SoundCraft opens it meanwhile.
        let claim = soundcraft_engine::autosave::claim(left).map_err(|e| {
            self.ui.status = crate::localized_format!("Couldn't recover “{name}”: {e}", name = left.name, e = e);
            self.ui.status.clone()
        })?;
        let (mut keep_current, take_note) = self.preserve_unplaced_take()?;
        if !keep_current && self.autosave_dir.is_some() && self.has_unsaved_changes() {
            self.capture_plugin_states();
            keep_current = self.write_autosave();
            // A command only gets here when told to drop them (`replace`).
            if !keep_current && !by_command {
                self.ui.status = crate::localization::text(
                    "Couldn't keep the open session's unsaved changes, so nothing was recovered. Save the open session, then recover again.",
                )
                .into();
                return Err(self.ui.status.clone());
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
                // One with a take on a drive that isn't connected is kept to be recovered again.
                let autosaved = self.autosave_dir.clone().map(|root| self.autosave_to(&root));
                let incomplete = (by_command && !missing.is_empty()) || soundcraft_engine::autosave::holds_unread_audio(&self.engine, left);
                let removed = autosaved == Some(Ok(())) && keep_plan.is_none() && !incomplete && claim.discard();
                let mut answer = soundcraft_engine::recovery::opened(&self.engine, left, &missing, keep_plan, removed);
                let mut status = match missing.len() {
                    0 => crate::localized_format!("Recovered “{name}”. Save it to keep the changes.", name = left.name),
                    n => crate::localized_format!(
                        "Recovered “{name}”, but {n} audio file(s) are missing. Save it to keep the changes.",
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
                self.ui.status = status;
                Ok(answer)
            }
            Err(e) => {
                let mut status = crate::localized_format!("Couldn't recover “{name}”: {e}", name = left.name, e = e);
                // The plan was dropped before the attempt, so the note holds whether or not it succeeded.
                if let Some(note) = take_note {
                    status = format!("{status} {note}");
                }
                self.ui.status.clone_from(&status);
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
        app.take_plan = Some(io::Recording { start: 0, pass: None, punch: None, rate: 48_000, takes: vec![take] });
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
