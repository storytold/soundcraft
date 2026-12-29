//! Per-user settings and automation profile directories.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use soundcraft_ui_egui::docking;

pub(crate) use soundcraft_automation::profile::PORTABLE_MARKER;
use soundcraft_automation::profile::Platform;

/// SoundCraft's settings folder, resolved from the variable lookup `get` (see `Env::from_lookup`):
/// a validated Nightly profile, otherwise the Stable folder `soundcraft-cli mcp` also finds
/// (`soundcraft_automation::profile::config_dir_with`: `$SOUNDCRAFT_CONFIG_DIR`, `portable.txt`
/// beside the executable, the platform default).
pub fn resolve_config_dir(get: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok();
    // The one place a validated Nightly profile replaces every data root: ui.json, Autosave/,
    // Presets/ and logs/ all hang off this folder, before any of them is first used.
    config_dir_with(Platform::current(), get, exe.as_deref().and_then(Path::parent), crate::launch_profile::current().root())
}

fn config_dir_with(platform: Platform, env: impl Fn(&str) -> Option<OsString>, exe_dir: Option<&Path>, nightly: Option<&Path>) -> Option<PathBuf> {
    // The compiled Nightly flavor always selects an isolated profile (`launch_profile::prepare`),
    // so this is the complete settings folder and never falls back to Stable data.
    if let Some(root) = nightly {
        return Some(root.to_path_buf());
    }
    soundcraft_automation::profile::config_dir_with(platform, env, exe_dir)
}

/// What a start works with: the settings, a note for the status line, and whether this run may save settings.
pub struct Start {
    pub ui: soundcraft_ui_egui::UiState,
    pub notice: Option<String>,
    pub save: bool,
}

impl Default for Start {
    fn default() -> Self {
        Self { ui: Default::default(), notice: None, save: true }
    }
}

/// The settings for a start. A file that can't be used is moved aside, never deleted, so what the user sets from here
/// on is saved again. A file that can't be read right now may be fine: it stays, and this run doesn't write over it.
pub fn start_ui(path: &Path) -> Start {
    use soundcraft_ui_egui::{UiState, localization::text, localized_format};
    let error = match load_ui(path) {
        Ok(ui) => return Start { ui: ui.unwrap_or_default(), ..Default::default() },
        Err(error) => error,
    };
    log::warn!("{error}");
    let kept = match error {
        SettingsError::Damaged(_) => move_aside(path).inspect_err(|why| log::warn!("The settings file could not be moved aside: {why}")).ok(),
        SettingsError::Unavailable(_) => None,
    };
    let save = kept.is_some();
    let notice = match kept {
        Some(kept) => {
            log::warn!("The settings file is kept as {}", kept.display());
            let name = kept.file_name().unwrap_or_default().to_string_lossy().into_owned();
            localized_format!(
                "Your settings file was damaged, so SoundCraft started with default settings. The old file is kept as {name}.",
                name = name
            )
        }
        None => {
            text("Your settings could not be read, so SoundCraft started with default settings. Settings you change now are not saved.").to_owned()
        }
    };
    Start { ui: UiState::default(), notice: Some(notice), save }
}

/// Moves `path` to `ui.json.unreadable`, or to the first free `ui.json.unreadable.N`: an earlier one is never replaced.
fn move_aside(path: &Path) -> std::io::Result<PathBuf> {
    let named = |n: u32| {
        let mut name = path.as_os_str().to_owned();
        name.push(if n == 1 { ".unreadable".into() } else { format!(".unreadable.{n}") });
        PathBuf::from(name)
    };
    let free = |aside: &PathBuf| aside.symlink_metadata().is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound);
    let aside = (1..=100).map(named).find(free).ok_or_else(|| std::io::Error::other("too many earlier files are kept"))?;
    std::fs::rename(path, &aside)?;
    Ok(aside)
}

/// Why a settings file gave no settings.
#[derive(Debug)]
pub enum SettingsError {
    /// The file didn't open or its bytes didn't arrive: what it holds isn't known.
    Unavailable(String),
    /// The file was read, and what it holds can't be used.
    Damaged(String),
}

impl std::fmt::Display for SettingsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (Self::Unavailable(why) | Self::Damaged(why)) = self;
        f.write_str(why)
    }
}

/// Read bounded settings, recovering unreadable docking metadata independently of other settings.
pub fn load_ui(path: &std::path::Path) -> Result<Option<soundcraft_ui_egui::UiState>, SettingsError> {
    read_ui(path, true)
}

fn read_ui(path: &std::path::Path, recover_docking: bool) -> Result<Option<soundcraft_ui_egui::UiState>, SettingsError> {
    use SettingsError::{Damaged, Unavailable};
    use std::io::Read as _;
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(Unavailable(format!("Settings could not be read: {error}"))),
    };
    let mut bytes = Vec::new();
    file.take(MAX_UI_BYTES + 1).read_to_end(&mut bytes).map_err(|error| Unavailable(format!("Settings could not be read: {error}")))?;
    if bytes.len() as u64 > MAX_UI_BYTES {
        return Err(Damaged("Settings file exceeds the 4 MiB limit".into()));
    }
    let mut saved: serde_json::Value = serde_json::from_slice(&bytes).map_err(|error| Damaged(format!("Settings could not be restored: {error}")))?;
    docking::reset_old_layouts(&mut saved);
    if recover_docking && let Some(fields) = saved.as_object_mut() {
        for (field, mix) in [("docking", false), ("mix_docking", true)] {
            let unreadable = fields.get(field).is_some_and(|value| match serde_json::from_value::<docking::Workspace>(value.clone()) {
                Ok(workspace) => if mix { docking::validate_mix(&workspace) } else { docking::validate(&workspace) }.is_err(),
                Err(_) => true,
            });
            if unreadable {
                fields.remove(field);
            }
        }
    }
    let mut resets = Vec::new();
    if let Some(fields) = saved.as_object_mut() {
        recover_sync_settings(fields, &mut resets);
    }
    // A number too large for an `f32` is read as infinity and saved as `null`, which the next start can't read: drop
    // that setting, so it falls back to its default and the rest is kept. Only a setting whose decoder takes such a
    // number is dropped: a number in a member nothing reads is kept as it is. A setting that can't be read at all is
    // not repaired here: the file is refused (and kept) below. A saved window configuration is raw JSON that is read
    // when it is recalled, so the same repair is made inside each one.
    if let Some(fields) = saved.as_object_mut() {
        if let Some(serde_json::Value::Array(configurations)) = fields.get_mut("configurations") {
            for snapshot in configurations.iter_mut().filter_map(|entry| entry.get_mut(1)).filter_map(serde_json::Value::as_object_mut) {
                for field in damaged_settings(snapshot) {
                    snapshot.remove(&field);
                }
            }
        }
        let damaged = damaged_settings(fields);
        // Saving keeps a layout it can't read as it is, and doesn't swap in the default.
        if !recover_docking && damaged.iter().any(|field| field == "docking" || field == "mix_docking") {
            return Err(Damaged("Settings docking layout holds a number too large for an f32".into()));
        }
        for field in &damaged {
            fields.remove(field);
        }
    }
    let mut state: soundcraft_ui_egui::UiState =
        serde_json::from_value(saved).map_err(|error| Damaged(format!("Settings could not be restored: {error}")))?;
    // A position this far out can't be shown (the same limit the Preferences window uses).
    let limit = soundcraft_ui_egui::preferences::MAX_WINDOW_POSITION;
    state.preferences_window_pos = state.preferences_window_pos.filter(|pos| pos.iter().all(|v| v.abs() < limit));
    docking::validate(&state.docking).map_err(|error| Damaged(error.to_string()))?;
    docking::validate_mix(&state.mix_docking).map_err(|error| Damaged(error.to_string()))?;
    if !resets.is_empty() {
        let label = state.language.text("A MIDI sync setting could not be read and was reset");
        state.status = format!("{label}: {}", resets.join(", "));
    }
    Ok(Some(state))
}

/// Whether a number in `value` is too large for an `f32`: it would be read as infinity and saved as `null`.
fn overflows(value: &serde_json::Value) -> bool {
    match value {
        serde_json::Value::Number(n) => n.as_f64().is_some_and(|n| n.abs() > f64::from(f32::MAX)),
        serde_json::Value::Array(values) => values.iter().any(overflows),
        serde_json::Value::Object(fields) => fields.values().any(overflows),
        _ => false,
    }
}

/// The settings in `fields` that hold a number their decoder can't hold.
fn damaged_settings(fields: &serde_json::Map<String, serde_json::Value>) -> Vec<String> {
    fields.iter().filter(|(field, value)| overflows(value) && loses_a_number(field, value)).map(|(field, _)| field.clone()).collect()
}

/// Whether reading the setting `field` as `value` and saving it again turns a number into `null`: the number is one
/// the setting's decoder takes and can't hold. A setting that can't be read is not that: it stays, so that the file is
/// refused whole and kept.
fn loses_a_number(field: &str, value: &serde_json::Value) -> bool {
    let mut only = serde_json::Map::new();
    only.insert(field.to_owned(), value.clone());
    let Ok(state) = serde_json::from_value::<soundcraft_ui_egui::UiState>(serde_json::Value::Object(only)) else {
        return false;
    };
    let Ok(again) = serde_json::to_value(&state) else {
        return false;
    };
    again.get(field).is_some_and(|after| lost(value, after))
}

/// Whether `after` has a `null` where `before` has a number too large for an `f32`.
fn lost(before: &serde_json::Value, after: &serde_json::Value) -> bool {
    use serde_json::Value::{Array, Null, Object};
    match (before, after) {
        (Array(before), Array(after)) => before.iter().zip(after).any(|(before, after)| lost(before, after)),
        (Object(before), Object(after)) => before.iter().any(|(key, before)| after.get(key).is_some_and(|after| lost(before, after))),
        (before, Null) => overflows(before),
        _ => false,
    }
}

/// Drop only invalid workstation synchronization fields. Serde defaults fill each removed
/// field, leaving unrelated preferences and other members of the same port intact.
fn recover_sync_settings(fields: &mut serde_json::Map<String, serde_json::Value>, resets: &mut Vec<String>) {
    use serde_json::Value;
    use soundcraft_ui_egui::midi_sync::{Compensation, MAX_SYNC_PORTS, MidiSyncPort, valid_port, valid_saved_offset};

    reset_invalid(fields, "midi_sync", "midi_sync", Value::is_object, resets);
    let Some(sync) = fields.get_mut("midi_sync").and_then(Value::as_object_mut) else { return };
    reset_invalid(sync, "enabled", "midi_sync.enabled", Value::is_boolean, resets);
    reset_invalid(sync, "configured", "midi_sync.configured", Value::is_boolean, resets);
    reset_invalid(sync, "compensation", "midi_sync.compensation", Value::is_object, resets);
    if let Some(compensation) = sync.get_mut("compensation").and_then(Value::as_object_mut) {
        compensation.retain(|key, value| {
            let valid = serde_json::from_value::<Compensation>(serde_json::json!({(key):value})).is_ok();
            if !valid {
                record_reset(resets, &format!("midi_sync.compensation.{key}"));
            }
            valid
        });
    }
    reset_invalid(sync, "ports", "midi_sync.ports", Value::is_object, resets);
    if let Some(ports) = sync.get_mut("ports").and_then(Value::as_object_mut) {
        let mut kept = 0;
        ports.retain(|name, value| {
            if !valid_port(name) || kept == MAX_SYNC_PORTS {
                record_reset(resets, "midi_sync.ports (invalid name or too many ports)");
                return false;
            }
            let Some(port) = value.as_object_mut() else {
                record_reset(resets, &format!("midi_sync.ports.{name}"));
                return false;
            };
            kept += 1;
            port.retain(|key, value| {
                let valid = serde_json::from_value::<MidiSyncPort>(serde_json::json!({(key):value}))
                    .is_ok_and(|port| valid_saved_offset(port.offset_samples));
                if !valid {
                    record_reset(resets, &format!("midi_sync.ports.{name}.{key}"));
                }
                valid
            });
            true
        });
    }
    // Bindings for retained routes come first, so unused entries cannot crowd out a route's
    // saved physical identity. Unused bindings keep only the remaining slots.
    let routed: std::collections::BTreeSet<String> =
        sync.get("ports").and_then(Value::as_object).map(|ports| ports.keys().cloned().collect()).unwrap_or_default();
    reset_invalid(sync, "port_ids", "midi_sync.port_ids", Value::is_object, resets);
    if let Some(ids) = sync.get_mut("port_ids").and_then(Value::as_object_mut) {
        let valid = |name: &str, value: &Value| valid_port(name) && value.as_str().is_some_and(valid_port);
        let bound = ids.iter().filter(|(name, value)| routed.contains(*name) && valid(name, value)).count();
        let mut spare = MAX_SYNC_PORTS.saturating_sub(bound);
        ids.retain(|name, value| {
            let keep = valid(name, value)
                && (routed.contains(name) || {
                    let free = spare > 0;
                    spare = spare.saturating_sub(1);
                    free
                });
            if !keep {
                record_reset(resets, &format!("midi_sync.port_ids.{name}"));
            }
            keep
        });
    }
}

fn reset_invalid(
    fields: &mut serde_json::Map<String, serde_json::Value>,
    key: &str,
    path: &str,
    valid: impl FnOnce(&serde_json::Value) -> bool,
    resets: &mut Vec<String>,
) {
    if fields.get(key).is_some_and(|value| !valid(value)) {
        fields.remove(key);
        record_reset(resets, path);
    }
}

fn record_reset(resets: &mut Vec<String>, path: &str) {
    // A corrupt file can have thousands of invalid entries. Keep the status line readable.
    match resets.len() {
        0..8 => resets.push(path.chars().take(160).collect()),
        8 => resets.push("…".into()),
        _ => {}
    }
}

const MAX_UI_BYTES: u64 = 4 * 1024 * 1024;

/// Write settings atomically. Preserve an unreadable or malformed existing file for recovery.
/// Stable writes through a link at `path` into the file it names. A Nightly profile is private, so there a link at
/// `path` is replaced by the settings file and never followed out of the profile folder.
pub fn save_ui(path: &std::path::Path, ui: &soundcraft_ui_egui::UiState) -> Result<(), String> {
    save_ui_with(path, ui, !crate::launch_profile::current().is_nightly())
}

fn save_ui_with(path: &std::path::Path, ui: &soundcraft_ui_egui::UiState, follow_links: bool) -> Result<(), String> {
    // Loading can recover a future layout for this session, but saving must preserve its source.
    read_ui(path, false).map_err(|error| error.to_string())?;
    docking::validate(&ui.docking)?;
    docking::validate_mix(&ui.mix_docking)?;
    let mut saved = ui.clone();
    saved.plugin_windows.clear();
    saved.status.clear();
    // Shortcuts changed in the open Keyboard Shortcuts dialog are in force but not accepted: the file keeps what Cancel
    // there goes back to, so a quit with the dialog open cannot make them permanent.
    if let Some(before) = &ui.shortcut_edit {
        saved.shortcuts = before.clone();
    }
    saved.docking_version = docking::LAYOUT_VERSION;
    let bytes = serde_json::to_vec_pretty(&saved).map_err(|error| error.to_string())?;
    if bytes.len() as u64 > MAX_UI_BYTES {
        return Err("Settings exceed the 4 MiB limit".into());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    // Nightly doesn't first ask whether `path` is a link: one put there after the answer would be followed.
    let written = if follow_links { craft_atomic::atomic_write(path, &bytes) } else { crate::nightly_session::atomic_write_no_follow(path, &bytes) };
    written.map_err(|error| format!("Settings could not be saved: {error}"))
}

#[cfg(test)]
mod config_tests {
    use super::*;

    /// A quit with the Keyboard Shortcuts dialog open: what was changed there and not accepted is in force, but the file
    /// keeps the shortcuts Cancel goes back to.
    #[test]
    fn shortcuts_changed_in_the_open_dialog_are_not_saved_until_accepted() {
        use soundcraft_ui_egui::{Services, SoundApp};
        let directory = std::env::temp_dir().join(format!("soundcraft-shortcut-prefs-{}", std::process::id()));
        let path = directory.join("ui.json");
        let _ = std::fs::remove_dir_all(&directory);
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.ui.shortcuts.set("session.save", Some("Cmd+Alt+F9")).unwrap();
        let accepted = app.ui.shortcuts.clone();
        app.ui.shortcut_edit = Some(accepted.clone());
        app.ui.shortcuts.set("window.shortcuts", Some("Cmd+Alt+K")).unwrap();
        assert_ne!(app.ui.shortcuts, accepted);
        save_ui(&path, &app.ui).unwrap();
        assert_eq!(load_ui(&path).unwrap().unwrap().shortcuts, accepted, "the unaccepted change is not saved");
        assert_ne!(app.ui.shortcuts, accepted, "and it stays in force while the dialog is open");
        app.ui.shortcut_edit = None;
        save_ui(&path, &app.ui).unwrap();
        assert_eq!(load_ui(&path).unwrap().unwrap().shortcuts, app.ui.shortcuts, "accepted, it is saved");
        std::fs::remove_dir_all(directory).unwrap();
    }

    /// A number beyond the 32-bit range (`1e300`) in a settings file would be read as infinity and saved as `null`,
    /// which the next start can't read: the settings were lost and no new ones were kept.
    #[test]
    fn a_number_too_large_for_the_settings_is_dropped_and_the_rest_kept() {
        use soundcraft_ui_egui::{Services, SoundApp};
        let directory = std::env::temp_dir().join(format!("soundcraft-overflow-prefs-{}", std::process::id()));
        let path = directory.join("ui.json");
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.ui.narrow_mix = true;
        let mut saved = serde_json::to_value(&app.ui).unwrap();
        saved["preferences_window_pos"] = serde_json::json!([1e300, 100.0]);
        saved["track_tint"] = serde_json::json!(1e300);
        saved["video_window_rect"] = serde_json::json!([0.0, 0.0, 1e300, 100.0]);
        std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
        let loaded = load_ui(&path).unwrap().unwrap();
        assert_eq!(loaded.preferences_window_pos, None);
        assert!(loaded.track_tint.is_finite());
        assert_eq!(loaded.video_window_rect, None);
        assert!(loaded.narrow_mix, "the other settings are kept");
        save_ui(&path, &loaded).unwrap();
        let again = load_ui(&path).unwrap().unwrap();
        assert_eq!(again.preferences_window_pos, None);
        assert!(again.narrow_mix);
        save_ui(&path, &again).unwrap();
        // A position that is finite but too far out to be seen is dropped too.
        saved["preferences_window_pos"] = serde_json::json!([1e30, 100.0]);
        std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
        assert_eq!(load_ui(&path).unwrap().unwrap().preferences_window_pos, None);
        saved["preferences_window_pos"] = serde_json::json!([20.0, 100.0]);
        std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
        assert_eq!(load_ui(&path).unwrap().unwrap().preferences_window_pos, Some([20.0, 100.0]));
        std::fs::remove_dir_all(directory).unwrap();
    }

    /// Only a number a setting's decoder can't hold is repaired: a saved window configuration and the audio choice keep
    /// theirs, and a saved layout that can't be read is not replaced when saving.
    #[test]
    fn a_large_number_is_dropped_only_where_it_is_lost() {
        use soundcraft_ui_egui::{Services, SoundApp};
        let directory = std::env::temp_dir().join(format!("soundcraft-overflow-kept-{}", std::process::id()));
        let path = directory.join("ui.json");
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.ui.audio.output = Some("Speakers".into());
        app.ui.configurations = vec![
            ("Wide".into(), serde_json::json!({"size": 1e300, "track_tint": 1e300, "narrow_mix": true})),
            ("Plain".into(), serde_json::json!({"size": 1.0})),
        ];
        let mut saved = serde_json::to_value(&app.ui).unwrap();
        saved["audio"]["unknown"] = serde_json::json!(1e300);
        saved["track_tint"] = serde_json::json!(1e300);
        std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
        let loaded = load_ui(&path).unwrap().unwrap();
        assert_eq!(loaded.audio.output.as_deref(), Some("Speakers"));
        assert!(loaded.track_tint.is_finite());
        // A saved configuration keeps what nothing reads and what is fine, and loses the number its recall would save as `null`.
        assert_eq!(loaded.configurations[0].1, serde_json::json!({"size": 1e300, "narrow_mix": true}));
        assert_eq!(loaded.configurations[1], app.ui.configurations[1]);
        // An audio setting that can't be read is not repaired: the file is refused and so kept.
        saved["audio"]["sample_rate"] = serde_json::json!(1e300);
        std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
        assert!(matches!(load_ui(&path), Err(SettingsError::Damaged(_))));
        saved["audio"]["sample_rate"] = serde_json::Value::Null;
        // A layout that can't be read, with a number too large in it: loading starts without it, saving refuses.
        saved["docking"] = serde_json::json!([1e300]);
        let bytes = serde_json::to_vec(&saved).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        assert!(load_ui(&path).unwrap().is_some());
        assert!(save_ui(&path, &loaded).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), bytes, "the file is kept as it was");
        std::fs::remove_dir_all(directory).unwrap();
    }

    /// A virus scanner or a backup can hold the file for a moment, and Windows refuses to replace a held file.
    #[cfg(windows)]
    #[test]
    fn settings_another_program_holds_for_a_moment_are_still_saved() {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        let directory = std::env::temp_dir().join(format!("soundcraft-held-prefs-{}", std::process::id()));
        let path = directory.join("ui.json");
        save_ui(&path, &soundcraft_ui_egui::UiState::default()).unwrap();
        // Stable's writer, then Nightly's.
        for follow_links in [true, false] {
            let held = std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(&path).unwrap();
            let release = std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(60));
                drop(held);
            });
            let saved = save_ui_with(&path, &soundcraft_ui_egui::UiState::default(), follow_links);
            release.join().unwrap();
            assert_eq!(saved, Ok(()));
        }
        std::fs::remove_dir_all(directory).unwrap();
    }

    /// Settings kept in another folder through a link, as with a synced folder: the link stays and its file is saved.
    #[cfg(unix)]
    #[test]
    fn settings_behind_a_link_are_saved_in_the_linked_file() {
        let directory = std::env::temp_dir().join(format!("soundcraft-linked-prefs-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let (kept, path) = (directory.join("kept.json"), directory.join("ui.json"));
        save_ui(&kept, &soundcraft_ui_egui::UiState::default()).unwrap();
        std::os::unix::fs::symlink("kept.json", &path).unwrap();
        std::fs::write(&kept, "{}").unwrap();
        save_ui(&path, &soundcraft_ui_egui::UiState::default()).unwrap();
        assert!(path.symlink_metadata().unwrap().file_type().is_symlink());
        assert_ne!(std::fs::read(&kept).unwrap(), b"{}");
        std::fs::remove_dir_all(directory).unwrap();
    }

    /// A Nightly profile never writes through a link out of its folder: the link is replaced and the other file is untouched.
    #[test]
    fn a_nightly_save_replaces_a_settings_link_instead_of_following_it() {
        #[cfg(unix)]
        fn link(target: &Path, path: &Path) -> std::io::Result<()> {
            std::os::unix::fs::symlink(target, path)
        }
        #[cfg(windows)]
        fn link(target: &Path, path: &Path) -> std::io::Result<()> {
            std::os::windows::fs::symlink_file(target, path)
        }
        let directory = std::env::temp_dir().join(format!("soundcraft-nightly-linked-prefs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        let (profile, stable) = (directory.join("nightly"), directory.join("stable.json"));
        std::fs::create_dir_all(&profile).unwrap();
        save_ui_with(&stable, &soundcraft_ui_egui::UiState::default(), true).unwrap();
        let before = std::fs::read(&stable).unwrap();
        let path = profile.join("ui.json");
        let ui = soundcraft_ui_egui::UiState { narrow_mix: true, ..Default::default() };
        // A link to a valid settings file, then a dangling one.
        for target in [stable.clone(), directory.join("missing.json")] {
            if let Err(error) = link(&target, &path) {
                // Without Developer Mode or the right to create links (ERROR_PRIVILEGE_NOT_HELD),
                // Windows refuses the link, so there is no linked settings file to test.
                assert_eq!(error.raw_os_error(), Some(1314), "could not create the link: {error}");
                eprintln!("skipped: this account may not create links ({error})");
                let _ = std::fs::remove_dir_all(&directory);
                return;
            }
            save_ui_with(&path, &ui, false).unwrap();
            assert!(!path.symlink_metadata().unwrap().file_type().is_symlink());
            assert!(load_ui(&path).unwrap().unwrap().narrow_mix);
            assert_eq!(std::fs::read(&stable).unwrap(), before);
            assert!(!directory.join("missing.json").exists());
            std::fs::remove_file(&path).unwrap();
        }
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn midi_sync_pref_recovers_bad_fields_preserving_the_workstation_and_reporting_paths() {
        let path = std::env::temp_dir().join(format!("soundcraft-sync-recovery-{}.json", std::process::id()));
        let state = soundcraft_ui_egui::UiState::default();
        let mut saved = serde_json::to_value(&state).unwrap();
        saved["theme"] = serde_json::to_value(soundcraft_ui_egui::theme::ThemeMode::Light).unwrap();
        saved["audio"]["output"] = "Stage mix".into();
        saved["midi_sync"] = serde_json::json!({"enabled":true, "ports":{
            "Keys":{"enabled":true,"offset_samples":"bad"},
            "Rack":{"enabled":false,"offset_samples":-42}
        }, "compensation":{"beat_clock":false,"mtc":"bad","notes":true}});
        std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
        let ui = load_ui(&path).unwrap().unwrap();
        assert_eq!(ui.theme, soundcraft_ui_egui::theme::ThemeMode::Light);
        assert_eq!(ui.audio.output.as_deref(), Some("Stage mix"));
        assert!(ui.midi_sync.enabled);
        assert!(ui.midi_sync.ports["Keys"].enabled);
        assert_eq!(ui.midi_sync.ports["Keys"].offset_samples, 0);
        assert_eq!(ui.midi_sync.ports["Rack"].offset_samples, -42);
        assert!(!ui.midi_sync.compensation.beat_clock && ui.midi_sync.compensation.mtc && ui.midi_sync.compensation.notes);
        assert!(ui.status.contains("ports.Keys.offset_samples") && ui.status.contains("compensation.mtc"), "{}", ui.status);
        save_ui(&path, &ui).unwrap();
        let reloaded = load_ui(&path).unwrap().unwrap();
        assert!(reloaded.status.is_empty());
        assert_eq!(reloaded.midi_sync, ui.midi_sync);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn midi_sync_pref_recovery_validates_each_saved_identity_and_preserves_known_fields() {
        let mut saved = serde_json::json!({"midi_sync":{
            "ports":{"Keys":{"enabled":true,"offset_samples":10000001,"newer_field":true}},
            "port_ids":{"Good":"driver-id","Broken":42," ":"bad name"}
        }});
        let mut resets = Vec::new();
        recover_sync_settings(saved.as_object_mut().unwrap(), &mut resets);
        assert_eq!(saved["midi_sync"]["port_ids"], serde_json::json!({"Good":"driver-id"}));
        assert_eq!(saved["midi_sync"]["ports"]["Keys"], serde_json::json!({"enabled":true}));
        assert_eq!(resets.len(), 4);
    }

    #[test]
    fn midi_sync_pref_recovery_keeps_a_retained_route_binding_ahead_of_unused_ones() {
        let unused: serde_json::Map<_, _> = (0..300).map(|i| (format!("A unused {i:03}"), serde_json::json!("spare-id"))).collect();
        let mut ids = unused;
        ids.insert("Z".into(), "z-id".into());
        let mut saved = serde_json::json!({"midi_sync":{"ports":{"Z":{"enabled":true}},"port_ids":ids}});
        let mut resets = Vec::new();
        recover_sync_settings(saved.as_object_mut().unwrap(), &mut resets);
        let kept = saved["midi_sync"]["port_ids"].as_object().unwrap();
        assert_eq!(kept["Z"], "z-id");
        assert!(kept.len() <= soundcraft_ui_egui::midi_sync::MAX_SYNC_PORTS);
    }

    #[test]
    fn native_file_reload_preserves_edit_mix_and_hidden_floating_panels() {
        use soundcraft_ui_egui::{MainWindow, Services, SoundApp, docking::Panel};
        let directory = std::env::temp_dir().join(format!("soundcraft-dock-prefs-{}", std::process::id()));
        let path = directory.join("ui.json");
        let _ = std::fs::remove_dir_all(&directory);
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.run("ui.dock", serde_json::json!({"operation":"float","panel":"tracks","rect":[80,90,260,400]})).unwrap();
        app.run("ui.dock", serde_json::json!({"operation":"close","panel":"tracks"})).unwrap();
        app.ui.theme = soundcraft_ui_egui::theme::ThemeMode::Light;
        let edit = serde_json::to_value(&app.ui.docking).unwrap();
        app.ui.window = MainWindow::Mix;
        app.run("ui.dock", serde_json::json!({"operation":"open","panel":"tracks"})).unwrap();
        app.run("ui.dock", serde_json::json!({"operation":"float","panel":"tracks","rect":[140,150,280,420]})).unwrap();
        save_ui(&path, &app.ui).unwrap();
        app.ui = load_ui(&path).unwrap().unwrap();
        assert_eq!(app.ui.theme, soundcraft_ui_egui::theme::ThemeMode::Light);
        assert_eq!(serde_json::to_value(&app.ui.docking).unwrap(), edit);
        assert_eq!(
            app.ui.mix_docking.layout().floating.iter().find(|g| g.contains(&Panel::Tracks)).unwrap().rect,
            egui::Rect::from_min_size(egui::pos2(140.0, 150.0), egui::vec2(280.0, 420.0))
        );
        app.ui.window = MainWindow::Edit;
        app.run("ui.dock", serde_json::json!({"operation":"open","panel":"tracks"})).unwrap();
        assert_eq!(
            app.ui.docking.layout().floating.iter().find(|g| g.contains(&Panel::Tracks)).unwrap().rect,
            egui::Rect::from_min_size(egui::pos2(80.0, 90.0), egui::vec2(260.0, 400.0))
        );
        let mut invalid_mix = app.ui.clone();
        invalid_mix.mix_docking = soundcraft_ui_egui::docking::edit_default();
        let invalid_bytes = serde_json::to_vec(&invalid_mix).unwrap();
        std::fs::write(&path, &invalid_bytes).unwrap();
        let recovered = load_ui(&path).unwrap().unwrap();
        assert_eq!(recovered.theme, app.ui.theme);
        assert_eq!(serde_json::to_value(recovered.docking).unwrap(), serde_json::to_value(&app.ui.docking).unwrap());
        soundcraft_ui_egui::docking::validate_mix(&recovered.mix_docking).unwrap();
        assert!(save_ui(&path, &app.ui).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), invalid_bytes);
        std::fs::write(&path, b"damaged settings").unwrap();
        assert!(load_ui(&path).is_err());
        assert!(save_ui(&path, &app.ui).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"damaged settings");
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn future_edit_and_mix_layouts_preserve_other_preferences_and_the_original_file() {
        use soundcraft_ui_egui::{Services, SoundApp};
        let directory = std::env::temp_dir().join(format!("soundcraft-future-dock-prefs-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("ui.json");
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.run("ui.dock", serde_json::json!({"operation":"float","panel":"tracks","rect":[80,90,260,400]})).unwrap();
        app.ui.theme = soundcraft_ui_egui::theme::ThemeMode::Light;
        app.ui.narrow_mix = true;
        for field in ["docking", "mix_docking"] {
            for invalid in [serde_json::json!({"layout":{"root":{"FutureLayout":{}}}}), serde_json::json!(false)] {
                let mut saved = serde_json::to_value(&app.ui).unwrap();
                saved[field] = invalid;
                assert!(serde_json::from_value::<soundcraft_ui_egui::UiState>(saved.clone()).is_err());
                let bytes = serde_json::to_vec(&saved).unwrap();
                std::fs::write(&path, &bytes).unwrap();
                let recovered = load_ui(&path).unwrap().unwrap();
                assert_eq!(recovered.theme, app.ui.theme);
                assert!(recovered.narrow_mix);
                soundcraft_ui_egui::docking::validate(&recovered.docking).unwrap();
                soundcraft_ui_egui::docking::validate_mix(&recovered.mix_docking).unwrap();
                let other = if field == "docking" { "mix_docking" } else { "docking" };
                assert_eq!(serde_json::to_value(&recovered).unwrap()[other], saved[other]);
                assert!(save_ui(&path, &recovered).is_err());
                assert_eq!(std::fs::read(&path).unwrap(), bytes);
            }
        }
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn settings_from_before_dock_columns_load_with_the_default_layouts() {
        let directory = std::env::temp_dir().join(format!("soundcraft-split-frame-prefs-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("ui.json");
        let split_frames = serde_json::json!({"layout": {"root": {"Split": {
            "axis": "Horizontal",
            "size": {"FixedFirst": 200.0},
            "first": {"Tabs": {"panels": ["tracks"], "active": 0}},
            "second": {"Tabs": {"panels": ["canvas"], "active": 0}}
        }}, "floating": []}});
        let ui = soundcraft_ui_egui::UiState { theme: soundcraft_ui_egui::theme::ThemeMode::Light, narrow_mix: true, ..Default::default() };
        let mut saved = serde_json::to_value(&ui).unwrap();
        let fields = saved.as_object_mut().unwrap();
        fields.remove("docking_version");
        fields.insert("docking".into(), split_frames.clone());
        fields.insert("mix_docking".into(), split_frames);
        std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
        let loaded = load_ui(&path).unwrap().unwrap();
        assert_eq!(loaded.docking, docking::edit_default());
        assert_eq!(loaded.mix_docking, docking::mix_default());
        assert_eq!(loaded.theme, soundcraft_ui_egui::theme::ThemeMode::Light);
        assert!(loaded.narrow_mix);
        save_ui(&path, &loaded).unwrap();
        let written: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(written["docking_version"], serde_json::json!(docking::LAYOUT_VERSION));
        std::fs::remove_dir_all(directory).unwrap();
    }

    /// Changes made after a start with a damaged file must still be there at the next start.
    #[test]
    fn settings_changed_after_a_damaged_file_are_kept_and_so_is_the_file() {
        use soundcraft_ui_egui::theme::ThemeMode;
        let directory = std::env::temp_dir().join(format!("soundcraft-aside-prefs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("ui.json");
        for (damage, kept) in [("{\"theme\":", "ui.json.unreadable"), ("no settings", "ui.json.unreadable.2")] {
            std::fs::write(&path, damage).unwrap();
            let mut first = start_ui(&path);
            assert!(first.notice.is_some_and(|notice| notice.contains(kept)));
            assert!(first.save);
            first.ui.theme = ThemeMode::Light;
            save_ui(&path, &first.ui).unwrap();
            let next = start_ui(&path);
            assert_eq!((next.ui.theme, next.notice), (ThemeMode::Light, None), "the change is kept, and the note comes once");
            assert_eq!(std::fs::read_to_string(directory.join(kept)).unwrap(), damage);
        }
        assert_eq!(std::fs::read_to_string(directory.join("ui.json.unreadable")).unwrap(), "{\"theme\":", "the earlier file is not replaced");
        std::fs::remove_dir_all(directory).unwrap();
    }

    /// A folder in the file's place stands for any file that doesn't open or read: its settings may be fine.
    #[test]
    fn settings_that_cannot_be_read_right_now_stay_and_are_not_written_over() {
        let directory = std::env::temp_dir().join(format!("soundcraft-busy-prefs-{}", std::process::id()));
        let path = directory.join("ui.json");
        std::fs::create_dir_all(&path).unwrap();
        let start = start_ui(&path);
        assert!(start.notice.is_some() && !start.save);
        assert!(path.is_dir(), "nothing is moved");
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn oversized_settings_are_rejected_and_preserved() {
        let directory = std::env::temp_dir().join(format!("soundcraft-bounded-prefs-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("ui.json");
        let bytes = vec![b' '; MAX_UI_BYTES as usize + 1];
        std::fs::write(&path, &bytes).unwrap();
        assert!(load_ui(&path).is_err());
        assert!(save_ui(&path, &soundcraft_ui_egui::UiState::default()).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn settings_cut_short_are_refused_and_preserved() {
        let directory = std::env::temp_dir().join(format!("soundcraft-cut-prefs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        let path = directory.join("ui.json");
        save_ui(&path, &soundcraft_ui_egui::UiState::default()).unwrap();
        let whole = std::fs::read(&path).unwrap();
        for n in (0..whole.len() - 1).step_by(whole.len() / 40) {
            std::fs::write(&path, &whole[..n]).unwrap();
            assert!(load_ui(&path).is_err(), "cut at {n}");
            assert!(save_ui(&path, &soundcraft_ui_egui::UiState::default()).is_err(), "cut at {n}");
            assert_eq!(std::fs::read(&path).unwrap(), &whole[..n], "what is left of the file is kept");
        }
        std::fs::remove_dir_all(directory).unwrap();
    }

    fn resolve(platform: Platform, vars: &[(&str, &str)]) -> Option<PathBuf> {
        config_dir_with(platform, |name| vars.iter().find_map(|(key, value)| (*key == name).then(|| OsString::from(value))), None, None)
    }

    #[test]
    fn config_override_wins_without_reading_user_profile() {
        for platform in [Platform::Mac, Platform::Windows, Platform::Other] {
            let actual = config_dir_with(
                platform,
                |name| {
                    assert_eq!(name, "SOUNDCRAFT_CONFIG_DIR");
                    Some(OsString::from("isolated/settings"))
                },
                None,
                None,
            );
            assert_eq!(actual, Some(PathBuf::from("isolated/settings")));
        }
    }

    #[test]
    fn config_empty_override_disables_profile_without_reading_defaults() {
        for platform in [Platform::Mac, Platform::Windows, Platform::Other] {
            assert_eq!(
                config_dir_with(
                    platform,
                    |name| {
                        assert_eq!(name, "SOUNDCRAFT_CONFIG_DIR");
                        Some(OsString::new())
                    },
                    None,
                    None
                ),
                None
            );
        }
    }

    #[test]
    fn config_unset_override_keeps_platform_defaults() {
        let vars = [("HOME", "/user"), ("APPDATA", "/roaming"), ("XDG_CONFIG_HOME", "/xdg")];
        assert_eq!(resolve(Platform::Mac, &vars), Some(PathBuf::from("/user/Library/Application Support/SoundCraft")));
        assert_eq!(resolve(Platform::Windows, &vars), Some(PathBuf::from("/roaming/SoundCraft")));
        assert_eq!(resolve(Platform::Other, &vars), Some(PathBuf::from("/xdg/soundcraft")));
        assert_eq!(resolve(Platform::Other, &[("HOME", "/user")]), Some(PathBuf::from("/user/.config/soundcraft")));
        for platform in [Platform::Mac, Platform::Windows, Platform::Other] {
            assert_eq!(resolve(platform, &[]), None);
        }
    }

    #[test]
    fn portable_txt_beside_the_exe_keeps_settings_next_to_it() {
        let exe = std::env::temp_dir().join(format!("soundcraft-portable-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&exe);
        std::fs::create_dir_all(&exe).unwrap();
        let vars = [("APPDATA", "/roaming")];
        assert_eq!(resolve_with_exe(&vars, &exe), Some(PathBuf::from("/roaming/SoundCraft")), "no marker: the profile");
        std::fs::write(exe.join("portable.txt"), b"").unwrap();
        assert_eq!(resolve_with_exe(&vars, &exe), Some(exe.join("SoundCraftData")));
        assert!(exe.join("SoundCraftData").is_dir());
        // The explicit override still wins.
        assert_eq!(resolve_with_exe(&[("SOUNDCRAFT_CONFIG_DIR", "/custom")], &exe), Some(PathBuf::from("/custom")));
        // A data folder that can't be made (a file is in the way) falls back to the profile.
        std::fs::remove_dir_all(exe.join("SoundCraftData")).unwrap();
        std::fs::write(exe.join("SoundCraftData"), b"").unwrap();
        assert_eq!(resolve_with_exe(&vars, &exe), Some(PathBuf::from("/roaming/SoundCraft")));
        std::fs::remove_dir_all(exe).unwrap();
    }

    fn resolve_with_exe(vars: &[(&str, &str)], exe: &Path) -> Option<PathBuf> {
        config_dir_with(Platform::Windows, |name| vars.iter().find_map(|(key, value)| (*key == name).then(|| OsString::from(value))), Some(exe), None)
    }

    #[test]
    fn a_validated_nightly_profile_replaces_every_settings_root() {
        let nightly = PathBuf::from("/launcher/profiles/soundcraft");
        let vars = [("SOUNDCRAFT_CONFIG_DIR", "/custom"), ("HOME", "/user"), ("APPDATA", "/roaming"), ("XDG_CONFIG_HOME", "/xdg")];
        for platform in [Platform::Mac, Platform::Windows, Platform::Other] {
            let dir = config_dir_with(
                platform,
                |name| vars.iter().find_map(|(key, value)| (*key == name).then(|| OsString::from(value))),
                None,
                Some(&nightly),
            );
            assert_eq!(dir, Some(nightly.clone()), "the profile wins over the variable and the platform default");
        }
        // Even an empty override variable cannot take the Nightly settings folder away.
        let dir = config_dir_with(Platform::Other, |_| Some(OsString::new()), None, Some(&nightly));
        assert_eq!(dir, Some(nightly.clone()));
    }

    #[test]
    fn the_stable_channel_keeps_its_own_resolution() {
        let vars = [("XDG_CONFIG_HOME", "/xdg")];
        let dir =
            config_dir_with(Platform::Other, |name| vars.iter().find_map(|(key, value)| (*key == name).then(|| OsString::from(value))), None, None);
        assert_eq!(dir, Some(PathBuf::from("/xdg/soundcraft")));
    }

    #[cfg(unix)]
    #[test]
    fn config_override_preserves_non_unicode_paths() {
        use std::os::unix::ffi::OsStringExt as _;
        let value = OsString::from_vec(b"isolated/\xff".to_vec());
        assert_eq!(config_dir_with(Platform::Mac, |_| Some(value.clone()), None, None), Some(PathBuf::from(value)));
    }
}
