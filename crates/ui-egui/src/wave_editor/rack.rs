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
    fn live_controls(&mut self, ui: &mut Ui, app: &mut SoundApp, changed: bool, p: &Value) {
        if app.live_rack.as_ref().is_some_and(|(key, _)| key["operation"] == "rack") {
            if ui.button(text("Stop live preview")).clicked() || self.studio.rack.slots.is_empty() {
                app.stop_play();
            } else if changed && let Some((_, session)) = &mut app.live_rack {
                match rack::live(session, &p["rack"]) {
                    Ok(()) => {
                        if let Some(player) = &app.player {
                            player.audition(std::sync::Arc::new(session.clone()));
                        }
                    }
                    Err(e) => {
                        self.attempts = self.attempts.wrapping_add(1);
                        self.message = e.to_string();
                        app.stop_play();
                    }
                }
            }
        } else if ui
            .add_enabled((1..=soundcraft_model::INSERT_SLOTS).contains(&self.studio.rack.slots.len()), egui::Button::new(text("Live preview")))
            .clicked()
        {
            self.attempts = self.attempts.wrapping_add(1);
            match self.start_live(app, p) {
                Ok(()) => {
                    self.studio.rack.follow = false;
                    self.studio.rack.dirty = false;
                    self.message.clear();
                }
                Err(e) => self.message = e,
            }
        }
    }
    fn start_live(&self, app: &mut SoundApp, p: &Value) -> Result<(), String> {
        let mut both = p.clone();
        both["channel"] = json!("both");
        let (mut session, range) = soundcraft_engine::cmd::waveform::monitor(app.engine.session(), &both, "before").map_err(|e| e.to_string())?;
        if let Some(side @ ("left" | "right")) = p["channel"].as_str() {
            if side == "right" && self.audio.len() < 2 {
                return Err(text("Unavailable channel").to_string());
            }
            session.edit.values.insert("wave_monitor_channel".into(), if side == "left" { 0. } else { 1. });
        }
        if !soundcraft_playback::loops(range) {
            return Err(text("Select a longer loop").to_string());
        }
        rack::live(&mut session, &p["rack"]).map_err(|e| e.to_string())?;
        app.monitor_wave(session.clone(), range)?;
        app.live_rack = Some((self.params("rack"), session));
        Ok(())
    }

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
        let changed = old != rack.slots;
        if app.live_rack.is_none() {
            ui.checkbox(&mut rack.follow, text("Refresh preview on change"));
        }
        rack.dirty = rack.follow && (rack.dirty || old != rack.slots);
        let refresh = app.live_rack.is_none() && rack.dirty && !ui.input(|i| i.pointer.primary_down());
        if refresh {
            rack.dirty = false;
        }
        let slots = json!(rack.slots);
        let mut p = self.params("rack");
        p["rack"] = slots;
        self.live_controls(ui, app, changed, &p);
        if self.studio.rack.slots.is_empty() && app.rack_audition && app.wave_origin.is_some() {
            app.stop_play();
        }
        if refresh && self.studio.rack.follow && !self.studio.rack.slots.is_empty() {
            self.listen(app, &p, "after");
        }
        ui.add_enabled_ui(!self.studio.rack.slots.is_empty(), |ui| self.actions(ui, app, &p));
    }
}

#[cfg(test)]
#[test]
fn repeated_live_preview_failures_are_announced_each_time() {
    use egui_kittest::{Harness, kittest::Queryable};
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
    let id = app.engine.session().tracks.iter().flat_map(|t| t.clips()).find(|c| c.is_audio()).unwrap().id;
    app.run("window.waveform_editor", json!({"clip":id.0})).unwrap();
    let ed = app.wave_editor.as_mut().unwrap();
    ed.studio.visible = true;
    ed.studio.rack.slots.push(Slot { id: "compressor".into(), ..Slot::default() });
    let mut h = Harness::builder()
        .with_size(egui::vec2(1600.0, 1000.0))
        .with_context_setup(crate::framework::install_headless)
        .build_ui_state(|ui, app: &mut SoundApp| super::show(app, ui.ctx()), app);
    h.run_steps(3);
    h.get_by_label("Effect rack").click();
    h.run_steps(10);
    for _ in 0..2 {
        let before = h.state().ui.announcements;
        h.get_by_label("Live preview").click();
        h.run_steps(3);
        assert!(h.state().ui.announcements > before);
        assert_eq!(h.state().ui.announcement, text("Connect audio output before starting a preview"));
    }
}
