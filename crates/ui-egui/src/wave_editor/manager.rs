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
    roots: Option<Arc<soundcraft_engine::file_access::AutomationRoots>>,
    flag: Arc<AtomicBool>,
    percent: Arc<AtomicUsize>,
    started: std::time::Instant,
    result: mpsc::Receiver<Result<stems::Prepared, String>>,
}
// Publication can outlive the editor or even its document. The application
// keeps the receiver, while the originating manager owns track installation.
pub(crate) struct KaraokeDelivery {
    id: u64,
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
    publishing: Option<u64>,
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
        self.active.is_some() || self.publishing.is_some() || !self.queue.is_empty()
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
        let mut messages = Vec::new();
        if !ids.is_empty() {
            messages.push(crate::localized_format!("Stem queue stopped. Unfinished clips {}", ids.join(", ")));
        }
        if let Some(id) = self.publishing.take() {
            messages.push(crate::localized_format!("Finishing karaoke WAV for clip #{} without installing tracks", id));
        }
        (!messages.is_empty()).then(|| messages.join(" · "))
    }
    fn admit(&mut self, app: &mut SoundApp, active: &Active, path: std::path::PathBuf, data: stems::Prepared) -> Result<(), String> {
        if active.flag.load(Ordering::Relaxed) || app.quit_requested || app.karaoke_delivery.is_some() {
            return Err(text("Separation cancelled").to_owned());
        }
        data.validate_install(&app.engine).map_err(|e| e.to_string())?;
        let roots = active.roots.clone();
        let (tx, result) = mpsc::channel();
        std::thread::Builder::new()
            .spawn(move || {
                let outcome = soundcraft_engine::file_access::confine(roots.as_ref(), || data.publish_karaoke(&path));
                let _ = tx.send(outcome.map_err(|e| e.to_string()));
            })
            .map_err(|e| e.to_string())?;
        self.publishing = Some(active.id);
        app.karaoke_delivery = Some(KaraokeDelivery { id: active.id, result });
        Ok(())
    }
    fn completed(&mut self, v: &Value) -> String {
        self.warning = v["export_warning"].as_str().unwrap_or_default().to_owned();
        let mut message =
            crate::localized_format!("{} muted tracks on {}", v["stems"].as_array().map_or(0, Vec::len), v["device"].as_str().unwrap_or_default());
        if !self.warning.is_empty() {
            message.push_str(" — ");
            message.push_str(&self.warning);
        }
        message
    }
    fn setup_ui(&mut self, ui: &mut Ui, msg: &mut String, app: &mut SoundApp) {
        let installed = *self.installed.get_or_insert_with(stems::models);
        ui.label(text("Local models. Setup downloads packages and weights. Allow several GB. See docs/audio-tools.md."));
        // Permission to process a clip never authorizes installing software.
        #[cfg(windows)]
        let local = soundcraft_engine::file_access::current().is_none() && !crate::control::gesture_pending(app) && !app.synthetic_pointer_active;
        #[cfg(windows)]
        if !local {
            ui.label(text("Start model installation from the local window."));
        }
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
                        local && app.model_setup.is_none() && (i == 0 || installed[0]),
                        egui::Button::new(text(if installed[i] { "Check setup" } else { "Install" })),
                    )
                    .clicked()
                {
                    let (tx, rx) = mpsc::channel();
                    match std::thread::Builder::new().spawn(move || {
                        let _ = tx.send(stems::install_pack(pack).map_err(|e| e.to_string()));
                    }) {
                        Ok(_) => {
                            app.model_setup = Some(rx);
                            ui.ctx().request_repaint();
                        }
                        Err(e) => *msg = e.to_string(),
                    }
                }
                #[cfg(not(windows))]
                let _ = (pack, &msg, &app);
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
        if m.running() || app.model_setup.is_some() || app.karaoke_delivery.is_some() {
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
        if let Some(id) = m.publishing {
            ui.label(crate::localized_format!("Publishing karaoke WAV for clip #{}", id));
            if !m.queue.is_empty() && ui.button(text("Cancel remaining clips")).clicked() {
                self.message = crate::localized_format!("Stem queue stopped. Unfinished clips {}", m.queue.len());
                self.attempts = self.attempts.wrapping_add(1);
                m.queue.clear();
            }
            return;
        }
        if app.model_setup.is_some() || app.karaoke_delivery.is_some() {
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
                Ok(Ok(data)) => {
                    if let Some(path) = active.output.clone() {
                        match m.admit(app, &active, path, data) {
                            Ok(()) => {
                                ui.ctx().request_repaint();
                                return;
                            }
                            Err(e) => Err(e),
                        }
                    } else {
                        data.install(&mut app.engine).map_err(|e| e.to_string())
                    }
                }
                Ok(Err(err)) => Err(err),
            };
            self.attempts = self.attempts.wrapping_add(1);
            match result {
                Err(e) => {
                    self.message = format!("#{} · {e}", active.id);
                    ui.ctx().request_repaint();
                    return;
                }
                Ok(v) => self.message = m.completed(&v),
            }
        }
        if app.engine.transport.recording && !m.queue.is_empty() {
            // Leave queued clips in order. When recording stops the ordinary
            // admission checks below still validate the session and each clip.
            ui.label(crate::localized_format!("Stem queue paused during recording. Clips waiting {}", m.queue.len()));
            if ui.button(text("Cancel remaining clips")).clicked()
                && let Some(message) = m.cancel_remaining()
            {
                self.message = message;
                self.attempts = self.attempts.wrapping_add(1);
            }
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
            let roots = soundcraft_engine::file_access::current();
            let scope = roots.clone();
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
                    m.active = Some(Active { id, output, roots, flag, percent, started: std::time::Instant::now(), result });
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

pub(super) fn poll_delivery(app: &mut SoundApp, ctx: &egui::Context, before: u64) {
    let Some(delivery) = &app.karaoke_delivery else { return };
    let outcome = match delivery.result.try_recv() {
        Err(mpsc::TryRecvError::Empty) => {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        Err(_) => Err(text("Check the output before retrying").to_owned()),
        Ok(result) => result,
    };
    let id = delivery.id;
    app.karaoke_delivery = None;
    finish_delivery(app, id, outcome, before);
    ctx.request_repaint();
}

fn finish_delivery(app: &mut SoundApp, id: u64, outcome: Result<stems::Prepared, String>, before: u64) {
    let mut owner = app.wave_editor.as_mut().filter(|ed| ed.studio.manager.publishing == Some(id));
    let message = outcome
        .and_then(|data| {
            let (path, warning) = data.karaoke_publication().ok_or_else(|| text("Check the output before retrying").to_owned())?;
            let published = crate::localized_format!("Karaoke WAV published at {}", path.display());
            if let Some(editor) = owner.as_mut() {
                // Recording, the source clip or the document may have changed after admission.
                let v = data.install(&mut app.engine).map_err(|e| e.to_string())?;
                Ok(format!("{published} · {}", editor.studio.manager.completed(&v)))
            } else {
                let mut status = format!("{published} · {}", text("Tracks were not installed"));
                if let Some(warning) = warning {
                    status.push_str(" — ");
                    status.push_str(warning);
                }
                Ok(status)
            }
        })
        .unwrap_or_else(|err| err);
    let message = format!("#{id} · {message}");
    if let Some(editor) = owner {
        editor.studio.manager.publishing = None;
        editor.message.clone_from(&message);
    }
    app.ui.status = if app.ui.announcements != before { format!("{} · {message}", app.ui.status) } else { message };
    app.local_batch_status.clone_from(&app.ui.status);
    app.ui.announce_status();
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
fn recording_pauses_the_stem_queue_and_rechecks_waiting_clips_on_resume() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
    let mut clips = app.engine.session().tracks.iter().flat_map(|t| t.clips()).filter(|c| c.is_audio());
    let shown = clips.next().unwrap().id;
    let waiting = clips.next().unwrap().id;
    let mut editor = Editor::new(&app, shown).unwrap();
    let manager = &mut editor.studio.manager;
    for id in [waiting, shown] {
        manager.queue.push_back((json!({"clip":id.0}), app.engine.session_serial(), app.engine.session_arc()));
    }
    app.engine.transport.recording = true;
    let mut h = egui_kittest::Harness::builder()
        .with_context_setup(crate::framework::install_headless)
        .build_ui_state(|ui, (editor, app): &mut (Editor, SoundApp)| editor.poll_manager(ui, app), (editor, app));
    h.run_steps(2);
    let (editor, app) = h.state_mut();
    let manager = &mut editor.studio.manager;
    assert!(manager.active.is_none());
    assert_eq!(manager.queue.iter().map(|(p, _, _)| p["clip"].as_u64().unwrap()).collect::<Vec<_>>(), [waiting.0, shown.0]);
    // Both have changed while paused. Neither may start processing.
    for id in [waiting, shown] {
        app.engine.session_mut().find_clip_mut(id).unwrap().stretch = 2.;
    }
    app.engine.transport.recording = false;
    h.run_steps(3);
    let (editor, _) = h.state();
    assert!(!editor.studio.manager.running());
    assert!(editor.message.contains(&format!("#{}", shown.0)));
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
    editor.studio.manager.active = Some(Active {
        id: work.0,
        output: None,
        roots: None,
        flag: flag.clone(),
        percent: Arc::default(),
        started: std::time::Instant::now(),
        result,
    });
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

#[cfg(all(test, windows))]
#[test]
fn scripted_audio_gestures_cannot_install_or_recheck_models() {
    use egui_kittest::kittest::{NodeT, Queryable};
    let app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
    let manager = Manager { installed: Some([true, false, false]), ..Manager::default() };
    let mut h = egui_kittest::Harness::builder()
        .with_context_setup(crate::framework::install_headless)
        .build_ui_state(|ui, (manager, app): &mut (Manager, SoundApp)| manager.setup_ui(ui, &mut String::new(), app), (manager, app));
    h.run_steps(2);
    assert!(!h.get_by_label("Check setup").accesskit_node().is_disabled());
    assert!(h.get_all_by_label("Install").any(|n| !n.accesskit_node().is_disabled()));
    h.state_mut().1.synthetic.push(egui::Event::Copy);
    h.run_steps(2);
    assert!(h.get_by_label("Check setup").accesskit_node().is_disabled());
    assert!(h.get_all_by_label("Install").all(|n| n.accesskit_node().is_disabled()));
    h.state_mut().1.synthetic.clear();
    let local_control = soundcraft_engine::file_access::AutomationRoots::local();
    soundcraft_engine::file_access::confine(Some(&local_control), || h.run_steps(2));
    assert!(h.get_by_label("Check setup").accesskit_node().is_disabled());
}

#[cfg(test)]
mod karaoke {
    use super::*;

    fn staged(path: &std::path::Path) -> (SoundApp, Editor, Active, stems::Prepared) {
        let app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        let id = app.engine.session().tracks.iter().flat_map(|t| t.clips()).find(|c| c.is_audio()).unwrap().id;
        let editor = Editor::new(&app, id).unwrap();
        let params = json!({"clip":id.0,"start":1,"end":64});
        let data = stems::prepare(app.engine.session_serial(), app.engine.session_arc(), params, || false).unwrap().stage_karaoke(path).unwrap();
        let active = Active {
            id: id.0,
            output: Some(path.to_owned()),
            roots: None,
            flag: Arc::default(),
            percent: Arc::default(),
            started: std::time::Instant::now(),
            result: mpsc::channel().1,
        };
        (app, editor, active, data)
    }

    #[test]
    fn cancellation_recording_and_stale_sources_prevent_karaoke_admission() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("karaoke.wav");
        for reason in ["cancel", "record", "changed"] {
            let (mut app, mut editor, active, data) = staged(&path);
            match reason {
                "cancel" => active.flag.store(true, Ordering::Relaxed),
                "record" => app.engine.transport.recording = true,
                _ => app.engine.session_mut().find_clip_mut(editor.clip).unwrap().start += 1,
            }
            assert!(editor.studio.manager.admit(&mut app, &active, path.clone(), data).is_err());
            assert!(app.karaoke_delivery.is_none());
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        }
    }

    #[test]
    fn karaoke_publication_holds_the_queue_and_reports_failure_after_close() {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        let id = app.engine.session().tracks.iter().flat_map(|t| t.clips()).find(|c| c.is_audio()).unwrap().id;
        let mut editor = Editor::new(&app, id).unwrap();
        editor.studio.manager.publishing = Some(id.0);
        editor.studio.manager.queue.push_back((json!({"clip":u64::MAX}), app.engine.session_serial(), app.engine.session_arc()));
        app.wave_editor = Some(editor);
        let (tx, result) = mpsc::channel();
        app.karaoke_delivery = Some(KaraokeDelivery { id: id.0, result });
        let mut h = egui_kittest::Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .build_ui_state(|ui, app: &mut SoundApp| super::super::show(app, ui.ctx()), app);
        h.run_steps(2);
        assert_eq!(h.state().wave_editor.as_ref().unwrap().studio.manager.queue.len(), 1);
        h.state_mut().run("window.waveform_editor", json!({"value":false})).unwrap();
        tx.send(Err("Destination exists".to_owned())).unwrap();
        h.run_steps(2);
        assert!(h.state().ui.announcement.contains("Destination exists"));
        assert!(h.state().karaoke_delivery.is_none());
    }

    #[test]
    fn published_karaoke_is_reported_even_if_the_editor_closes_or_recording_starts() {
        for change in ["none", "record", "replace"] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("karaoke.wav");
            let (mut app, mut editor, active, data) = staged(&path);
            let tracks = app.engine.session().tracks.len();
            editor.studio.manager.admit(&mut app, &active, path.clone(), data).unwrap();
            app.wave_editor = Some(editor);
            assert!(app.run("app.quit", json!({})).is_err());
            match change {
                "record" => app.engine.transport.recording = true,
                "replace" => {
                    app.document_replaced();
                    // A new editor with the same numeric clip ID must not inherit the job.
                    app.run("window.waveform_editor", json!({"clip":active.id})).unwrap();
                }
                _ => {}
            }
            let delivery = app.karaoke_delivery.take().unwrap();
            let result = delivery.result.recv().unwrap();
            let before = app.ui.announcements;
            finish_delivery(&mut app, delivery.id, result, before);
            assert!(path.exists());
            assert!(app.ui.announcements > before && app.ui.announcement.contains("karaoke.wav"));
            assert_eq!(app.ui.announcement.contains("Tracks were not installed"), change != "none");
            assert_eq!(app.engine.session().tracks.len() > tracks, change == "none");
            assert!(!app.wave_editor.as_ref().unwrap().studio.manager_running());
        }
    }
}
