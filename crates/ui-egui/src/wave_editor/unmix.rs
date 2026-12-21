use super::{Editor, SoundApp, Ui, Value, json, text};
pub(super) struct Unmix {
    pub(super) reference: Value,
    source: std::sync::Weak<soundcraft_model::SourceAudio>,
    span: Option<(soundcraft_model::SourceId, i64, i64)>,
    extract: bool,
    amount: f32,
    seconds: f64,
}
impl Default for Unmix {
    fn default() -> Self {
        Self { source: std::sync::Weak::new(), span: None, reference: Value::Null, extract: false, amount: 100.0, seconds: 1.0 }
    }
}

impl Unmix {
    pub(super) fn clear_reference(&mut self) {
        *self = Self { seconds: self.seconds, ..Self::default() };
    }
}
impl Editor {
    pub(super) fn unmix_panel(&mut self, ui: &mut Ui, app: &mut SoundApp) {
        ui.label(text("Select an isolated voice or noise example, then select the mixture."));
        if ui.button(text("Use selection as reference")).clicked() {
            self.studio.unmix.reference = self.params("reference");
            self.studio.unmix.span = Some(self.key);
            self.studio.unmix.source = self.displayed.clone();
        }
        let state = &mut self.studio.unmix;
        if let Some(id) = state.reference["clip"].as_u64()
            && (!state
                .span
                .is_some_and(|(src, _, _)| app.engine.session().pool.get(src).is_some_and(|a| std::sync::Arc::as_ptr(a) == state.source.as_ptr()))
                || super::key(app, soundcraft_model::ClipId(id)) != state.span)
        {
            state.clear_reference();
        }
        if !state.reference.is_null() {
            let r = &state.reference;
            ui.label(crate::localized_format!(
                "Reference clip {} / page {} / {} to {}",
                r["clip"],
                r["page"].as_u64().unwrap_or_default().saturating_add(1),
                r["start"],
                r["end"]
            ));
            ui.checkbox(&mut state.extract, text("Keep matching sound instead of removing it"));
            ui.add(egui::Slider::new(&mut state.amount, 0.0..=100.0).text(text("Amount (%)")));
            let op = if state.extract { "extract" } else { "restore" };
            let mut p = self.params(op);
            p["reference"] = self.studio.unmix.reference.clone();
            p["amount"] = json!(self.studio.unmix.amount / 100.0);
            self.actions(ui, app, &p);
        }
        ui.separator();
        ui.label(text("Fit music by finding a matching cut or repeat"));
        let rate = app.engine.session().sample_rate.hz() as f64;
        let r = ui.label(text("New selection duration (seconds)"));
        ui.add(egui::DragValue::new(&mut self.studio.unmix.seconds).speed(0.01).range(0.12..=3600.0)).labelled_by(r.id);
        let stereo = self.audio.len() == 2;
        if stereo {
            ui.label(text("Select Both channels to fit the duration."));
        }
        if ui.add_enabled(!stereo || self.tools.channel == "both", egui::Button::new(text("Fit duration"))).clicked() {
            self.attempts = self.attempts.wrapping_add(1);
            let mut p = self.params("remix");
            p["frames"] = json!((self.studio.unmix.seconds * rate).round() as usize);
            self.message = self.edit(app, p).map_or_else(|e| e, |_| text("Applied").to_owned());
        }
    }
}

#[test]
fn duration_fit_requires_both_stereo_channels() {
    use egui_kittest::{
        Harness,
        kittest::{NodeT, Queryable},
    };
    let app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
    let s = app.engine.session();
    let clip = s
        .tracks
        .iter()
        .flat_map(|t| t.clips())
        .find(|c| c.source().and_then(|id| s.pool.get(id)).is_some_and(|a| a.buffer.channels.len() == 2))
        .unwrap();
    let ed = Editor::new(&app, clip.id).unwrap();
    let mut h = Harness::builder()
        .with_context_setup(crate::framework::install_headless)
        .build_ui_state(|ui, (ed, app): &mut (Editor, SoundApp)| ed.unmix_panel(ui, app), (ed, app));
    for channel in ["left", "right", "both"] {
        h.state_mut().0.tools.channel = channel;
        h.run_steps(2);
        assert_eq!(h.get_by_label("Fit duration").accesskit_node().is_disabled(), channel != "both");
    }
}
