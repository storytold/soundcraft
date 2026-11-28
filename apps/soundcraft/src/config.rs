//! Per-user settings and automation profile directories.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use soundcraft_ui_egui::docking;

/// Portable mode (#268): this file beside the executable keeps settings, autosaves, presets and
/// logs in [`PORTABLE_DATA_DIR`] next to it instead of the user profile.
pub(crate) const PORTABLE_MARKER: &str = "portable.txt";
pub(crate) const PORTABLE_DATA_DIR: &str = "SoundCraftData";

/// The portable marker in `dir`, if it is a regular file (never a link or a directory).
pub(crate) fn portable_marker(dir: &std::path::Path) -> Option<std::path::PathBuf> {
    let marker = dir.join(PORTABLE_MARKER);
    std::fs::symlink_metadata(&marker).ok().filter(|m| m.file_type().is_file()).map(|_| marker)
}

#[derive(Clone, Copy)]
enum Platform {
    Mac,
    Windows,
    Other,
}

/// SoundCraft's settings folder, resolved from the variable lookup `get` (see `Env::from_lookup`).
/// A nonempty `$SOUNDCRAFT_CONFIG_DIR` overrides the platform default and is the complete
/// directory; no application-name suffix is appended. An explicitly empty value means no settings
/// folder instead of a fallback to a personal profile (the documented exception to RFC-0012 rule
/// 1.7). Otherwise `portable.txt` beside the executable selects `<exe dir>/SoundCraftData`, when
/// that folder can be written (a read-only medium falls back to the platform default).
pub fn resolve_config_dir(get: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let platform = if cfg!(target_os = "macos") {
        Platform::Mac
    } else if cfg!(windows) {
        Platform::Windows
    } else {
        Platform::Other
    };
    let exe = std::env::current_exe().ok();
    // The one place a validated Nightly profile replaces every data root: ui.json, Autosave/,
    // Presets/ and logs/ all hang off this folder, before any of them is first used.
    config_dir_with(platform, get, exe.as_deref().and_then(Path::parent), crate::launch_profile::current().root())
}

fn config_dir_with(platform: Platform, env: impl Fn(&str) -> Option<OsString>, exe_dir: Option<&Path>, nightly: Option<&Path>) -> Option<PathBuf> {
    // The compiled Nightly flavor cannot run without a profile (`build_flavor::require_profile`),
    // so this is the complete settings folder and never falls back to Stable data.
    if let Some(root) = nightly {
        return Some(root.to_path_buf());
    }
    if let Some(dir) = env(crate::env::CONFIG_DIR) {
        return (!dir.is_empty()).then(|| PathBuf::from(dir));
    }
    if let Some(exe_dir) = exe_dir.filter(|d| d.join(PORTABLE_MARKER).is_file()) {
        let data = exe_dir.join(PORTABLE_DATA_DIR);
        match writable(&data) {
            Ok(()) => return Some(data),
            Err(e) => log::warn!("portable mode: {} can't be written ({e}); using the user profile instead", data.display()),
        }
    }
    match platform {
        Platform::Mac => env("HOME").map(|h| PathBuf::from(h).join("Library/Application Support/SoundCraft")),
        Platform::Windows => env("APPDATA").map(|a| PathBuf::from(a).join("SoundCraft")),
        Platform::Other => {
            env("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| env("HOME").map(|h| PathBuf::from(h).join(".config"))).map(|c| c.join("soundcraft"))
        }
    }
}

/// Create `dir` if needed and prove a file can be written in it. The Nightly profile validator
/// injects this same exclusive probe.
///
/// The probe never replaces an existing entry: `create_new` cannot truncate one, and a name that is
/// already taken (an interrupted run, or a file someone else made) is left untouched while the next
/// name is tried. Only a file this call created is removed again.
pub(crate) fn writable(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    for attempt in 0..8u32 {
        let probe = dir.join(format!(".write-test-{}-{attempt}", std::process::id()));
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&probe) {
            Ok(file) => {
                drop(file);
                return std::fs::remove_file(probe);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "no free write-probe name"))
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
    let mut resets = Vec::new();
    if let Some(fields) = saved.as_object_mut() {
        recover_sync_settings(fields, &mut resets);
    }
    let mut state: soundcraft_ui_egui::UiState = serde_json::from_value(saved).map_err(|error| format!("Settings could not be restored: {error}"))?;
    docking::validate(&state.docking)?;
    docking::validate_mix(&state.mix_docking)?;
    if !resets.is_empty() {
        let label = state.language.text("A MIDI sync setting could not be read and was reset");
        state.status = format!("{label}: {}", resets.join(", "));
    }
    Ok(Some(state))
}

/// Drop only invalid workstation synchronization fields. Serde defaults fill each removed
/// field, leaving unrelated preferences and other members of the same port intact.
fn recover_sync_settings(fields: &mut serde_json::Map<String, serde_json::Value>, resets: &mut Vec<String>) {
    use serde_json::Value;
    use soundcraft_ui_egui::midi_sync::{Compensation, MAX_SAVED_SYNC_PORTS, MAX_SYNC_PORTS, MidiSyncPort, valid_port, valid_saved_offset};

    reset_invalid(fields, "gen_mtc", "gen_mtc", Value::is_boolean, resets);
    for port in ["mtc_input_port", "mtc_output_port", "clock_follow_input"] {
        reset_invalid(fields, port, port, |v| v.is_null() || v.as_str().is_some_and(valid_port), resets);
    }
    reset_invalid(fields, "clock_follow_stop_on_loss", "clock_follow_stop_on_loss", Value::is_boolean, resets);
    reset_invalid(fields, "clock_follow_input_offsets", "clock_follow_input_offsets", Value::is_object, resets);
    if let Some(offsets) = fields.get_mut("clock_follow_input_offsets").and_then(Value::as_object_mut) {
        let mut kept = 0;
        offsets.retain(|name, value| {
            if kept == MAX_SYNC_PORTS || !valid_port(name) || !value.as_i64().is_some_and(valid_saved_offset) {
                record_reset(resets, &format!("clock_follow_input_offsets.{name}"));
                return false;
            }
            kept += 1;
            true
        });
    }
    reset_invalid(fields, "midi_sync", "midi_sync", Value::is_object, resets);
    let mtc_output_port = fields.get("mtc_output_port").and_then(Value::as_str).map(str::to_owned);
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
            if !valid_port(name) || kept == MAX_SAVED_SYNC_PORTS {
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
                    .is_ok_and(|port| valid_saved_offset(port.out_offset_samples) && valid_saved_offset(port.in_offset_samples));
                if !valid {
                    record_reset(resets, &format!("midi_sync.ports.{name}.{key}"));
                }
                valid
            });
            // Keep the canonical output calibration if the file also contains its legacy alias.
            if port.contains_key("out_offset_samples") && port.remove("offset_samples").is_some() {
                record_reset(resets, &format!("midi_sync.ports.{name}.offset_samples"));
            }
            true
        });
    }
    // Bindings for retained routes come first, so unused entries cannot crowd out a route's
    // saved physical identity. Unused bindings keep only the remaining slots.
    // A zero-offset MTC-only destination has an identity without occupying a calibration slot.
    let mut routed: std::collections::BTreeSet<String> =
        sync.get("ports").and_then(Value::as_object).map(|ports| ports.keys().cloned().collect()).unwrap_or_default();
    routed.extend(mtc_output_port);
    reset_invalid(sync, "port_ids", "midi_sync.port_ids", Value::is_object, resets);
    let binding_limit = sync.get("ports").and_then(Value::as_object).map_or(MAX_SYNC_PORTS, |ports| ports.len().max(MAX_SYNC_PORTS));
    if let Some(ids) = sync.get_mut("port_ids").and_then(Value::as_object_mut) {
        let valid = |name: &str, value: &Value| valid_port(name) && value.as_str().is_some_and(valid_port);
        let bound = ids.iter().filter(|(name, value)| routed.contains(*name) && valid(name, value)).count();
        let mut spare = binding_limit.saturating_sub(bound);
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
pub fn save_ui(path: &std::path::Path, ui: &soundcraft_ui_egui::UiState) -> Result<(), String> {
    use std::io::Write as _;
    // Loading can recover a future layout for this session, but saving must preserve its source.
    read_ui(path, false)?;
    docking::validate(&ui.docking)?;
    docking::validate_mix(&ui.mix_docking)?;
    let mut saved = ui.clone();
    saved.plugin_windows.clear();
    saved.status.clear();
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
        assert_eq!(ui.midi_sync.ports["Keys"].out_offset_samples, 0);
        assert_eq!(ui.midi_sync.ports["Rack"].out_offset_samples, -42);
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
    fn midi_sync_pref_reload_keeps_the_uncalibrated_mtc_only_identity_beyond_256_calibrations() {
        use soundcraft_ui_egui::midi_sync::{MAX_SYNC_PORTS, MidiSyncPort};
        let path = std::env::temp_dir().join(format!("soundcraft-mtc-only-id-{}.json", std::process::id()));
        let mut ui = soundcraft_ui_egui::UiState::default();
        for i in 0..MAX_SYNC_PORTS {
            let name = format!("Port {i}");
            ui.midi_sync.ports.insert(name.clone(), MidiSyncPort { out_offset_samples: 1, ..Default::default() });
            ui.midi_sync.port_ids.insert(name, format!("physical-{i}"));
        }
        ui.mtc_output_port = Some("Z-last".into());
        ui.midi_sync.port_ids.insert("Z-last".into(), "mtc-only-id".into());
        save_ui(&path, &ui).unwrap();
        let reopened = load_ui(&path).unwrap().unwrap();
        assert_eq!(reopened.mtc_output_port, ui.mtc_output_port);
        assert_eq!(reopened.midi_sync, ui.midi_sync);
        assert!(reopened.status.is_empty());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn midi_sync_pref_reload_preserves_the_full_migrated_input_and_output_union() {
        use soundcraft_ui_egui::midi_sync::{MAX_SYNC_PORTS, MidiSyncPort};
        let path = std::env::temp_dir().join(format!("soundcraft-calibration-union-{}.json", std::process::id()));
        let mut ui = soundcraft_ui_egui::UiState::default();
        for i in 0..MAX_SYNC_PORTS {
            // Older versions allowed a full list independently in each direction.
            let input = format!("A Input {i}");
            let output = format!("Z Output {i}");
            ui.midi_sync.ports.insert(input.clone(), MidiSyncPort { in_offset_samples: -20, ..Default::default() });
            ui.midi_sync.ports.insert(output.clone(), MidiSyncPort { enabled: true, out_offset_samples: 40, ..Default::default() });
            ui.midi_sync.port_ids.insert(output, format!("physical-out-{i}"));
            // A former input may subsequently be used for output without growing the union.
            if i == 0 {
                ui.midi_sync.ports.get_mut(&input).unwrap().enabled = true;
                ui.midi_sync.port_ids.insert(input, "another-output".into());
            }
        }
        ui.mtc_output_port = Some("ZZ MTC only".into());
        ui.midi_sync.port_ids.insert("ZZ MTC only".into(), "generator".into());
        save_ui(&path, &ui).unwrap();
        let reopened = load_ui(&path).unwrap().unwrap();
        assert_eq!(reopened.midi_sync, ui.midi_sync);
        assert_eq!(reopened.mtc_output_port, ui.mtc_output_port);
        assert!(reopened.status.is_empty());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn mtc_bad_workstation_fields_recover_independently_and_report_each_bad_value() {
        let path = std::env::temp_dir().join(format!("soundcraft-mtc-pref-recovery-{}.json", std::process::id()));
        for (field, bad) in
            [("gen_mtc", serde_json::json!("on")), ("mtc_input_port", serde_json::json!("  ")), ("mtc_output_port", serde_json::json!(5))]
        {
            let mut saved = serde_json::json!({"gen_mtc":true,"mtc_input_port":"Reader","mtc_output_port":"Generator","midi_sync":{"enabled":true}});
            saved[field] = bad;
            std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
            let restored = load_ui(&path).unwrap().unwrap();
            assert!(restored.midi_sync.enabled);
            assert_eq!(restored.gen_mtc, field != "gen_mtc");
            assert_eq!(restored.mtc_input_port.as_deref(), (field != "mtc_input_port").then_some("Reader"));
            assert_eq!(restored.mtc_output_port.as_deref(), (field != "mtc_output_port").then_some("Generator"));
            assert!(restored.status.contains(field), "{}", restored.status);
        }
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn bad_clock_follow_prefs_reset_only_the_invalid_leaf_and_keep_workstation_settings() {
        let path = std::env::temp_dir().join(format!("soundcraft-clock-follow-pref-{}.json", std::process::id()));
        for (field, invalid) in [
            ("clock_follow_stop_on_loss", serde_json::json!(7)),
            ("clock_follow_input", serde_json::json!(" ")),
            ("clock_follow_input_offsets", serde_json::json!({"DIN":"bad","Keys":120})),
        ] {
            let mut stored = serde_json::json!({"gen_mtc":true,"clock_follow_input":"DIN","clock_follow_stop_on_loss":true,"clock_follow_input_offsets":{"DIN":360,"Keys":120}});
            stored[field] = invalid;
            std::fs::write(&path, serde_json::to_vec(&stored).unwrap()).unwrap();
            let ui = load_ui(&path).unwrap().unwrap();
            assert!(ui.gen_mtc);
            assert_eq!(ui.clock_follow_input.as_deref(), (field != "clock_follow_input").then_some("DIN"));
            assert_eq!(ui.clock_follow_stop_on_loss, field != "clock_follow_stop_on_loss");
            assert_eq!(ui.clock_follow_input_offsets["Keys"], 120);
            assert_eq!(ui.clock_follow_input_offsets.get("DIN").copied(), (field != "clock_follow_input_offsets").then_some(360));
            assert!(ui.status.contains(field), "{}", ui.status);
        }
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn input_and_output_port_calibrations_recover_without_erasing_each_other() {
        let mut fields = serde_json::json!({"midi_sync":{"ports":{
            "Stage": {"in_offset_samples":64, "out_offset_samples":-128, "offset_samples":99},
            "Keys": {"in_offset_samples":"bad", "out_offset_samples":-48},
            "Rack": {"out_offset_samples":true, "offset_samples":-11, "in_offset_samples":24}
        }}});
        let mut resets = Vec::new();
        recover_sync_settings(fields.as_object_mut().unwrap(), &mut resets);
        let sync: soundcraft_ui_egui::midi_sync::MidiSync = serde_json::from_value(fields["midi_sync"].clone()).unwrap();
        let offset = |name: &str| (sync.ports[name].in_offset_samples, sync.ports[name].out_offset_samples);
        assert_eq!((offset("Stage"), offset("Keys"), offset("Rack")), ((64, -128), (0, -48), (24, -11)));
        assert_eq!(resets.len(), 3);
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
