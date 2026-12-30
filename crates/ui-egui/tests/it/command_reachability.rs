//! Every user-facing engine command must be reachable from the GUI: through a menu, a shortcut,
//! or a widget that names it in `src/`. Commands that only work from the control channel / CLI /
//! MCP left users stuck (#282: `midi.new_clip` had no UI path, so an empty instrument track could
//! never get a MIDI clip).

use soundcraft_engine::{catalog, cmd::command_specs};
use soundcraft_ui_egui::menus::{self, MenuNode, NOT_IMPLEMENTED};
use std::collections::HashSet;
use std::path::Path;

/// Known gaps: commands with no menu, shortcut or literal reference in the UI source today.
/// Give each one a UI path and remove it from this list; don't add to it.
const KNOWN_UNREACHED: &[&str] = &[
    // Writes a given value. The window writes the value a control has (Write to Current).
    "automation.write_range",
    "edit.paste_clip_effects",
    "edit.paste_clip_gain",
    "event.midi_note",
    "file.bounce_stems",
    "mix.clear_mutes",
    "mix.insert_move",
    "mix.phase_invert",
    "mix.send_surround_pan",
    "setup.reset_edit_state",
    "track.load_preset",
    "track.pin",
    "track.trim_automation_write",
    "transport.pause",
    "transport.status",
    "video.offset",
];

fn ui_source() -> String {
    fn walk(dir: &Path, out: &mut String) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let p = entry.unwrap().path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().is_some_and(|e| e == "rs") {
                out.push_str(&std::fs::read_to_string(&p).unwrap());
            }
        }
    }
    let mut s = String::new();
    walk(&Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut s);
    s
}

/// Command ids behind the leaves of the menu bar actually built by the app. A spec's own `menu`
/// field is not enough: the bar is built from the catalog, so an off-catalog path never shows.
fn menu_commands() -> HashSet<String> {
    fn walk(nodes: &[MenuNode], extra: &[(&str, &str)], out: &mut HashSet<String>) {
        for n in nodes {
            if n.children.is_empty() {
                out.extend(catalog::implemented_by(&n.path, extra));
            }
            walk(&n.children, extra, out);
        }
    }
    let mut out = HashSet::new();
    walk(&menus::tree(), &menus::ui_aliases(), &mut out);
    out
}

#[test]
fn every_command_has_a_ui_path() {
    let src = ui_source();
    let in_menus = menu_commands();
    let app = soundcraft_ui_egui::SoundApp::new(soundcraft_engine::Engine::default(), None, soundcraft_ui_egui::Services::default());
    let mut unreached = Vec::new();
    let mut stale = Vec::new();
    for c in command_specs() {
        // Queries and view-only commands are for agents / the UI's own reads.
        if !c.journal || c.view {
            continue;
        }
        // The UI source names these ids in its own `NOT_IMPLEMENTED` list, so only the menus, where
        // they are disabled, and shortcuts are checked here; Search is checked in `palette`.
        if NOT_IMPLEMENTED.iter().any(|(id, _)| *id == c.id) {
            assert!(!menus::item_state(&app, "", Some(c.id)).0 && c.shortcut.is_none(), "{} isn't implemented, but the GUI offers it", c.id);
            continue;
        }
        let reached = in_menus.contains(c.id) || c.shortcut.is_some() || src.contains(&format!("\"{}\"", c.id));
        let known = KNOWN_UNREACHED.contains(&c.id);
        if !reached && !known {
            unreached.push(c.id);
        } else if reached && known {
            stale.push(c.id);
        }
    }
    assert!(unreached.is_empty(), "commands with no menu, shortcut or UI reference: {unreached:?}");
    assert!(stale.is_empty(), "now reachable, remove from KNOWN_UNREACHED: {stale:?}");
}

#[test]
fn playback_engine_menu_opens_the_window_instead_of_running_the_command() {
    let extra = menus::ui_aliases();
    assert_eq!(catalog::implemented_by("Setup > Playback Engine...", &extra).as_deref(), Some("window.playback_engine"));
    assert_eq!(catalog::implemented_by("Setup > Hardware...", &extra).as_deref(), Some("window.playback_engine"));
}

/// Each ruler has a menu item of its own that shows it and hides it again.
#[test]
fn every_ruler_can_be_shown_and_hidden_from_the_view_menu() {
    fn leaves(nodes: &[MenuNode], out: &mut Vec<String>) {
        for n in nodes {
            if n.children.is_empty() && n.path.starts_with("View > Rulers > ") {
                out.push(n.path.clone());
            }
            leaves(&n.children, out);
        }
    }
    let mut paths = Vec::new();
    leaves(&menus::tree(), &mut paths);
    let mut app = soundcraft_ui_egui::SoundApp::new(soundcraft_engine::Engine::default(), None, soundcraft_ui_egui::Services::default());
    app.run("view.ruler_all", serde_json::json!({})).unwrap();
    let mut left = app.engine.session().edit.rulers.clone();
    for path in &paths {
        let id = menus::command_for_path(path, &menus::ui_aliases()).unwrap();
        app.engine.session_mut().edit.rulers.clear();
        menus::invoke_menu(&mut app, &id, path);
        if let [ruler] = app.engine.session().edit.rulers.clone().as_slice() {
            menus::invoke_menu(&mut app, &id, path);
            if app.engine.session().edit.rulers.is_empty() {
                left.retain(|r| r != ruler);
            }
        }
    }
    assert!(left.is_empty(), "no menu item for {left:?}");
    // The submenu's own path switches its ruler too, for scripts that already use it.
    for (path, expected) in [("View > Rulers > Tempo", "tempo"), ("View > Rulers > Key Signature", "key")] {
        app.engine.session_mut().edit.rulers.clear();
        menus::invoke_menu(&mut app, "view.ruler", path);
        assert_eq!(app.engine.session().edit.rulers.as_slice(), [expected], "{path}");
    }
}

#[test]
fn get_info_opens_the_session_info_window() {
    let mut app = soundcraft_ui_egui::SoundApp::new(soundcraft_engine::Engine::default(), None, soundcraft_ui_egui::Services::default());
    let path = "File > Get Info...";
    let id = menus::command_for_path(path, &menus::ui_aliases()).unwrap();
    menus::invoke_menu(&mut app, &id, path);
    assert!(app.ui.show_session_info);
    app.ui.show_session_info = false;
    assert!(menus::invoke_shortcut_dialog(&mut app, &id), "a key given to it does the same");
    assert!(app.ui.show_session_info);
}

#[test]
fn new_midi_clip_is_in_the_clip_menu() {
    let extra = menus::ui_aliases();
    assert_eq!(catalog::implemented_by("Clip > New MIDI Clip", &extra).as_deref(), Some("midi.new_clip"));
    assert!(menu_commands().contains("midi.new_clip"));
    let tree = menus::tree();
    let clip = tree.iter().find(|n| n.label == "Clip").unwrap();
    assert_eq!(clip.children[0].label, "New MIDI Clip", "creates rather than edits, so it comes first");
}

#[test]
fn room_tone_follows_strip_silence_in_the_edit_menu() {
    let extra = menus::ui_aliases();
    for (label, id) in
        [("Set Room Tone", "edit.room_tone_set"), ("Fill Gaps with Room Tone", "edit.room_tone_fill"), ("Clear Room Tone", "edit.room_tone_clear")]
    {
        assert_eq!(catalog::implemented_by(&format!("Edit > Room Tone > {label}"), &extra).as_deref(), Some(id));
        assert!(menu_commands().contains(id), "{id}");
    }
    let tree = menus::tree();
    let edit = tree.iter().find(|n| n.label == "Edit").unwrap();
    let labels: Vec<&str> = edit.children.iter().map(|n| n.label.as_str()).collect();
    let at = labels.iter().position(|l| *l == "Strip Silence").unwrap();
    assert_eq!(labels.get(at + 1), Some(&"Room Tone"));
}

#[test]
fn remove_sync_point_follows_identify_and_is_greyed_out_without_a_point() {
    let tree = menus::tree();
    let clip = tree.iter().find(|n| n.label == "Clip").unwrap();
    let labels: Vec<&str> = clip.children.iter().map(|n| n.label.as_str()).collect();
    let at = labels.iter().position(|l| *l == "Identify Sync Point").unwrap();
    assert_eq!(labels.get(at + 1), Some(&"Remove Sync Point"));
    let path = &clip.children[at + 1].path;
    let id = menus::command_for_path(path, &menus::ui_aliases());
    assert_eq!(id.as_deref(), Some("clip.remove_sync_point"));

    let mut app = soundcraft_ui_egui::SoundApp::new(soundcraft_engine::demo::demo_engine(), None, soundcraft_ui_egui::Services::default());
    app.engine.execute("edit.select", &serde_json::json!({"tracks": ["Kick"], "start": {"seconds": 12.0}})).unwrap();
    assert!(!menus::item_state(&app, path, id.as_deref()).0, "the selected Kick clip has no sync point yet");
    app.engine.execute("clip.identify_sync_point", &serde_json::json!({})).unwrap();
    assert!(menus::item_state(&app, path, id.as_deref()).0);
}

#[test]
fn preferences_is_greyed_out_while_unsaved_work_is_offered() {
    let mut app = soundcraft_ui_egui::SoundApp::new(soundcraft_engine::demo::demo_engine(), None, soundcraft_ui_egui::Services::default());
    let preferences = |app: &soundcraft_ui_egui::SoundApp| menus::item_state(app, "Setup > Preferences...", Some("setup.preferences")).0;
    assert!(preferences(&app));
    let dir = tempfile::tempdir().unwrap();
    let writer = soundcraft_engine::autosave::Autosaver::new(dir.path().to_path_buf());
    writer.write(app.engine.session_arc(), None, None);
    writer.close(true);
    writer.flush().unwrap();
    drop(writer);
    app.leftovers.extend(soundcraft_engine::autosave::leftovers(dir.path()));
    assert_eq!(app.leftovers.len(), 1);
    assert!(!preferences(&app), "Recover Unsaved Work is modal");
}

#[test]
fn preferences_is_greyed_out_while_a_framework_dialog_is_open() {
    let mut app = soundcraft_ui_egui::SoundApp::new(soundcraft_engine::demo::demo_engine(), None, soundcraft_ui_egui::Services::default());
    let preferences = |app: &soundcraft_ui_egui::SoundApp| menus::item_state(app, "Setup > Preferences...", Some("setup.preferences")).0;
    assert!(preferences(&app));
    app.framework_dialogs.open(craft_update::stack_dialogs::UpdateCheckDialog::new("0.0.0"));
    assert!(!preferences(&app), "the update check's dialog is modal");
}

#[test]
fn monitor_input_on_record_enabled_tracks_follows_low_latency_monitoring_and_shows_its_state() {
    let id = "options.monitor_record_enabled_input";
    assert!(menu_commands().contains(id), "the option is a leaf of the Options menu, not only a literal in the UI source");
    let tree = menus::tree();
    let options = tree.iter().find(|n| n.label == "Options").unwrap();
    let labels: Vec<&str> = options.children.iter().map(|n| n.label.as_str()).collect();
    let at = labels.iter().position(|l| *l == "Low Latency Monitoring").unwrap();
    assert_eq!(labels.get(at + 1), Some(&"Monitor Input on Record-Enabled Tracks"));
    let path = &options.children[at + 1].path;
    assert_eq!(menus::command_for_path(path, &menus::ui_aliases()).as_deref(), Some(id));

    let mut app = soundcraft_ui_egui::SoundApp::new(soundcraft_engine::demo::demo_engine(), None, soundcraft_ui_egui::Services::default());
    let (enabled, checked) = menus::item_state(&app, path, Some(id));
    assert!(enabled);
    assert!(!checked, "off by default");
    app.engine.execute(id, &serde_json::json!({})).unwrap();
    assert!(menus::item_state(&app, path, Some(id)).1, "the check mark follows the option");
}

#[test]
fn clip_mute_actions_are_distinct_in_the_edit_menu() {
    let extra = menus::ui_aliases();
    let tree = menus::tree();
    let edit = tree.iter().find(|n| n.label == "Edit").unwrap();
    for (label, id) in [("Mute", "edit.mute_clips"), ("Invert Clip Mute", "edit.invert_clip_mute")] {
        let leaf = edit.children.iter().find(|n| n.label == label).unwrap();
        assert_eq!(menus::command_for_path(&leaf.path, &extra).as_deref(), Some(id));
    }
}
