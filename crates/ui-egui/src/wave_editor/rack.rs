use super::{Editor, SoundApp, Ui, Value, json, text};
use soundcraft_engine::cmd::waveform::rack::{self, Slot};

#[derive(Default)]
pub(super) struct Rack {
    pub slots: Vec<Slot>,
    saved: String,
    follow: bool,
    dirty: bool,
}

impl Editor {
    pub(super) fn rack_panel(&mut self, ui: &mut Ui, app: &mut SoundApp) {
        let rack = &mut self.studio.rack;
        let old = rack.slots.clone();
        ui.horizontal_wrapped(|ui| {
            if ui.button(text("Speech preset")).clicked() {
                rack.slots = ["dc_offset_removal", "de_esser", "compressor"].map(|id| Slot { id: id.into(), ..Slot::default() }).to_vec();
            }
            if ui.button(text("Clear rack")).clicked() {
                rack.slots.clear();
            }
            ui.add_enabled_ui(rack.slots.len() < 12, |ui| {
                ui.menu_button(text("Add effect"), |ui| {
                    for info in soundcraft_dsp::plugins().iter().filter(|p| rack::allowed(p)) {
                        if ui.button(info.name).clicked() {
                            rack.slots.push(Slot { id: info.id.into(), ..Slot::default() });
                            ui.close();
                        }
                    }
                });
            });
        });
        let mut action = None;
        for (i, slot) in rack.slots.iter_mut().enumerate() {
            let Some(info) = soundcraft_dsp::plugin_info(&slot.id) else { continue };
            ui.push_id(i, |ui| {
                ui.horizontal(|ui| {
                    let name = |label: &str| format!("{} · {} {}", text(label), i + 1, info.name);
                    let check = ui.checkbox(&mut slot.bypass, text("Bypass"));
                    ui.ctx().accesskit_node_builder(check.id, |node| node.set_label(name("Bypass")));
                    for (n, label) in [(-1, "Up"), (1, "Down"), (0, "Remove")] {
                        let button = ui.button(text(label));
                        ui.ctx().accesskit_node_builder(button.id, |node| node.set_label(name(label)));
                        if button.clicked() {
                            action = Some((i, n));
                        }
                    }
                });
                ui.collapsing(format!("{}  {}", i + 1, info.name), |ui| {
                    for p in info.params {
                        let value = slot.params.entry(p.id.to_string()).or_insert(p.default);
                        ui.add(egui::Slider::new(value, p.min..=p.max).text(p.name));
                    }
                });
            });
        }
        if let Some((i, d)) = action {
            if d == 0 {
                rack.slots.remove(i);
            } else if let Some(j) = i.checked_add_signed(d).filter(|j| *j < rack.slots.len()) {
                rack.slots.swap(i, j);
            }
        }
        ui.collapsing(text("Preset JSON"), |ui| {
            let label = ui.label(text("Preset JSON"));
            ui.text_edit_multiline(&mut rack.saved).labelled_by(label.id);
            if ui.button(text("Capture preset")).clicked() {
                rack.saved = json!(rack.slots).to_string();
            }
            if ui.button(text("Load preset")).clicked() {
                self.attempts = self.attempts.wrapping_add(1);
                match serde_json::from_str::<Value>(&rack.saved)
                    .map_err(|e| e.to_string())
                    .and_then(|v| if v == json!([]) { Ok(Vec::new()) } else { rack::parse(&v).map_err(|e| e.to_string()) })
                {
                    Ok(slots) => {
                        rack.slots = slots;
                        self.message.clear();
                    }
                    Err(e) => self.message = e,
                }
            }
        });
        ui.checkbox(&mut rack.follow, text("Refresh preview on change"));
        rack.dirty = rack.follow && (rack.dirty || old != rack.slots);
        let refresh = rack.dirty && !ui.input(|i| i.pointer.primary_down());
        if refresh {
            rack.dirty = false;
        }
        let slots = json!(rack.slots);
        let mut p = self.params("rack");
        p["rack"] = slots;
        if self.studio.rack.slots.is_empty() && app.rack_audition && app.wave_origin.is_some() {
            app.stop_play();
        }
        if refresh && !self.studio.rack.slots.is_empty() {
            self.listen(app, &p, "after");
        }
        ui.add_enabled_ui(!self.studio.rack.slots.is_empty(), |ui| self.actions(ui, app, &p));
    }
}
