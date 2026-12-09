//! Only confirmations from the native clip export dialog run in the background.

use crate::SoundApp;
use serde_json::Value;
use soundcraft_engine::{Engine, EngineError, io};
use soundcraft_model::Session;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};

const LABEL: &str = "Export Clips as Files...";
const COMMAND: &str = io::ClipExport::COMMAND;

#[derive(Default)]
pub(crate) struct ClipExportState {
    running: Option<Receiver<soundcraft_engine::Result<io::FinishedClipExport>>>,
    close_after_export: bool,
    quit_approval: Option<Arc<Session>>,
    #[cfg(test)]
    worker_gate: Option<Receiver<()>>,
}

impl ClipExportState {
    pub(crate) fn busy(&self) -> bool {
        self.running.is_some()
    }

    /// Let a confirmed export finish before going through the usual close path.
    pub(crate) fn defer_close(&mut self) -> bool {
        if !self.busy() {
            return false;
        }
        self.close_after_export = true;
        true
    }

    /// Bind the approval when Quit is accepted, before any native close callback can arrive.
    pub(crate) fn defer_approved_quit(&mut self, engine: &Engine) -> bool {
        self.quit_approval = Some(engine.session_arc());
        self.defer_close()
    }

    pub(crate) fn take_deferred_approval(&mut self, engine: &Engine) -> Option<bool> {
        let approved = self.quit_approval.take();
        std::mem::take(&mut self.close_after_export).then(|| approved.is_some_and(|snapshot| engine.matches_document(&snapshot)))
    }
}

pub(crate) fn start(app: &mut SoundApp, ctx: &egui::Context, params: &Value) {
    if app.clip_export.busy() {
        return;
    }
    let export = match app.engine.prepare_clip_export(params) {
        Ok(export) => export,
        Err(e) => {
            app.report_command_error(COMMAND, &e);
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
        Ok(_) => {
            app.clip_export.running = Some(rx);
            app.ui.status = crate::localization::text(LABEL).into();
            ctx.request_repaint();
        }
        Err(e) => {
            app.report_command_error(COMMAND, &EngineError::Internal(COMMAND.into(), e.to_string()));
        }
    }
}

pub(crate) fn step(app: &mut SoundApp, ctx: &egui::Context) {
    let Some(rx) = &app.clip_export.running else { return };
    match rx.try_recv() {
        Ok(Ok(finished)) => {
            let (written, dir) = finished.finish(&mut app.engine);
            app.ui.status = crate::localized_format!("Exported {} clip(s) to {}", written, dir);
        }
        Ok(Err(e)) => {
            app.report_command_error(COMMAND, &e);
        }
        Err(TryRecvError::Empty) => return,
        Err(TryRecvError::Disconnected) => {
            let error = EngineError::Internal(COMMAND.into(), "worker stopped unexpectedly".into());
            app.report_command_error(COMMAND, &error);
        }
    }
    app.clip_export.running = None;
    if app.clip_export.close_after_export {
        // Recheck the approval at the resumed close callback, after any intervening edits.
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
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
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new());
                    let label = ui.label(crate::localization::text(LABEL));
                    label.ctx.accesskit_node_builder(label.id, |node| node.set_live(egui::accesskit::Live::Polite));
                });
            });
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Key, Modifiers};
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
            crate::dialogs::show(app, ui.ctx());
        });
        out.textures_delta.clear();
        out
    }

    fn submit(ctx: &egui::Context, app: &mut SoundApp, dir: &Path) {
        assert!(app.dialogs.open_for_command(&app.engine, "file.export_clips"));
        let Some(crate::dialogs::Dialog::PathPrompt { path, .. }) = &mut app.dialogs.open else { panic!("expected the folder dialog") };
        *path = dir.to_str().unwrap().into();
        frame(ctx, app, None);
        frame(ctx, app, Some(Key::Enter));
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

    #[test]
    fn native_dialog_keeps_taking_input_and_exports_its_original_snapshot_once() {
        let (ctx, mut app, selected, other) = test_app();
        let root = scratch("snapshot");
        let sync = root.join("sync");
        let gui = root.join("gui");
        let control = app.run("file.export_clips", json!({"dir": sync, "clips": [selected.0]})).unwrap();
        assert_eq!(control, json!({"dir": sync, "written": 1}));
        let synchronous_params = json!({"dir": sync, "clips": [selected.0]});
        assert_eq!(export_journal(&app).collect::<Vec<_>>(), [&synchronous_params]);
        let synchronous_wav = std::fs::read(sync.join("Selected.wav")).unwrap();

        let (release, gate) = mpsc::channel();
        app.clip_export.worker_gate = Some(gate);
        submit(&ctx, &mut app, &gui);
        assert!(app.dialogs.open.is_none());
        assert!(app.clip_export.running.is_some());
        assert!(!gui.exists(), "the export wrote before the gate was released");
        assert_eq!(export_journal(&app).count(), 1);

        // A real tool shortcut and document changes land before the worker is released.
        frame(&ctx, &mut app, None);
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
        settle(&ctx, &mut app);
        assert!(app.ui.status.starts_with("Exported 1"), "{}", app.ui.status);
        assert_eq!(std::fs::read_dir(&gui).unwrap().count(), 1);
        assert_eq!(std::fs::read(gui.join("Selected.wav")).unwrap(), synchronous_wav);
        assert_eq!(export_journal(&app).collect::<Vec<_>>(), [&synchronous_params, &json!({"dir": gui})]);
        assert!(!app.engine.can_undo());
        assert_eq!(app.engine.session().edit.selected_clips, vec![other]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn native_dialog_export_keeps_the_confirming_clients_write_roots() {
        let (ctx, mut app, _, _) = test_app();
        let root = scratch("confined");
        let dir = root.join("outside");
        file_access::confine(Some(&file_access::AutomationRoots::none()), || submit(&ctx, &mut app, &dir));
        settle(&ctx, &mut app);
        assert!(app.ui.status.contains("write authority is absent"), "{}", app.ui.status);
        assert!(!dir.exists(), "the worker wrote outside the client's roots");
        assert_eq!(export_journal(&app).count(), 0);

        submit(&ctx, &mut app, &dir);
        settle(&ctx, &mut app);
        assert!(dir.join("Selected.wav").exists(), "a prior failure held the job slot or the client's roots");
        assert_eq!(export_journal(&app).collect::<Vec<_>>(), [&json!({"dir": dir})]);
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

    // An accepted close reaches AppKit's process termination on macOS, even from a headless frame.
    #[cfg(not(target_os = "macos"))]
    fn assert_close_command(out: &egui::FullOutput, expected: egui::ViewportCommand, present: bool) {
        let commands = &out.viewport_output[&egui::ViewportId::ROOT].commands;
        assert_eq!(commands.contains(&expected), present, "{expected:?} in {commands:?}");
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
}
