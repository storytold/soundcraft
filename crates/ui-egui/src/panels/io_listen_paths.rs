//! Setup › I/O's rows for the output paths the session listens on outside the tracks' own
//! outputs: the Audition Path, where previews of files play.

use crate::SoundApp;
use serde_json::{Value, json};

/// The Audition Path row: Default (the main path) or any output path. A path beyond the device's
/// `channels` outputs (0: not known) is marked Unavailable, and previews play on the main path.
pub(super) fn audition_row(app: &mut SoundApp, ui: &mut egui::Ui, channels: usize) {
    let s = app.engine.session();
    let main = s.outputs.first().map(|path| path.name.clone()).unwrap_or_default();
    let named = soundcraft_mix::audition_path(s).map(|(index, path)| (index, path.name.clone()));
    // A setting that names no path plays on the main path; Default takes it off.
    let stored = soundcraft_mix::path_setting(s, soundcraft_mix::AUDITION_PATH_KEY).is_some();
    let paths: Vec<String> = s.outputs.iter().map(|path| path.name.clone()).collect();
    let fits = channels == 0 || named.as_ref().is_none_or(|(index, _)| *index == 0) || !soundcraft_mix::preview_target(s, channels).main;
    let default = crate::localized_format!("Default ({name})", name = main);
    let mut chosen = None;
    ui.horizontal(|ui| {
        let label = ui.label(crate::localization::text("Audition Path"));
        let selected = named.as_ref().map_or_else(|| default.clone(), |(_, name)| name.clone());
        let combo = egui::ComboBox::from_id_salt("audition_path").selected_text(selected).show_ui(ui, |ui| {
            if ui.selectable_label(named.is_none(), &default).clicked() && stored {
                chosen = Some(Value::Null);
            }
            for name in &paths {
                let on = named.as_ref().is_some_and(|(_, named)| named == name);
                if ui.selectable_label(on, name).clicked() && !on {
                    chosen = Some(json!(name));
                }
            }
        });
        combo.response.labelled_by(label.id).on_hover_text(crate::localization::text("Where previews of files play"));
        if !fits {
            ui.label(crate::localization::text("Unavailable"))
                .on_hover_text(crate::localization::text("The path is beyond this device's outputs: previews play on the main path"));
        }
    });
    if let Some(path) = chosen {
        let _ = super::windows::io_run(app, ui.ctx(), "setup.audition_path", json!({"path": path}));
    }
}
