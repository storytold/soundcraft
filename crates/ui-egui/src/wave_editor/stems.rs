use super::{Editor, SoundApp, Ui, text};
use soundcraft_engine::cmd::waveform::stems::{Prepared, prepare};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};

pub(super) struct Job {
    cancel: Arc<AtomicBool>,
    result: mpsc::Receiver<Result<Prepared, String>>,
}
impl Job {
    pub(super) fn stop(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}
impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}
impl Editor {
    pub(super) fn stems_panel(&mut self, ui: &mut Ui, app: &mut SoundApp) {
        if cfg!(target_arch = "wasm32") || soundcraft_engine::file_access::current().is_some_and(|r| !r.is_local()) {
            ui.label(text("Start separation locally on the desktop"));
            return;
        }
        ui.add_enabled_ui(self.studio.job.is_none(), |ui| {
            #[cfg(any(windows, unix))]
            ui.checkbox(&mut self.studio.neural, text("AI separation (Hybrid Demucs)"));
            if self.studio.neural {
                ui.label(text("Local CPU model. Setup instructions in docs/neural-stems.md. All four tracks start muted."));
            } else {
                ui.label(text(
                    "Estimates vocals, drums, bass and other from all channels. Centred instruments may leak into vocals. New tracks start muted.",
                ));
            }
        });
        #[cfg(any(windows, unix))]
        let installing = app.model_setup.is_some();
        #[cfg(not(any(windows, unix)))]
        let installing = false;
        if self.studio.manager_running() || installing {
            ui.label(text("Wait for the stem queue or model setup to finish."));
            return;
        }
        if self.studio.job.is_some() {
            if ui.button(text("Cancel separation")).clicked()
                && let Some(job) = &self.studio.job
            {
                job.stop();
            }
        } else if ui.button(text("Separate into four tracks")).clicked() {
            if self.studio.neural && crate::control::gesture_pending(app) && std::env::var("SOUNDCRAFT_CONTROL_AUDIO_WORKERS").as_deref() != Ok("1") {
                self.message = text("Start AI separation locally").to_owned();
                return;
            }
            let serial = app.engine.session_serial();
            let source = app.engine.session_arc();
            let mut p = self.params("stems");
            if self.studio.neural {
                p["backend"] = "demucs".into();
            }
            let (tx, result) = mpsc::channel();
            let cancel = Arc::new(AtomicBool::new(false));
            let flag = cancel.clone();
            let scope = soundcraft_engine::file_access::current();
            match std::thread::Builder::new().spawn(move || {
                soundcraft_engine::file_access::confine(scope.as_ref(), || {
                    let _ = tx.send(prepare(serial, source, p, || flag.load(Ordering::Relaxed)).map_err(|e| e.to_string()));
                })
            }) {
                Ok(_) => {
                    self.message.clear();
                    self.studio.job = Some(Job { cancel, result });
                    ui.ctx().request_repaint();
                }
                Err(e) => self.message = e.to_string(),
            }
        }
    }
    pub(super) fn poll_stems(&mut self, ctx: &egui::Context, app: &mut SoundApp) {
        if soundcraft_engine::file_access::current().is_some_and(|r| !r.is_local()) {
            ctx.request_repaint();
            return;
        }
        let Some(job) = &self.studio.job else { return };
        match job.result.try_recv() {
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(75));
                return;
            }
            Err(_) => self.message = text("Separation interrupted").to_string(),
            Ok(_) if job.cancel.load(Ordering::Relaxed) => self.message = text("Separation cancelled").to_string(),
            Ok(v) => {
                self.message = v
                    .and_then(|data| data.install(&mut app.engine).map_err(|e| e.to_string()))
                    .map_or_else(|e| e, |_| text("Created four muted tracks").to_string())
            }
        }
        self.attempts = self.attempts.wrapping_add(1);
        self.studio.job = None;
    }
}
