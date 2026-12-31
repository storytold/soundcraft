//! The question after loading a track preset saved before presets described their audio. Such a preset
//! has only the ids its sounds had in the session it was saved in, so what this session has under them
//! is named, and used only when the person says it is the right sound.

use super::{Dialog, buttons_enabled};
use crate::SoundApp;
use crate::controls::EditorUi as _;
use serde_json::{Value, json};

/// A sound the preset may have played.
#[derive(Debug, Clone)]
pub struct Sound {
    source: u64,
    name: String,
    using: bool,
}

/// Opens the question if `result`, the reply of `cmd`, which loads a track preset, offers sounds of this session for
/// the preset at `path`.
pub(super) fn ask(app: &mut SoundApp, cmd: &str, path: &Value, result: &Value) {
    let mut sounds: Vec<Sound> = result["session_sources"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|x| Some(Sound { source: x["source"].as_u64()?, name: x["name"].as_str()?.to_owned(), using: true }))
        .collect();
    // The only sound is what the question is about; of several, each is chosen on purpose.
    if let [_, _, ..] = sounds.as_slice() {
        sounds.iter_mut().for_each(|s| s.using = false);
    }
    if !sounds.is_empty() {
        app.dialogs.set(Dialog::OldPreset { load: (cmd.to_owned(), json!({"path": path, "tracks": result["tracks"]})), sounds });
    }
}

/// The question's body: the preset loaded again with the sounds to use, once Use Sound is pressed.
pub(super) fn form(ui: &mut egui::Ui, load: &(String, Value), sounds: &mut [Sound], enter: bool) -> Option<(String, Value)> {
    ui.set_max_width(420.0);
    ui.caption(crate::localization::text("This preset is from an older version and doesn't say which sound it played."));
    if let [sound] = sounds {
        ui.caption(crate::localized_format!("Use “{name}” from this session?", name = sound.name));
    } else {
        ui.caption(crate::localization::text("Which of these sounds from this session should it use?"));
        for sound in sounds.iter_mut() {
            crate::widgets::checkbox(ui, &mut sound.using, sound.name.as_str());
        }
    }
    ui.caption(crate::localization::text("If the preset was made in another session, this may be a different sound. Cancel leaves it empty."));
    let using: Vec<u64> = sounds.iter().filter(|s| s.using).map(|s| s.source).collect();
    buttons_enabled(ui, "Use Sound", enter, !using.is_empty()).then(|| {
        let (cmd, mut params) = load.clone();
        params["use_sources"] = json!(using);
        (cmd, params)
    })
}
