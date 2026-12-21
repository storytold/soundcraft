use super::{Editor, SoundApp, Ui, Value, json, text};
use soundcraft_engine::cmd::waveform::suite::{Render, prepare};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};

fn render_settings(tool: &str, config: &Value) -> Value {
    let mut settings = config[tool].clone();
    // Detection and the live audition cursor do not affect the rendered notes.
    if tool == "tune"
        && let Some(map) = settings.as_object_mut()
    {
        map.remove("inspect");
        map.remove("note");
    }
    settings
}

#[test]
fn tune_detection_does_not_invalidate_render_parameters() {
    let mut cfg = json!({"tune":{"inspect":false,"mix":0.5}});
    let first = render_settings("tune", &cfg);
    cfg["tune"]["inspect"] = json!(true);
    assert_eq!(first, render_settings("tune", &cfg));
    cfg["tune"]["note"] = json!(2);
    assert_eq!(first, render_settings("tune", &cfg));
    cfg["tune"]["offsets"] = json!({"1":1.5});
    assert_ne!(first, render_settings("tune", &cfg));
    let first = render_settings("tune", &cfg);
    cfg["tune"]["mix"] = json!(0.9);
    assert_ne!(first, render_settings("tune", &cfg));
}

struct Job {
    settings: Value,
    channel: String,
    transport: u64,
    flag: Arc<AtomicBool>,
    result: mpsc::Receiver<Result<Render, String>>,
    action: Action,
    params: Value,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.flag.store(true, Ordering::Relaxed);
    }
}
impl Action {
    fn transport_changed(self, app: &SoundApp, generation: u64) -> bool {
        matches!(self, Self::Preview) && (generation != app.wave_transport || !app.engine.transport_requests.is_empty())
    }
}

#[test]
fn pending_stop_supersedes_processor_audition_but_keeps_an_edit() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
    let generation = app.wave_transport;
    assert!(!Action::Preview.transport_changed(&app, generation));
    app.engine.transport_requests.push(soundcraft_engine::TransportRequest::Stop);
    assert!(Action::Preview.transport_changed(&app, generation));
    assert!(!Action::Apply.transport_changed(&app, generation));
}

#[derive(Clone, Copy)]
pub(super) enum Action {
    Preview,
    Apply,
    Analyze,
}
#[derive(Default)]
pub(super) struct Lab {
    job: Option<Job>,
    pub live_note: Option<(usize, f32)>,
    pub order: String,
    pub subtitle_path: String,
    pub config: Value,
    pub reports: Value,
}

pub(super) fn slider(ui: &mut Ui, p: &mut Value, key: &str, label: &str, default: f64, min: f64, max: f64) {
    let mut v = p[key].as_f64().unwrap_or(default);
    ui.add(egui::Slider::new(&mut v, min..=max).text(text(label)));
    p[key] = json!(v);
}
pub(super) fn check(ui: &mut Ui, p: &mut Value, key: &str, label: &str, default: bool) {
    let mut v = p[key].as_bool().unwrap_or(default);
    ui.checkbox(&mut v, text(label));
    p[key] = json!(v);
}

impl Lab {
    pub(super) fn reset_results(&mut self) {
        let mut config = std::mem::take(&mut self.config);
        if let Some(tune) = config.get_mut("tune").and_then(Value::as_object_mut) {
            tune.remove("offsets");
            tune.remove("note");
        }
        if let Some(words) = config.get_mut("word_cuts").and_then(Value::as_object_mut) {
            words.remove("words");
        }
        *self = Self { config, ..Default::default() };
    }
    pub(super) fn running(&self) -> bool {
        self.job.is_some()
    }
}
impl Editor {
    pub(super) fn studio_voice(&mut self, ui: &mut Ui, app: &mut SoundApp) {
        let p = &mut self.studio.lab.config["studio_voice"];
        check(ui, p, "ai", "Isolate speech with Hybrid Demucs", true);
        for (key, label, v) in
            [("amount", "Wet mix", 0.8), ("room", "Reduce room tail", 0.45), ("wind", "Wind filter", 0.5), ("breaths", "Soften breaths", 0.6)]
        {
            slider(ui, p, key, label, v, 0., 1.);
        }
        self.process_buttons(ui, app, "studio_voice");
    }
    pub(super) fn process_buttons(&mut self, ui: &mut Ui, app: &mut SoundApp, tool: &str) {
        let single = self.tools.channel != "both";
        ui.horizontal_wrapped(|ui| {
            if ui.button(text(if single { "Original (all channels)" } else { "Original" })).clicked() {
                if self.studio.lab.job.as_ref().is_some_and(|job| matches!(job.action, Action::Preview)) {
                    self.studio.lab.job = None;
                }
                let mut original = self.params(tool);
                original["channel"] = json!("both");
                self.listen(app, &original, "before");
            }
            let preview = text(if single { "Preview (all channels)" } else { "Preview" });
            let apply = text(if single { "Apply (all channels)" } else { "Apply" });
            if ui.add_enabled(!self.studio.lab.running(), egui::Button::new(preview)).clicked() {
                self.launch(ui, app, tool, Action::Preview);
            }
            if ui.add_enabled(!self.studio.lab.running(), egui::Button::new(apply)).clicked() {
                self.launch(ui, app, tool, Action::Apply);
            }
        });
    }
    pub(super) fn launch(&mut self, ui: &mut Ui, app: &mut SoundApp, tool: &str, action: Action) {
        if soundcraft_engine::file_access::current().is_some_and(|r| !r.is_local())
            || (crate::control::gesture_pending(app) && std::env::var("SOUNDCRAFT_CONTROL_AUDIO_WORKERS").as_deref() != Ok("1"))
        {
            self.message = text("Start offline processing locally").to_string();
            return;
        }
        if self.studio.lab.job.is_some() {
            return;
        }
        let mut params = self.params(tool);
        if let Some(extra) = self.studio.lab.config[tool].as_object()
            && let Some(map) = params.as_object_mut()
        {
            map.extend(extra.clone());
        }
        params["channel"] = json!("both");
        params["tool"] = json!(tool);
        let serial = app.engine.session_serial();
        let source = app.engine.session_arc();
        let flag = Arc::new(AtomicBool::new(false));
        let cancel = flag.clone();
        let mut p = params.clone();
        if tool == "word_cuts" && matches!(action, Action::Analyze) {
            p["words"] = Value::Null;
            for key in ["fillers", "repeats", "pauses"] {
                p[key] = json!(false);
            }
        }
        if tool == "arrange" && matches!(&action, Action::Analyze) {
            p["plan_only"] = json!(true);
        }
        if tool == "essential" && matches!(&action, Action::Analyze) {
            p["role"] = json!("Auto");
        }
        let (tx, result) = mpsc::channel();
        let scope = soundcraft_engine::file_access::current();
        match std::thread::Builder::new().spawn(move || {
            soundcraft_engine::file_access::confine(scope.as_ref(), || {
                let _ = tx.send(prepare(serial, source, p, || cancel.load(Ordering::Relaxed)).map_err(|e| e.to_string()));
            })
        }) {
            Ok(_) => {
                if matches!(action, Action::Preview) {
                    app.wave_transport = app.wave_transport.wrapping_add(1);
                }
                self.message.clear();
                self.studio.lab.job = Some(Job {
                    settings: render_settings(tool, &self.studio.lab.config),
                    channel: self.tools.channel.to_string(),
                    transport: app.wave_transport,
                    flag,
                    result,
                    action,
                    params,
                });
                ui.ctx().request_repaint();
            }
            Err(e) => self.message = e.to_string(),
        }
    }
    pub(super) fn poll_lab(&mut self, ui: &mut Ui, app: &mut SoundApp) {
        let Some(job) = self.studio.lab.job.take() else { return };
        if ui.button(text("Cancel processing")).clicked() {
            return;
        }
        ui.spinner();
        let render = match job.result.try_recv() {
            Err(mpsc::TryRecvError::Empty) => {
                self.studio.lab.job = Some(job);
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
                return;
            }
            Err(_) => {
                self.message = text("Processor interrupted").to_string();
                return;
            }
            Ok(Err(e)) => {
                self.message = e;
                return;
            }
            Ok(Ok(v)) => v,
        };
        let p = &job.params;
        if self.band.is_some()
            || self.tools.mode != super::Mode::Rectangle
            || job.channel != self.tools.channel
            || job.action.transport_changed(app, job.transport)
            || !render.current(&app.engine)
            || p["page"] != self.page
            || p["start"] != self.selection.start
            || p["end"] != self.selection.end
            || p["clip"] != self.clip.0
        {
            self.message = text("Selection or session changed").to_string();
            return;
        }
        let tool = p["tool"].as_str().unwrap_or_default();
        if tool == "tune" && ["key", "scale", "correction"].iter().any(|k| p[*k] != self.studio.lab.config[tool][*k]) {
            self.message = text("Pitch settings changed. Detect notes again.").to_string();
            return;
        }
        if !(tool == "tune" && matches!(&job.action, Action::Analyze)) && job.settings != render_settings(tool, &self.studio.lab.config) {
            self.message = text("Processor settings changed").to_owned();
            return;
        }
        if tool == "essential" && matches!(&job.action, Action::Analyze) && render.report["role"].is_string() {
            self.studio.lab.config[tool]["role"] = render.report["role"].clone();
        }
        if tool == "word_cuts" && matches!(job.action, Action::Analyze) {
            let cfg = &mut self.studio.lab.config[tool];
            cfg["words"] = render.report["source_words"].clone();
            for key in ["fillers", "repeats", "pauses"] {
                cfg[key] = json!(false);
            }
        }
        self.studio.lab.reports[tool] = render.report.clone();
        self.attempts = self.attempts.wrapping_add(1);
        self.message = match job.action {
            Action::Analyze => text("Analysis complete").to_string(),
            Action::Preview => render
                .preview()
                .map_err(|e| e.to_string())
                .and_then(|(s, r)| app.monitor_wave(s, r))
                .map_or_else(|e| e, |_| text("Audition started").to_owned()),
            Action::Apply => match render.install(&mut app.engine) {
                Ok(v) if v["unchanged"] == true => text("No change").to_owned(),
                Ok(_) => {
                    self.remember_edit(app);
                    text("Applied").to_owned()
                }
                Err(e) => e.to_string(),
            },
        };
    }
}
