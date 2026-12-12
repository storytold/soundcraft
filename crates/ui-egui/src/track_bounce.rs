//! Selected-track bounce UI; desktop rendering is detached from the open document.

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
    revision: u64,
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
            revision: engine.revision,
        }
    }

    fn params(&self) -> Value {
        let mut params = json!({
            "tracks": self.tracks, "format": self.format, "bit_depth": self.bits, "render_volume": self.volume, "render_pan": self.pan,
            "dither": self.dither, "tail_seconds": self.tail, "expected_revision": self.revision
        });
        let field = if self.tracks.len() == 1 { "path" } else { "dir" };
        params[field] = json!(self.destination);
        params
    }

    pub fn form(&mut self, ui: &mut egui::Ui, engine: &Engine, enter: bool) -> Option<Value> {
        ui.label(crate::localized_format!("Selected tracks: {}", self.tracks.len()));
        ui.label(text(if self.tracks.len() == 1 { "New audio file" } else { "New folder for this delivery (must not exist)" }));
        let label = ui.label(text("Destination"));
        ui.text_edit_singleline(&mut self.destination).labelled_by(label.id);
        let old_format = self.format;
        egui::ComboBox::from_label(text("Format")).selected_text(self.format).show_ui(ui, |ui| {
            for (format, label) in [("wav", "WAV"), ("aiff", "AIFF"), ("flac", "FLAC")] {
                ui.selectable_value(&mut self.format, format, label);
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
        egui::ComboBox::from_label(text("Bit Depth")).selected_text(self.bits).show_ui(ui, |ui| {
            for bits in ["16", "24", "32f"].into_iter().filter(|b| *b != "32f" || self.format != "flac") {
                ui.selectable_value(&mut self.bits, bits, bits);
            }
        });
        ui.checkbox(&mut self.volume, text("Render Volume"));
        ui.checkbox(&mut self.pan, text("Render Pan"));
        ui.add_enabled_ui(self.bits != "32f", |ui| ui.checkbox(&mut self.dither, text("Dither")));
        ui.add(egui::DragValue::new(&mut self.tail).range(0.0..=14_400.0).suffix(text(" s tail")));
        let stale = engine.revision != self.revision;
        if stale {
            ui.label(text("The session changed. Reopen Track Bounce to update this export."));
        }
        crate::dialogs::buttons_enabled(ui, "Bounce", enter, !stale && !self.tracks.is_empty() && !self.destination.trim().is_empty())
            .then(|| self.params())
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

pub fn start(app: &mut SoundApp, ctx: &egui::Context, params: Value) {
    #[cfg(target_arch = "wasm32")]
    let _ = ctx;
    #[cfg(not(target_arch = "wasm32"))]
    if app.track_bounce.is_some() {
        app.ui.status = text("A Track Bounce is already running.").into();
        return;
    }
    let job = match soundcraft_engine::cmd::track_bounce_job(&app.engine, &params) {
        Ok(job) => job,
        Err(err) => {
            app.ui.status = crate::localization::error_text(&err.to_string());
            return;
        }
    };
    #[cfg(target_arch = "wasm32")]
    finish(app, job.deliver(|| false).map_err(|e| e.to_string()));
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
        match std::thread::Builder::new().name("soundcraft-track-bounce".into()).spawn(work) {
            Ok(_) => app.track_bounce = Some(Running { rx, canceled }),
            Err(e) => app.ui.status = crate::localization::error_text(&e.to_string()),
        }
    }
}

fn finish(app: &mut SoundApp, result: Result<Value, String>) {
    app.ui.status = match result {
        Ok(value) => crate::localized_format!("Bounced {} track(s)", value["files"].as_array().map_or(0, Vec::len)),
        Err(error) => crate::localization::error_text(&error),
    };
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
            ui.spinner();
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
