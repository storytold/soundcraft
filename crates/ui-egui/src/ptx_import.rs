//! Session-data (.ptx) import UI. The file is never parsed here: analysis runs through the engine
//! command `file.preview_ptx` on a background thread, and the import is the single undoable
//! `file.import_ptx` command. Nothing in this window replaces or saves the active document, and a
//! failed analysis or import leaves the session untouched because the engine swaps it only on
//! success.
use crate::SoundApp;
use egui::RichText;
use serde_json::{Value, json};
use std::sync::mpsc::{self, Receiver};

/// The menu path of this window, kept in one place so the menu tree and its tests agree.
pub const MENU_PATH: &str = "File > Import > Session Data (.ptx)...";

#[derive(Default)]
pub struct State {
    pub open: bool,
    pub path: String,
    preview: Option<Value>,
    error: Option<String>,
    /// The running analysis, if any: its result arrives on this channel.
    busy: Option<Receiver<Result<Value, String>>>,
    pending: bool,
    report: Option<Value>,
}
impl State {
    pub fn set_path(&mut self, path: String) {
        self.path = path;
        self.invalidate();
    }
    /// Drops the current preview and any analysis still running, whose plan would belong to the
    /// previous file. The worker's late result goes to a closed channel.
    fn invalidate(&mut self) {
        self.preview = None;
        self.busy = None;
        self.error = None;
    }
    pub fn inspect(&self) -> Value {
        json!({"open": self.open, "path": self.path, "busy": self.busy.is_some(), "preview": self.preview, "error": self.error, "report": self.report})
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn analyze(&mut self, ctx: &egui::Context) {
        if self.busy.is_some() {
            return;
        }
        self.error = None;
        self.preview = None;
        let params = json!({"path": self.path.clone()});
        let roots = soundcraft_engine::file_access::current();
        let ctx = ctx.clone();
        let (tx, rx) = mpsc::channel();
        self.busy = Some(rx);
        std::thread::spawn(move || {
            let result = soundcraft_engine::file_access::confine(roots.as_ref(), || {
                soundcraft_engine::Engine::default().execute("file.preview_ptx", &params).map_err(|e| e.to_string())
            });
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }
    #[cfg(target_arch = "wasm32")]
    fn analyze(&mut self, _: &egui::Context) {
        self.error = Some(".ptx import needs the desktop app: its media files are read from a local folder".into());
    }
}

pub fn command(app: &mut SoundApp, p: &Value) -> Result<Value, String> {
    if let Some(path) = p.get("path").and_then(Value::as_str) {
        app.ptx_import.set_path(path.to_string());
    }
    app.ptx_import.open = true;
    Ok(app.ptx_import.inspect())
}

pub fn show(app: &mut SoundApp, ctx: &egui::Context) {
    let mut state = std::mem::take(&mut app.ptx_import);
    if let Some(rx) = &state.busy {
        match rx.try_recv() {
            Ok(Ok(preview)) => {
                state.preview = Some(preview);
                state.busy = None;
            }
            Ok(Err(e)) => {
                state.error = Some(e);
                state.busy = None;
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                state.error = Some(".ptx reader stopped unexpectedly".into());
                state.busy = None;
            }
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
            }
        }
    }
    if state.pending {
        state.pending = false;
        // The engine replaces the session only when the import succeeds; on error the session
        // stays exactly as it was and the message lands in this window.
        match app.run("file.import_ptx", json!({"path": state.path})) {
            Ok(report) => {
                state.report = Some(report);
                state.open = false;
                app.ui.status = crate::localization::text("Session data (.ptx) imported. Save the session to keep the change.").to_string();
            }
            Err(e) => state.error = Some(e),
        }
    }
    if state.open {
        let mut open = true;
        egui::Window::new(crate::localization::text("Import Session Data — .ptx"))
            .id(egui::Id::unique("import_ptx"))
            .open(&mut open)
            .default_size([560.0, 460.0])
            .min_size([420.0, 300.0])
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(crate::localization::text("Session file"));
                    ui.add_enabled(
                        state.busy.is_none(),
                        egui::TextEdit::singleline(&mut state.path).desired_width((ui.available_width() - 110.0).max(160.0)),
                    );
                    if ui.add_enabled(state.busy.is_none(), egui::Button::new(crate::localization::text("Browse…"))).clicked()
                        && let Some(path) = app.services.pick_open.as_ref().and_then(|pick| pick("file.import_ptx", &["ptx"]))
                    {
                        match crate::dialogs::unicode(&path) {
                            Ok(p) => state.set_path(p.to_string()),
                            Err(e) => state.error = Some(e.to_string()),
                        }
                    }
                });
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(state.busy.is_none() && !state.path.is_empty(), egui::Button::new(crate::localization::text("Analyze")))
                        .clicked()
                    {
                        state.analyze(ctx);
                    }
                    if state.busy.is_some() {
                        ui.spinner();
                        ui.label(crate::localization::text("Reading the session file and locating media…"));
                    }
                });
                if let Some(error) = &state.error {
                    ui.colored_label(ui.visuals().error_fg_color, crate::localization::error_text(error));
                }
                if let Some(preview) = &state.preview {
                    ui.separator();
                    ui.label(RichText::new(crate::localization::text("Session")).strong());
                    ui.label(format!("{}: {}", crate::localization::text("Name"), preview["name"].as_str().unwrap_or("")));
                    ui.label(format!("{}: {}", crate::localization::text("Version"), preview["version"].as_str().unwrap_or("?")));
                    ui.label(format!("{}: {} Hz", crate::localization::text("Sample rate"), preview["sample_rate"]));
                    ui.label(match preview["tempo"].as_f64() {
                        Some(bpm) => format!("{}: {bpm} BPM", crate::localization::text("Tempo")),
                        None => format!("{}: —", crate::localization::text("Tempo")),
                    });
                    ui.label(format!("{}: {}", crate::localization::text("Tracks decoded"), preview["tracks"]));
                    ui.label(format!("{}: {} / {}", crate::localization::text("Clips placed"), preview["clips_placed"], preview["clips"]));
                    ui.label(format!("{}: {} / {}", crate::localization::text("Media files"), preview["media_kept"], preview["media_total"]));
                    let skipped = preview["skipped"].as_object();
                    let notable: Vec<String> = skipped
                        .into_iter()
                        .flat_map(|o| o.iter())
                        .filter(|(_, n)| n.as_u64().unwrap_or(0) > 0)
                        .map(|(k, n)| format!("{k}: {n}"))
                        .collect();
                    if !notable.is_empty() {
                        ui.collapsing(crate::localization::text("Records not imported"), |ui| {
                            for line in &notable {
                                ui.small(line);
                            }
                        });
                    }
                    if let Some(warnings) = preview["warnings"].as_array().filter(|w| !w.is_empty()) {
                        ui.collapsing(crate::localized_format!("Notices ({})", warnings.len()), |ui| {
                            for w in warnings {
                                ui.small(w.as_str().unwrap_or(""));
                            }
                        });
                    }
                    ui.small(crate::localization::text(
                        "Clip start positions are not part of the .ptx structure and cannot be imported; clips land in order on their track.",
                    ));
                }
                ui.separator();
                ui.horizontal(|ui| {
                    if ui.button(crate::localization::text("Cancel")).clicked() {
                        state.open = false;
                    }
                    let ready = state.preview.is_some() && state.busy.is_none() && !app.engine.transport.playing && !app.engine.transport.recording;
                    if ui.add_enabled(ready, egui::Button::new(crate::localization::text("Import"))).clicked() {
                        state.pending = true;
                        ctx.request_repaint();
                    }
                    if app.engine.transport.playing || app.engine.transport.recording {
                        ui.label(crate::localization::text("Stop transport before importing."));
                    }
                    if state.pending {
                        ui.spinner();
                        ui.label(crate::localization::text("Merging tracks, clips and sources…"));
                    }
                });
            });
        if !open {
            state.open = false;
        }
    }
    if let Some(report) = &state.report {
        let mut open = true;
        egui::Window::new(crate::localization::text(".ptx Import Report"))
            .id(egui::Id::unique("ptx_import_report"))
            .open(&mut open)
            .default_size([560.0, 380.0])
            .show(ctx, |ui| {
                ui.heading(crate::localization::text("Session data (.ptx) imported"));
                ui.label(crate::localized_format!(
                    "{tracks} tracks merged • {clips} clips placed • {media} media files kept",
                    tracks = report["tracks_merged"].as_u64().unwrap_or(0),
                    clips = report["clips_placed"].as_u64().unwrap_or(0),
                    media = report["media_kept"].as_u64().unwrap_or(0)
                ));
                if report["tempo_applied"].as_bool() != Some(true)
                    && let Some(bpm) = report["tempo"].as_f64()
                {
                    ui.label(crate::localized_format!("The {bpm} BPM tempo was not applied to this session.", bpm = bpm));
                }
                if ui.button(crate::localization::text("Go to first imported clip")).clicked()
                    && let Some(at) = report["first_clip_sample"].as_i64()
                {
                    let _ = app.run("transport.locate", json!({"at": at}));
                }
                if ui.button(crate::localization::text("Copy complete report")).clicked() {
                    ctx.copy_text(serde_json::to_string_pretty(report).unwrap_or_default());
                }
                egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                    if let Some(warnings) = report["warnings"].as_array() {
                        for w in warnings {
                            ui.label(w.as_str().unwrap_or(""));
                        }
                    }
                });
            });
        if !open {
            state.report = None;
        }
    }
    app.ptx_import = state;
}

#[cfg(test)]
mod tests {
    use super::*;
    /// The menu leaf resolves to this window command and clicking it opens the window without
    /// touching the session; a programmatic call with a path fills the field but opens no dialog.
    #[test]
    fn the_menu_item_opens_the_window_and_leaves_the_session_alone() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        let id = crate::menus::command_for_path(MENU_PATH, &crate::menus::ui_aliases()).expect("menu path resolves");
        assert_eq!(id, "window.import_ptx");
        crate::menus::invoke_menu(&mut app, &id, MENU_PATH);
        assert!(app.ptx_import.open);
        assert!(app.engine.session().tracks.is_empty());
    }
    /// A failed import (no such file) reports the error in the window and keeps the session
    /// exactly as it was: the engine swaps documents only on success.
    #[test]
    fn a_failed_import_keeps_the_current_session() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.ptx_import.open = true;
        app.ptx_import.path = "definitely-not-a-session-file.ptx".into();
        let ctx = egui::Context::default();
        crate::framework::install_headless(&ctx);
        let raw = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 600.0))), ..Default::default() };
        app.ptx_import.pending = true;
        ctx.run_ui(raw, |ui| show(&mut app, ui.ctx())).textures_delta.clear();
        assert!(app.ptx_import.open, "the window stays open on failure");
        assert!(app.engine.session().tracks.is_empty());
        let inspected = app.ptx_import.inspect();
        assert!(inspected["error"].as_str().is_some_and(|e| !e.is_empty()), "the failure is reported: {inspected}");
    }
    /// Choosing another file drops the preview that belonged to the previous one, including an
    /// analysis still running for it.
    #[test]
    fn a_new_file_discards_the_previous_analysis() {
        let mut state = State::default();
        state.set_path("/a/first.ptx".into());
        let (tx, rx) = mpsc::channel();
        state.busy = Some(rx);
        state.set_path("/b/second.ptx".into());
        assert!(state.busy.is_none());
        assert!(tx.send(Ok(json!({"name": "first"}))).is_err());
        assert!(state.preview.is_none());
    }
}
