use super::{
    Editor, SoundApp, Ui, json,
    lab::{Action, slider},
    text,
};
impl Editor {
    pub(super) fn master(&mut self, ui: &mut Ui, app: &mut SoundApp) {
        let lab = &mut self.studio.lab;
        let p = &mut lab.config["master"];
        ui.horizontal_wrapped(|ui| {
            for (name, l, peak) in [("Streaming", -14, -1), ("Podcast", -16, -1), ("Broadcast", -23, -2)] {
                if ui.button(text(name)).clicked() {
                    p["lufs"] = json!(l);
                    p["ceiling"] = json!(peak);
                }
            }
        });
        slider(ui, p, "lufs", "Target LUFS", -14., -40., -5.);
        slider(ui, p, "ceiling", "Ceiling dBTP", -1., -12., -0.1);
        slider(ui, p, "strength", "Compression and matching", 0.5, 0., 1.);
        slider(ui, p, "width", "Stereo width", 1., 0., 2.);
        ui.collapsing(text("Reference (first page)"), |ui| {
            if ui.button(text("No reference")).clicked() {
                p["reference"] = json!(0);
            }
            for c in app.engine.session().tracks.iter().flat_map(|t| t.clips()).filter(|c| c.is_audio() && c.id != self.clip) {
                if ui.selectable_label(p["reference"] == c.id.0, format!("{} #{}", c.name, c.id.0)).clicked() {
                    p["reference"] = json!(c.id.0);
                }
            }
        });
        let r = &lab.reports["master"];
        if !r.is_null() {
            ui.label(text("Last render"));
        }
        if let Some(h) = r["history"].as_array() {
            ui.label(crate::localized_format!(
                "{} LUFS, {} dBTP, crest {} dB",
                format!("{:.1}", r["lufs"].as_f64().unwrap_or_default()),
                format!("{:.2}", r["true_peak"].as_f64().unwrap_or_default()),
                format!("{:.1}", r["crest"].as_f64().unwrap_or_default())
            ));
            if r["target_met"] == false {
                ui.label(text("Gain or peak limit prevented the loudness target."));
            }
            let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 50.), egui::Sense::hover());
            for (i, v) in h.iter().enumerate() {
                let w = rect.width() / h.len() as f32;
                let x = rect.left() + w * (i as f32 + 0.5);
                let y = rect.bottom() - rect.height() * (1. + v.as_f64().unwrap_or(-60.) as f32 / 60.).clamp(0., 1.);
                ui.painter().vline(x, y..=rect.bottom(), egui::Stroke::new(w.max(1.), egui::Color32::LIGHT_BLUE));
            }
            ui.label(text("Momentary LUFS sampled once per second"));
        }
        let r = ui.label(text("New master WAV path"));
        let enabled = !lab.running();
        ui.add_enabled(enabled, egui::TextEdit::singleline(&mut lab.master_path)).labelled_by(r.id);
        if !lab.master_path.is_empty() {
            crate::control::local_pixels(ui.ctx());
        }
        let export = if self.tools.channel == "both" { "Export and verify WAV" } else { "Export and verify WAV (all channels)" };
        if ui.add_enabled(enabled, egui::Button::new(text(export))).clicked() {
            if !std::path::Path::new(&lab.master_path).extension().is_some_and(|e| e.eq_ignore_ascii_case("wav"))
                || lab.master_path.ends_with(['/', '\\'])
            {
                self.message = text("Choose a WAV file").to_string();
                return;
            }
            self.launch(ui, app, "master", Action::Export);
        }
        self.process_buttons(ui, app, "master");
    }
}

#[test]
fn master_path_is_local_before_export_even_without_a_delivery_report() {
    use crate::control::{AgentScope, ControlRequest, issue_screenshots, run_request};
    use soundcraft_engine::file_access::AutomationRoots;
    use std::sync::{Arc, mpsc};

    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
    let id = app.engine.session().tracks.iter().flat_map(|t| t.clips()).find(|c| c.is_audio()).unwrap().id;
    let mut editor = Editor::new(&app, id).unwrap();
    let ctx = egui::Context::default();
    crate::framework::install_headless(&ctx);
    ctx.enable_accesskit();
    let input = || egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900., 800.))), ..Default::default() };
    ctx.run_ui(input(), |ui| editor.master(ui, &mut app)).textures_delta.clear();
    let (tx, rx) = mpsc::channel();
    let scope = Arc::new(AgentScope { roots: AutomationRoots::none(), folders: json!({}) });
    let req = ControlRequest::for_agent("ui.screenshot".into(), json!({}), tx, scope);
    run_request(&mut app, &ctx, &req);
    let path = "private/session/master.wav";
    editor.studio.lab.master_path = path.into();
    let mut out = ctx.run_ui(input(), |ui| {
        editor.master(ui, &mut app);
        issue_screenshots(&mut app, ui.ctx());
    });
    out.textures_delta.clear();
    assert!(out.platform_output.accesskit_update.iter().flat_map(|u| &u.nodes).any(|(_, node)| node.value() == Some(path)));
    assert!(rx.try_recv().unwrap()["error"].to_string().contains("local details"));
}
