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

/// Read bounded settings, recovering unreadable docking metadata independently of other settings.
pub fn load_ui(path: &std::path::Path) -> Result<Option<soundcraft_ui_egui::UiState>, String> {
    read_ui(path, true)
}

fn read_ui(path: &std::path::Path, recover_docking: bool) -> Result<Option<soundcraft_ui_egui::UiState>, String> {
    use std::io::Read as _;
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("Settings could not be read: {error}")),
    };
    let mut bytes = Vec::new();
    file.take(MAX_UI_BYTES + 1).read_to_end(&mut bytes).map_err(|error| format!("Settings could not be read: {error}"))?;
    if bytes.len() as u64 > MAX_UI_BYTES {
        return Err("Settings file exceeds the 4 MiB limit".into());
    }
    let mut saved: serde_json::Value = serde_json::from_slice(&bytes).map_err(|error| format!("Settings could not be restored: {error}"))?;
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
    // A number too large for an `f32` is read as infinity and saved as `null`, which the next start can't read: drop
    // that setting, so it falls back to its default and the rest is kept.
    if let Some(fields) = saved.as_object_mut() {
        fields.retain(|_, value| !overflows(value));
    }
    let mut state: soundcraft_ui_egui::UiState = serde_json::from_value(saved).map_err(|error| format!("Settings could not be restored: {error}"))?;
    // A position this far out can't be shown (the same limit the Preferences window uses).
    let limit = soundcraft_ui_egui::preferences::MAX_WINDOW_POSITION;
    state.preferences_window_pos = state.preferences_window_pos.filter(|pos| pos.iter().all(|v| v.abs() < limit));
    docking::validate(&state.docking)?;
    docking::validate_mix(&state.mix_docking)?;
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

const MAX_UI_BYTES: u64 = 4 * 1024 * 1024;

/// Write settings atomically. Preserve an unreadable or malformed existing file for recovery.
pub fn save_ui(path: &std::path::Path, ui: &soundcraft_ui_egui::UiState) -> Result<(), String> {
    use std::io::Write as _;
    // Loading can recover a future layout for this session, but saving must preserve its source.
    read_ui(path, false)?;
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
    let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(|error| error.to_string())?.as_nanos();
    let temporary = path.with_extension(format!("json.{}.{nonce}.tmp", std::process::id()));
    let mut file =
        std::fs::OpenOptions::new().write(true).create_new(true).open(&temporary).map_err(|error| format!("Settings could not be saved: {error}"))?;
    let written = (|| -> std::io::Result<()> {
        file.write_all(&bytes)?;
        file.sync_all()?;
        std::fs::rename(&temporary, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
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
