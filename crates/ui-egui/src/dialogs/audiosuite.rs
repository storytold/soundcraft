use super::{SoundApp, Value, json};

/// The speed ramp's choices in the AudioSuite window: param id, label, default, and (value, name) pairs.
pub(super) const SPEED_RAMP_CHOICES: [(&str, &str, f32, &[(f32, &str)]); 3] = [
    ("change", "Change", 0.0, &[(0.0, "Slow Down"), (1.0, "Speed Up")]),
    ("selection", "Selection", 0.0, &[(0.0, "Fit To"), (1.0, "Extend")]),
    ("fades", "Fades", 1.0, &[(1.0, "On"), (0.0, "Off")]),
];

/// Process-parameter window for the chosen AudioSuite process, with its controls and Render action.
pub(super) fn audiosuite_window(app: &mut SoundApp, ctx: &egui::Context) {
    let Some(process) = app.ui.audiosuite.clone() else { return };
    let mut open = true;
    let title = soundcraft_dsp::plugin_info(&process).map_or_else(|| process.replace('_', " "), |p| p.name.to_string());
    let shown = egui::Window::new(format!("AudioSuite · {title}")).open(&mut open).default_width(360.0).show(ctx, |ui| {
        let key = egui::Id::unique(("as_params", process.clone()));
        let mut params: std::collections::BTreeMap<String, f32> = ui.ctx().memory(|m| m.data.get_temp(key)).unwrap_or_default();
        if let Some(info) = soundcraft_dsp::plugin_info(&process) {
            for p in info.params {
                let v = params.entry(p.id.to_string()).or_insert(p.default);
                if !p.choices.is_empty() {
                    let name = crate::localization::text(p.name);
                    let group = ui.horizontal_wrapped(|ui| {
                        ui.label(name);
                        for (i, choice) in p.choices.iter().enumerate() {
                            let button = crate::widgets::radio_value(ui, v, i as f32, crate::localization::text(choice));
                            // As on a slider, Alt-click goes back to the default.
                            if button.clicked() && ui.input(|i| i.modifiers.alt) {
                                *v = p.default;
                            }
                        }
                    });
                    // Two parameters can have the same choices: the group says which one these are for.
                    ui.ctx().accesskit_node_builder(group.response.id, |node| {
                        node.set_role(egui::accesskit::Role::RadioGroup);
                        node.set_label(name);
                    });
                    continue;
                }
                let mut wide = f64::from(*v);
                crate::widgets::FineSlider::new(&mut wide, f64::from(p.min)..=f64::from(p.max))
                    .text(crate::localization::text(p.name))
                    .default_value(f64::from(p.default))
                    .show(ui);
                *v = wide as f32;
            }
        } else {
            match process.as_str() {
                "normalize" => {
                    let v = params.entry("target_db".into()).or_insert(-0.1);
                    let mut wide = f64::from(*v);
                    crate::widgets::FineSlider::new(&mut wide, -24.0..=0.0).text(crate::localization::text("Peak dB")).default_value(-0.1).show(ui);
                    *v = wide as f32;
                }
                "time_stretch" => {
                    let v = params.entry("ratio".into()).or_insert(1.0);
                    let mut wide = f64::from(*v);
                    crate::widgets::FineSlider::new(&mut wide, 0.25..=4.0)
                        .text(crate::localization::text("Length ratio"))
                        .default_value(1.0)
                        .show(ui);
                    *v = wide as f32;
                }
                "pitch_shift" => {
                    let v = params.entry("semitones".into()).or_insert(0.0);
                    let mut wide = f64::from(*v);
                    crate::widgets::FineSlider::new(&mut wide, -24.0..=24.0).text(crate::localization::text("Semitones")).default_value(0.0).show(ui);
                    *v = wide as f32;
                }
                "speed_ramp" => {
                    for (id, label, default, choices) in SPEED_RAMP_CHOICES {
                        let v = params.entry(id.to_string()).or_insert(default);
                        ui.horizontal(|ui| {
                            ui.label(crate::localization::text(label));
                            for &(value, name) in choices {
                                crate::widgets::radio_value(ui, v, value, crate::localization::text(name));
                            }
                        });
                    }
                }
                _ => {
                    ui.label(crate::localization::text("No parameters."));
                }
            }
        }
        ui.ctx().memory_mut(|m| m.data.insert_temp(key, params.clone()));
        let hint = if soundcraft_dsp::is_generator(&process) {
            crate::localization::text("Fills the selection on the selected tracks with a new clip.")
        } else {
            crate::localization::text("Processes the selected clips and replaces them with rendered audio.")
        };
        ui.label(egui::RichText::new(hint).small());
        if ui.button(egui::RichText::new(crate::localization::text("Render")).strong()).clicked() {
            let p: serde_json::Map<String, Value> = params.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
            let _ = app.run("audiosuite.process", json!({"process": process, "params": p}));
        }
    });
    crate::panels::escape_window(ctx, &shown, &mut open);
    if !open {
        app.ui.audiosuite = None;
    }
}
