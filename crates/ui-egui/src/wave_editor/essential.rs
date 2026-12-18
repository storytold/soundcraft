use super::{
    Editor, SoundApp, Ui, json,
    lab::{Action, slider},
    text,
};
impl Editor {
    pub(super) fn essential(&mut self, ui: &mut Ui, app: &mut SoundApp) {
        let key = self.params("essential");
        let lab = &mut self.studio.lab;
        if lab.config["essential"]["key"] != key {
            lab.config["essential"] = json!({"key":key,"role":"Auto"});
            lab.reports["essential"] = serde_json::Value::Null;
        }
        let busy = lab.running() || soundcraft_engine::file_access::current().is_some_and(|r| !r.is_local());
        let p = &mut lab.config["essential"];
        if !busy && ui.button(text("Suggest role with AI")).clicked() {
            lab.reports["essential"] = serde_json::Value::Null;
            p["role"] = json!("Auto");
            self.launch(ui, app, "essential", Action::Analyze);
            return;
        }
        if p["role"] == "Auto"
            && let Some(role) = lab.reports["essential"]["role"].as_str()
        {
            p["role"] = json!(role);
        }
        ui.horizontal_wrapped(|ui| {
            for role in ["Dialogue", "Music", "Effects", "Ambience", "Vocals", "Podcast"] {
                if ui.selectable_label(p["role"] == role, text(role)).clicked() {
                    p["role"] = json!(role);
                }
            }
        });
        slider(ui, p, "amount", "Preset strength", 0.8, 0., 1.);
        let role = p["role"].as_str().unwrap_or_default().to_string();
        self.process_buttons(ui, app, "essential");
        ui.push_id("role controls", |ui| match role.as_str() {
            "Dialogue" | "Podcast" => {
                ui.collapsing(text("Studio Voice"), |ui| self.studio_voice(ui, app));
                ui.collapsing(text("Speech and ducking"), |ui| self.voice_panel(ui, app));
                if role == "Podcast" {
                    ui.collapsing(text("Transcript editor"), |ui| self.word_cuts(ui, app));
                }
            }
            "Music" => {
                ui.collapsing(text("Music arranger"), |ui| self.arrange(ui, app));
            }
            "Vocals" => {
                ui.collapsing(text("Pitch graph"), |ui| self.tune(ui, app));
            }
            "Effects" | "Ambience" => {
                ui.collapsing(text("Effect rack"), |ui| self.rack_panel(ui, app));
            }
            _ => {
                ui.label(text("Choose a role or analyze the first twelve seconds."));
            }
        });
    }
}
