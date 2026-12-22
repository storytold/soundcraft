use super::{Editor, Mode, SoundApp, Ui, Value, json, text};

#[derive(Default)]
pub(super) struct Studio {
    pub visible: bool,
    pub scan: Value,
    pub rack: super::rack::Rack,
    pub voice: super::voice::Voice,
    pub batch: super::batch::Batch,
    pub unmix: super::unmix::Unmix,
    pub job: Option<super::stems::Job>,
    pub neural: bool,
    #[cfg(any(windows, unix))]
    pub manager: super::manager::Manager,
    pub lab: super::lab::Lab,
    repair: usize,
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) hum: Option<HumJob>,
}

impl Studio {
    pub(super) fn manager_running(&self) -> bool {
        #[cfg(any(windows, unix))]
        {
            self.manager.running()
        }
        #[cfg(not(any(windows, unix)))]
        {
            false
        }
    }
}
impl Editor {
    pub(super) fn studio_window(&mut self, app: &mut SoundApp, ctx: &egui::Context) {
        #[cfg(not(target_arch = "wasm32"))]
        self.poll_hum(app, ctx);

        if self.studio.job.is_some() {
            egui::Window::new(text("Separation progress")).collapsible(false).show(ctx, |ui| {
                if ui.button(text("Cancel separation")).clicked()
                    && let Some(job) = &self.studio.job
                {
                    job.stop();
                }
            });
        }

        self.poll_batch(app, ctx);
        let mut visible = self.studio.visible;
        if !visible {
            self.poll_stems(ctx, app);
            if self.studio.lab.running() || self.studio.manager_running() {
                egui::Window::new(text("Audio processing")).collapsible(false).resizable(false).show(ctx, |ui| {
                    self.poll_lab(ui, app);
                    #[cfg(any(windows, unix))]
                    self.poll_manager(ui, app);
                });
            }
            return;
        }
        egui::Window::new(text("Audio tools"))
            .id(egui::Id::unique("wave-studio"))
            .collapsible(false)
            .open(&mut visible)
            .default_pos(egui::pos2(960.0, 65.0))
            .default_width(380.0)
            .default_height(620.0)
            .vscroll(true)
            .show(ctx, |ui| {
                ui.strong(crate::localized_format!("Samples {} to {}", self.selection.start, self.selection.end));
                let allow = self.tools.mode == Mode::Rectangle && self.band.is_none() && !app.engine.transport.recording;
                if !allow {
                    ui.label(text("Stop recording and select a time range on the waveform."));
                }
                #[cfg(any(windows, unix))]
                self.poll_manager(ui, app);
                ui.add_enabled_ui(!app.engine.transport.recording, |ui| {
                    ui.collapsing(text("Batch and quality"), |ui| self.batch_panel(ui, app));
                });
                ui.add_enabled_ui(allow, |ui| {
                    #[cfg(any(windows, unix))]
                    ui.collapsing(text("Stem manager"), |ui| self.manager(ui, app));
                    ui.collapsing(text("Effect rack"), |ui| self.rack_panel(ui, app));
                    ui.collapsing(text("Speech and ducking"), |ui| self.voice_panel(ui, app));

                    ui.collapsing(text("Learned separation and remix"), |ui| self.unmix_panel(ui, app));
                    ui.collapsing(text("Automatic separation"), |ui| self.stems_panel(ui, app));
                    ui.collapsing(text("Beat grid"), |ui| self.rhythm_panel(ui, app.engine.session().sample_rate.hz()));
                    if cfg!(any(unix, windows)) {
                        ui.collapsing(text("Studio Voice"), |ui| self.studio_voice(ui, app));
                        ui.collapsing(text("Transcript editor"), |ui| self.word_cuts(ui, app));
                        ui.collapsing(text("Music arranger"), |ui| self.arrange(ui, app));
                        ui.collapsing(text("Pitch graph"), |ui| self.tune(ui, app));
                        ui.collapsing(text("Essential audio"), |ui| self.essential(ui, app));
                        ui.collapsing(text("Mastering assistant"), |ui| self.master(ui, app));
                    } else {
                        ui.label(text("Studio Voice and offline processors require the desktop app."));
                    }
                    ui.collapsing(text("Diagnostics"), |ui| self.diagnostics(ui, app));
                });
                self.poll_lab(ui, app);
                if !self.message.is_empty() {
                    crate::control::report_pixels(app, ui.ctx(), &self.message);
                    ui.label(&self.message);
                }
            });
        self.poll_stems(ctx, app);
        self.studio.visible = visible;
    }

    pub(super) fn params(&self, op: &str) -> Value {
        json!({"clip":self.clip.0,"start":self.selection.start,"end":self.selection.end,"operation":op,"page":self.page,"channel":self.tools.channel})
    }

    pub(super) fn actions(&mut self, ui: &mut Ui, app: &mut SoundApp, p: &Value) {
        ui.horizontal_wrapped(|ui| {
            for (mode, label) in [("before", "Original"), ("after", "Preview"), ("difference", "Hear difference")] {
                if ui.button(text(label)).clicked() {
                    #[cfg(not(target_arch = "wasm32"))]
                    if mode != "before" && matches!(p["operation"].as_str(), Some("hum50" | "hum60")) && self.selection.len() > 32_768 {
                        self.attempts = self.attempts.wrapping_add(1);
                        self.start_hum(app, ui.ctx(), p, Some(mode));
                        return;
                    }
                    self.listen(app, p, mode);
                }
            }
            if ui.button(text("Apply")).clicked() {
                self.attempts = self.attempts.wrapping_add(1);
                #[cfg(not(target_arch = "wasm32"))]
                if matches!(p["operation"].as_str(), Some("hum50" | "hum60")) && self.selection.len() > 32_768 {
                    self.start_hum(app, ui.ctx(), p, None);
                    return;
                }
                self.message = match self.edit(app, p.clone()) {
                    Ok(v) if v["unchanged"] == true => text("No change").to_owned(),
                    Ok(_) => text("Applied").to_owned(),
                    Err(e) => e,
                };
            }
        });
    }

    fn diagnostics(&mut self, ui: &mut Ui, app: &mut SoundApp) {
        if ui.button(text("Scan selection")).clicked() {
            self.attempts = self.attempts.wrapping_add(1);
            match app.run("clip.wave_scan", self.params("scan")) {
                Ok(v) => {
                    self.studio.scan = v;
                    self.studio.scan["origin"] = json!(self.selection.start);
                    self.message = text("Scan complete").to_string();
                }
                Err(e) => self.message = e,
            }
        }
        let mut focus = None;
        if let Some(channels) = self.studio.scan["channels"].as_array() {
            ui.weak(text("Last scan. Choose a sample to inspect it."));
            for (i, c) in channels.iter().enumerate() {
                ui.label(crate::localized_format!("Channel {}: {} clicks, {} clipped samples", i + 1, c["clicks"], c["clipped"]));
                let level = |k: &str| c[k].as_f64().map_or_else(|| "—".to_string(), |x| format!("{x:.4}"));
                ui.label(format!("50 Hz {}    60 Hz {}", level("hz50"), level("hz60")));
                ui.label(crate::localized_format!(
                    "Peak {:.3}   RMS {:.3}",
                    c["peak"].as_f64().unwrap_or_default(),
                    c["rms"].as_f64().unwrap_or_default()
                ));
                if let Some(hits) = c["positions"].as_array().filter(|v| !v.is_empty()) {
                    let start = self.studio.scan["origin"].as_u64().unwrap_or_default();
                    ui.horizontal_wrapped(|ui| {
                        for offset in hits.iter().filter_map(Value::as_u64) {
                            let at = start + offset;
                            if ui.small_button(crate::localized_format!("Channel {} #{}", i + 1, at)).clicked() {
                                focus = Some((at as usize, i));
                            }
                        }
                    });
                }
            }
        }
        if let Some((i, channel)) = focus {
            self.tools.channel = if self.audio.len() == 1 {
                "both"
            } else if channel == 0 {
                "left"
            } else {
                "right"
            };
            let count = self.audio[0].len();
            self.selection = i.saturating_sub(256)..(i + 257).min(count);
            self.set_view(i.saturating_sub(2048)..(i + 2049).min(count));
        }
        let ops =
            [("declick", "Remove clicks"), ("declip", "Rebuild short clipped peaks"), ("hum50", "Remove 50 Hz hum"), ("hum60", "Remove 60 Hz hum")];
        for (i, (_, label)) in ops.iter().enumerate() {
            ui.radio_value(&mut self.studio.repair, i, text(label));
        }
        self.actions(ui, app, &self.params(ops[self.studio.repair].0));
    }
}

#[cfg(not(target_arch = "wasm32"))]
enum HumResult {
    Edit(soundcraft_engine::cmd::waveform::PreparedHum),
    Listen(Box<(soundcraft_model::Session, soundcraft_time::Range)>),
}
#[cfg(not(target_arch = "wasm32"))]
pub(super) struct HumJob {
    source: std::sync::Arc<soundcraft_model::Session>,
    serial: u64,
    transport: u64,
    params: Value,
    roots: Option<std::sync::Arc<soundcraft_engine::file_access::AutomationRoots>>,
    result: std::sync::mpsc::Receiver<Result<HumResult, String>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Editor {
    fn start_hum(&mut self, app: &mut SoundApp, ctx: &egui::Context, p: &Value, mode: Option<&'static str>) {
        if self.studio.hum.is_some() {
            self.message = text("Hum removal is already running").to_owned();
            return;
        }
        let params = p.clone();
        let serial = app.engine.session_serial();
        let source = app.engine.session_arc();
        let (tx, result) = std::sync::mpsc::channel();
        let roots = soundcraft_engine::file_access::current();
        let scope = roots.clone();
        let snapshot = source.clone();
        match std::thread::Builder::new().spawn(move || {
            soundcraft_engine::file_access::confine(scope.as_ref(), || {
                let repair = if let Some(mode) = mode {
                    soundcraft_engine::cmd::waveform::monitor(&source, &params, mode).map(|p| HumResult::Listen(Box::new(p)))
                } else {
                    soundcraft_engine::cmd::waveform::PreparedHum::prepare(serial, source, params).map(HumResult::Edit)
                };
                let _ = tx.send(repair.map_err(|e| e.to_string()));
            })
        }) {
            Ok(_) => {
                if mode.is_some() {
                    app.wave_transport = app.wave_transport.wrapping_add(1);
                }
                self.studio.hum = Some(HumJob { source: snapshot, serial, transport: app.wave_transport, params: p.clone(), roots, result });
                self.message = text("Removing hum…").to_owned();
                ctx.request_repaint();
            }
            Err(err) => self.message = err.to_string(),
        }
    }

    fn poll_hum(&mut self, app: &mut SoundApp, ctx: &egui::Context) {
        let Some(job) = self.studio.hum.take() else { return };
        let result = match job.result.try_recv() {
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                self.studio.hum = Some(job);
                ctx.request_repaint_after(std::time::Duration::from_millis(80));
                return;
            }
            Err(_) => Err(text("Hum removal interrupted").to_owned()),
            Ok(v) => v,
        };
        let op = match self.studio.repair {
            2 => "hum50",
            3 => "hum60",
            _ => "",
        };
        self.attempts = self.attempts.wrapping_add(1);
        self.message = if self.band.is_some() || self.tools.mode != Mode::Rectangle || self.params(op) != job.params || app.engine.transport.recording
        {
            text("Selection changed. Hum removal cancelled.").to_owned()
        } else {
            match result {
                Ok(HumResult::Edit(worker)) => {
                    match soundcraft_engine::file_access::confine(job.roots.as_ref(), || worker.install(&mut app.engine)) {
                        Ok(v) if v["unchanged"] == true => text("No change").to_owned(),
                        Ok(_) => {
                            self.remember_edit(app);
                            text("Applied").to_owned()
                        }
                        Err(e) => e.to_string(),
                    }
                }
                Ok(HumResult::Listen(data)) => {
                    let now = app.engine.session();
                    let same = job.source.find_clip(self.clip).zip(now.find_clip(self.clip)).is_some_and(|(a, b)| {
                        a == b
                            && a.1.source().is_some_and(|source| {
                                job.source
                                    .pool
                                    .get(source)
                                    .zip(now.pool.get(source))
                                    .is_some_and(|(old, current)| std::sync::Arc::ptr_eq(old, current))
                            })
                    });
                    if job.serial != app.engine.session_serial()
                        || job.transport != app.wave_transport
                        || !app.engine.transport_requests.is_empty()
                        || !same
                        || !self.matches_audio(app)
                        || job.source.sample_rate != now.sample_rate
                    {
                        text("Selection or session changed").to_owned()
                    } else {
                        let (session, r) = *data;
                        app.monitor_wave(session, r).map_or_else(|e| e, |_| text("Audition started").to_owned())
                    }
                }
                Err(e) => e,
            }
        };
    }
}
