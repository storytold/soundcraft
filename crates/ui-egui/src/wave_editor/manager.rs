use super::{Editor, SoundApp, Ui, Value, json, text};
use soundcraft_engine::cmd::waveform::stems;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
    mpsc,
};

struct Active {
    publishing: bool,
    output: Option<std::path::PathBuf>,
    flag: Arc<AtomicBool>,
    percent: Arc<AtomicUsize>,
    started: std::time::Instant,
    result: mpsc::Receiver<Result<stems::Prepared, String>>,
}
impl Drop for Active {
    fn drop(&mut self) {
        self.flag.store(true, Ordering::Relaxed);
    }
}
#[derive(Default)]
pub(super) struct Manager {
    queue: std::collections::VecDeque<(Value, u64, Arc<soundcraft_model::Session>)>,
    active: Option<Active>,
    selected: Vec<u64>,
    six: bool,
    gpu: bool,
    whole: bool,
    folder: String,
    warning: String,

    installed: Option<[bool; 3]>,
}
impl Manager {
    pub(super) fn running(&self) -> bool {
        self.active.is_some() || !self.queue.is_empty()
    }
    fn setup_ui(&mut self, ui: &mut Ui, msg: &mut String, app: &mut SoundApp) {
        let installed = *self.installed.get_or_insert_with(stems::models);
        ui.label(text("Local models. Setup downloads packages and weights. Allow several GB. See docs/audio-tools.md."));
        for (i, (pack, label)) in
            [("base", "HDemucs and processors"), ("six", "Guitar and piano"), ("speech", "Whisper tiny")].into_iter().enumerate()
        {
            ui.horizontal(|ui| {
                ui.label(text(label));
                if installed[i] {
                    ui.label(text("Model present"));
                }
                #[cfg(windows)]
                if ui
                    .add_enabled(
                        app.model_setup.is_none() && (i == 0 || installed[0]),
                        egui::Button::new(text(if installed[i] { "Check setup" } else { "Install" })),
                    )
                    .clicked()
                {
                    let (tx, rx) = mpsc::channel();
                    let scope = soundcraft_engine::file_access::current();
                    match std::thread::Builder::new().spawn(move || {
                        soundcraft_engine::file_access::confine(scope.as_ref(), || {
                            let _ = tx.send(stems::install_pack(pack).map_err(|e| e.to_string()));
                        })
                    }) {
                        Ok(_) => {
                            app.model_setup = Some(rx);
                            ui.ctx().request_repaint();
                        }
                        Err(e) => *msg = e.to_string(),
                    }
                }
                #[cfg(not(windows))]
                let _ = (pack, &msg);
            });
        }
    }
}
impl Editor {
    pub(super) fn manager(&mut self, ui: &mut Ui, app: &mut SoundApp) {
        if soundcraft_engine::file_access::current().is_some_and(|r| !r.is_local())
            || (crate::control::gesture_pending(app) && std::env::var("SOUNDCRAFT_CONTROL_AUDIO_WORKERS").as_deref() != Ok("1"))
        {
            ui.label(text("Start model setup or separation locally"));
            return;
        }
        let base = self.params("stems");
        let m = &mut self.studio.manager;
        if !m.warning.is_empty() {
            ui.label(&m.warning);
        }
        ui.collapsing(text("Local model setup"), |ui| m.setup_ui(ui, &mut self.message, app));
        if m.active.is_some() || app.model_setup.is_some() {
            return;
        }
        ui.checkbox(&mut m.six, text("Six stems including guitar and piano"));
        ui.checkbox(&mut m.gpu, text("Prefer CUDA when available"));
        ui.checkbox(&mut m.whole, text("Whole song across pages"));
        let label = ui.label(text("Optional existing karaoke WAV folder"));
        ui.text_edit_singleline(&mut m.folder).labelled_by(label.id);
        m.selected.retain(|id| app.engine.session().find_clip(soundcraft_model::ClipId(*id)).is_some_and(|(_, c)| c.is_audio()));
        let mut ids = Vec::new();
        if ui.button(text("Separate current clip")).clicked() {
            ids.push(self.clip.0);
        }
        let mut whole = m.whole;
        ui.collapsing(text("Queue complete clips"), |ui| {
            for c in app.engine.session().tracks.iter().flat_map(|t| t.clips()).filter(|c| c.is_audio()) {
                let mut selected = m.selected.contains(&c.id.0);
                if ui.checkbox(&mut selected, format!("{} #{}", c.name, c.id.0)).changed() {
                    m.selected.retain(|v| *v != c.id.0);
                    if selected {
                        m.selected.push(c.id.0);
                    }
                }
            }
            if ui.add_enabled(!m.selected.is_empty(), egui::Button::new(text("Start batch"))).clicked() {
                ids = m.selected.clone();
                whole = true;
            }
        });
        for id in ids {
            let mut params = base.clone();
            params["backend"] = json!("extended");
            params["clip"] = json!(id);
            params["six"] = json!(m.six);
            params["gpu"] = json!(m.gpu);
            m.warning.clear();
            params["output_folder"] = json!(m.folder);
            params["whole"] = json!(whole);
            m.queue.push_back((params, app.engine.session_serial(), app.engine.session_arc()));
            ui.ctx().request_repaint();
        }
    }
    pub(super) fn poll_manager(&mut self, ui: &mut Ui, app: &mut SoundApp) {
        let m = &mut self.studio.manager;
        if app.model_setup.is_some() {
            return;
        }
        if let Some(mut active) = m.active.take() {
            let percent = active.percent.load(Ordering::Relaxed);
            let elapsed = active.started.elapsed().as_secs();
            if percent > 0 {
                ui.label(crate::localized_format!(
                    "{}% complete, about {} s left in clip",
                    percent,
                    elapsed * (100 - percent as u64) / percent as u64
                ));
            } else {
                ui.label(crate::localized_format!("First segment, {} s elapsed", elapsed));
            }
            ui.label(crate::localized_format!("Clips waiting {}", m.queue.len()));
            if !active.publishing && ui.button(text("Cancel queue")).clicked() {
                m.queue.clear();
                active.flag.store(true, Ordering::Relaxed);
            }
            if active.flag.load(Ordering::Relaxed) {
                if matches!(active.result.try_recv(), Err(mpsc::TryRecvError::Empty)) {
                    m.active = Some(active);
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
                }
                return;
            }
            let result = match active.result.try_recv() {
                Err(mpsc::TryRecvError::Empty) => {
                    m.active = Some(active);
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(150));
                    return;
                }
                Err(_) => Err(text("Processor interrupted").to_string()),
                Ok(Ok(data)) if active.output.is_some() => {
                    if let Err(err) = data.validate_install(&app.engine) {
                        m.queue.clear();
                        self.message = err.to_string();
                        return;
                    }
                    let Some(path) = active.output.take() else { return };
                    let (tx, rx) = mpsc::channel();
                    let scope = soundcraft_engine::file_access::current();
                    match std::thread::Builder::new().spawn(move || {
                        let published =
                            soundcraft_engine::file_access::confine(scope.as_ref(), || data.publish_karaoke(&path).map_err(|e| e.to_string()));
                        if tx.send(published).is_err() {
                            eprintln!("Check karaoke output after closing: {}", path.display());
                        }
                    }) {
                        Ok(_) => {
                            active.publishing = true;
                            active.result = rx;
                            m.active = Some(active);
                            ui.ctx().request_repaint();
                            return;
                        }
                        Err(err) => Err(err.to_string()),
                    }
                }
                Ok(result) => result.and_then(|data| data.install(&mut app.engine).map_err(|e| e.to_string())),
            };
            match result {
                Err(e) => {
                    m.queue.clear();
                    self.message = e;
                }
                Ok(v) => {
                    m.warning.clear();
                    if let Some(warning) = v["export_warning"].as_str() {
                        m.warning = warning.to_string();
                    }
                    self.message = crate::localized_format!(
                        "{} muted tracks on {}",
                        v["stems"].as_array().map_or(0, Vec::len),
                        v["device"].as_str().unwrap_or_default()
                    );
                    if !m.warning.is_empty() {
                        self.message.push_str(" — ");
                        self.message.push_str(&m.warning);
                    }
                }
            }
        }
        if app.engine.transport.recording && !m.queue.is_empty() {
            m.queue.clear();
            self.message = text("Stop recording first").to_string();
            return;
        }
        if let Some((p, queued_serial, queued)) = m.queue.pop_front() {
            if app.engine.session_serial() != queued_serial {
                m.queue.clear();
                self.message = text("Selection or session changed").to_owned();
                return;
            }
            let serial = app.engine.session_serial();
            let source = app.engine.session_arc();
            let id = soundcraft_model::ClipId(p["clip"].as_u64().unwrap_or_default());
            let same = queued.find_clip(id).zip(source.find_clip(id)).is_some_and(|((t, a), (u, b))| {
                t == u
                    && a == b
                    && a.source().is_some_and(|src| queued.pool.get(src).zip(source.pool.get(src)).is_some_and(|(x, y)| Arc::ptr_eq(x, y)))
            });
            if !same || source.sample_rate != queued.sample_rate {
                m.queue.clear();
                self.message = text("Queued recording changed. Select the clips again.").to_owned();
                return;
            }
            let flag = Arc::new(AtomicBool::new(false));
            let cancel = flag.clone();
            let percent = Arc::new(AtomicUsize::new(0));
            let progress = percent.clone();
            let folder = p["output_folder"].as_str().unwrap_or_default().to_string();
            let (tx, result) = mpsc::channel();
            let id = p["clip"].as_u64().unwrap_or_default();
            let output = (!folder.trim().is_empty()).then(|| std::path::Path::new(&folder).join(format!("karaoke-{id}.wav")));
            let destination = output.clone();
            let scope = soundcraft_engine::file_access::current();
            match std::thread::Builder::new().spawn(move || {
                soundcraft_engine::file_access::confine(scope.as_ref(), || {
                    let res = stems::extended(serial, source, p, || cancel.load(Ordering::Relaxed), |v| progress.store(v, Ordering::Relaxed));
                    let res = res.and_then(|data| match destination {
                        Some(path) if !cancel.load(Ordering::Relaxed) => data.stage_karaoke(&path),
                        _ => Ok(data),
                    });
                    let _ = tx.send(res.map_err(|e| e.to_string()));
                })
            }) {
                Ok(_) => {
                    m.active = Some(Active { publishing: false, output, flag, percent, started: std::time::Instant::now(), result });
                    ui.ctx().request_repaint();
                }
                Err(e) => {
                    self.message = e.to_string();
                    m.queue.clear();
                }
            }
        }
    }
}

pub(super) fn poll_setup(app: &mut SoundApp, ctx: &egui::Context) {
    let Some(rx) = &app.model_setup else {
        return;
    };
    let msg = match rx.try_recv() {
        Err(mpsc::TryRecvError::Empty) => {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
            return;
        }
        Ok(Ok(())) => text("Setup complete").to_string(),
        Ok(Err(err)) => err,
        Err(_) => text("Setup interrupted").to_string(),
    };
    app.model_setup = None;
    if let Some(editor) = app.wave_editor.as_mut() {
        editor.studio.manager.installed = None;
        editor.message.clone_from(&msg);
    }
    app.ui.status = msg.clone();
    app.ui.announcement = msg;
    app.ui.announcements += 1;
}
