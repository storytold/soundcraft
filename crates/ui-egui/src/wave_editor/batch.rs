use super::{Editor, SoundApp, Ui, Value, json, text};
use std::collections::{BTreeSet, VecDeque};

pub(super) struct Batch {
    ids: BTreeSet<u64>,
    dir: String,
    target: f32,
    rack: bool,
    pending: VecDeque<Value>,
    rows: Vec<String>,
    revision: u64,
}
impl Default for Batch {
    fn default() -> Self {
        Self { ids: BTreeSet::new(), dir: String::new(), target: -16.0, rack: false, pending: VecDeque::new(), rows: Vec::new(), revision: 0 }
    }
}

impl Editor {
    pub(super) fn batch_panel(&mut self, ui: &mut Ui, app: &mut SoundApp) {
        if soundcraft_engine::file_access::current().is_some() {
            return;
        }
        let batch = &mut self.studio.batch;
        let s = app.engine.session();
        ui.label(text("Whole clips, before mixer processing"));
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
        if batch.pending.is_empty() {
            for (write, label) in [(false, "Check quality"), (true, "Export WAV batch")] {
                if ui
                    .add_enabled(
                        !batch.ids.is_empty() && (!write || cfg!(target_arch = "wasm32") || !batch.dir.trim().is_empty()),
                        egui::Button::new(text(label)),
                    )
                    .clicked()
                {
                    batch.rows.clear();
                    batch.revision = app.engine.revision;
                    for &id in &batch.ids {
                        let mut p = json!({"clips":[id],"target_lufs":batch.target});
                        if write {
                            p["dir"] = json!(batch.dir);
                        }
                        if batch.rack && !self.studio.rack.slots.is_empty() {
                            p["rack"] = json!(self.studio.rack.slots);
                        }
                        batch.pending.push_back(p);
                    }
                }
            }
        } else {
            ui.label(crate::localized_format!("Remaining: {}", batch.pending.len()));
            if ui.button(text("Cancel batch")).clicked() || app.engine.revision != batch.revision {
                batch.pending.clear();
                batch.rows.push(announce_stop(app));
            }
        }
        if ui.is_enabled()
            && let Some(p) = batch.pending.pop_front()
        {
            let row = match app.run("file.wave_batch", p) {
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
                                format!("  |  {msg}")
                            } else if r["download_requested"] == true {
                                format!("  |  {}", text("Download requested"))
                            } else {
                                r["path"].as_str().map_or(String::new(), |x| format!("  |  {x}"))
                            }
                        )
                    }
                }
                Err(e) => e,
            };
            batch.rows.push(row);
            ui.ctx().request_repaint();
        }
        for row in &batch.rows {
            ui.small(row);
        }
    }
}

impl Batch {
    pub(super) fn invalidated(&mut self, ctx: &egui::Context, app: &mut SoundApp) -> bool {
        if !self.pending.is_empty() {
            self.pending.clear();
            self.rows.push(announce_stop(app));
        }
        if self.rows.is_empty() {
            return false;
        }
        let mut open = true;
        egui::Window::new(text("Batch stopped")).open(&mut open).show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                for row in &self.rows {
                    ui.label(row);
                }
            });
        });
        open
    }
}

fn announce_stop(app: &mut SoundApp) -> String {
    let msg = text("Batch stopped").to_owned();
    app.ui.status.clone_from(&msg);
    app.ui.announcement.clone_from(&msg);
    app.ui.announcements += 1;
    msg
}
