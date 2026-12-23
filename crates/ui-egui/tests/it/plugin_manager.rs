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
    let mut h = opened(soundcraft_engine::Engine::default());
    let mut reverbs: Vec<&str> =
        soundcraft_dsp::plugins().iter().filter(|p| !p.is_instrument && p.name.to_lowercase().contains("reverb")).map(|p| p.name).collect();
    reverbs.sort();
    assert!(reverbs.len() >= 2, "the test needs two built-in reverbs");
    h.state_mut().plugin_manager.search = "reverb".into();
    h.run_steps(3);
    let label = format!("Hide {}", reverbs[0]);
    let id = |h: &Harness<'_, SoundApp>| h.get_by_role_and_label(egui::accesskit::Role::CheckBox, &label).accesskit_node().id();
    let before = id(&h);
    let descending = h.state().plugin_manager.descending;
    h.state_mut().plugin_manager.descending = !descending;
    h.run_steps(3);
    assert_eq!(id(&h), before, "the same plugin's box is the same widget in its new row");
}
