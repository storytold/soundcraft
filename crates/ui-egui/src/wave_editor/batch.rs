use super::{Editor, SoundApp, Ui, Value, json, text};
use std::collections::{BTreeSet, VecDeque};

type Receiver = std::sync::mpsc::Receiver<Result<Value, String>>;
pub(crate) struct Delivery {
    id: u64,
    rx: Receiver,
}
pub(super) struct Batch {
    ids: BTreeSet<u64>,
    dir: String,
    target: f32,
    rack: bool,
    pending: VecDeque<Value>,
    roots: Option<std::sync::Arc<soundcraft_engine::file_access::AutomationRoots>>,
    job: Option<std::sync::mpsc::Receiver<Result<soundcraft_engine::cmd::waveform::batch::Ready, String>>>,
    pub(super) invalidation_sent: bool,
    publishing: Option<Receiver>,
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
            roots: None,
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
            if !batch.dir.is_empty() {
                crate::control::local_pixels(ui.ctx());
            }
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
                    batch.roots = soundcraft_engine::file_access::current();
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
        if !batch.rows.is_empty() {
            crate::control::local_pixels(ui.ctx());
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
            cancel |= ui
                .add_enabled(!batch.stopping && (!batch.pending.is_empty() || batch.job.is_some()), egui::Button::new(text("Cancel batch")))
                .clicked();
        });
        if cancel {
            batch.stop_queued(app);
        }
        if batch.stopping && batch.publishing.is_none() {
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
            if !batch.check_clip(app, ctx) {
                return;
            }
            let (tx, rx) = std::sync::mpsc::channel();
            let Some(source) = batch.source.clone() else { return };
            let roots = batch.roots.clone();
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
            if !batch.check_clip(app, ctx) {
                return;
            }
            // Admission is complete. Keep the final directory sync off the UI thread.
            let (tx, rx) = std::sync::mpsc::channel();
            let roots = batch.roots.clone();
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
        batch.collect(app, ctx);
    }
}

impl Delivery {
    fn ready(&self) -> Option<(String, bool)> {
        let result = match self.rx.try_recv() {
            Ok(v) => v.map(|item| json!({"items":[item]})),
            Err(std::sync::mpsc::TryRecvError::Empty) => return None,
            Err(_) => Err(text("Check the output before retrying").to_owned()),
        };
        let failed = match &result {
            Ok(v) => v["items"][0]["error"].is_string(),
            Err(_) => true,
        };
        let active = self.id;
        let row = match result {
            Ok(result) => {
                let r = &result["items"][0];
                if let Some(err) = r["error"].as_str() {
                    format!("#{}  {err}", r["clip"])
                } else {
                    let loud = r["lufs"].as_f64().map_or_else(|| text("Unavailable").to_owned(), |v| format!("{v:.1} LUFS"));
                    let status =
                        if r["target_met"] == true && r["peak_ok"] == true && r["input_clipped"] == 0 { text("OK") } else { text("Check levels") };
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
            Err(e) => format!("#{}  {e}", active),
        };

        Some((row, failed))
    }
}

pub(super) fn poll_deliveries(app: &mut SoundApp, ctx: &egui::Context, before: u64) {
    let mut messages = Vec::new();
    app.batch_deliveries.retain(|d| {
        if let Some((msg, _)) = d.ready() {
            messages.push(msg);
            false
        } else {
            true
        }
    });
    if !messages.is_empty() {
        if app.ui.announcements != before {
            messages.insert(0, app.ui.status.clone());
        }
        app.ui.status = messages.join(" · ");
        app.local_batch_status.clone_from(&app.ui.status);
        app.ui.announce_status();
    }
    if !app.batch_deliveries.is_empty() {
        ctx.request_repaint_after(std::time::Duration::from_millis(50));
    }
}

impl Batch {
    fn finish(&mut self, app: &mut SoundApp, row: String) {
        let msg = if self.stopping {
            format!("{} · {row}", text("Batch stopped"))
        } else if self.pending.is_empty() {
            format!("{} · {} {} · {row}", text("Batch complete"), self.failures, text("failed"))
        } else {
            row.clone()
        };
        app.local_batch_status.clone_from(&msg);
        app.ui.status.clone_from(&msg);
        app.ui.announcement = msg;
        app.ui.announcements += 1;
        self.rows.push(row);
    }
    fn check_clip(&mut self, app: &mut SoundApp, ctx: &egui::Context) -> bool {
        let live = app.engine.session();
        let id = soundcraft_model::ClipId(self.active);
        // Ignore unrelated selection and zoom changes. Backing audio must match by identity.
        let valid = self.source.as_ref().is_some_and(|src| {
            src.sample_rate == live.sample_rate
                && src.find_clip(id).zip(live.find_clip(id)).is_some_and(|((t, a), (u, b))| {
                    t == u
                        && a == b
                        && a.source().and_then(|s| src.pool.get(s).zip(live.pool.get(s))).is_some_and(|(x, y)| std::sync::Arc::ptr_eq(x, y))
                })
        });
        if !valid {
            self.failures += 1;
            self.finish(app, format!("#{}  {}", self.active, text("Batch clip changed or was removed")));
            ctx.request_repaint();
        }
        valid
    }

    fn stop_queued(&mut self, app: &mut SoundApp) {
        if !self.stopping && (self.job.is_some() || !self.pending.is_empty()) {
            self.pending.clear();
            self.stopping = true;
            announce_stop(app);
        }
    }
    fn collect(&mut self, app: &mut SoundApp, ctx: &egui::Context) -> bool {
        let Some(rx) = self.publishing.take() else { return false };
        let delivery = Delivery { id: self.active, rx };
        if let Some((row, failed)) = delivery.ready() {
            self.failures += usize::from(failed);
            self.finish(app, row);
            ctx.request_repaint();
            false
        } else {
            self.publishing = Some(delivery.rx);
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
            true
        }
    }
    pub(super) fn close(&mut self, app: &mut SoundApp) {
        let remaining = self.pending.len() + usize::from(self.job.is_some());
        let mut messages = Vec::new();
        if remaining > 0 {
            self.stopping = true;
            self.pending.clear();
            if self.job.take().is_some() {
                messages.push(crate::localized_format!("Clip {} cancelled. Check the export folder for temporary audio.", self.active));
            }
            messages.push(format!(
                "{} · {} {} · {} {} · {}",
                text("Batch stopped"),
                self.rows.len(),
                text("completed"),
                remaining,
                text("remaining"),
                self.rows.join(" | ")
            ));
        }
        if let Some(rx) = self.publishing.take() {
            let delivery = Delivery { id: self.active, rx };
            if let Some((row, _)) = delivery.ready() {
                messages.push(row);
            } else {
                messages.push(crate::localized_format!("Finishing export for clip {}", self.active));
                app.batch_deliveries.push(delivery);
            }
        }
        if !messages.is_empty() {
            app.ui.status = messages.join(" · ");
            app.local_batch_status.clone_from(&app.ui.status);
            app.ui.announce_status();
        }
    }
    pub(super) fn invalidated(&mut self, ctx: &egui::Context, app: &mut SoundApp) -> bool {
        self.stop_queued(app);
        if self.collect(app, ctx) {
            return true;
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
        if self.rows.is_empty() && !self.stopping {
            return self.job.is_some();
        }
        let mut open = true;
        egui::Window::new(text(if self.stopping { "Batch stopped" } else { "Batch complete" })).open(&mut open).show(ctx, |ui| {
            if self.stopping && self.rows.is_empty() {
                ui.label(text("Batch stopped"));
            }
            egui::ScrollArea::vertical().show(ui, |ui| {
                if !self.rows.is_empty() {
                    crate::control::local_pixels(ui.ctx());
                }
                for row in &self.rows {
                    ui.label(row);
                }
            });
        });
        self.dismissed = !open;
        open || self.job.is_some()
    }
}

fn announce_stop(app: &mut SoundApp) {
    let msg = text("Batch stopped").to_owned();
    app.ui.status.clone_from(&msg);
    app.ui.announcement.clone_from(&msg);
    app.ui.announcements += 1;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalidated_batch_keeps_pending_work_without_counting_a_stop_as_a_result() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        let (tx, rx) = std::sync::mpsc::channel();
        let mut batch = Batch { job: Some(rx), dismissed: true, ..Default::default() };
        let ctx = egui::Context::default();
        assert!(batch.invalidated(&ctx, &mut app));
        assert!(batch.rows.is_empty());
        drop(tx);
        assert!(!batch.invalidated(&ctx, &mut app));
    }
    #[test]
    fn closing_queue_keeps_an_admitted_result() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        let (tx, rx) = std::sync::mpsc::channel();
        let mut batch = Batch { pending: VecDeque::from([json!({"clips":[2]})]), publishing: Some(rx), active: 1, ..Default::default() };
        batch.close(&mut app);
        assert!(batch.pending.is_empty());
        assert_eq!(app.batch_deliveries.len(), 1);
        assert!(!app.ui.status.contains("Clip 1 cancelled"));
        tx.send(Ok(json!({"name":"tone","path":"tone.wav","export_warning":"warning"}))).unwrap();
        let events = app.ui.announcements;
        poll_deliveries(&mut app, &egui::Context::default(), events);
        assert!(app.batch_deliveries.is_empty());
        assert!(app.ui.announcement.contains("tone.wav"));
        assert!(app.ui.announcement.contains("warning"));
    }
}
