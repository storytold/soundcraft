use super::{SoundApp, Value, json};
use crate::controls::EditorUi as _;

/// The speed ramp's choices in the AudioSuite window: param id, label, default, and (value, name) pairs.
pub(super) const SPEED_RAMP_CHOICES: [(&str, &str, f32, &[(f32, &str)]); 3] = [
    ("change", "Change", 0.0, &[(0.0, "Slow Down"), (1.0, "Speed Up")]),
    ("selection", "Selection", 0.0, &[(0.0, "Fit To"), (1.0, "Extend")]),
    ("fades", "Fades", 1.0, &[(1.0, "On"), (0.0, "Off")]),
];

/// The title of the window for `process`.
pub(crate) fn title(process: &str) -> String {
    let name = if soundcraft_mix::is_third_party(process) {
        soundcraft_engine::cmd::hosted_plugin_name(process)
    } else {
        soundcraft_dsp::plugin_info(process).map_or_else(|| process.replace('_', " "), |p| p.name.to_string())
    };
    format!("AudioSuite · {name}")
}

/// Process-parameter window for the chosen AudioSuite process, with its controls and Render action.
pub(super) fn audiosuite_window(app: &mut SoundApp, ctx: &egui::Context) {
    let Some(process) = app.ui.audiosuite.clone() else { return };
    let mut open = true;
    let title = title(&process);
    let window = egui::Window::new(&title).default_width(360.0);
    crate::os_dialog::tool(ctx, window, &mut open, &title, crate::os_dialog::Size::Content, |ui| {
        let key = egui::Id::unique(("as_params", process.clone()));
        let mut params: std::collections::BTreeMap<String, f32> = ui.ctx().memory(|m| m.data.get_temp(key)).unwrap_or_default();
        if let Some(info) = soundcraft_dsp::plugin_info(&process) {
            for p in info.params {
                params.entry(p.id.to_string()).or_insert(info.start(p));
            }
            let before = params.clone();
            for p in info.params {
                let v = params.entry(p.id.to_string()).or_insert(info.start(p));
                let mut wide = f64::from(*v);
                crate::widgets::FineSlider::new(&mut wide, f64::from(p.min)..=f64::from(p.max))
                    .text(crate::localization::text(p.name))
                    .default_value(f64::from(info.start(p)))
                    .show(ui);
                *v = wide as f32;
            }
            let moved: Vec<(String, f32)> = params.iter().filter(|(k, v)| before.get(*k) != Some(v)).map(|(k, v)| (k.clone(), *v)).collect();
            params.extend(soundcraft_dsp::linked_sides(&process, &moved, |id| before.get(id).copied()));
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
                            ui.caption(crate::localization::text(label));
                            crate::controls::options(
                                ui,
                                crate::localization::text(label),
                                v,
                                choices.iter().map(|&(value, name)| (value, crate::localization::text(name))),
                            );
                        });
                    }
                }
                _ => {
                    ui.caption(crate::localization::text("No parameters."));
                }
            }
        }
        ui.ctx().memory_mut(|m| m.data.insert_temp(key, params.clone()));
        let hint = if soundcraft_dsp::is_generator(&process) {
            crate::localization::text("Fills the selection on the selected tracks with a new clip.")
        } else {
            crate::localization::text("Processes the selected clips and replaces them with rendered audio.")
        };
        ui.caption(egui::RichText::new(hint).small());
        if ui.action(egui::RichText::new(crate::localization::text("Render")).strong()).clicked() {
            let p: serde_json::Map<String, Value> = params.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
            let _ = crate::work::run(app, "audiosuite.process", json!({"process": process, "params": p}));
        }
    });
    if !open {
        app.ui.audiosuite = None;
    }
}
