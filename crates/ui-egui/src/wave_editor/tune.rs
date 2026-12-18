use super::{
    Editor, SoundApp, Ui, Value, json,
    lab::{Action, slider},
    text,
};
use soundcraft_engine::cmd::waveform::{self, rack};

fn graph(ui: &mut Ui, p: &mut Value, notes: &[Value], duration: f64) {
    let (area, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 164.), egui::Sense::hover());
    ui.painter().rect_filled(area, 3., egui::Color32::from_rgb(24, 30, 40));
    let pitches = notes.iter().enumerate().flat_map(|(i, n)| {
        let base = n[2].as_f64().unwrap_or_default();
        [base, base + n[3].as_f64().unwrap_or_default() + p["offsets"][i.to_string()].as_f64().unwrap_or_default()]
    });
    let low = pitches.clone().fold(120., f64::min) - 6.;
    let high = pitches.fold(0., f64::max) + 6.;
    let dy = area.height() / (high - low) as f32;
    let y = |k: f64| area.bottom() - (k - low) as f32 * dy;
    for k in low.ceil() as i32..high as i32 {
        ui.painter().hline(area.x_range(), y(k as f64), egui::Stroke::new(1., egui::Color32::from_gray(49)));
    }
    let x = |t: &Value| area.left() + area.width() * (t.as_f64().unwrap_or_default() / duration) as f32;
    for (i, n) in notes.iter().enumerate() {
        let key = i.to_string();
        let offset = p["offsets"][&key].as_f64().unwrap_or_default();
        let base = n[2].as_f64().unwrap_or_default() + n[3].as_f64().unwrap_or_default();
        let top = y(base + offset).clamp(area.top() + 4., area.bottom() - 4.);
        let rect = egui::Rect::from_min_max(egui::pos2(x(&n[0]), top - 4.), egui::pos2(x(&n[1]).max(x(&n[0]) + 2.), top + 4.));
        let r = ui.interact(rect, ui.scope_id().with(("note", i)), egui::Sense::drag());
        ui.painter().rect_filled(rect, 2., egui::Color32::from_rgb(75, 210, 177));
        if r.dragged() {
            p["offsets"][key] = json!((offset - r.drag_delta().y as f64 / dy as f64).clamp(-12., 12.));
        }
    }
}
impl Editor {
    fn audition_note(&mut self, ui: &mut Ui, app: &mut SoundApp) {
        let Some(notes) = self.studio.lab.reports["tune"]["notes"].as_array() else { return };
        if notes.is_empty() {
            return;
        }
        let mut index = self.studio.lab.config["tune"]["note"].as_u64().unwrap_or(1).clamp(1, notes.len() as u64);
        ui.add(egui::Slider::new(&mut index, 1..=notes.len() as u64).text(text("Audition note")));
        self.studio.lab.config["tune"]["note"] = json!(index);
        let i = index as usize - 1;
        let n = &notes[i];
        let shift =
            (n[3].as_f64().unwrap_or_default() + self.studio.lab.config["tune"]["offsets"][i.to_string()].as_f64().unwrap_or_default()) as f32;
        let slots = json!([{"id":"pitch_shifter","params":{"semitones":shift}}]);
        if ui.button(text("Loop note (live pitch only)")).clicked() {
            let mut p = self.params("tune");
            p["channel"] = json!("both");
            let rate = app.engine.session().sample_rate.hz() as f64;
            p["start"] = json!(self.selection.start + (n[0].as_f64().unwrap_or_default() * rate) as usize);
            p["end"] = json!((self.selection.start + (n[1].as_f64().unwrap_or_default() * rate) as usize).min(self.selection.end));
            self.message = waveform::monitor(app.engine.session(), &p, "before")
                .map_err(|e| e.to_string())
                .and_then(|(mut s, r)| {
                    rack::live(&mut s, &slots).map_err(|e| e.to_string())?;
                    if let Some(side @ ("left" | "right")) = self.params("tune")["channel"].as_str() {
                        if side == "right" && self.audio.len() < 2 {
                            return Err(text("Unavailable channel").to_string());
                        }
                        s.edit.values.insert("wave_monitor_channel".into(), if side == "left" { 0. } else { 1. });
                    }
                    app.monitor_wave(s.clone(), r)?;
                    app.live_rack = Some((self.params("tune"), s));
                    self.studio.lab.live_note = Some((i, shift));
                    Ok(())
                })
                .err()
                .unwrap_or_default();
        }
        if !app.live_rack.as_ref().is_some_and(|(owner, _)| owner["operation"] == "tune") {
            self.studio.lab.live_note = None;
        }
        if let Some((j, old)) = self.studio.lab.live_note {
            if ui.button(text("Stop note")).clicked() || i != j {
                app.stop_play();
                self.studio.lab.live_note = None;
            } else if shift != old
                && let Some((_, session)) = &mut app.live_rack
                && rack::live(session, &slots).is_ok()
            {
                if let Some(player) = &app.player {
                    player.audition(std::sync::Arc::new(session.clone()));
                }
                self.studio.lab.live_note = Some((i, shift));
            }
        }
    }

    pub(super) fn tune(&mut self, ui: &mut Ui, app: &mut SoundApp) {
        let key = self.params("tune");
        let lab = &mut self.studio.lab;
        if lab.config["tune"]["key_range"] != key {
            lab.config["tune"] = json!({"key_range":key,"key":-1,"scale":"auto"});
            lab.reports["tune"] = Value::Null;
        }
        let p = &mut lab.config["tune"];
        let previous = json!([p["scale"], p["key"], p["correction"]]);
        ui.horizontal_wrapped(|ui| {
            for item in ["auto", "major", "minor", "chromatic"] {
                if ui.selectable_label(p["scale"] == item, text(item)).clicked() {
                    p["scale"] = json!(item);
                }
            }
        });
        let mut root = p["key"].as_i64().unwrap_or(-1);
        ui.add(egui::Slider::new(&mut root, -1..=11).text(text("Root (-1 auto, 0 C)")));
        p["key"] = json!(root);
        slider(ui, p, "correction", "Snap to scale", 0.75, 0., 1.);
        slider(ui, p, "vibrato", "Vibrato", 1., 0., 2.);
        slider(ui, p, "formant", "Formants (st)", 0., -5., 5.);
        slider(ui, p, "mix", "Processed mix", 1., 0., 1.);
        if previous != json!([p["scale"], p["key"], p["correction"]]) {
            lab.reports["tune"] = Value::Null;
            if lab.live_note.take().is_some() && app.live_rack.as_ref().is_some_and(|(key, _)| key["operation"] == "tune") {
                app.stop_play();
            }
        }
        if ui.button(text("Detect notes")).clicked() {
            p["inspect"] = json!(true);
            self.launch(ui, app, "tune", Action::Analyze);
            return;
        }
        p["inspect"] = json!(false);
        let report = &lab.reports["tune"];
        if let Some(notes) = report["notes"].as_array() {
            ui.label(crate::localized_format!("Estimated key {}", report["key"].as_str().unwrap_or_default()));
            graph(ui, p, notes, self.selection.len() as f64 / app.engine.session().sample_rate.hz() as f64);
            egui::ScrollArea::vertical().max_height(90.).id_salt("notes").show(ui, |ui| {
                for (i, n) in notes.iter().enumerate() {
                    slider(ui, &mut p["offsets"], &i.to_string(), &format!("{}  {:.2}s", i + 1, n[0].as_f64().unwrap_or_default()), 0., -12., 12.);
                }
            });
        }
        self.audition_note(ui, app);
        self.process_buttons(ui, app, "tune");
    }
}
