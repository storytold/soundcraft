//! The Plugin Manager: what it reads, when, and where its results and warnings go.
use egui::vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp, plugin_manager};

/// A scan anywhere in this binary tells every open Manager and Browser to read again. Even with the same
/// matches, that read can replace an action's announcement with the count. Only scans need exclusive access.
static HOSTS: std::sync::RwLock<()> = std::sync::RwLock::new(());

pub(crate) fn stable_hosts() -> std::sync::RwLockReadGuard<'static, ()> {
    HOSTS.read().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Includes installing a fixture and looking up a hosted plugin before the first scan.
/// The scans leave out the machine's installed plugins.
pub(crate) fn scanning_hosts() -> std::sync::RwLockWriteGuard<'static, ()> {
    let hosts = HOSTS.write().unwrap_or_else(std::sync::PoisonError::into_inner);
    soundcraft_clap_host::set_system_folders(false);
    soundcraft_vst3_host::set_system_folders(false);
    hosts
}

fn harness(app: SoundApp) -> Harness<'static, SoundApp> {
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    h.run_steps(3);
    h
}

fn opened(engine: soundcraft_engine::Engine) -> Harness<'static, SoundApp> {
    let mut h = harness(SoundApp::new(engine, None, Services::default()));
    h.state_mut().run("window.plugins", json!({})).unwrap();
    h.run_steps(4);
    h
}

#[test]
fn it_opens_with_the_search_focused_and_reads_the_list_once() {
    let _hosts = stable_hosts();
    let mut h = opened(soundcraft_engine::Engine::default());
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(plugin_manager::search_id()));
    let before = h.state().plugin_manager.lists_read();
    assert!(before > 0);
    h.run_steps(20);
    assert_eq!(h.state().plugin_manager.lists_read(), before, "an idle window doesn't ask the engine again");
}

#[test]
fn engine_warnings_show_in_the_window_and_the_status_line() {
    let _hosts = stable_hosts();
    let dir = std::env::temp_dir().join(format!("sc-plugin-manager-warn-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("plugins.json"), b"{ not json").unwrap();
    let mut engine = soundcraft_engine::Engine::default();
    engine.set_settings_dir(&dir);
    let h = opened(engine);
    assert!(h.state().ui.status.contains("plugin favorites not read"), "{}", h.state().ui.status);
    assert!(h.state().plugin_manager.note.contains("plugin favorites not read"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn hiding_a_plugin_puts_the_result_in_the_status_line_too() {
    let _hosts = stable_hosts();
    let mut h = opened(soundcraft_engine::Engine::default());
    h.state_mut().ui.status = "an older result".into();
    let name = soundcraft_dsp::plugins().iter().find(|p| !p.is_instrument).unwrap().name;
    // The one row the search leaves, so it is drawn.
    h.state_mut().plugin_manager.search = name.to_string();
    h.run_steps(3);
    h.get_by_role_and_label(egui::accesskit::Role::CheckBox, &format!("Hide {name}")).click();
    h.run_steps(4);
    let note = h.state().plugin_manager.note.clone();
    assert_eq!(h.state().ui.status, format!("{name} hidden"), "the status line has the result, not an older one");
    // The live region says the result, then how many rows match after it.
    assert!(note.starts_with(&h.state().ui.status) && note.ends_with("1 match"), "{note}");
}

#[test]
fn reopening_by_docking_reads_the_list_again() {
    let _hosts = stable_hosts();
    let mut h = opened(soundcraft_engine::Engine::default());
    h.state_mut().run("ui.dock", json!({"operation": "close", "panel": "plugins"})).unwrap();
    h.run_steps(3);
    assert!(!h.state().ui.show_plugins);
    let before = h.state().plugin_manager.lists_read();
    h.state_mut().run("ui.dock", json!({"operation": "open", "panel": "plugins"})).unwrap();
    h.run_steps(4);
    assert!(h.state().plugin_manager.lists_read() > before, "marks changed while it was closed are read");
}

#[test]
fn a_search_announces_how_many_match() {
    let mut h = opened(soundcraft_engine::Engine::default());
    h.event(egui::Event::Text("zzzzqq".into()));
    h.run_steps(3);
    assert!(h.state().plugin_manager.note.contains("No plugins match"), "{}", h.state().plugin_manager.note);
    let name = soundcraft_dsp::plugins().iter().find(|p| !p.is_instrument).unwrap().name;
    for _ in 0..6 {
        h.key_press(egui::Key::Backspace);
    }
    h.event(egui::Event::Text(name.into()));
    h.run_steps(3);
    assert!(
        h.state().plugin_manager.note.contains("match") && !h.state().plugin_manager.note.contains("No plugins"),
        "{}",
        h.state().plugin_manager.note
    );
}

#[test]
fn a_plugin_command_from_elsewhere_shows_without_reopening() {
    let _hosts = stable_hosts();
    let mut h = opened(soundcraft_engine::Engine::default());
    let name = soundcraft_dsp::plugins().iter().find(|p| !p.is_instrument).unwrap();
    let before = h.state().plugin_manager.lists_read();
    // As an agent would, through the control channel: not through the window.
    h.state_mut().engine.execute("plugins.set_hidden", &json!({"plugin": name.id, "value": true})).unwrap();
    h.run_steps(3);
    assert!(h.state().plugin_manager.lists_read() > before, "the window read the list again");
    h.run_steps(10);
    let again = h.state().plugin_manager.lists_read();
    h.run_steps(10);
    assert_eq!(h.state().plugin_manager.lists_read(), again, "and then stays idle");
}

#[test]
fn a_scan_run_elsewhere_shows_in_the_open_window() {
    let _hosts = scanning_hosts();
    let mut h = opened(soundcraft_engine::Engine::default());
    h.run_steps(10);
    let before = h.state().plugin_manager.lists_read();
    // As the insert menu's background scan does: the host's list changes, and no `plugins.*` command runs.
    let dir = std::env::temp_dir().join(format!("sc-manager-host-scan-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("Broken.clap"), b"not a plugin").unwrap();
    soundcraft_clap_host::add_search_dir(&dir);
    h.run_steps(3);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(h.state().plugin_manager.lists_read() > before, "the window read the list again");
    let again = h.state().plugin_manager.lists_read();
    h.run_steps(10);
    assert_eq!(h.state().plugin_manager.lists_read(), again, "and then stays idle");
}

#[test]
fn a_rescan_from_elsewhere_that_finds_the_same_counts_shows_in_the_open_window() {
    let _hosts = scanning_hosts();
    let dir = std::env::temp_dir().join(format!("sc-manager-host-rescan-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("Swapped.clap");
    std::fs::write(&file, b"not a plugin").unwrap();
    soundcraft_clap_host::add_search_dir(&dir);
    let mut h = opened(soundcraft_engine::Engine::default());
    h.run_steps(10);
    let before = h.state().plugin_manager.lists_read();
    // As a script's `engine.clap_plugins {rescan: true}` would: the file fails again, for another reason, so no count
    // moves, and no `plugins.*` command runs.
    std::fs::write(&file, b"still not a plugin, but other bytes").unwrap();
    assert!(soundcraft_clap_host::rescan_file(&file).is_err());
    h.run_steps(3);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(h.state().plugin_manager.lists_read() > before, "the window read the list again");
}

#[test]
fn switching_the_filter_announces_the_new_count() {
    let mut h = opened(soundcraft_engine::Engine::default());
    let name = soundcraft_dsp::plugins().iter().find(|p| !p.is_instrument).unwrap().name;
    h.event(egui::Event::Text(name.into()));
    h.run_steps(3);
    assert!(!h.state().plugin_manager.note.contains("No plugins"), "{}", h.state().plugin_manager.note);
    h.state_mut().plugin_manager.show = plugin_manager::Show::Hidden;
    h.run_steps(3);
    assert!(h.state().plugin_manager.note.contains("No plugins match"), "{}", h.state().plugin_manager.note);
}

#[test]
fn a_narrow_window_still_reaches_the_last_columns() {
    let mut h = opened(soundcraft_engine::Engine::default());
    // 320 points wide, as narrow as a side column the docking limits allow.
    h.state_mut().run("ui.dock", json!({"operation": "moveFloating", "panel": "plugins", "rect": [10.0, 60.0, 320.0, 700.0]})).unwrap();
    h.run_steps(4);
    let name = soundcraft_dsp::plugins().iter().find(|p| !p.is_instrument).unwrap().name;
    h.state_mut().plugin_manager.search = name.to_string();
    h.run_steps(3);
    let hide = format!("Hide {name}");
    for _ in 0..80 {
        if h.query_by_label_contains(&hide).is_some_and(|n| n.is_focused()) {
            break;
        }
        h.key_press(egui::Key::Tab);
        h.run_steps(2);
    }
    h.run_steps(3);
    let node = h.get_by_label_contains(&hide);
    assert!(node.is_focused(), "Tab reaches the row's Hide box");
    let r = node.rect();
    assert!(r.min.x >= 10.0 && r.max.x <= 330.0, "and it is scrolled into view inside the panel, not clipped: {r:?}");
}

#[test]
fn a_narrow_window_scrolls_to_a_focused_toolbar_button() {
    let mut h = opened(soundcraft_engine::Engine::default());
    h.state_mut().run("ui.dock", json!({"operation": "moveFloating", "panel": "plugins", "rect": [10.0, 60.0, 320.0, 700.0]})).unwrap();
    h.run_steps(4);
    for _ in 0..80 {
        if h.query_by_label_contains("Rescan all").is_some_and(|n| n.is_focused()) {
            break;
        }
        // Back from the search: the toolbar comes before it, Rescan all last.
        h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::Tab);
        h.run_steps(2);
    }
    h.run_steps(3);
    let node = h.get_by_label_contains("Rescan all");
    assert!(node.is_focused(), "Shift+Tab reaches Rescan all");
    let r = node.rect();
    assert!(r.min.x >= 10.0 && r.max.x <= 330.0, "and it is scrolled into view inside the panel: {r:?}");
}

#[test]
fn an_outside_change_that_alters_the_rows_is_announced() {
    let _hosts = stable_hosts();
    let mut h = opened(soundcraft_engine::Engine::default());
    let p = soundcraft_dsp::plugins().iter().find(|p| !p.is_instrument).unwrap();
    h.state_mut().plugin_manager.show = plugin_manager::Show::Hidden;
    h.run_steps(2);
    h.event(egui::Event::Text(p.name.into()));
    h.run_steps(3);
    assert!(h.state().plugin_manager.note.contains("No plugins match"), "{}", h.state().plugin_manager.note);
    h.state_mut().engine.execute("plugins.set_hidden", &json!({"plugin": p.id, "value": true})).unwrap();
    h.run_steps(4);
    assert!(h.state().plugin_manager.note.contains("1 match"), "the live region follows the table: {}", h.state().plugin_manager.note);
}

#[test]
fn a_manager_restored_with_the_layout_reads_on_its_first_draw_without_taking_the_keyboard() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.ui.show_plugins = true;
    let h = harness(app);
    assert!(h.state().plugin_manager.lists_read() > 0, "the restored window has its list");
    assert_ne!(h.ctx.memory(|m| m.focused()), Some(plugin_manager::search_id()), "a restore leaves the keyboard alone");
}

#[test]
fn a_search_finds_the_category_as_shown_in_the_interface_language() {
    let mut h = opened(soundcraft_engine::Engine::default());
    h.state_mut().ui.language = soundcraft_ui_egui::localization::Language::PortugueseBrazil;
    h.run_steps(2);
    h.state_mut().plugin_manager.search = "dinâmica".into();
    h.run_steps(4);
    let note = h.state().plugin_manager.note.clone();
    assert!(!note.is_empty() && !note.contains("Nenhum") && !note.contains("No plugins match"), "{note}");
}

/// A plugin's Hide box keeps its identity (and so the keyboard focus) when the rows above it change, here by
/// reversing the sort.
#[test]
fn a_plugins_hide_box_keeps_its_id_when_rows_move() {
    let mut reverbs: Vec<_> = soundcraft_dsp::plugins().iter().filter(|p| !p.is_instrument && p.name.to_lowercase().contains("reverb")).collect();
    reverbs.sort_by_key(|p| p.name);
    assert!(reverbs.len() >= 2, "the test needs two built-in reverbs");
    let mut engine = soundcraft_engine::Engine::default();
    // Only these two rows are shown, regardless of the installed plugins.
    for reverb in &reverbs[..2] {
        engine.execute("plugins.set_hidden", &json!({"plugin": reverb.id, "value": true})).unwrap();
    }
    let mut h = opened(engine);
    h.state_mut().plugin_manager.show = plugin_manager::Show::Hidden;
    h.state_mut().plugin_manager.search = "reverb".into();
    h.run_steps(3);
    let labels = [reverbs[0].name, reverbs[1].name].map(|name| format!("Hide {name}"));
    let boxes = |h: &Harness<'_, SoundApp>| {
        labels.each_ref().map(|label| {
            let node = h.get_by_role_and_label(egui::accesskit::Role::CheckBox, label);
            (node.accesskit_node().id(), node.rect().center().y)
        })
    };
    let before = boxes(&h);
    let descending = h.state().plugin_manager.descending;
    h.state_mut().plugin_manager.descending = !descending;
    h.run_steps(3);
    let after = boxes(&h);
    assert_eq!([after[0].0, after[1].0], [before[0].0, before[1].0], "the same plugins keep their widget IDs");
    assert!((before[0].1 - before[1].1) * (after[0].1 - after[1].1) < 0.0, "the rows switch order");
}

/// Every scan asked for in the window ends with its result in the window's live region, also when the Plugin Browser is
/// open beside it: said once, and with the reason for a file that can't be loaded.
#[test]
fn scans_started_here_say_their_result_here_once() {
    let _hosts = scanning_hosts();
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("manager-scan-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    soundcraft_clap_host::add_search_dir(&dir);
    std::fs::write(dir.join("Damaged.clap"), b"not a plugin").unwrap();
    let mut h = opened(soundcraft_engine::Engine::default());
    // With VST3 off, the scan loads none of this machine's VST3 plugins.
    h.state_mut().engine.execute("plugins.set_format", &json!({"format": "vst3", "on": false})).unwrap();
    h.state_mut().run("window.plugin_browser", json!({})).unwrap();
    h.run_steps(4);
    let live = |h: &Harness<'static, SoundApp>, text: &str| {
        h.query_all_by_label_contains(text).filter(|n| n.accesskit_node().live() == egui::accesskit::Live::Polite).count()
    };
    let ask = |h: &mut Harness<'static, SoundApp>, button: &str| {
        let finished = h.state_mut().engine.plugin_scan_status().finished;
        // Pressed as a screen reader does: the Plugin Browser may lie over the button.
        h.get_by_label_contains(button).click_accesskit();
        h.run_steps(5);
        let now = h.state_mut().engine.plugin_scan_status();
        assert_eq!(now.finished, finished + 1, "{button} ran one scan, in the background");
        now.last.unwrap()
    };
    let all = ask(&mut h, "Rescan all");
    assert!(all.failures > 0, "{all:?}");
    let note = h.state().plugin_manager.note.clone();
    assert!(note.contains(&format!("{} files", all.failures)), "{note}");
    assert_eq!(live(&h, "Scan finished"), 1, "one window says it");
    let one = ask(&mut h, "Retry Damaged");
    assert_eq!((one.files, one.failures), (1, 1));
    let note = h.state().plugin_manager.note.clone();
    assert!(note.starts_with("Couldn't load the file") && note.contains("Damaged.clap"), "{note}");
    assert_eq!(live(&h, "Couldn't load the file"), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A search typed as a scan ends adds its count to what the scan found, instead of taking its place.
#[test]
fn a_search_typed_as_the_scan_ends_keeps_its_result() {
    let _hosts = scanning_hosts();
    let mut h = opened(soundcraft_engine::Engine::default());
    // With VST3 off, the scan loads none of this machine's VST3 plugins.
    h.state_mut().engine.execute("plugins.set_format", &json!({"format": "vst3", "on": false})).unwrap();
    h.run_steps(2);
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(plugin_manager::search_id()));
    // The text reaches the search in one frame, and its count is said in the next, as the scan's result is.
    h.event(egui::Event::Text("Fixture".into()));
    h.step();
    h.state_mut().engine.execute("plugins.scan", &json!({"background": true})).unwrap();
    h.step();
    let manager = &h.state().plugin_manager;
    assert_eq!(manager.search, "Fixture");
    assert!(manager.note.contains("Scan finished") && manager.note.contains("match"), "{}", manager.note);
}
