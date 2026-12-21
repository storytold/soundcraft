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
        let mut ready = !v.duck;
        if v.duck {
            ui.label(text("Select a dialogue clip. Detection follows playback speed and ignores gain and effects."));
            for c in app
                .engine
                .session()
                .tracks
                .iter()
                .flat_map(|t| t.clips())
                .filter(|c| c.is_audio() && c.id != self.clip && c.stretch.is_finite() && c.stretch > 0.0)
            {
                ui.radio_value(&mut v.id, c.id.0, format!("{} #{}", c.name, c.id.0));
                ready |= v.id == c.id.0;
            }
            if !ready {
                v.id = 0;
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
        ui.add_enabled_ui(ready, |ui| self.actions(ui, app, &p));
    }
}

#[test]
fn duck_accepts_stretched_dialogue_and_clears_an_invalid_selection() {
    use egui_kittest::{
        Harness,
        kittest::{NodeT, Queryable},
    };
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
    let clips: Vec<_> = app
        .engine
        .session()
        .tracks
        .iter()
        .flat_map(|t| t.clips())
        .filter(|c| c.is_audio())
        .take(3)
        .map(|c| (c.id, format!("{} #{}", c.name, c.id.0)))
        .collect();
    let mut ed = Editor::new(&app, clips[0].0).unwrap();
    ed.studio.voice.duck = true;
    ed.studio.voice.id = clips[1].0.0;
    app.engine.session_mut().find_clip_mut(clips[1].0).unwrap().stretch = 2.0;
    let mut h = Harness::builder()
        .with_context_setup(crate::framework::install_headless)
        .build_ui_state(|ui, (ed, app): &mut (Editor, SoundApp)| ed.voice_panel(ui, app), (ed, app));
    h.run_steps(2);
    assert!(h.query_by_label(&clips[1].1).is_some());
    assert!(!h.get_by_label("Apply").accesskit_node().is_disabled());
    h.state_mut().1.engine.session_mut().find_clip_mut(clips[1].0).unwrap().stretch = 0.0;
    h.run_steps(2);
    assert!(h.query_by_label(&clips[1].1).is_none());
    assert!(h.get_by_label("Apply").accesskit_node().is_disabled());
    h.get_by_label(&clips[2].1).click();
    h.run_steps(2);
    assert!(!h.get_by_label("Apply").accesskit_node().is_disabled());
}
