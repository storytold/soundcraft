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

    /// Write the session to its own folder under `root` and wait for it; false when that failed.
    fn autosave_to(&mut self, root: &std::path::Path) -> bool {
        self.queue_autosave(root.to_path_buf());
        let Some(w) = &self.autosaver else { return false };
        let written = w.flush();
        if let Err(e) = &written {
            self.ui.status = crate::localized_format!("Autosave failed: {e}", e = e);
        }
        written.is_ok()
    }

    /// Autosave now, if the app has an autosave folder.
    fn write_autosave(&mut self) -> bool {
        self.autosave_dir.clone().is_some_and(|root| self.autosave_to(&root))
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

    /// Done with this session's autosave folder: keep it for the next launch, or delete it.
    pub(crate) fn release_autosave(&mut self, keep: bool) {
        if let Some(w) = &self.autosaver {
            w.close(keep);
        }
    }

    /// Done with the open session. Unsaved changes stay in its autosave folder for the next
    /// launch, unless the user quit with SoundCraft's Quit; a take still recording is finished
    /// and always stays. The plan of a take Stop couldn't read always stays too, Quit or not:
    /// without it nothing knows where to place the take. (With no autosave folder nothing stays:
    /// Stop and a session switch drop that plan, [`Self::drop_plan_without_autosave`].)
    pub fn close_autosave(&mut self) {
        let keep = self.finish_take_for_close();
        if keep {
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
        let recording = self.engine.transport.recording;
        if recording {
            self.stop_play_unasked();
        }
        self.take_plan.is_some() || (self.has_unsaved_changes() && (recording || !self.quit_requested))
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

    /// Replace the open session with unsaved work an earlier run left behind. Unsaved changes in the
    /// open one go to its autosave first; when they can't be written there, nothing is replaced.
    /// False when it was not recovered.
    pub fn recover(&mut self, left: &soundcraft_engine::autosave::Leftover) -> bool {
        if self.engine.transport.recording {
            self.ui.status = crate::localization::text("Stop recording before recovering other work.").into();
            self.offer_again(left);
            return false;
        }
        let Ok((mut keep_current, take_note)) = self.preserve_unplaced_take() else {
            self.offer_again(left);
            return false;
        };
        if !keep_current && self.autosave_dir.is_some() && self.has_unsaved_changes() {
            self.capture_plugin_states();
            if !self.write_autosave() {
                self.ui.status = crate::localization::text(
                    "Couldn't keep the open session's unsaved changes, so nothing was recovered. Save the open session, then recover again.",
                )
                .into();
                self.offer_again(left);
                return false;
            }
            keep_current = true;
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
                // One with a take on a drive that isn't connected is kept to be recovered again.
                if self.write_autosave() && keep_plan.is_none() {
                    soundcraft_engine::autosave::discard(left);
                }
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
                // The take of the session left behind won't be placed, and the user is told so too.
                if let Some(note) = take_note {
                    status = format!("{status} {note}");
                }
                self.ui.status = status;
                true
            }
            Err(e) => {
                let mut status = crate::localized_format!("Couldn't recover “{name}”: {e}", name = left.name, e = e);
                // The plan was dropped before the attempt, so the note holds whether or not it succeeded.
                if let Some(note) = take_note {
                    status = format!("{status} {note}");
                }
                self.ui.status = status;
                // The autosave is still there: it can be tried again without a restart.
                self.offer_again(left);
                false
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
