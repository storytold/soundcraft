//! Only confirmations from the native clip export dialog run in the background.

use crate::SoundApp;
use serde_json::Value;
use soundcraft_engine::{Engine, EngineError, io};
use soundcraft_model::Session;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread::JoinHandle;

const LABEL: &str = "Export Clips as Files...";
const CLOSE_AFTER_NOTE: &str = "SoundCraft will close when the export finishes.";
const COMMAND: &str = io::ClipExport::COMMAND;

struct RunningClipExport {
    rx: Receiver<soundcraft_engine::Result<io::FinishedClipExport>>,
    handle: Option<JoinHandle<()>>,
}

#[derive(Default)]
pub(crate) struct ClipExportState {
    running: Option<RunningClipExport>,
    close_after_export: bool,
    quit_approval: Option<(u64, Arc<Session>)>,
    #[cfg(test)]
    worker_gate: Option<Receiver<()>>,
}

impl ClipExportState {
    pub(crate) fn busy(&self) -> bool {
        self.running.is_some()
    }

    /// Quit may be deferred by the running export or still awaiting the resumed close.
    pub(crate) fn needs_quit_snapshot(&self) -> bool {
        self.busy() || self.close_after_export
    }

    /// Let a confirmed export finish before going through the usual close path.
    pub(crate) fn defer_close(&mut self) -> bool {
        if !self.busy() {
            return false;
        }
        self.close_after_export = true;
        true
    }

    /// Bind the approval to the open document when Quit is accepted.
    pub(crate) fn defer_approved_quit(&mut self, engine: &Engine, doc_epoch: u64) -> bool {
        let deferred = self.defer_close();
        // A fresh Quit can refresh approval if the export finished but its close is still pending.
        self.quit_approval = self.close_after_export.then(|| (doc_epoch, engine.session_arc()));
        deferred
    }

    /// Withdraw a waiting Quit when the user chooses Cancel, presses Escape or is asked to save again.
    pub(crate) fn cancel_deferred_quit(&mut self) {
        self.close_after_export = false;
        self.quit_approval = None;
    }

    pub(crate) fn take_deferred_approval(&mut self, engine: &Engine, doc_epoch: u64) -> Option<bool> {
        let approved = self.quit_approval.take();
        std::mem::take(&mut self.close_after_export).then(|| {
            // The normal close path must finish any take before checking for unsaved changes.
            !engine.transport.recording && approved.is_some_and(|(epoch, snapshot)| epoch == doc_epoch && !engine.edited_since(&snapshot))
        })
    }

    /// Block until any running worker finishes writing files before the process terminates.
    pub(crate) fn wait_for_export(&mut self) {
        if let Some(mut job) = self.running.take()
            && let Some(handle) = job.handle.take()
        {
            let _ = handle.join();
        }
    }
}

pub(crate) fn start(app: &mut SoundApp, ctx: &egui::Context, params: &Value) {
    if app.clip_export.busy() {
        return;
    }
    // A punch still in its tail is placed first, so the export holds it (the dialog comes here without
    // `run`, which does the same for the command).
    app.settle_take_tail();
    let export = match app.engine.prepare_clip_export(params) {
        Ok(export) => export,
        Err(e) => {
            app.show_command_error(COMMAND, &e);
            log::warn!("{COMMAND}: {e}");
            return;
        }
    };
    let (tx, rx) = mpsc::channel();
    let wake = ctx.clone();
    #[cfg(test)]
    let gate = app.clip_export.worker_gate.take();
    let worker = std::thread::Builder::new().name("clip-export".into()).spawn(move || {
        #[cfg(test)]
        if let Some(gate) = gate
            && gate.recv_timeout(std::time::Duration::from_secs(5)).is_err()
        {
            return;
        }
        let _ = tx.send(export.run());
        wake.request_repaint();
    });
    match worker {
        Ok(handle) => {
            app.clip_export.running = Some(RunningClipExport { rx, handle: Some(handle) });
            app.ui.say(crate::localization::text(LABEL).into());
            ctx.request_repaint();
        }
        Err(e) => {
            let err = EngineError::Internal(COMMAND.into(), e.to_string());
            app.show_command_error(COMMAND, &err);
            log::warn!("{COMMAND}: {err}");
        }
    }
}

pub(crate) fn step(app: &mut SoundApp, ctx: &egui::Context) {
    let Some(job) = &app.clip_export.running else { return };
    // This runs before the close callback. Let it hold any queued root close while the export is still busy.
    if ctx.viewport_id() == egui::ViewportId::ROOT && ctx.input(|input| input.viewport().close_requested()) {
        ctx.request_repaint();
        return;
    }
    let result = match job.rx.try_recv() {
        Ok(result) => result,
        Err(TryRecvError::Empty) => return,
        Err(TryRecvError::Disconnected) => Err(EngineError::Internal(COMMAND.into(), "worker stopped unexpectedly".into())),
    };
    if let Some(mut finished_job) = app.clip_export.running.take()
        && let Some(handle) = finished_job.handle.take()
    {
        let _ = handle.join();
    }
    match result {
        Ok(finished) => {
            let (written, clipped, dir) = finished.finish(&mut app.engine);
            let message = if clipped == 0 {
                crate::localized_format!("Exported {} clip(s) to {}", written, dir)
            } else {
                crate::localized_format!(
                    "Exported {} clip(s) to {}. Cut off at full scale: {}. Choose 32f-bit to keep the level.",
                    written,
                    dir,
                    clipped
                )
            };
            app.ui.say(message);
            if app.clip_export.close_after_export {
                // Recheck the approval at the resumed close callback, after any intervening edits.
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
        Err(error) => {
            if std::mem::take(&mut app.clip_export.close_after_export) {
                app.quit_requested = false;
            }
            app.clip_export.quit_approval = None;
            app.show_command_error(COMMAND, &error);
            log::warn!("{COMMAND}: {error}");
        }
    }
}

pub(crate) fn show(app: &SoundApp, ctx: &egui::Context) {
    if !app.clip_export.busy() {
        return;
    }
    egui::Area::new(egui::Id::unique("clip_export_progress")).anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-16.0, -40.0)).interactable(false).show(
        ctx,
        |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new());
                        ui.label(crate::localization::text(LABEL));
                    });
                    if app.clip_export.close_after_export {
                        ui.label(crate::localization::text(CLOSE_AFTER_NOTE));
                    }
                });
            });
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::accesskit::{Live, NodeId, Role};
    use egui::{Event, Key, Modifiers};
    use egui_kittest::kittest::{AccessKitNode, State};
    use serde_json::json;
    use soundcraft_engine::{Engine, file_access, io};
    use soundcraft_model::{ChannelFormat, Clip, ClipId, FileFormat, Session, Tool, TrackKind};
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    fn test_app() -> (egui::Context, SoundApp, ClipId, ClipId) {
        // In-memory synthetic tone, offset and scaled differently in two clips.
        let frames = (0..960).map(|i| (i as f32 * 0.08).sin() * 0.25).collect();
        let tone = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![frames] };
        let mut session = Session::default();
        let track = session.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Export track"));
        let source = io::add_source(&mut session, "Synthetic tone", tone, None, FileFormat::Wav);
        let selected = session.new_clip_id();
        let first_clip = Clip::audio(selected, "Selected", source, 0, 0, 480);
        let other = session.new_clip_id();
        let mut clip = Clip::audio(other, "Neighbor", source, 400, 240, 480);
        clip.gain_db = -6.0;
        let playlist = session.track_mut(track).unwrap().playlist_mut().unwrap();
        playlist.clips.extend([first_clip, clip]);
        playlist.sort();
        session.edit.selected_clips = vec![selected];
        session.edit.tool = Tool::Selector;
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx, false);
        (ctx, SoundApp::new(Engine::new(session), None, crate::Services::default()), selected, other)
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("soundcraft-clip-export-{}-{name}", std::process::id()));
        if dir.exists() {
            std::fs::remove_dir_all(&dir).unwrap();
        }
        std::fs::create_dir(&dir).unwrap();
        dir
    }

    fn frame(ctx: &egui::Context, app: &mut SoundApp, key: Option<Key>) {
        let _ = frame_with_close(ctx, app, key, false);
    }

    fn frame_with_close(ctx: &egui::Context, app: &mut SoundApp, key: Option<Key>, close: bool) -> egui::FullOutput {
        let events = key
            .into_iter()
            .flat_map(|key| [true, false].map(|pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE }));
        let mut raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0))),
            events: events.collect(),
            ..Default::default()
        };
        if close {
            raw.viewports.get_mut(&egui::ViewportId::ROOT).unwrap().events.push(egui::ViewportEvent::Close);
        }
        let mut out = ctx.run_ui(raw, |ui| {
            app.logic(ui.ctx());
            if app.quit_requested {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            }
            app.close_path(ui.ctx());
            crate::shortcuts::handle(app, ui.ctx());
            crate::dialogs::show(app, ui);
            crate::app::status_live_region(ui, &mut app.ui, false);
        });
        out.textures_delta.clear();
        out
    }

    fn submit(ctx: &egui::Context, app: &mut SoundApp, dir: &Path) -> egui::FullOutput {
        assert!(app.dialogs.open_for_command(&app.engine, "file.export_clips"));
        let Some(crate::dialogs::Dialog::PathPrompt { path, .. }) = &mut app.dialogs.open else { panic!("expected the folder dialog") };
        *path = dir.to_str().unwrap().into();
        frame(ctx, app, None);
        frame_with_close(ctx, app, Some(Key::Enter), false)
    }

    fn settle(ctx: &egui::Context, app: &mut SoundApp) -> egui::FullOutput {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let out = frame_with_close(ctx, app, None, false);
            if !app.clip_export.busy() {
                return out;
            }
            assert!(Instant::now() < deadline, "clip export never returned");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn export_journal(app: &SoundApp) -> impl Iterator<Item = &Value> {
        app.engine.journal.iter().filter(|(id, _)| id == COMMAND).map(|(_, params)| params)
    }

    fn accessible_nodes(tree: &State) -> Vec<AccessKitNode<'_>> {
        let mut nodes = vec![tree.root()];
        let mut next = 0;
        while let Some(node) = nodes.get(next).copied() {
            nodes.extend(node.children());
            next += 1;
        }
        nodes
    }

    fn polite_status_id(tree: &State, message: &str) -> NodeId {
        let mut matching = accessible_nodes(tree).into_iter().filter(|node| {
            let data = node.data();
            node.live() == Live::Polite && (data.label() == Some(message) || data.value() == Some(message))
        });
        let node = matching.next().expect("one polite status announcement");
        assert_eq!(node.role(), Role::Status);
        assert_eq!(node.data().live(), Some(Live::Polite));
        assert!(matching.next().is_none(), "the export status has a duplicate live region");
        node.locate().0
    }

    fn progress_label_id(tree: &State) -> NodeId {
        // egui's stock Label exposes its text as the value; the custom live status uses a label.
        let mut matching = accessible_nodes(tree).into_iter().filter(|node| node.role() == Role::Label && node.data().value() == Some(LABEL));
        let node = matching.next().expect("one reachable export progress label");
        assert!(!node.is_hidden());
        assert!(node.data().live().is_none());
        assert_eq!(node.live(), Live::Off);
        assert!(matching.next().is_none(), "duplicate export progress labels");
        node.locate().0
    }

    #[test]
    fn native_dialog_keeps_taking_input_and_exports_its_original_snapshot_once() {
        let (ctx, mut app, selected, other) = test_app();
        ctx.enable_accesskit();
        let root = scratch("snapshot");
        let sync = root.join("sync");
        let gui = root.join("gui");
        let control = app.run("file.export_clips", json!({"dir": sync, "clips": [selected.0]})).unwrap();
        assert_eq!(control, json!({"dir": sync, "written": 1, "clipped": 0}));
        let synchronous_params = json!({"dir": sync, "clips": [selected.0]});
        assert_eq!(export_journal(&app).collect::<Vec<_>>(), [&synchronous_params]);
        let synchronous_wav = std::fs::read(sync.join("Selected.wav")).unwrap();

        let (release, gate) = mpsc::channel();
        app.clip_export.worker_gate = Some(gate);
        let start = submit(&ctx, &mut app, &gui);
        assert!(app.dialogs.open.is_none());
        assert!(app.clip_export.running.is_some());
        assert!(!gui.exists(), "the export wrote before the gate was released");
        assert_eq!(export_journal(&app).count(), 1);
        let mut tree = State::new(start.platform_output.accesskit_update.unwrap());
        let live_id = polite_status_id(&tree, LABEL);
        // The overlay has an initial sizing pass after the confirmation.
        frame(&ctx, &mut app, None);
        let progress = frame_with_close(&ctx, &mut app, None, false);
        tree.update(progress.platform_output.accesskit_update.unwrap());
        assert_eq!(polite_status_id(&tree, LABEL), live_id);
        let progress_id = progress_label_id(&tree);
        assert_ne!(progress_id, live_id);

        // A real tool shortcut and document changes land before the worker is released.
        let held = frame_with_close(&ctx, &mut app, None, false);
        tree.update(held.platform_output.accesskit_update.unwrap());
        assert_eq!(progress_label_id(&tree), progress_id);
        assert_eq!(polite_status_id(&tree, LABEL), live_id);
        frame(&ctx, &mut app, Some(Key::F8));
        assert_eq!(app.engine.session().edit.tool, Tool::Grabber);
        let doc = app.engine.session_mut();
        doc.edit.selected_clips = vec![other];
        let clip = doc.find_clip_mut(selected).unwrap();
        clip.name = "Changed while exporting".into();
        clip.gain_db = -24.0;
        submit(&ctx, &mut app, &gui);
        assert!(app.dialogs.open.is_some(), "a second confirmation was accepted while busy");
        assert!(!gui.exists(), "a second confirmation started a write");
        frame(&ctx, &mut app, Some(Key::Escape));
        assert!(app.dialogs.open.is_none());

        release.send(()).unwrap();
        let completed = settle(&ctx, &mut app);
        assert!(app.ui.status.starts_with("Exported 1"), "{}", app.ui.status);
        tree.update(completed.platform_output.accesskit_update.unwrap());
        let done_id = polite_status_id(&tree, &app.ui.status);
        assert_ne!(done_id, live_id, "status_live_region emits a fresh announcement node");
        assert!(
            accessible_nodes(&tree)
                .iter()
                .all(|node| node.locate().0 != progress_id && node.data().label() != Some(LABEL) && node.data().value() != Some(LABEL))
        );
        assert_eq!(std::fs::read_dir(&gui).unwrap().count(), 1);
        assert_eq!(std::fs::read(gui.join("Selected.wav")).unwrap(), synchronous_wav);
        assert_eq!(export_journal(&app).collect::<Vec<_>>(), [&synchronous_params, &json!({"dir": gui, "bit_depth": "24"})]);
        assert!(!app.engine.can_undo());
        assert_eq!(app.engine.session().edit.selected_clips, vec![other]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn native_export_journal_replays_the_original_filename_before_a_later_rename() {
        let (ctx, mut app, selected, _) = test_app();
        let original = app.engine.session().clone();
        let root = scratch("journal-rename");
        let dir = root.join("export");
        let (release, gate) = mpsc::channel();
        app.clip_export.worker_gate = Some(gate);
        submit(&ctx, &mut app, &dir);

        let rename = json!({"clip": selected.0, "name": "Renamed"});
        app.run("clip.rename", rename.clone()).unwrap();
        assert!(app.clip_export.busy());
        assert!(!dir.exists());
        assert_eq!(export_journal(&app).count(), 0, "an uncompleted write has no journal entry");
        assert_eq!(app.engine.journal.back(), Some(&("clip.rename".to_owned(), rename.clone())));

        release.send(()).unwrap();
        settle(&ctx, &mut app);
        let export_entry = app.engine.journal.front().cloned().unwrap();
        assert_eq!(export_entry.0, COMMAND);
        assert_eq!(export_entry.1["dir"], json!(dir));
        assert_eq!(app.engine.journal.back(), Some(&("clip.rename".to_owned(), rename.clone())));
        assert_eq!(app.engine.undo_history().len(), 1, "only Rename creates an undo step");
        let original_wav = std::fs::read(dir.join("Selected.wav")).unwrap();
        assert!(!dir.join("Renamed.wav").exists());

        // Replay the actual recorded commands, including the original destination, in a fresh engine.
        std::fs::rename(&dir, root.join("original")).unwrap();
        let journal: Vec<_> = app.engine.journal.iter().cloned().collect();
        let mut replay = Engine::new(original);
        for (command, params) in journal {
            replay.execute(&command, &params).unwrap();
        }
        assert_eq!(std::fs::read(dir.join("Selected.wav")).unwrap(), original_wav);
        assert!(!dir.join("Renamed.wav").exists());
        assert_eq!(replay.session().find_clip(selected).unwrap().1.name, "Renamed");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn native_dialog_export_keeps_the_confirming_clients_write_roots() {
        let (ctx, mut app, selected, _) = test_app();
        let root = scratch("confined");
        let allowed = root.join("allowed");
        std::fs::create_dir(&allowed).unwrap();
        let dir = root.join("outside");
        let (release, gate) = mpsc::channel();
        app.clip_export.worker_gate = Some(gate);
        let roots = file_access::AutomationRoots::new(&[], &[allowed.as_path()]).unwrap().unwrap();
        file_access::confine(Some(&roots), || submit(&ctx, &mut app, &dir));
        let rename = json!({"clip": selected.0, "name": "Renamed"});
        app.run("clip.rename", rename.clone()).unwrap();
        assert!(app.clip_export.busy());
        release.send(()).unwrap();
        settle(&ctx, &mut app);
        assert!(app.ui.status.contains("outside the write root "), "{}", app.ui.status);
        assert!(!dir.exists(), "the worker wrote outside the client's roots");
        assert_eq!(app.engine.journal.iter().cloned().collect::<Vec<_>>(), [("clip.rename".to_owned(), rename.clone())]);

        submit(&ctx, &mut app, &dir);
        settle(&ctx, &mut app);
        assert!(dir.join("Renamed.wav").exists(), "a prior failure held the job slot or the client's roots");
        let journal_ids: Vec<_> = app.engine.journal.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(journal_ids, ["clip.rename", COMMAND]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn native_dialog_rejects_an_empty_selection_without_starting_export() {
        let (ctx, mut app, _, _) = test_app();
        let root = scratch("empty-selection");
        let dir = root.join("export");
        let edit = &mut app.engine.session_mut().edit;
        edit.selected_clips.clear();
        edit.selected_tracks.clear();

        submit(&ctx, &mut app, &dir);
        assert!(app.ui.status.contains("no clips selected"), "{}", app.ui.status);
        assert!(!app.clip_export.busy());
        assert!(!dir.exists());
        assert_eq!(export_journal(&app).count(), 0);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn wait_for_export_joins_running_worker_before_returning() {
        let (ctx, mut app, _, _) = test_app();
        let root = scratch("wait-on-exit");
        let dir = root.join("export");
        let (release, gate) = mpsc::channel();
        app.clip_export.worker_gate = Some(gate);
        submit(&ctx, &mut app, &dir);
        assert!(app.clip_export.busy());
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(25));
            let _ = release.send(());
        });
        app.wait_for_clip_export();
        releaser.join().unwrap();
        assert!(!app.clip_export.busy());
        assert!(dir.join("Selected.wav").is_file(), "wait_for_clip_export returned before the file finished writing");
        std::fs::remove_dir_all(root).unwrap();
    }

    // An accepted close reaches AppKit's process termination on macOS, even from a headless frame.
    #[cfg(not(target_os = "macos"))]
    fn assert_close_command(out: &egui::FullOutput, expected: egui::ViewportCommand, present: bool) {
        let commands = &out.viewport_output[&egui::ViewportId::ROOT].commands;
        assert_eq!(commands.contains(&expected), present, "{expected:?} in {commands:?}");
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn cancel_stops_a_deferred_quit_so_export_completion_leaves_app_open() {
        let (ctx, mut app, selected, _) = test_app();
        crate::framework::install_headless(&ctx);
        ctx.enable_accesskit();
        let root = scratch("quit-cancel");
        let dir = root.join("export");
        app.run("clip.rename", json!({"clip": selected.0, "name": "Unsaved"})).unwrap();
        assert!(app.engine.is_dirty());

        let (release, gate) = mpsc::channel();
        app.clip_export.worker_gate = Some(gate);
        let start = submit(&ctx, &mut app, &dir);
        let mut tree = State::new(start.platform_output.accesskit_update.unwrap());
        assert!(app.clip_export.busy());

        // First Quit -> Don't Save defers the close while the export runs.
        assert!(crate::dialogs::ask_to_save(&mut app, "app.quit", &json!({})));
        let Some(crate::dialogs::Dialog::SaveChanges { then }) = app.dialogs.open.take() else { panic!("expected the quit prompt") };
        app.run(&then.0, then.1).unwrap();
        assert!(app.clip_export.close_after_export);
        assert!(app.clip_export.quit_approval.is_some());

        // Overlay tells the user SoundCraft will close when the export finishes.
        let p1 = frame_with_close(&ctx, &mut app, None, false);
        tree.update(p1.platform_output.accesskit_update.unwrap());
        let overlay = frame_with_close(&ctx, &mut app, None, false);
        tree.update(overlay.platform_output.accesskit_update.unwrap());
        assert!(
            accessible_nodes(&tree).iter().any(|node| node.data().value() == Some(CLOSE_AFTER_NOTE)),
            "expected deferred close notice in export overlay"
        );

        // Second Quit -> Cancel withdraws the deferred close.
        assert!(crate::dialogs::ask_to_save(&mut app, "app.quit", &json!({})));
        frame(&ctx, &mut app, None);
        let out = frame_with_close(&ctx, &mut app, Some(Key::Escape), false);
        assert_close_command(&out, egui::ViewportCommand::Close, false);
        assert!(app.dialogs.open.is_none());
        assert!(!app.clip_export.close_after_export);
        assert!(app.clip_export.quit_approval.is_none());

        release.send(()).unwrap();
        let out = settle(&ctx, &mut app);
        assert_close_command(&out, egui::ViewportCommand::Close, false);
        assert!(!app.quit_requested);
        assert!(app.engine.is_dirty());
        assert!(dir.join("Unsaved.wav").is_file());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn cancel_on_save_path_prompt_stops_a_deferred_quit() {
        let (ctx, mut app, selected, _) = test_app();
        crate::framework::install_headless(&ctx);
        let root = scratch("quit-cancel-save-as");
        let dir = root.join("export");
        app.run("clip.rename", json!({"clip": selected.0, "name": "Unsaved"})).unwrap();

        let (release, gate) = mpsc::channel();
        app.clip_export.worker_gate = Some(gate);
        submit(&ctx, &mut app, &dir);
        assert!(crate::dialogs::ask_to_save(&mut app, "app.quit", &json!({})));
        let Some(crate::dialogs::Dialog::SaveChanges { then }) = app.dialogs.open.take() else { panic!("expected the quit prompt") };
        app.run(&then.0, then.1).unwrap();
        assert!(app.clip_export.close_after_export);

        // Open Save Changes -> Save (which opens PathPrompt with after_save = app.quit), then Escape.
        assert!(crate::dialogs::ask_to_save(&mut app, "app.quit", &json!({})));
        frame(&ctx, &mut app, None);
        frame(&ctx, &mut app, Some(Key::Enter));
        assert!(app.dialogs.saves_to_quit());
        frame(&ctx, &mut app, Some(Key::Escape));
        assert!(!app.clip_export.close_after_export);
        assert!(app.clip_export.quit_approval.is_none());

        release.send(()).unwrap();
        let out = settle(&ctx, &mut app);
        assert_close_command(&out, egui::ViewportCommand::Close, false);
        assert!(!app.quit_requested);
        assert!(app.engine.is_dirty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn quit_saves_the_edits_also_when_an_instrument_gives_no_state() {
        use std::cell::Cell;
        use std::rc::Rc;

        let (ctx, mut app, selected, _) = test_app();
        crate::framework::install_headless(&ctx);
        let root = scratch("quit-no-state");
        let session = app.engine.session_mut();
        let track = session.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        session.track_mut(track).unwrap().instrument = Some(soundcraft_model::Insert::new("subtractive_synth"));
        let slot = soundcraft_mix::INSTRUMENT_SLOT;
        app.run("session.save_as", json!({"path": root.join("Song").join("Song.scraft")})).unwrap();

        let reporting = Rc::new(Cell::new(true));
        let active = reporting.clone();
        app.editor_poll_fixture = Some(Box::new(move |pending| {
            let edits = active.get().then(|| (track, slot, "cutoff".into(), 1.0)).into_iter().collect();
            let (edits, states, missed) = crate::app::editor_changes(pending, edits, Vec::new(), |_| false, |_| Vec::new());
            (edits, states, missed)
        }));
        app.raw_input_hook(&ctx, &mut egui::RawInput::default());
        frame(&ctx, &mut app, None);
        reporting.set(false);
        app.run("clip.rename", json!({"clip": selected.0, "name": "Edited"})).unwrap();
        crate::dialogs::run_or_ask(&mut app, "app.quit", json!({})).unwrap();
        assert!(matches!(&app.dialogs.open, Some(crate::dialogs::Dialog::SaveChanges { .. })));
        frame(&ctx, &mut app, None);
        frame(&ctx, &mut app, Some(Key::Enter));
        assert!(!app.engine.is_dirty(), "Save saved nothing: {}", app.ui.status);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn deferred_quit_prompts_for_an_edit_before_the_first_close_callback() {
        let (ctx, mut app, selected, _) = test_app();
        crate::framework::install_headless(&ctx);
        let root = scratch("quit-edited");
        let dir = root.join("export");
        let (release, gate) = mpsc::channel();
        app.clip_export.worker_gate = Some(gate);
        submit(&ctx, &mut app, &dir);
        assert!(app.clip_export.busy());

        assert!(!app.engine.is_dirty());
        crate::dialogs::run_or_ask(&mut app, "app.quit", json!({})).unwrap();
        app.run("clip.rename", json!({"clip": selected.0, "name": "Edited after Quit"})).unwrap();
        assert!(app.engine.is_dirty());
        for _ in 0..2 {
            let out = frame_with_close(&ctx, &mut app, None, true);
            assert_close_command(&out, egui::ViewportCommand::CancelClose, true);
            assert!(app.dialogs.open.is_none());
        }
        assert!(!dir.exists());

        release.send(()).unwrap();
        let out = settle(&ctx, &mut app);
        assert_close_command(&out, egui::ViewportCommand::Close, true);
        assert!(dir.join("Selected.wav").is_file());
        let out = frame_with_close(&ctx, &mut app, None, true);
        assert_close_command(&out, egui::ViewportCommand::CancelClose, true);
        assert!(matches!(&app.dialogs.open, Some(crate::dialogs::Dialog::SaveChanges { then }) if then.0 == "app.quit"));

        let out = frame_with_close(&ctx, &mut app, Some(Key::Escape), false);
        assert_close_command(&out, egui::ViewportCommand::Close, false);
        assert!(app.dialogs.open.is_none());
        assert!(app.engine.is_dirty());
        let out = frame_with_close(&ctx, &mut app, None, true);
        assert_close_command(&out, egui::ViewportCommand::CancelClose, true);
        assert!(matches!(&app.dialogs.open, Some(crate::dialogs::Dialog::SaveChanges { then }) if then.0 == "app.quit"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn failed_or_disconnected_export_cancels_deferred_quit() {
        for (disconnect, message) in [(false, "write authority is absent"), (true, "worker stopped unexpectedly")] {
            let (ctx, mut app, selected, _) = test_app();
            crate::framework::install_headless(&ctx);
            let root = scratch(&format!("quit-failed-{disconnect}"));
            let dir = root.join("export");
            let (release, gate) = mpsc::channel();
            app.clip_export.worker_gate = Some(gate);
            if disconnect {
                submit(&ctx, &mut app, &dir);
            } else {
                file_access::confine(Some(&file_access::AutomationRoots::none()), || submit(&ctx, &mut app, &dir));
            }
            assert!(app.clip_export.busy());

            assert!(!app.engine.is_dirty());
            crate::dialogs::run_or_ask(&mut app, "app.quit", json!({})).unwrap();
            assert!(app.clip_export.quit_approval.is_some());
            app.run("clip.rename", json!({"clip": selected.0, "name": "Edited after Quit"})).unwrap();
            assert!(app.engine.is_dirty());
            let out = frame_with_close(&ctx, &mut app, None, true);
            assert_close_command(&out, egui::ViewportCommand::CancelClose, true);
            assert!(app.dialogs.open.is_none());

            if disconnect {
                drop(release);
            } else {
                release.send(()).unwrap();
            }
            let out = frame_with_close(&ctx, &mut app, None, true);
            assert_close_command(&out, egui::ViewportCommand::CancelClose, true);
            assert_close_command(&out, egui::ViewportCommand::Close, false);
            assert!(app.clip_export.busy());
            assert!(app.dialogs.open.is_none());

            let out = settle(&ctx, &mut app);
            assert_close_command(&out, egui::ViewportCommand::Close, false);
            assert!(app.ui.status.contains(message), "{}", app.ui.status);
            assert!(!app.clip_export.needs_quit_snapshot());
            assert!(app.clip_export.quit_approval.is_none());
            assert!(!app.quit_requested);
            assert!(app.engine.is_dirty());
            assert!(!dir.exists());
            assert_eq!(export_journal(&app).count(), 0);
            assert!(app.dialogs.open.is_none());

            let out = frame_with_close(&ctx, &mut app, None, true);
            assert_close_command(&out, egui::ViewportCommand::CancelClose, true);
            assert!(matches!(&app.dialogs.open, Some(crate::dialogs::Dialog::SaveChanges { then }) if then.0 == "app.quit"));
            let out = frame_with_close(&ctx, &mut app, Some(Key::Escape), false);
            assert_close_command(&out, egui::ViewportCommand::Close, false);
            assert!(app.dialogs.open.is_none());
            assert!(app.engine.is_dirty());
            assert_eq!(app.engine.session().find_clip(selected).unwrap().1.name, "Edited after Quit");
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn deferred_quit_keeps_an_unchanged_dirty_documents_discard_approval() {
        let (ctx, mut app, selected, _) = test_app();
        crate::framework::install_headless(&ctx);
        let root = scratch("quit-unchanged");
        let dir = root.join("export");
        app.run("clip.rename", json!({"clip": selected.0, "name": "Unsaved"})).unwrap();
        let (release, gate) = mpsc::channel();
        app.clip_export.worker_gate = Some(gate);
        submit(&ctx, &mut app, &dir);
        assert!(app.clip_export.busy());

        assert!(crate::dialogs::ask_to_save(&mut app, "app.quit", &json!({})));
        // The Don't Save action in the dialog dispatches this same registered command.
        let Some(crate::dialogs::Dialog::SaveChanges { then }) = app.dialogs.open.take() else { panic!("expected the quit prompt") };
        app.run(&then.0, then.1).unwrap();
        app.run("edit.select_none", json!({})).unwrap();
        assert!(app.engine.is_dirty(), "navigation must leave the original unsaved edit");

        release.send(()).unwrap();
        let out = settle(&ctx, &mut app);
        assert_close_command(&out, egui::ViewportCommand::Close, true);
        assert!(dir.join("Unsaved.wav").is_file());
        let out = frame_with_close(&ctx, &mut app, None, true);
        assert_close_command(&out, egui::ViewportCommand::CancelClose, false);
        assert!(app.quit_requested);
        assert!(app.dialogs.open.is_none());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn deferred_quit_prompts_for_an_edited_replacement_with_identical_contents() {
        let (ctx, mut app, selected, _) = test_app();
        crate::framework::install_headless(&ctx);
        let root = scratch("quit-replaced");
        let dir = root.join("export");
        let replacement = app.engine.session().clone();
        app.run("clip.rename", json!({"clip": selected.0, "name": "Unsaved"})).unwrap();
        let (release, gate) = mpsc::channel();
        app.clip_export.worker_gate = Some(gate);
        submit(&ctx, &mut app, &dir);

        assert!(crate::dialogs::ask_to_save(&mut app, "app.quit", &json!({})));
        let Some(crate::dialogs::Dialog::SaveChanges { then }) = app.dialogs.open.take() else { panic!("expected the quit prompt") };
        app.run(&then.0, then.1).unwrap();
        let approved = app.engine.session_arc();
        let approved_epoch = app.doc_epoch;

        app.engine.replace_session(replacement);
        app.document_replaced();
        assert!(!app.engine.is_dirty());
        app.run("clip.rename", json!({"clip": selected.0, "name": "Unsaved"})).unwrap();
        assert!(app.engine.is_dirty());
        assert_ne!(app.doc_epoch, approved_epoch);
        assert!(!app.engine.edited_since(&approved), "contents alone would accept the old approval");

        release.send(()).unwrap();
        let out = settle(&ctx, &mut app);
        let exports_and_renames: Vec<_> =
            app.engine.journal.iter().map(|(id, _)| id.as_str()).filter(|&id| matches!(id, COMMAND | "clip.rename")).collect();
        assert_eq!(exports_and_renames, ["clip.rename", COMMAND, "clip.rename"]);
        assert!(dir.join("Unsaved.wav").exists());
        assert_close_command(&out, egui::ViewportCommand::Close, true);
        let out = frame_with_close(&ctx, &mut app, None, true);
        assert_close_command(&out, egui::ViewportCommand::CancelClose, true);
        assert!(matches!(&app.dialogs.open, Some(crate::dialogs::Dialog::SaveChanges { then }) if then.0 == "app.quit"));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn deferred_quit_finishes_a_new_take_before_checking_for_unsaved_changes() {
        let (ctx, mut app, selected, _) = test_app();
        crate::framework::install_headless(&ctx);
        let root = scratch("quit-recording");
        let dir = root.join("export");
        let (release, gate) = mpsc::channel();
        app.clip_export.worker_gate = Some(gate);
        submit(&ctx, &mut app, &dir);
        crate::dialogs::run_or_ask(&mut app, "app.quit", json!({})).unwrap();
        let approved = app.engine.session_arc();

        // Supply a synthetic take like the recorder would, without opening a device.
        let take = root.join("synthetic-take.wav");
        let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 480]] };
        std::fs::write(&take, craft_audio::encode(&audio, &craft_audio::EncodeOptions::default()).unwrap()).unwrap();
        let (track, _) = app.engine.session().find_clip(selected).unwrap();
        let start = 4_800;
        app.record_start = start;
        app.take_plan = Some(io::Recording {
            start,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![io::Take { track, path: take, channels: 1, bus: false }],
            new_playlists: false,
        });
        app.engine.transport.position = start + 480;
        app.engine.transport.recording = true;
        assert!(!app.engine.is_dirty());

        release.send(()).unwrap();
        let out = settle(&ctx, &mut app);
        assert_close_command(&out, egui::ViewportCommand::Close, true);
        assert!(app.engine.transport.recording);
        assert!(!app.engine.edited_since(&approved));
        let out = frame_with_close(&ctx, &mut app, None, true);
        assert_close_command(&out, egui::ViewportCommand::CancelClose, true);
        assert!(!app.quit_requested);
        assert!(app.engine.transport.recording, "upstream/main refuses Quit during a take so recording continues");
        assert!(app.dialogs.open.is_none());
        assert_eq!(app.ui.status, "Stop recording first");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn fresh_quit_approval_supersedes_a_deferred_close_after_export() {
        let (_, mut app, selected, _) = test_app();
        let (_worker, pending) = mpsc::channel();
        app.clip_export.running = Some(RunningClipExport { rx: pending, handle: None });
        crate::dialogs::run_or_ask(&mut app, "app.quit", json!({})).unwrap();
        assert!(!app.quit_requested);
        assert!(app.clip_export.close_after_export && app.clip_export.quit_approval.is_some());
        app.clip_export.running = None;

        app.run("clip.rename", json!({"clip": selected.0, "name": "Edited after Quit"})).unwrap();
        assert!(crate::dialogs::ask_to_save(&mut app, "app.quit", &json!({})));
        assert!(!app.clip_export.close_after_export && app.clip_export.quit_approval.is_none());
        let Some(crate::dialogs::Dialog::SaveChanges { then }) = app.dialogs.open.take() else { panic!("expected the quit prompt") };
        app.run(&then.0, then.1).unwrap();
        // The new answer quits at once: no export is left to wait for.
        assert!(app.quit_requested);
        assert_eq!(app.clip_export.take_deferred_approval(&app.engine, app.doc_epoch), None);
    }

    #[test]
    fn a_newer_save_question_stays_open_when_the_export_a_quit_waited_for_finishes() {
        let (ctx, mut app, selected, _) = test_app();
        let root = scratch("quit-asked-again");
        let dir = root.join("export");
        app.run("clip.rename", json!({"clip": selected.0, "name": "Unsaved"})).unwrap();
        let (release, gate) = mpsc::channel();
        app.clip_export.worker_gate = Some(gate);
        submit(&ctx, &mut app, &dir);

        // Quit, then Don't Save: the close waits for the export.
        assert!(crate::dialogs::ask_to_save(&mut app, "app.quit", &json!({})));
        let Some(crate::dialogs::Dialog::SaveChanges { then }) = app.dialogs.open.take() else { panic!("expected the quit prompt") };
        app.run(&then.0, then.1).unwrap();
        assert!(app.clip_export.close_after_export);

        // Quit again to save after all: the question is open when the export ends.
        assert!(crate::dialogs::ask_to_save(&mut app, "app.quit", &json!({})));
        release.send(()).unwrap();
        let out = settle(&ctx, &mut app);
        assert!(dir.join("Unsaved.wav").is_file());
        let commands = &out.viewport_output[&egui::ViewportId::ROOT].commands;
        assert!(!commands.contains(&egui::ViewportCommand::Close), "{commands:?}");
        assert!(matches!(&app.dialogs.open, Some(crate::dialogs::Dialog::SaveChanges { then }) if then.0 == "app.quit"));
        assert!(!app.quit_requested);
        assert!(app.engine.is_dirty());
        std::fs::remove_dir_all(root).unwrap();
    }
}
