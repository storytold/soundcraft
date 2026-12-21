use super::{Editor, SoundApp, Ui, Value, json, text};
use soundcraft_engine::cmd::waveform::stems;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
    mpsc,
};

struct Active {
    id: u64,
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
    pub(super) fn cancel_remaining(&mut self) -> Option<String> {
        let ids = self
            .active
            .take()
            .map(|job| job.id)
            .into_iter()
            .chain(self.queue.drain(..).filter_map(|(p, _, _)| p["clip"].as_u64()))
            .map(|id| format!("#{id}"))
            .collect::<Vec<_>>();
        (!ids.is_empty()).then(|| crate::localized_format!("Stem queue stopped. Unfinished clips {}", ids.join(", ")))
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
    pub(super) fn poll_detached_manager(&mut self, ctx: &egui::Context, app: &mut SoundApp) {
        let before = self.attempts;
        let message = self.message.clone();
        egui::Window::new(text("Stem manager")).collapsible(false).show(ctx, |ui| self.poll_manager(ui, app));
        if (before != self.attempts || message != self.message) && !self.message.is_empty() {
            app.ui.status.clone_from(&self.message);
            app.ui.announce_status();
        }
    }
    pub(super) fn manager(&mut self, ui: &mut Ui, app: &mut SoundApp) {
        if self.studio.job.is_some() {
            ui.label(text("Wait for automatic separation to finish."));
            return;
        }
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
        ui.add_enabled_ui(!m.running(), |ui| {
            ui.collapsing(text("Local model setup"), |ui| m.setup_ui(ui, &mut self.message, app));
        });
        if m.running() || app.model_setup.is_some() {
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
        if let Some(active) = m.active.take() {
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
            if ui.add_enabled(!active.flag.load(Ordering::Relaxed), egui::Button::new(text("Cancel queue"))).clicked() {
                active.flag.store(true, Ordering::Relaxed);
                self.message = crate::localized_format!("Stem queue stopped. Unfinished clips {}", m.queue.len() + 1);
                self.attempts = self.attempts.wrapping_add(1);
                m.queue.clear();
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
                // Staging and encoding ran on the worker. Validate, publish, and
                // install in one turn, with no intervening edit or recording start.
                Ok(result) => result.and_then(|data| data.install_with_export(&mut app.engine, active.output.as_deref()).map_err(|e| e.to_string())),
            };
            self.attempts = self.attempts.wrapping_add(1);
            match result {
                Err(e) => {
                    self.message = format!("#{} · {e}", active.id);
                    ui.ctx().request_repaint();
                    return;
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
                self.message = crate::localized_format!("Skipped changed clip #{}", id.0);
                self.attempts = self.attempts.wrapping_add(1);
                ui.ctx().request_repaint();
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
                    m.active = Some(Active { id, output, flag, percent, started: std::time::Instant::now(), result });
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

#[test]
fn stretching_the_displayed_clip_keeps_the_stem_queue_until_explicit_close() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
    let mut clips = app.engine.session().tracks.iter().flat_map(|t| t.clips()).filter(|c| c.is_audio());
    let shown = clips.next().unwrap().id;
    let work = clips.next().unwrap().id;
    let mut editor = Editor::new(&app, shown).unwrap();
    let (tx, result) = mpsc::channel();
    let flag = Arc::new(AtomicBool::new(false));
    editor.studio.manager.active =
        Some(Active { id: work.0, output: None, flag: flag.clone(), percent: Arc::default(), started: std::time::Instant::now(), result });
    app.wave_editor = Some(editor);
    app.engine.session_mut().find_clip_mut(shown).unwrap().stretch = 2.;
    let mut h = egui_kittest::Harness::builder()
        .with_context_setup(crate::framework::install_headless)
        .build_ui_state(|ui, app: &mut SoundApp| super::show(app, ui.ctx()), app);
    h.run_steps(2);
    assert!(!flag.load(Ordering::Relaxed));
    assert!(h.state().wave_editor.as_ref().unwrap().studio.manager_running());
    h.state_mut().run("window.waveform_editor", json!({"value":false})).unwrap();
    assert!(flag.load(Ordering::Relaxed));
    assert!(h.state().ui.announcement.contains(&format!("#{}", work.0)));
    assert!(tx.send(Err("late result".to_string())).is_err());
}
