use super::{
    Editor, SoundApp, Ui, json,
    lab::{Action, check, slider},
    text,
};
impl Editor {
    pub(super) fn arrange(&mut self, ui: &mut Ui, app: &mut SoundApp) {
        let key = self.params("arrange");
        let lab = &mut self.studio.lab;
        if lab.config["arrange"]["range"] != key {
            lab.order.clear();
            lab.config["arrange"] = json!({"range":key});
            lab.reports["arrange"] = serde_json::Value::Null;
        }
        let p = &mut lab.config["arrange"];
        let seconds = self.selection.len() as f64 / app.engine.session().sample_rate.hz() as f64;
        slider(
            ui,
            p,
            "seconds",
            "Target seconds",
            seconds,
            0.25,
            (seconds.max(1.) * 4.).min(16_777_216.0 / self.audio.len() as f64 / app.engine.session().sample_rate.hz() as f64),
        );
        let mut variant = p["variant"].as_u64().unwrap_or_default();
        ui.add(egui::Slider::new(&mut variant, 0..=9).text(text("Arrangement variant")));
        p["variant"] = json!(variant);
        check(ui, p, "protect", "Avoid vocal seams (AI)", false);
        let report = &lab.reports["arrange"];
        if let Some(roles) = report["roles"].as_array() {
            ui.label(
                roles.iter().enumerate().map(|(i, r)| format!("{} {}", i + 1, text(r.as_str().unwrap_or_default()))).collect::<Vec<_>>().join(" / "),
            );
        }
        if let Some(order) = report["order"].as_str() {
            ui.label(order);
            if ui.button(text("Edit bar order")).clicked() {
                lab.order = order.to_string();
            }
        }
        let r = ui.label(text("Bar numbers or blank for automatic"));
        ui.text_edit_singleline(&mut lab.order).labelled_by(r.id);
        p["order"] = json!(lab.order);
        if ui.button(text("Plan transitions")).clicked() {
            self.launch(ui, app, "arrange", Action::Analyze);
        }
        self.process_buttons(ui, app, "arrange");
    }
}
