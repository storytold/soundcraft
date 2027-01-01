//! Selected-track bounce UI; desktop rendering is detached from the open document.

use crate::controls::EditorUi as _;
use crate::{SoundApp, localization::text};
use serde_json::{Value, json};
use soundcraft_engine::Engine;
use soundcraft_model::TrackId;

#[derive(Clone, Debug)]
pub struct Request {
    pub tracks: Vec<TrackId>,
    pub destination: String,
    pub format: &'static str,
    pub bits: &'static str,
    pub volume: bool,
    pub pan: bool,
    pub dither: bool,
    pub tail: f64,
    preview: Option<Preview>,
}

impl Request {
    pub fn new(engine: &Engine, tracks: Vec<TrackId>, parent: &str) -> Self {
        let name = soundcraft_engine::io::sanitize_name(&engine.session().name);
        let mut destination = std::path::Path::new(parent).join(format!("{name} Track Bounce"));
        if tracks.len() == 1 {
            destination.set_extension("wav");
        }
        Self {
            tracks,
            destination: destination.to_string_lossy().into(),
            format: "wav",
            bits: "24",
            volume: true,
            pan: true,
            dither: true,
            tail: 0.0,
            preview: None,
        }
    }

    fn params(&self, revision: u64) -> Value {
        let mut params = json!({
            "tracks": self.tracks, "format": self.format, "bit_depth": self.bits, "render_volume": self.volume, "render_pan": self.pan,
            "dither": self.dither, "tail_seconds": self.tail, "expected_revision": revision
        });
        let field = if self.tracks.len() == 1 { "path" } else { "dir" };
        params[field] = json!(self.destination);
        params
    }

    pub fn form(&mut self, ui: &mut egui::Ui, engine: &mut Engine, enter: bool, first_frame: bool) -> Option<Value> {
        ui.label(crate::localized_format!("Selected tracks: {}", self.tracks.len()));
        ui.label(text(if self.tracks.len() == 1 { "New audio file" } else { "New folder for this delivery (must not exist)" }));
        let label = ui.label(text("Destination"));
        let destination = ui.text_edit_singleline(&mut self.destination).labelled_by(label.id);
        if first_frame {
            destination.request_focus();
        }
        let old_format = self.format;
        crate::controls::Picker::from_label(text("Format")).selected_text(self.format).show_ui(ui, |ui| {
            for (format, label) in [("wav", "WAV"), ("aiff", "AIFF"), ("flac", "FLAC")] {
                ui.choose(&mut self.format, format, label);
            }
        });
        if self.format != old_format && self.tracks.len() == 1 {
            let mut path = std::path::PathBuf::from(&self.destination);
            if path.set_extension(self.format) {
                self.destination = path.to_string_lossy().into();
            }
        }
        if self.format == "flac" && self.bits == "32f" {
            self.bits = "24";
        }
        crate::controls::Picker::from_label(text("Bit Depth")).selected_text(self.bits).show_ui(ui, |ui| {
            for bits in ["16", "24", "32f"].into_iter().filter(|b| *b != "32f" || self.format != "flac") {
                ui.choose(&mut self.bits, bits, bits);
            }
        });
        ui.checkbox(&mut self.volume, text("Render Volume"));
        ui.checkbox(&mut self.pan, text("Render Pan"));
        ui.add_enabled_ui(self.bits != "32f", |ui| ui.checkbox(&mut self.dither, text("Dither")));
        ui.add(egui::DragValue::new(&mut self.tail).range(0.0..=14_400.0).suffix(text(" s tail")));
        let params = self.params(engine.revision);
        let refresh = ui.button(text("Refresh Preview")).clicked();
        let preview_changed = refresh || self.preview.as_ref().is_none_or(|preview| preview.params != params);
        if preview_changed {
            let result = engine.execute("track.bounce_preview", &params).map_err(|error| crate::localization::error_text(&error.to_string()));
            let announcement = match &result {
                Ok(plan) if plan["ready"] == true => {
                    crate::localized_format!("Ready to bounce {} track(s)", plan["files"].as_array().map_or(0, Vec::len))
                }
                Ok(plan) => crate::localization::error_text(plan["issues"][0]["reason"].as_str().unwrap_or("Track Bounce unavailable")),
                Err(error) => error.clone(),
            };
            craft_ui::runtime::access::announce(ui.ctx(), announcement, craft_ui::runtime::access::Politeness::Polite);
            self.preview = Some(Preview { params: params.clone(), result });
            // A submit event from this frame must not accept a plan just produced by that event's edits.
            ui.ctx().request_repaint();
        }
        let ready = self.preview.as_ref().is_some_and(|preview| preview.show(ui));
        crate::dialogs::buttons_enabled(ui, "Bounce", enter, ready && !preview_changed).then_some(params)
    }

    pub fn reject(&mut self, params: Value, error: String) {
        self.preview = Some(Preview { params, result: Err(error) });
    }
}

#[derive(Clone, Debug)]
struct Preview {
    params: Value,
    result: Result<Value, String>,
}

impl Preview {
    fn show(&self, ui: &mut egui::Ui) -> bool {
        let manifest = match &self.result {
            Ok(manifest) => manifest,
            Err(error) => {
                ui.label(error);
                return false;
            }
        };
        ui.label(text("Planned output files"));
        egui::ScrollArea::vertical().max_height(144.0).show(ui, |ui| {
            ui.set_max_width(460.0);
            for file in manifest["files"].as_array().into_iter().flatten() {
                if let (Some(path), Some(start), Some(end)) = (file["path"].as_str(), file["start"].as_i64(), file["end"].as_i64()) {
                    ui.label(path);
                    ui.label(crate::localized_format!("Render range: {} to {} samples", start, end));
                }
            }
            for issue in manifest["issues"].as_array().into_iter().flatten() {
                if let (Some(path), Some(reason)) = (issue["path"].as_str(), issue["reason"].as_str()) {
                    ui.label(path);
                    ui.label(crate::localization::error_text(reason));
                }
            }
        });
        manifest["ready"].as_bool() == Some(true) && manifest["files"].as_array().is_some_and(|files| !files.is_empty())
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub struct Running {
    rx: std::sync::mpsc::Receiver<Result<Value, String>>,
    canceled: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for Running {
    fn drop(&mut self) {
        self.canceled.store(true, std::sync::atomic::Ordering::Release);
    }
}

pub fn start(app: &mut SoundApp, ctx: &egui::Context, params: &Value) -> Result<(), String> {
    #[cfg(target_arch = "wasm32")]
    let _ = ctx;
    #[cfg(not(target_arch = "wasm32"))]
    if app.track_bounce.is_some() {
        return Err(text("A Track Bounce is already running.").into());
    }
    // The dialog comes here without `run`, which does the same for the command: a take still in its
    // tail, or being finished, is placed first. The preview didn't have it then, and is made again.
    app.settle_take_tail();
    app.finish_waiting_pass();
    let job = soundcraft_engine::cmd::track_bounce_job(&app.engine, params).map_err(|error| crate::localization::error_text(&error.to_string()))?;
    #[cfg(target_arch = "wasm32")]
    finish(app, Ok(job.deliver(|| false).map_err(|error| crate::localization::error_text(&error.to_string()))?));
    #[cfg(not(target_arch = "wasm32"))]
    {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        };
        let (tx, rx) = mpsc::channel();
        let canceled = Arc::new(AtomicBool::new(false));
        let worker_cancel = canceled.clone();
        let ctx = ctx.clone();
        let work = move || {
            let result = job.deliver(|| worker_cancel.load(Ordering::Acquire)).map_err(|e| e.to_string());
            let _ = tx.send(result);
            ctx.request_repaint();
        };
        std::thread::Builder::new()
            .name("soundcraft-track-bounce".into())
            .spawn(work)
            .map_err(|error| crate::localization::error_text(&error.to_string()))?;
        app.track_bounce = Some(Running { rx, canceled });
    }
    Ok(())
}

fn finish(app: &mut SoundApp, result: Result<Value, String>) {
    app.ui.say(match result {
        Ok(value) => crate::localized_format!("Bounced {} track(s)", value["files"].as_array().map_or(0, Vec::len)),
        Err(error) => crate::localization::error_text(&error),
    });
}

pub fn show(app: &mut SoundApp, ctx: &egui::Context) {
    #[cfg(target_arch = "wasm32")]
    let _ = (app, ctx);
    #[cfg(not(target_arch = "wasm32"))]
    {
        use std::sync::{atomic::Ordering, mpsc::TryRecvError};
        let Some(running) = &app.track_bounce else { return };
        let result = match running.rx.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Disconnected) => Some(Err("Track Bounce worker stopped".into())),
            Err(TryRecvError::Empty) => None,
        };
        if let Some(result) = result {
            app.track_bounce = None;
            finish(app, result);
            return;
        }
        egui::Window::new(text("Track Bounce in Progress")).id(egui::Id::unique("track_bounce_progress")).collapsible(false).show(ctx, |ui| {
            let spinner = ui.spinner();
            let _ = ctx.accesskit_node_builder(spinner.id, |node| node.set_label(text("Bouncing tracks")));
            let canceled = running.canceled.load(Ordering::Acquire);
            if ui.add_enabled(!canceled, egui::Button::new(text("Cancel Track Bounce"))).clicked() {
                running.canceled.store(true, Ordering::Release);
            }
            if canceled {
                ui.label(text("Canceling…"));
            }
        });
    }
}
