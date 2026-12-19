use super::{Editor, SoundApp, Ui, Value, json, text};
use std::collections::{BTreeSet, VecDeque};

pub(super) struct Batch {
    ids: BTreeSet<u64>,
    dir: String,
    target: f32,
    rack: bool,
    pending: VecDeque<Value>,
    job: Option<std::sync::mpsc::Receiver<Result<soundcraft_engine::cmd::waveform::batch::Ready, String>>>,
    pub(super) invalidation_sent: bool,
    publishing: Option<std::sync::mpsc::Receiver<Result<Value, String>>>,
    active: u64,
    stopping: bool,
    rows: Vec<String>,
    failures: usize,
    source: Option<std::sync::Arc<soundcraft_model::Session>>,
    serial: u64,
    dismissed: bool,
}
impl Default for Batch {
    fn default() -> Self {
        Self {
            ids: BTreeSet::new(),
            dir: String::new(),
            target: -16.0,
            rack: false,
            pending: VecDeque::new(),
            job: None,
            invalidation_sent: false,
            publishing: None,
            active: 0,
            stopping: false,
            rows: Vec::new(),
            failures: 0,
            source: None,
            serial: 0,
            dismissed: false,
        }
    }
}

impl Editor {
    pub(super) fn batch_panel(&mut self, ui: &mut Ui, app: &mut SoundApp) {
        if soundcraft_engine::file_access::current().is_some_and(|r| !r.is_local()) {
            return;
        }
        let batch = &mut self.studio.batch;
        let s = app.engine.session();
        ui.label(text("Whole clips, before mixer processing"));
        let visible: BTreeSet<_> = s.tracks.iter().flat_map(|t| t.clips()).filter(|c| c.is_audio()).map(|c| c.id.0).collect();
        batch.ids.retain(|id| visible.contains(id));
        for c in s.tracks.iter().flat_map(|t| t.clips()).filter(|c| c.is_audio()) {
            let mut active = batch.ids.contains(&c.id.0);
            if ui.checkbox(&mut active, format!("{} #{}", c.name, c.id.0)).changed() {
                if active {
                    batch.ids.insert(c.id.0);
                } else {
                    batch.ids.remove(&c.id.0);
                }
            }
        }
        if cfg!(target_arch = "wasm32") {
            ui.label(text("The browser chooses where to save each download."));
        } else {
            let label = ui.label(text("Existing output folder"));
            ui.text_edit_singleline(&mut batch.dir).labelled_by(label.id);
        }
        ui.add(egui::Slider::new(&mut batch.target, -36.0..=-8.0).text("LUFS"));
        ui.checkbox(&mut batch.rack, text("Process through effect rack"));
        if batch.pending.is_empty() && batch.job.is_none() && batch.publishing.is_none() {
            for (write, label) in [(false, "Check quality"), (true, "Export WAV batch")] {
                if ui
                    .add_enabled(
                        !app.engine.transport.recording
                            && !batch.ids.is_empty()
                            && (!write || cfg!(target_arch = "wasm32") || !batch.dir.trim().is_empty()),
                        egui::Button::new(text(label)),
                    )
                    .clicked()
                {
                    batch.stopping = false;
                    batch.rows.clear();
                    batch.failures = 0;
                    batch.source = Some(app.engine.session_arc());
                    batch.serial = app.engine.session_serial();
                    batch.dismissed = false;
                    for &id in &batch.ids {
                        let mut p = json!({"clips":[id],"target_lufs":batch.target});
                        if write {
                            p["dir"] = json!(batch.dir);
                        }
                        if batch.rack && !self.studio.rack.slots.is_empty() {
                            p["rack"] = json!(self.studio.rack.slots);
                        }
                        batch.pending.push_back(p);
                        ui.ctx().request_repaint();
                    }
                }
            }
        }
        for row in &batch.rows {
            ui.small(row);
        }
    }
    pub(super) fn poll_batch(&mut self, app: &mut SoundApp, ctx: &egui::Context) {
        let batch = &mut self.studio.batch;
        if batch.pending.is_empty() && batch.job.is_none() && batch.publishing.is_none() {
            batch.source = None;
            return;
        }
        let mut cancel = batch.serial != app.engine.session_serial() || app.engine.transport.recording;
        egui::Window::new(text("Batch progress")).collapsible(false).resizable(false).show(ctx, |ui| {
            ui.label(crate::localized_format!("Remaining: {}", batch.pending.len() + usize::from(batch.job.is_some() || batch.publishing.is_some())));
            cancel |= ui.add_enabled(batch.publishing.is_none(), egui::Button::new(text("Cancel batch"))).clicked();
        });
        if (cancel || batch.stopping) && batch.publishing.is_none() {
            if !batch.stopping {
                batch.stopping = true;
                batch.pending.clear();
                batch.rows.push(announce_stop(app));
            }
            if let Some(rx) = batch.job.take()
                && matches!(rx.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty))
            {
                batch.job = Some(rx);
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
            }
            return;
        }
        if batch.job.is_none()
            && batch.publishing.is_none()
            && let Some(p) = batch.pending.pop_front()
        {
            batch.active = p["clips"][0].as_u64().unwrap_or_default();
            let (tx, rx) = std::sync::mpsc::channel();
            let Some(source) = batch.source.clone() else { return };
            let roots = soundcraft_engine::file_access::current();
            let work = move || {
                soundcraft_engine::file_access::confine(roots.as_ref(), || {
                    let _ = tx.send(soundcraft_engine::cmd::waveform::batch::prepare(&source, &p).map_err(|e| e.to_string()));
                })
            };
            #[cfg(not(target_arch = "wasm32"))]
            if let Err(e) = std::thread::Builder::new().spawn(work) {
                batch.failures += 1;
                batch.finish(app, format!("#{}  {e}", batch.active));
                ctx.request_repaint();
                return;
            }
            #[cfg(target_arch = "wasm32")]
            work();
            batch.job = Some(rx);
        }
        if let Some(rx) = batch.job.take() {
            let ready = match rx.try_recv() {
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    batch.job = Some(rx);
                    ctx.request_repaint_after(std::time::Duration::from_millis(50));
                    return;
                }
                Err(_) => Err(text("Batch stopped").to_owned()),
                Ok(r) => r,
            };
            // Admission is complete. Keep the final directory sync off the UI thread.
            let (tx, rx) = std::sync::mpsc::channel();
            let roots = soundcraft_engine::file_access::current();
            let work = move || {
                let outcome = soundcraft_engine::file_access::confine(roots.as_ref(), || ready.and_then(|v| v.publish().map_err(|e| e.to_string())));
                if let Err(lost) = tx.send(outcome) {
                    eprintln!("Batch finished after closing: {:?}", lost.0);
                }
            };
            #[cfg(not(target_arch = "wasm32"))]
            if let Err(err) = std::thread::Builder::new().spawn(work) {
                batch.failures += 1;
                batch.finish(app, format!("#{}  {err}", batch.active));
                ctx.request_repaint();
                return;
            }
            #[cfg(target_arch = "wasm32")]
            work();
            batch.publishing = Some(rx);
        }
        if let Some(rx) = batch.publishing.take() {
            let result = match rx.try_recv() {
                Ok(v) => v.map(|item| json!({"items":[item]})),
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    batch.publishing = Some(rx);
                    ctx.request_repaint_after(std::time::Duration::from_millis(50));
                    return;
                }
                Err(_) => Err(text("Batch stopped").to_owned()),
            };
            if !result.as_ref().is_ok_and(|v| !v["items"][0]["error"].is_string()) {
                batch.failures += 1;
            }
            let row = match result {
                Ok(result) => {
                    let r = &result["items"][0];
                    if let Some(err) = r["error"].as_str() {
                        format!("#{}  {err}", r["clip"])
                    } else {
                        let loud = r["lufs"].as_f64().map_or_else(|| text("Unavailable").to_owned(), |v| format!("{v:.1} LUFS"));
                        let status = if r["target_met"] == true && r["peak_ok"] == true && r["input_clipped"] == 0 {
                            text("OK")
                        } else {
                            text("Check levels")
                        };
                        format!(
                            "{}  |  {}  |  {}  |  {:.1} dBTP  |  {}{}",
                            r["name"].as_str().unwrap_or_default(),
                            status,
                            loud,
                            r["true_peak_db"].as_f64().unwrap_or_default(),
                            crate::localized_format!("Clipped samples: {}", r["input_clipped"]),
                            if let Some(msg) = r["export_warning"].as_str() {
                                format!("  |  {}  |  {msg}", r["path"].as_str().unwrap_or_default())
                            } else if r["download_requested"] == true {
                                format!("  |  {}", text("Download requested"))
                            } else {
                                r["path"].as_str().map_or(String::new(), |x| format!("  |  {x}"))
                            }
                        )
                    }
                }
                Err(e) => format!("#{}  {e}", batch.active),
            };
            batch.finish(app, row);
            ctx.request_repaint();
        }
    }
}

impl Batch {
    fn finish(&mut self, app: &mut SoundApp, row: String) {
        let msg = if self.pending.is_empty() {
            format!("{} · {} {} · {row}", text("Batch complete"), self.failures, text("failed"))
        } else {
            row.clone()
        };
        app.ui.status.clone_from(&msg);
        app.ui.announcement = msg;
        app.ui.announcements += 1;
        self.rows.push(row);
    }
    pub(super) fn summary(&self) -> Option<String> {
        let remaining = self.pending.len() + usize::from(self.job.is_some() || self.publishing.is_some());
        (remaining > 0).then(|| {
            format!(
                "{} · {} {} · {} {} · {}",
                text("Batch stopped"),
                self.rows.len().saturating_sub(usize::from(self.stopping)),
                text("completed"),
                remaining,
                text("remaining"),
                self.rows.join(" | ")
            )
        })
    }
    pub(super) fn invalidated(&mut self, ctx: &egui::Context, app: &mut SoundApp) -> bool {
        if let Some(rx) = self.publishing.take() {
            match rx.try_recv() {
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    self.publishing = Some(rx);
                    ctx.request_repaint_after(std::time::Duration::from_millis(50));
                    return true;
                }
                Ok(Ok(row)) => self.finish(app, format!("#{} {}", self.active, row)),
                Ok(Err(err)) => {
                    self.failures += 1;
                    self.finish(app, err);
                }
                Err(_) => {
                    self.failures += 1;
                    self.finish(app, text("Batch stopped").to_owned());
                }
            }
        }
        if !self.stopping && (self.job.is_some() || !self.pending.is_empty()) {
            self.pending.clear();
            self.stopping = true;
            self.rows.push(announce_stop(app));
        }
        if let Some(rx) = self.job.take()
            && matches!(rx.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty))
        {
            self.job = Some(rx);
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
        self.source = None;
        if self.dismissed {
            return self.job.is_some();
        }
        if self.rows.is_empty() {
            return false;
        }
        let mut open = true;
        egui::Window::new(text(if self.stopping { "Batch stopped" } else { "Batch complete" })).open(&mut open).show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                for row in &self.rows {
                    ui.label(row);
                }
            });
        });
        self.dismissed = !open;
        open || self.job.is_some()
    }
}

fn announce_stop(app: &mut SoundApp) -> String {
    let msg = text("Batch stopped").to_owned();
    app.ui.status.clone_from(&msg);
    app.ui.announcement.clone_from(&msg);
    app.ui.announcements += 1;
    msg
}
