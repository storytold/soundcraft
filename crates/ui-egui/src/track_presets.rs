//! Track presets, kept in a Track Presets folder: Save Track Preset asks only for a name, and
//! Recall Track Preset lists the presets in the folder.

use crate::SoundApp;
use crate::dialogs::Dialog;
use crate::theme::Tokens;
use serde_json::{Value, json};
use soundcraft_model::TrackId;
use std::path::{Path, PathBuf};

/// The Track Presets folder, beside the plugin presets' folders (desktop only).
pub(crate) fn dir(app: &SoundApp) -> Option<PathBuf> {
    app.preset_dir.as_ref().map(|d| d.join("Track Presets"))
}

/// Opens the Save Track Preset dialog for `track`, named after it. False without a folder (the web
/// build), where the plain path prompt opens instead.
pub(crate) fn open_save(app: &mut SoundApp, track: TrackId) -> bool {
    let Some(dir) = dir(app) else { return false };
    let name = app.engine.session().track(track).map(|t| t.name.clone()).unwrap_or_default();
    app.dialogs.set(Dialog::SaveTrackPreset { track, name, dir, confirm: false, error: None });
    true
}

/// The Save Track Preset dialog's contents: the name, or the question whether to replace the preset
/// of that name. True when Save or Replace was pressed (or Enter). Cancel in the question goes back
/// to the name.
pub(crate) fn save_form(ui: &mut egui::Ui, name: &mut String, dir: &Path, confirm: &mut bool, error: &mut Option<String>, enter: bool) -> bool {
    let t = Tokens::current();
    if !*confirm {
        let before = name.clone();
        crate::dialogs::name_field(ui, name);
        // An error is about the name it was saved under.
        if *name != before {
            *error = None;
        }
        ui.label(egui::RichText::new(crate::localized_format!("Saved in {folder}", folder = dir.display())).small().color(t.text_dim));
        if let Some(e) = error {
            // A live region: after a failed save the focus is back in the name field, which doesn't say why.
            live(ui.label(egui::RichText::new(e.as_str()).small().color(t.rec)));
        }
        return crate::dialogs::buttons_enabled(ui, "Save", enter, !name.trim().is_empty());
    }
    // The preset the name stands for: its file name, as `save` makes it, not the name as typed.
    // A live region, since the focus goes to Replace, which says nothing of what it replaces.
    live(ui.label(crate::localized_format!("“{}” already exists. Do you want to replace it?", crate::panels::preset_name(name.trim()))));
    ui.separator();
    let mut replace = enter;
    ui.horizontal(|ui| {
        let cancel = ui.button(crate::localization::text("Cancel"));
        let button = ui.add(egui::Button::new(egui::RichText::new(crate::localization::text("Replace")).strong()).fill(t.accent));
        // Replace takes the focus, so Enter answers the question; not a held Enter's repeats, which
        // would answer it as it appears.
        if !crate::dialogs::focus_is_in_dialog(ui.ctx(), ui.layer_id()) {
            button.request_focus();
        }
        if cancel.clicked() {
            *confirm = false;
            replace = false;
            crate::dialogs::refocus_name_field(ui.ctx());
        } else if button.clicked() && (button.clicked_by(egui::PointerButton::Primary) || !crate::dialogs::only_key_repeats(ui)) {
            replace = true;
        }
    });
    replace
}

/// Announces what a label says when it appears or changes.
fn live(label: egui::Response) {
    let _ = label.ctx.accesskit_node_builder(label.id, |node| node.set_live(egui::accesskit::Live::Polite));
}

/// Saves `track` as the preset `name` in `dir`. `Ok(false)` without saving when a preset of that
/// name exists and `replace` is false. As for a plugin's preset, a name of only dots is refused, the
/// file name leaves room for `.json`, and the folder is made only where the automation roots allow
/// writing, and is not a link.
pub(crate) fn save(app: &mut SoundApp, track: TrackId, name: &str, dir: &Path, replace: bool) -> Result<bool, String> {
    let file = dir.join(format!("{}.json", crate::panels::typed_preset_name(name)?));
    // `track.save_preset` writes the file but doesn't create its folder.
    // A folder that can't be looked at counts as one that isn't there: making it says what is wrong.
    if std::fs::symlink_metadata(dir).is_err() {
        soundcraft_engine::file_access::check_write(dir)?;
        std::fs::create_dir_all(dir).map_err(|e| crate::localized_format!("Couldn't create {folder}: {error}", folder = dir.display(), error = e))?;
    }
    crate::panels::preset_folder_ok(dir, true).map_err(|e| e.to_string())?;
    if !replace && file.exists() {
        return Ok(false);
    }
    let params = json!({"path": file.to_string_lossy(), "track": track.0, "replace": replace});
    app.run("track.save_preset", params).map_err(|e| crate::localization::error_text(&e))?;
    // The native menu bar lists the folder again.
    app.native_presets = None;
    Ok(true)
}

/// Opens Recall Track Preset's path prompt for a preset file, starting in the Track Presets folder.
pub(crate) fn open_recall(app: &mut SoundApp) {
    let path = dir(app).map(|d| format!("{}/", d.display())).unwrap_or_default();
    let title = "Track — Recall Track Preset from File".into();
    app.dialogs.set(Dialog::PathPrompt { cmd: "track.load_preset".into(), title, path, key: "path".into() });
}

/// A track name's menu items: Save Track Preset... for that track (desktop only), and the Recall
/// Track Preset submenu for `tracks`. `opener` is the track name, which gets the keyboard focus back
/// when the dialog closes.
pub(crate) fn name_menu(app: &mut SoundApp, ui: &mut egui::Ui, id: TrackId, opener: egui::Id, tracks: &[u64]) {
    if dir(app).is_some() && ui.button(crate::localization::text("Save Track Preset...")).clicked() {
        if open_save(app, id) {
            app.dialogs.return_focus_to(opener);
        }
        ui.close();
    }
    recall_menu(app, ui, tracks);
}

/// What a Recall Track Preset menu lists: the folder and the names of the presets in it, or the line
/// it shows instead.
pub(crate) fn listing(app: &SoundApp, ui: &egui::Ui) -> Result<(PathBuf, std::sync::Arc<[String]>), String> {
    listing_in(ui, dir(app))
}

/// [`listing`] of the folder `dir`, for a menu that can't lend `SoundApp` while it draws.
fn listing_in(ui: &egui::Ui, dir: Option<PathBuf>) -> Result<(PathBuf, std::sync::Arc<[String]>), String> {
    listed(dir, |dir| crate::listed_presets(ui, dir).map_err(|e| e.to_string()))
}

/// [`listing`] for a menu bar the host draws (the macOS system menu), which has no `Ui` to keep the
/// list in and refreshes several times a second: the folder is read again only when the last listing
/// of it is older than [`NATIVE_LISTING_TTL`], or after a save.
pub(crate) fn native_listing(app: &mut SoundApp) -> Result<(PathBuf, std::sync::Arc<[String]>), String> {
    listed(dir(app), |dir| {
        let now = app.clock_now();
        if let Some((cached, at, names)) = &app.native_presets
            && cached == dir
            && now.saturating_duration_since(*at) <= NATIVE_LISTING_TTL
        {
            return names.clone().map_err(|e| e.to_string());
        }
        let names: crate::Listed = crate::preset_names(dir).map(Into::into).map_err(Into::into);
        app.native_presets = Some((dir.to_path_buf(), now, names.clone()));
        names.map_err(|e| e.to_string())
    })
}

/// How long the native menu bar keeps a listing of the Track Presets folder.
const NATIVE_LISTING_TTL: std::time::Duration = std::time::Duration::from_secs(2);

/// The folder and its presets, or the line a menu shows instead: no folder (the web build), a folder that
/// can't be read, or no presets.
fn listed(
    dir: Option<PathBuf>,
    names: impl FnOnce(&Path) -> Result<std::sync::Arc<[String]>, String>,
) -> Result<(PathBuf, std::sync::Arc<[String]>), String> {
    let dir = dir.ok_or_else(|| crate::localization::text("Track presets need the desktop app").to_owned())?;
    let names = names(&dir)?;
    if names.is_empty() {
        return Err(crate::localization::text("No Track Presets").to_owned());
    }
    Ok((dir, names))
}

/// The Recall Track Preset submenu: the presets in the folder, recalled onto `tracks`. A folder that
/// can't be read says why in the menu, a preset that can't be recalled in the status line
/// (`SoundApp::run`).
fn recall_menu(app: &mut SoundApp, ui: &mut egui::Ui, tracks: &[u64]) {
    if let Some(path) = presets_menu(ui, "Recall Track Preset", dir(app)) {
        recall(app, &path, json!({"tracks": tracks}));
    }
}

/// Recalls the preset file `path`, with the other parameters of `track.load_preset` in `params`.
fn recall(app: &mut SoundApp, path: &Path, mut params: Value) {
    params["path"] = json!(path.to_string_lossy());
    let _ = app.run("track.load_preset", params);
}

/// What was picked in an insert or send slot's track preset items.
pub(crate) enum SlotPick {
    Save,
    /// The preset file to recall.
    Recall(PathBuf),
}

/// An insert or send slot's menu items, Save Track Preset... for the clicked track
/// (desktop only), and Recall Inserts (or Recall Sends). For menus that can't lend `SoundApp` while
/// they draw; `slot_pick` acts on the pick.
pub(crate) fn slot_items(ui: &mut egui::Ui, dir: Option<PathBuf>, sends: bool) -> Option<SlotPick> {
    if dir.is_some() && ui.button(crate::localization::text("Save Track Preset...")).clicked() {
        ui.close();
        return Some(SlotPick::Save);
    }
    presets_menu(ui, if sends { "Recall Sends" } else { "Recall Inserts" }, dir).map(SlotPick::Recall)
}

/// Acts on `slot_items`' pick: Save Track Preset for `track`, or a recall whose inserts or sends land
/// on `track` starting at `slot`.
pub(crate) fn slot_pick(app: &mut SoundApp, track: TrackId, slot: usize, sends: bool, pick: SlotPick) {
    match pick {
        SlotPick::Save => {
            open_save(app, track);
        }
        SlotPick::Recall(path) => {
            let only = if sends { "sends" } else { "inserts" };
            recall(app, &path, json!({"tracks": [track.0], "only": only, "from": slot}));
        }
    }
}

/// `slot_items` and `slot_pick` together, for a menu that has `SoundApp` at hand.
pub(crate) fn slot_menu(app: &mut SoundApp, ui: &mut egui::Ui, track: TrackId, slot: usize, sends: bool) {
    if let Some(pick) = slot_items(ui, dir(app), sends) {
        slot_pick(app, track, slot, sends, pick);
    }
}

/// The presets in `dir` as a submenu; the file of the one picked.
fn presets_menu(ui: &mut egui::Ui, label: &str, dir: Option<PathBuf>) -> Option<PathBuf> {
    ui.menu_button(crate::localization::text(label), |ui| {
        let (dir, names) = match listing_in(ui, dir) {
            Ok(listed) => listed,
            Err(why) => {
                ui.add_enabled(false, egui::Button::new(why));
                return None;
            }
        };
        let mut picked = None;
        // A menu doesn't scroll by itself: with many presets the last would be out of reach.
        crate::mix_window::scrolled_menu(ui, |ui| {
            for n in names.iter() {
                let entry = ui.button(n);
                crate::mix_window::keep_in_view(&entry);
                if entry.clicked() {
                    picked = Some(dir.join(format!("{n}.json")));
                    ui.close();
                }
            }
        });
        picked
    })
    .inner
    .flatten()
}

/// The status line after a Save or Recall Track Preset: the audio a preset went without (the
/// Sampler's sample, a Convolution Reverb's impulse response), so it doesn't look complete, then what the
/// recall did about its sends' buses (`recall_note`). None when there is nothing to say.
pub(crate) fn result_note(result: &serde_json::Value) -> Option<String> {
    let without_audio = result["incomplete_samples"].is_array() || result["missing_samples"].is_array();
    let warning = result["warning"].as_str().filter(|_| without_audio).map(crate::localization::error_text);
    let notes: Vec<String> = warning.into_iter().chain(recall_note(result)).collect();
    (!notes.is_empty()).then(|| notes.join(" · "))
}

/// The status line after a recall that made buses for its sends (`created_buses`) or left sends
/// out: those of a preset that doesn't name their bus (`skipped_sends`), and those whose bus can't be
/// made because its name is taken here (`refused_sends`). None when every send found its bus.
pub(crate) fn recall_note(result: &serde_json::Value) -> Option<String> {
    let list = |key: &str| -> Vec<String> {
        result.get(key).and_then(serde_json::Value::as_array).into_iter().flatten().filter_map(|x| x.as_str().map(str::to_string)).collect()
    };
    let mut notes: Vec<String> = list("created_buses").iter().map(|bus| crate::localized_format!("Created bus {bus}", bus = bus)).collect();
    notes.extend(
        list("skipped_sends")
            .iter()
            .map(|slot| crate::localized_format!("Send {slot} left out: the preset doesn't say which bus it sends to", slot = slot.to_uppercase())),
    );
    let refused = result.get("refused_sends").and_then(serde_json::Value::as_array).into_iter().flatten();
    notes.extend(refused.filter_map(|send| {
        let (slot, bus) = (send["slot"].as_str()?, send["bus"].as_str()?);
        Some(crate::localized_format!(
            "Send {slot} left out: the name {bus} is taken here, by an output path or a built-in route",
            slot = slot.to_uppercase(),
            bus = bus
        ))
    }));
    (!notes.is_empty()).then(|| notes.join(" · "))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn the_recall_note_names_made_buses_then_left_out_sends() {
        let note = super::recall_note(&json!({"created_buses": ["Room"], "skipped_sends": ["a", "c"]}));
        assert_eq!(
            note.as_deref(),
            Some(
                "Created bus Room · Send A left out: the preset doesn't say which bus it sends to · Send C left out: the preset doesn't say which bus it sends to"
            )
        );
        assert_eq!(super::recall_note(&json!({"created_buses": [], "skipped_sends": [], "refused_sends": []})), None);
    }

    #[test]
    fn the_recall_note_says_when_a_bus_name_is_taken_here() {
        let note = super::recall_note(&json!({"refused_sends": [{"slot": "b", "bus": "Cue", "reason": "an output path has that name"}]}));
        assert_eq!(note.as_deref(), Some("Send B left out: the name Cue is taken here, by an output path or a built-in route"));
    }
}
