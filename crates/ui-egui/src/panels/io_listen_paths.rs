//! Setup › I/O's rows for the output paths the session listens on outside the tracks' own
//! outputs: the Audition Path, where previews of files play (or No Output: they are not heard).

use crate::SoundApp;
use serde_json::{Value, json};

/// The Audition Path row: Default (the main path) or any output path. A path beyond the device's
/// `channels` outputs (0: not known) is marked Unavailable, and previews play on the main path.
pub(super) fn audition_row(app: &mut SoundApp, ui: &mut egui::Ui, channels: usize) {
    let s = app.engine.session();
    let main = s.outputs.first().map(|path| path.name.clone()).unwrap_or_default();
    // The main path is the default, listed once as Default.
    let named = soundcraft_mix::audition_path(s).filter(|(index, _)| *index > 0).map(|(_, path)| path.name.clone());
    // A setting that names no other path plays on the main path; Default takes it off.
    let stored = soundcraft_mix::path_setting(s, soundcraft_mix::AUDITION_PATH_KEY).is_some();
    // Each other path, named as the track output selectors name it: "(Unavailable)" beyond the device.
    // A path a session file calls by the No Output words can't be chosen: those words mean No Output.
    let reserved = |name: &str| name.eq_ignore_ascii_case(soundcraft_mix::AUDITION_NONE) || name.eq_ignore_ascii_case("no output");
    let paths: Vec<(String, String)> = s
        .outputs
        .iter()
        .skip(1)
        .filter(|path| !reserved(&path.name))
        .map(|path| (path.name.clone(), path_label(app, &path.name, channels)))
        .collect();
    let default = crate::localized_format!("Default ({name})", name = main);
    // No Output: previews are not heard.
    let off = soundcraft_mix::audition_off(s);
    let no_output = crate::localization::text("No Output").to_string();
    let mut chosen = None;
    ui.horizontal(|ui| {
        let label = ui.label(crate::localization::text("Audition Path"));
        let selected = if off { no_output.clone() } else { named.as_ref().map_or_else(|| default.clone(), |name| path_label(app, name, channels)) };
        let combo = egui::ComboBox::from_id_salt("audition_path").selected_text(selected).show_ui(ui, |ui| {
            if ui.selectable_label(off, &no_output).clicked() && !off {
                chosen = Some(json!(soundcraft_mix::AUDITION_NONE));
            }
            if ui.selectable_label(named.is_none() && !off, &default).clicked() && stored {
                chosen = Some(Value::Null);
            }
            for (name, shown) in &paths {
                let on = named.as_ref() == Some(name);
                if ui.selectable_label(on, shown).clicked() && !on {
                    chosen = Some(json!(name));
                }
            }
        });
        let available = named.as_ref().is_none_or(|name| path_fits(app, name, channels));
        let hover = if off {
            "Previews of files are not heard: choose an output path for them"
        } else if available {
            "Where previews of files play"
        } else {
            "The path is beyond this device's outputs: previews play on the main path"
        };
        combo.response.labelled_by(label.id).on_hover_text(crate::localization::text(hover));
    });
    if let Some(path) = chosen {
        let _ = super::windows::io_run(app, ui.ctx(), "setup.audition_path", json!({"path": path}));
    }
}

/// Whether previews can play on output path `name` on a device of `channels` outputs (0: not known).
fn path_fits(app: &SoundApp, name: &str, channels: usize) -> bool {
    channels == 0 || soundcraft_mix::output_path_named(app.engine.session(), name).is_some_and(|(_, path)| soundcraft_mix::path_fits(path, channels))
}

/// `name`, with "(Unavailable)" after it when previews can't play on it on this device, in the
/// words a track's output selector uses for a path beyond the device.
fn path_label(app: &SoundApp, name: &str, channels: usize) -> String {
    if path_fits(app, name, channels) { name.to_string() } else { format!("{name} ({})", crate::localization::text("Unavailable")) }
}
