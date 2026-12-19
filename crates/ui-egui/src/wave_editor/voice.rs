use super::{Editor, SoundApp, Ui, json, text};
pub(super) struct Voice {
    duck: bool,
    id: u64,
    threshold: f32,
    target: f32,
    depth: f32,
    release: f32,
}
impl Default for Voice {
    fn default() -> Self {
        Self { duck: false, id: 0, threshold: -40.0, target: -18.0, depth: 12.0, release: 300.0 }
    }
}
impl Editor {
    pub(super) fn voice_panel(&mut self, ui: &mut Ui, app: &mut SoundApp) {
        let v = &mut self.studio.voice;
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut v.duck, false, text("Level voice"));
            ui.selectable_value(&mut v.duck, true, text("Duck music"));
        });
        if v.duck {
            ui.label(text("Dialogue source on the timeline"));
            for c in app.engine.session().tracks.iter().flat_map(|t| t.clips()).filter(|c| c.is_audio() && c.id != self.clip) {
                ui.radio_value(&mut v.id, c.id.0, format!("{} #{}", c.name, c.id.0));
            }
            ui.add(egui::Slider::new(&mut v.depth, 1.0..=36.0).text(text("Reduction (dB)")));
        } else {
            ui.add(egui::Slider::new(&mut v.target, -36.0..=-6.0).text(text("Speech RMS (dB)")));
        }
        ui.add(egui::Slider::new(&mut v.threshold, -80.0..=-10.0).text(text("Detection (dB)")));
        ui.add(egui::Slider::new(&mut v.release, 30.0..=2000.0).text(text("Release (ms)")));
        let op = if v.duck { "duck" } else { "level_voice" };
        let mut p = json!({"threshold":v.threshold,"target":v.target,"depth":v.depth,"release_ms":v.release,"dialogue":v.id});
        if let (Some(a), Some(b)) = (p.as_object_mut(), self.params(op).as_object()) {
            a.extend(b.clone());
        }
        self.actions(ui, app, &p);
    }
}
